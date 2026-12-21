//! Gateway configuration, loaded once at start-up from TOML.
//!
//! Secrets are never in this file: provider keys come from environment
//! variables named here, and client keys are stored as SHA-256 hashes.

use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    pub providers: Vec<Provider>,
    pub models: Vec<Model>,
    pub keys: Vec<Key>,
    #[serde(default)]
    pub breaker: Breaker,
}

fn default_listen() -> String {
    "0.0.0.0:8080".to_string()
}

/// An upstream that speaks the OpenAI chat-completions API: a cloud model
/// service behind a private endpoint, an in-cluster vLLM, or another gateway.
#[derive(Debug, Clone, Deserialize)]
pub struct Provider {
    pub name: String,
    pub base_url: String,
    /// Shorthand for `auth = { kind = "bearer_env", env = "..." }`.
    pub api_key_env: Option<String>,
    /// How to authenticate: a static key, or a token from workload identity.
    pub auth: Option<crate::auth::Auth>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    60_000
}

/// A model name clients ask for, and the ordered routes that can serve it.
impl Provider {
    pub fn effective_auth(&self) -> crate::auth::Auth {
        match (&self.auth, &self.api_key_env) {
            (Some(a), _) => a.clone(),
            (None, Some(env)) => crate::auth::Auth::BearerEnv { env: env.clone() },
            (None, None) => crate::auth::Auth::None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Model {
    pub name: String,
    pub routes: Vec<Route>,
    /// Price in USD per million input and output tokens, for cost accounting.
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Route {
    pub provider: String,
    /// The model id the provider expects.
    pub model: String,
}

/// A client key: who is calling, and what they may do.
#[derive(Debug, Clone, Deserialize)]
pub struct Key {
    pub id: String,
    /// Hex SHA-256 of the bearer token. The token itself is never stored.
    pub key_sha256: String,
    /// Requests per minute.
    pub rpm: u32,
    /// Tokens per minute (input + output).
    pub tpm: u64,
    /// Monthly spend limit in USD.
    pub monthly_budget_usd: f64,
    /// Models this key may call. Empty means all.
    #[serde(default)]
    pub allowed_models: Vec<String>,
    /// Tool names this key may declare and receive calls for. Empty means none
    /// are checked; set it to turn the tool firewall on.
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    /// Redact emails, card numbers and phone numbers before the model sees them.
    #[serde(default)]
    pub redact_pii: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Breaker {
    /// Consecutive failures before a provider is skipped.
    pub failures: u32,
    /// How long it is skipped, in milliseconds.
    pub cooldown_ms: u64,
}

impl Default for Breaker {
    fn default() -> Self {
        Self {
            failures: 5,
            cooldown_ms: 10_000,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let cfg: Config = toml::from_str(&text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        for m in &self.models {
            anyhow::ensure!(!m.routes.is_empty(), "model {} has no routes", m.name);
            for r in &m.routes {
                anyhow::ensure!(
                    self.providers.iter().any(|p| p.name == r.provider),
                    "model {} routes to unknown provider {}",
                    m.name,
                    r.provider
                );
            }
        }
        for k in &self.keys {
            anyhow::ensure!(
                k.key_sha256.len() == 64,
                "key {} needs a 64-char hex SHA-256",
                k.id
            );
        }
        Ok(())
    }
}
