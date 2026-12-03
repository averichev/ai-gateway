use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use bigdecimal::BigDecimal;
use chrono::{DateTime, Datelike, Utc};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::{repositories::AuthRepository, security::SecretCrypto};

const CACHE_TTL: chrono::Duration = chrono::Duration::minutes(5);
const REPORT_TIMEOUT: Duration = Duration::from_secs(10);

struct CachedBudget {
    // Every project or key change creates a new revision, including after unlinking.
    revision: Uuid,
    month_start: i64,
    fetched_at: DateTime<Utc>,
    remaining_percent: Option<BigDecimal>,
}

pub struct OpenAiBudget {
    organization_url: String,
    http: Client,
    tenants: Mutex<HashMap<Uuid, Arc<AsyncMutex<Option<CachedBudget>>>>>,
}

impl OpenAiBudget {
    pub fn new() -> Result<Self, reqwest::Error> {
        Ok(Self {
            organization_url: "https://api.openai.com/v1/organization".into(),
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            tenants: Mutex::default(),
        })
    }

    pub(crate) async fn remaining_percent(
        &self,
        tenant: Uuid,
        repo: &AuthRepository,
        crypto: &SecretCrypto,
    ) -> Option<BigDecimal> {
        self.read(tenant, repo, crypto, Utc::now).await
    }

    async fn read(
        &self,
        tenant: Uuid,
        repo: &AuthRepository,
        crypto: &SecretCrypto,
        now: impl Fn() -> DateTime<Utc>,
    ) -> Option<BigDecimal> {
        let slot = self
            .tenants
            .lock()
            .unwrap()
            .entry(tenant)
            .or_default()
            .clone();
        let mut cached = slot.lock().await;
        let Some(binding) = repo.budget_binding(tenant).await.ok()? else {
            *cached = None;
            return None;
        };
        let end = now();
        let month_start = utc_month_start(end);
        if let Some(entry) = cached.as_ref()
            && entry.revision == binding.revision
            && entry.month_start == month_start
            && (chrono::Duration::zero()..CACHE_TTL).contains(&(end - entry.fetched_at))
        {
            return entry.remaining_percent.clone();
        }

        let key = crypto.provider_api_key(&binding.secret).ok()?;
        // Costs uses an exclusive end in whole seconds. At UTC midnight the
        // first second must elapse before there is a valid reporting interval.
        let mut end_time = end.timestamp();
        if end_time == month_start {
            tokio::time::sleep(Duration::from_millis(
                1000 - u64::from(end.timestamp_subsec_millis()),
            ))
            .await;
            end_time += 1;
        }
        let remaining_percent = tokio::time::timeout(
            REPORT_TIMEOUT,
            self.fetch(&binding.project_id, &key, month_start, end_time),
        )
        .await
        .ok()
        .flatten();
        // A refresh may overlap an admin edit, even one made on another gateway instance.
        let current = repo.budget_binding(tenant).await.ok()??;
        let fetched_at = now();
        if current.revision != binding.revision || utc_month_start(fetched_at) != month_start {
            return None;
        }
        *cached = Some(CachedBudget {
            revision: binding.revision,
            month_start,
            fetched_at,
            remaining_percent: remaining_percent.clone(),
        });
        remaining_percent
    }

    async fn fetch(&self, project: &str, key: &str, start: i64, end: i64) -> Option<BigDecimal> {
        let limit: SpendLimit = read_json(
            self.http
                .get(format!(
                    "{}/projects/{project}/spend_limit",
                    self.organization_url
                ))
                .bearer_auth(key),
        )
        .await?;
        if limit.threshold_amount <= 0
            || !limit.currency.eq_ignore_ascii_case("USD")
            || limit.interval != "month"
        {
            return None;
        }
        let limit_usd = BigDecimal::new(limit.threshold_amount.into(), 2);
        let mut spend_usd = BigDecimal::from(0);
        let mut cursor = None;
        let mut seen = HashSet::new();
        loop {
            let mut request = self
                .http
                .get(format!("{}/costs", self.organization_url))
                .bearer_auth(key)
                .query(&[("start_time", start), ("end_time", end)])
                .query(&[
                    ("project_ids", project),
                    ("bucket_width", "1d"),
                    ("limit", "31"),
                ]);
            if let Some(page) = cursor.as_ref() {
                request = request.query(&[("page", page)]);
            }
            let page: CostsPage = read_json(request).await?;
            for bucket in page.data {
                for result in bucket.results {
                    if !result.amount.currency.eq_ignore_ascii_case("USD")
                        || result.project_id.as_deref().is_some_and(|id| id != project)
                    {
                        return None;
                    }
                    spend_usd += result.amount.value;
                }
            }
            match (page.has_more, page.next_page) {
                (false, None) => break,
                (true, Some(next)) if !next.trim().is_empty() && seen.insert(next.clone()) => {
                    cursor = Some(next)
                }
                _ => return None,
            }
        }
        let remaining = (&limit_usd - spend_usd).clamp(BigDecimal::from(0), limit_usd.clone());
        let percent = remaining * BigDecimal::from(100) / limit_usd;
        Some(percent.normalized())
    }
}

fn utc_month_start(now: DateTime<Utc>) -> i64 {
    now.date_naive()
        .with_day(1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp()
}

async fn read_json<T: serde::de::DeserializeOwned>(request: reqwest::RequestBuilder) -> Option<T> {
    let response = request.send().await.ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    response.json().await.ok()
}

#[derive(Deserialize)]
struct SpendLimit {
    threshold_amount: i64,
    currency: String,
    interval: String,
}

#[derive(Deserialize)]
struct CostsPage {
    data: Vec<Bucket>,
    has_more: bool,
    next_page: Option<String>,
}

#[derive(Deserialize)]
struct Bucket {
    results: Vec<Cost>,
}

#[derive(Deserialize)]
struct Cost {
    amount: Amount,
    project_id: Option<String>,
}

#[derive(Deserialize)]
struct Amount {
    #[serde(with = "bigdecimal::serde::json_num")]
    value: BigDecimal,
    currency: String,
}

#[cfg(test)]
mod tests;
