pub mod admin;
#[cfg(feature = "embedded-admin")]
pub(crate) mod assets;
pub mod auth;
pub mod budget;
pub mod generate;
pub mod metered;
pub mod responses;
pub mod updates;

pub(crate) fn is_admin_page(path: &str) -> bool {
    let path = path.trim_start_matches('/');
    !matches!(
        path.split('/').next(),
        Some("api" | "api-docs" | "assets" | "brand" | "swagger-ui")
    ) && !path.contains('.')
}
