//! How the gateway authenticates to a provider.
//!
//! - `bearer_env`: a static key from an environment variable (a Bedrock API key
//!   synced from Secrets Manager, a vLLM token, a vendor key from the vault).
//! - `gcp_metadata`: a short-lived OAuth token from the GKE metadata server,
//!   which Workload Identity maps to a Google service account.
//! - `azure_workload_identity`: the projected Kubernetes token exchanged at
//!   Entra ID for an access token, so Azure OpenAI can run with key auth off.
//!
//! Tokens are cached and refreshed five minutes before they expire.

use serde::Deserialize;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Auth {
    None,
    BearerEnv {
        env: String,
    },
    GcpMetadata,
    AzureWorkloadIdentity {
        #[serde(default = "default_azure_scope")]
        scope: String,
    },
}

fn default_azure_scope() -> String {
    "https://cognitiveservices.azure.com/.default".to_string()
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: u64,
}

pub struct TokenSource {
    auth: Auth,
    static_key: Option<String>,
    cache: Mutex<Option<(String, Instant)>>,
}

impl TokenSource {
    pub fn new(auth: Auth) -> Self {
        let static_key = match &auth {
            Auth::BearerEnv { env } => std::env::var(env).ok(),
            _ => None,
        };
        Self {
            auth,
            static_key,
            cache: Mutex::new(None),
        }
    }

    /// The bearer token to send, if any.
    pub async fn token(&self, http: &reqwest::Client) -> anyhow::Result<Option<String>> {
        match &self.auth {
            Auth::None => Ok(None),
            Auth::BearerEnv { .. } => Ok(self.static_key.clone()),
            _ => {
                let mut c = self.cache.lock().await;
                if let Some((t, exp)) = c.as_ref()
                    && Instant::now() + Duration::from_secs(300) < *exp
                {
                    return Ok(Some(t.clone()));
                }
                let r = self.fetch(http).await?;
                let exp = Instant::now() + Duration::from_secs(r.expires_in);
                *c = Some((r.access_token.clone(), exp));
                Ok(Some(r.access_token))
            }
        }
    }

    async fn fetch(&self, http: &reqwest::Client) -> anyhow::Result<TokenResponse> {
        match &self.auth {
            Auth::GcpMetadata => {
                let host = std::env::var("GCE_METADATA_HOST")
                    .unwrap_or_else(|_| "metadata.google.internal".into());
                let url = format!(
                    "http://{host}/computeMetadata/v1/instance/service-accounts/default/token"
                );
                Ok(http
                    .get(url)
                    .header("Metadata-Flavor", "Google")
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?)
            }
            Auth::AzureWorkloadIdentity { scope } => {
                // Injected by the AKS workload identity webhook.
                let env = |k: &str| std::env::var(k).map_err(|_| anyhow::anyhow!("{k} not set"));
                let assertion = std::fs::read_to_string(env("AZURE_FEDERATED_TOKEN_FILE")?)?;
                let authority = std::env::var("AZURE_AUTHORITY_HOST")
                    .unwrap_or_else(|_| "https://login.microsoftonline.com/".into());
                let url = format!(
                    "{}/{}/oauth2/v2.0/token",
                    authority.trim_end_matches('/'),
                    env("AZURE_TENANT_ID")?
                );
                let client_id = env("AZURE_CLIENT_ID")?;
                let form = [
                    ("grant_type", "client_credentials"),
                    ("client_id", client_id.as_str()),
                    ("scope", scope.as_str()),
                    (
                        "client_assertion_type",
                        "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                    ),
                    ("client_assertion", assertion.trim()),
                ];
                let body = form
                    .iter()
                    .map(|(k, v)| format!("{k}={}", urlencode(v)))
                    .collect::<Vec<_>>()
                    .join("&");
                Ok(http
                    .post(url)
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(body)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await?)
            }
            _ => anyhow::bail!("no token to fetch"),
        }
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_auth_kinds() {
        #[derive(Deserialize)]
        struct W {
            auth: Auth,
        }
        let w: W = toml::from_str("auth = { kind = \"gcp_metadata\" }").expect("toml");
        assert_eq!(w.auth, Auth::GcpMetadata);
        let w: W = toml::from_str("auth = { kind = \"azure_workload_identity\" }").expect("toml");
        assert_eq!(
            w.auth,
            Auth::AzureWorkloadIdentity {
                scope: default_azure_scope()
            }
        );
    }

    #[test]
    fn urlencodes_reserved_characters() {
        assert_eq!(urlencode("a b:c/d"), "a%20b%3Ac%2Fd");
    }
}
