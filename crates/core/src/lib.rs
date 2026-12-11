//! nest-core: everything Agent Nest does that is not UI. It has no Tauri
//! dependency, so a future phone/remote server can reuse it as is.

pub mod agent;
pub mod mcp;
pub mod provider;
pub mod secrets;
pub mod store;
pub mod types;

pub use reqwest;
pub use tokio_util::sync::CancellationToken;

/// One shared HTTP client for all providers.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("AgentNest/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}
