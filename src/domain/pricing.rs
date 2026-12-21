use super::{GenerateRequestDto, ResolvedRouteRecord, TokenUsageDto};
use bigdecimal::{BigDecimal, RoundingMode, ToPrimitive};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::str::FromStr;
use utoipa::ToSchema;

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InputCounting {
    #[default]
    ProviderLimit,
    Responses,
}

/// Decimal USD per million tokens. A token at rate $1/M costs one micro-USD.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Rates {
    pub input: String,
    pub cached_input: String,
    pub output: String,
    pub write_30m: String,
    pub write_12h: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoutePricing {
    Automatic,
    Free,
    Tariff {
        source: String,
        version: String,
        /// Provider-enforced maximum over the entire formatted input (history, tools, hidden tokens).
        max_input_tokens: i32,
        rates: Rates,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        off_peak: Option<OffPeak>,
        #[serde(default)]
        input_counting: InputCounting,
        #[serde(default)]
        long_context: Option<Box<LongContext>>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OffPeak {
    #[serde(rename = "deepseek_half_rate")]
    DeepSeekHalfRate,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct LongContext {
    pub above_input_tokens: i32,
    pub rates: Rates,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct CostQuote {
    pub binding: String,
    pub model: String,
    pub tariff_version: Option<String>,
    pub source: Option<String>,
    pub ceiling_micro: Option<i64>,
}

fn decimal(s: &str) -> Option<BigDecimal> {
    let (a, b) = s.split_once('.').unwrap_or((s, ""));
    if a.is_empty()
        || a.len() > 10
        || b.len() > 12
        || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit())
    {
        return None;
    }
    BigDecimal::from_str(s).ok()
}

impl Rates {
    fn decimals(&self) -> Option<[BigDecimal; 5]> {
        Some([
            decimal(&self.input)?,
            decimal(&self.cached_input)?,
            decimal(&self.output)?,
            decimal(&self.write_30m)?,
            decimal(&self.write_12h)?,
        ])
    }
    fn ceiling(&self, input: i32, output: i32) -> Option<i64> {
        let [ordinary, cached, out, short, long] = self.decimals()?;
        round(ordinary.max(cached).max(short).max(long) * input + out * output)
    }
}

fn round(amount: BigDecimal) -> Option<i64> {
    amount.with_scale_round(0, RoundingMode::Ceiling).to_i64()
}

pub(crate) fn fingerprint(value: impl Serialize) -> Option<String> {
    let mut json = serde_json::to_value(value).ok()?;
    json.sort_all_objects();
    Some(hex::encode(Sha256::digest(serde_json::to_vec(&json).ok()?)))
}

impl RoutePricing {
    pub fn valid(&self) -> bool {
        match self {
            Self::Tariff {
                source,
                version,
                max_input_tokens,
                rates,
                long_context,
                ..
            } => {
                !source.trim().is_empty()
                    && source.len() <= 512
                    && !version.trim().is_empty()
                    && version.len() <= 100
                    && *max_input_tokens > 0
                    && rates.ceiling(*max_input_tokens, i32::MAX).is_some()
                    && long_context.as_ref().is_none_or(|t| {
                        t.above_input_tokens > 0
                            && t.rates.ceiling(*max_input_tokens, i32::MAX).is_some()
                    })
            }
            _ => true,
        }
    }

    fn details(&self) -> (Option<String>, Option<String>) {
        match self {
            Self::Tariff {
                version, source, ..
            } => (Some(version.clone()), Some(source.clone())),
            Self::Free => (Some("free".into()), Some("route".into())),
            Self::Automatic => (None, None),
        }
    }

    pub fn cost(&self, usage: Option<&TokenUsageDto>) -> Option<i64> {
        if matches!(self, Self::Free) {
            return Some(0);
        }
        let Self::Tariff {
            rates,
            long_context,
            off_peak,
            ..
        } = self
        else {
            return None;
        };
        let u = usage?;
        let input = u.input_tokens?;
        let output = u.output_tokens?;
        let rates = long_context
            .as_ref()
            .filter(|t| input > t.above_input_tokens)
            .map_or(rates, |t| &t.rates);
        let [ordinary, read, out, short, long] = rates.decimals()?;
        if (read != ordinary && u.cached_input_tokens.is_none())
            || ((short != ordinary || long != ordinary)
                && u.cache_write_short_tokens.is_none()
                && u.cache_write_long_tokens.is_none())
        {
            return None;
        }
        let cached = u.cached_input_tokens.unwrap_or(0);
        let w30 = u.cache_write_short_tokens.unwrap_or(0);
        let w12 = u.cache_write_long_tokens.unwrap_or(0);
        let uncached = input
            .checked_sub(cached)?
            .checked_sub(w30)?
            .checked_sub(w12)?;
        if [uncached, cached, w30, w12, output].iter().any(|&v| v < 0) || u.incomplete_breakdown {
            return None;
        }
        let mut amount =
            ordinary * uncached + read * cached + out * output + short * w30 + long * w12;
        if off_peak.is_some() && deepseek_off_peak(u.provider_created_at?)? {
            amount /= 2;
        }
        round(amount)
    }

    pub fn counts_input(&self) -> bool {
        matches!(
            self,
            Self::Tariff {
                input_counting: InputCounting::Responses,
                ..
            }
        )
    }

    pub fn quote(
        &self,
        client: uuid::Uuid,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        input_count: Option<i32>,
    ) -> Option<CostQuote> {
        self.quote_payload(
            client,
            route,
            request,
            request.options.max_tokens?,
            input_count,
        )
    }

    pub(crate) fn quote_payload(
        &self,
        client: uuid::Uuid,
        route: &ResolvedRouteRecord,
        request: impl Serialize,
        output: i32,
        input_count: Option<i32>,
    ) -> Option<CostQuote> {
        if output <= 0 {
            return None;
        }
        // Chat Completions provides no exact preflight tokenizer for hidden framing and JSON schemas.
        // The route's contractual whole-prompt limit also bounds these tokens for every accepted request.
        let ceiling_micro = match self {
            Self::Free => Some(0),
            Self::Automatic => None,
            Self::Tariff {
                max_input_tokens,
                rates,
                long_context,
                ..
            } => {
                let input = if self.counts_input() {
                    input_count.filter(|v| *v > 0 && v <= max_input_tokens)?
                } else {
                    *max_input_tokens
                };
                let mut cap = rates.ceiling(input, output)?;
                if let Some(t) = long_context
                    .as_ref()
                    .filter(|t| input > t.above_input_tokens)
                {
                    cap = cap.max(t.rates.ceiling(input, output)?);
                }
                Some(cap)
            }
        };
        let (tariff_version, source) = self.details();
        let binding = fingerprint((
            "quote-v1",
            client,
            route.provider_id,
            &route.provider_kind,
            &route.provider_base_url,
            &route.external_model,
            request,
            self,
            input_count,
            ceiling_micro,
        ))?;
        Some(CostQuote {
            binding,
            model: route.external_model.clone(),
            tariff_version,
            source,
            ceiling_micro,
        })
    }
}

// Peak hours use UTC. In these windows Shanghai's local date is the same UTC date.
fn deepseek_off_peak(timestamp: i64) -> Option<bool> {
    use chrono::{DateTime, Datelike, Timelike, Weekday};
    let d = DateTime::from_timestamp(timestamp, 0)?;
    if matches!(d.weekday(), Weekday::Sat | Weekday::Sun) || !matches!(d.hour(),1..=3|6..=9) {
        return Some(true);
    }
    // State Council public holiday schedules. A new year's unverified peak period yields an estimate.
    let day = d.month() * 100 + d.day();
    let holiday = match d.year() {
        2026 => {
            matches!(day,101..=103|215..=223|404..=406|501..=505|619..=621|925..=927|1001..=1007)
        }
        2027 => matches!(day,101..=103|205..=213|403..=405|501..=505|609|915|1001..=1007),
        _ => return None,
    };
    Some(holiday)
}

pub fn route_pricing(route: &ResolvedRouteRecord) -> RoutePricing {
    if let Some(data) = &route.tariff_json {
        match serde_json::from_str::<RoutePricing>(data) {
            Ok(RoutePricing::Automatic) => {}
            Ok(p) if p.valid() => return p,
            _ => return RoutePricing::Automatic,
        }
    }
    let base = route.provider_base_url.trim_end_matches('/');
    if route.provider_kind == "openai-compatible"
        && matches!(
            base,
            "https://api.deepseek.com" | "https://api.deepseek.com/v1"
        )
    {
        let (input, cache, output) = match route.external_model.as_str() {
            "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-flash-vision-exp" => {
                ("0.3", "0.006", "1.2")
            }
            "deepseek-v4-pro" => ("1.32", "0.044", "3.96"),
            _ => return RoutePricing::Automatic,
        };
        return RoutePricing::Tariff {
            source: "https://api-docs.deepseek.com/quick_start/pricing/".into(),
            version: "deepseek-2026-12-10".into(),
            max_input_tokens: 1_048_576,
            rates: Rates {
                input: input.into(),
                cached_input: cache.into(),
                output: output.into(),
                write_30m: input.into(),
                write_12h: input.into(),
            },
            long_context: None,
            input_counting: InputCounting::ProviderLimit,
            off_peak: Some(OffPeak::DeepSeekHalfRate),
        };
    }
    if route.provider_kind != "openai-compatible" || base != "https://api.openai.com/v1" {
        return RoutePricing::Automatic;
    }
    official(&route.external_model).unwrap_or(RoutePricing::Automatic)
}

fn official(model: &str) -> Option<RoutePricing> {
    // Standard service tier, global API. Chat Completions accepts text and function schemas here.
    let catalog: &serde_json::Value = &CATALOG;
    let row = catalog.get(model)?;
    let rates = |values: &serde_json::Value| -> Option<Rates> {
        let s = |i: usize| values.get(i)?.as_str().map(str::to_owned);
        Some(Rates {
            input: s(0)?,
            cached_input: s(1)?,
            output: s(2)?,
            write_30m: s(3)?,
            write_12h: s(4)?,
        })
    };
    Some(RoutePricing::Tariff {
        source: "https://developers.openai.com/api/docs/pricing".into(),
        version: "openai-standard-2026-12-10".into(),
        max_input_tokens: row[0].as_i64()?.try_into().ok()?,
        off_peak: None,
        input_counting: InputCounting::Responses,
        rates: rates(&row[1])?,
        long_context: row.get(2).and_then(|r| {
            Some(Box::new(LongContext {
                above_input_tokens: 272_000,
                rates: rates(r)?,
            }))
        }),
    })
}
static CATALOG: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("standard_rates.json")).expect("bundled model tariffs")
});
