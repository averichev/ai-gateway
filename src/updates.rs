use std::{env, ffi::OsStr, net::SocketAddr, path::Path, sync::Arc};

use serde::Serialize;
use standalone_updater::{OperationStatus, UpdateError, UpdateMonitor, UpdateSource};

#[cfg(target_os = "linux")]
pub(crate) mod linux;

pub const PRODUCT_ID: &str = env!("GATEWAY_PRODUCT_ID");
pub const VERSION: &str = match option_env!("AI_GATEWAY_RELEASE_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};
const DEFAULT_MANIFEST_URL: &str = "https://app.releases.veruna.systems/ai-gateway/manifest.json";
const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Default)]
pub enum Updates {
    #[default]
    Disabled,
    External(Arc<UpdateMonitor>),
    #[cfg(target_os = "linux")]
    Managed(standalone_updater::runtime::UpdateManager),
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Summary {
    #[cfg(target_os = "linux")]
    Managed(standalone_updater::runtime::UpdateSummary),
    ReadOnly {
        current_version: &'static str,
        target: String,
        installation_mode: &'static str,
        installation_supported: bool,
        installation_reason: &'static str,
        status: OperationStatus,
    },
}

fn protocol_target() -> String {
    let os = match env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{os}-{}", env::consts::ARCH)
}

#[derive(Clone, Copy)]
pub(crate) enum UpdateLocation<'a> {
    Manifest(&'a str),
    LegacyFile(&'a Path),
}

impl<'a> UpdateLocation<'a> {
    pub(crate) fn from_setting(value: Option<&'a OsStr>) -> Option<Self> {
        match value {
            None => Some(Self::Manifest(DEFAULT_MANIFEST_URL)),
            Some(value) if value.is_empty() => None,
            Some(value) => Some(Self::new(value)),
        }
    }

    pub(crate) fn new(value: &'a OsStr) -> Self {
        let path = Path::new(value);
        match value.to_str() {
            Some(url) if !path.is_absolute() && url.contains("://") => Self::Manifest(url),
            _ => Self::LegacyFile(path),
        }
    }

    pub(crate) fn legacy_file(self) -> Option<&'a Path> {
        match self {
            Self::LegacyFile(path) => Some(path),
            Self::Manifest(_) => None,
        }
    }

    fn source(self) -> standalone_updater::Result<UpdateSource> {
        match self {
            Self::Manifest(url) => {
                let origin = reqwest::Url::parse(url)
                    .map_err(|_| UpdateError::Trust("некорректный URL манифеста"))?
                    .origin()
                    .ascii_serialization();
                let public_key = serde_json::from_str(env!("GATEWAY_UPDATE_PUBLIC_KEY"))
                    .expect("AI Gateway embeds a public Ed25519 JWK");
                Ok(UpdateSource::from_manifest(
                    url,
                    PRODUCT_ID,
                    public_key,
                    vec![origin],
                    MAX_ARTIFACT_BYTES,
                ))
            }
            Self::LegacyFile(path) => {
                let source: UpdateSource = serde_json::from_slice(&std::fs::read(path)?)
                    .map_err(|_| UpdateError::Document)?;
                if source.product_id != PRODUCT_ID {
                    return Err(UpdateError::Trust(
                        "UUID источника не принадлежит AI Gateway",
                    ));
                }
                Ok(source)
            }
        }
    }

    pub(crate) fn monitor(self) -> standalone_updater::Result<UpdateMonitor> {
        UpdateMonitor::new(self.source()?, VERSION, &protocol_target())
    }
}

impl Updates {
    pub(crate) async fn launch(_address: SocketAddr) -> Result<Self, Box<dyn std::error::Error>> {
        let mode = env::var_os("GATEWAY_UPDATE_MODE");
        let source = env::var_os("GATEWAY_UPDATE_SOURCE");
        let source = UpdateLocation::from_setting(source.as_deref());
        let internal = env::args()
            .nth(1)
            .is_some_and(|arg| arg.starts_with("--standalone-updater-"));
        #[cfg(all(target_os = "linux", feature = "embedded-admin"))]
        if mode.is_none() && source.is_some() && !internal {
            use std::{os::unix::process::CommandExt, process::Command};

            // Older signed releases need the same explicit settings in the child
            // environment. Re-exec once, before opening the database or listener.
            let mut supervisor = Command::new(env::current_exe()?);
            supervisor
                .args(env::args_os().skip(1))
                .env("GATEWAY_UPDATE_MODE", "supervisor");
            if env::var_os("GATEWAY_UPDATE_DIR").is_none() {
                supervisor.env("GATEWAY_UPDATE_DIR", env::current_dir()?.join("updater"));
            }
            return Err(supervisor.exec().into());
        }
        match mode.as_deref().unwrap_or(OsStr::new("external")).to_str() {
            Some("external") if internal => {
                Err("служебная команда требует настроенного Linux runtime".into())
            }
            Some("external") => match source {
                Some(location) => Ok(Self::External(Arc::new(location.monitor()?))),
                None => Ok(Self::Disabled),
            },
            #[cfg(target_os = "linux")]
            Some(mode @ ("supervisor" | "standalone")) => {
                let location =
                    source.ok_or("режим установки несовместим с пустым GATEWAY_UPDATE_SOURCE")?;
                linux::launch(location.source()?, mode, _address).await
            }
            _ => Err("недопустимый GATEWAY_UPDATE_MODE для этой платформы".into()),
        }
    }

    pub fn summary(&self) -> standalone_updater::Result<Summary> {
        let (mode, reason, status) = match self {
            Self::Disabled => (
                "disabled",
                "Проверка обновлений отключена.",
                OperationStatus::default(),
            ),
            Self::External(monitor) => (
                "external",
                if cfg!(all(target_os = "linux", feature = "embedded-admin")) {
                    "Включён режим external. Для установки из админки удалите GATEWAY_UPDATE_MODE=external из окружения и перезапустите службу."
                } else {
                    "Для установки официальных выпусков из админки используйте Linux-сборку шлюза со встроенным интерфейсом."
                },
                monitor.status()?,
            ),
            #[cfg(target_os = "linux")]
            Self::Managed(manager) => return manager.summary().map(Summary::Managed),
        };
        Ok(Summary::ReadOnly {
            current_version: VERSION,
            target: protocol_target(),
            installation_mode: mode,
            installation_supported: false,
            installation_reason: reason,
            status,
        })
    }

    pub fn check(&self) -> standalone_updater::Result<OperationStatus> {
        match self {
            Self::Disabled => Err(UpdateError::Unsupported("проверка обновлений отключена")),
            Self::External(monitor) => monitor.check(),
            #[cfg(target_os = "linux")]
            Self::Managed(manager) => manager.check(),
        }
    }

    pub(crate) async fn shutdown_requested(&self) {
        #[cfg(target_os = "linux")]
        if let Self::Managed(manager) = self {
            return manager.shutdown_requested().await;
        }
        std::future::pending().await
    }

    pub(crate) fn finish_shutdown(&self) -> standalone_updater::Result<()> {
        #[cfg(target_os = "linux")]
        if let Self::Managed(manager) = self {
            return manager.finish_shutdown();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use standalone_updater::UpdateClient;

    #[tokio::test]
    async fn manifest_url_pins_product_and_download_origin_including_port() {
        let url = "https://updates.example.org:8443/channel/manifest.json";
        let location = UpdateLocation::new(OsStr::new(url));
        let source = location.source().unwrap();
        assert_eq!(source.manifest_url, url);
        assert!(source.descriptor_url.is_empty());
        assert_eq!(source.product_id, PRODUCT_ID);
        assert_eq!(source.max_artifact_bytes, 256 * 1024 * 1024);

        let client = UpdateClient::new(source, VERSION, "linux-aarch64").unwrap();
        assert!(
            client
                .artifact_url("https://updates.example.org:8443/file")
                .is_ok()
        );
        assert!(
            client
                .artifact_url("https://updates.example.org/file")
                .is_err()
        );
        assert!(
            client
                .artifact_url("https://other.example.org:8443/file")
                .is_err()
        );
    }
}
