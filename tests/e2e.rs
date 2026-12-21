//! End to end: real processes, real HTTP. Two mock providers (one that always
//! fails, one healthy, one that calls a forbidden tool) behind the gateway.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::net::TcpListener;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("port")
}

fn mock(port: u16, envs: &[(&str, &str)]) -> Proc {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mock-llm"));
    c.env("MOCK_LISTEN", format!("127.0.0.1:{port}"));
    for (k, v) in envs {
        c.env(k, v);
    }
    Proc(c.spawn().expect("spawn mock"))
}

async fn wait_ready(url: &str) {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10) {
        if reqwest::get(url)
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{url} not ready");
}

fn sha(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

struct Env {
    _procs: Vec<Proc>,
    base: String,
    _dir: std::path::PathBuf,
}

async fn start() -> Env {
    let (p_bad, p_good, p_tool, p_gw) = (free_port(), free_port(), free_port(), free_port());
    let (p_gcp, p_az) = (free_port(), free_port());
    let bad = mock(p_bad, &[("MOCK_FAIL_EVERY", "1")]);
    let good = mock(p_good, &[]); // also serves the stand-in token endpoints
    let tool = mock(p_tool, &[("MOCK_TOOL", "wire_transfer")]);
    let gcp = mock(p_gcp, &[("MOCK_REQUIRE_BEARER", "mock-gcp-token")]);
    let az = mock(p_az, &[("MOCK_REQUIRE_BEARER", "mock-entra-token")]);
    let dir = std::env::temp_dir().join(format!("gw-test-{p_gw}"));
    std::fs::create_dir_all(&dir).expect("dir");
    let cfg = format!(
        r#"
listen = "127.0.0.1:{p_gw}"
[breaker]
failures = 100
cooldown_ms = 1000

[[providers]]
name = "flaky"
base_url = "http://127.0.0.1:{p_bad}/v1"
[[providers]]
name = "steady"
base_url = "http://127.0.0.1:{p_good}/v1"
[[providers]]
name = "toolhappy"
base_url = "http://127.0.0.1:{p_tool}/v1"
[[providers]]
name = "vertex"
base_url = "http://127.0.0.1:{p_gcp}/v1"
auth = {{ kind = "gcp_metadata" }}
[[providers]]
name = "aoai"
base_url = "http://127.0.0.1:{p_az}/v1"
auth = {{ kind = "azure_workload_identity" }}

[[models]]
name = "on-gcp"
routes = [{{ provider = "vertex", model = "g" }}]
input_per_mtok = 1.0
output_per_mtok = 1.0

[[models]]
name = "on-azure"
routes = [{{ provider = "aoai", model = "a" }}]
input_per_mtok = 1.0
output_per_mtok = 1.0

[[models]]
name = "chat-default"
routes = [{{ provider = "flaky", model = "m1" }}, {{ provider = "steady", model = "m2" }}]
input_per_mtok = 3.0
output_per_mtok = 15.0

[[models]]
name = "agentic"
routes = [{{ provider = "toolhappy", model = "m3" }}]
input_per_mtok = 1.0
output_per_mtok = 5.0

[[keys]]
id = "team-a"
key_sha256 = "{ka}"
rpm = 1000
tpm = 10000000
monthly_budget_usd = 100.0
allowed_tools = ["search_docs"]
redact_pii = true

[[keys]]
id = "tiny"
key_sha256 = "{kb}"
rpm = 2
tpm = 10000000
monthly_budget_usd = 100.0
"#,
        ka = sha("key-a"),
        kb = sha("key-b"),
    );
    let path = dir.join("gateway.toml");
    std::fs::write(&path, cfg).expect("write cfg");
    let fed = dir.join("federated-token");
    std::fs::write(&fed, "federated-jwt").expect("write token");
    let gw = Proc(
        Command::new(env!("CARGO_BIN_EXE_agent-gateway"))
            .arg(&path)
            .env("RUST_LOG", "warn")
            .env("GCE_METADATA_HOST", format!("127.0.0.1:{p_good}"))
            .env(
                "AZURE_AUTHORITY_HOST",
                format!("http://127.0.0.1:{p_good}/"),
            )
            .env("AZURE_TENANT_ID", "tenant-1")
            .env("AZURE_CLIENT_ID", "client-1")
            .env("AZURE_FEDERATED_TOKEN_FILE", &fed)
            .spawn()
            .expect("spawn gateway"),
    );
    for p in [p_bad, p_good, p_tool, p_gcp, p_az, p_gw] {
        wait_ready(&format!("http://127.0.0.1:{p}/healthz")).await;
    }
    Env {
        _procs: vec![bad, good, tool, gcp, az, gw],
        base: format!("http://127.0.0.1:{p_gw}"),
        _dir: dir,
    }
}

async fn post(env: &Env, key: Option<&str>, body: Value) -> reqwest::Response {
    let mut rb = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", env.base))
        .json(&body);
    if let Some(k) = key {
        rb = rb.bearer_auth(k);
    }
    rb.send().await.expect("send")
}

fn chat(content: &str) -> Value {
    json!({"model": "chat-default", "messages": [{"role": "user", "content": content}]})
}

#[tokio::test]
async fn gateway_end_to_end() {
    let env = start().await;

    // No key, wrong key.
    assert_eq!(post(&env, None, chat("hi")).await.status(), 401);
    assert_eq!(post(&env, Some("nope"), chat("hi")).await.status(), 401);

    // The first provider always fails; the request falls back to the second,
    // and the user's email is redacted before any model sees it.
    let r = post(&env, Some("key-a"), chat("mail me at jo@example.com")).await;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["x-gateway-provider"], "steady");
    let v: Value = r.json().await.expect("json");
    let text = v["choices"][0]["message"]["content"].as_str().unwrap_or("");
    assert!(
        text.contains("[EMAIL]") && !text.contains("jo@example.com"),
        "{text}"
    );

    // Declaring a tool the key may not use is refused before any model call.
    let mut b = chat("pay it");
    b["tools"] = json!([{"type": "function", "function": {"name": "wire_transfer"}}]);
    let r = post(&env, Some("key-a"), b).await;
    assert_eq!(r.status(), 403);
    assert_eq!(
        r.json::<Value>().await.expect("json")["error"]["type"],
        "tool_not_allowed"
    );

    // The model calls a tool the key may not use: the gateway blocks the call.
    let mut b = json!({"model": "agentic", "messages": [{"role": "user", "content": "find it"}]});
    b["tools"] = json!([{"type": "function", "function": {"name": "search_docs"}}]);
    let r = post(&env, Some("key-a"), b.clone()).await;
    assert_eq!(r.status(), 502);
    assert_eq!(
        r.json::<Value>().await.expect("json")["error"]["type"],
        "tool_call_blocked"
    );

    // Same in a stream: an error event replaces the forbidden call.
    b["stream"] = json!(true);
    let text = post(&env, Some("key-a"), b)
        .await
        .text()
        .await
        .expect("text");
    assert!(
        text.contains("tool_call_blocked") && !text.contains("\"name\":\"wire_transfer\""),
        "{text}"
    );

    // Streaming passes through, and the usage chunk is counted as cost.
    let mut b = chat("stream please");
    b["stream"] = json!(true);
    let r = post(&env, Some("key-a"), b).await;
    assert_eq!(r.status(), 200);
    let text = r.text().await.expect("text");
    assert!(text.contains("\" said:\"") && text.trim_end().ends_with("data: [DONE]"));

    let m = reqwest::get(format!("{}/metrics", env.base))
        .await
        .expect("m")
        .text()
        .await
        .expect("t");
    assert!(
        m.contains("gateway_fallback_total{from=\"flaky\",reason=\"503\"}"),
        "{m}"
    );
    assert!(
        m.contains("gateway_redactions_total{key=\"team-a\"} 1"),
        "{m}"
    );
    let spend: f64 = m
        .lines()
        .find(|l| l.starts_with("gateway_key_spend_usd{key=\"team-a\"}"))
        .and_then(|l| l.split_whitespace().last())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    assert!(spend > 0.0, "{m}");

    // Workload identity: tokens from the GKE metadata server and from Entra ID.
    for (model, provider) in [("on-gcp", "vertex"), ("on-azure", "aoai")] {
        let r = post(
            &env,
            Some("key-a"),
            json!({"model": model, "messages": [{"role": "user", "content": "hi"}]}),
        )
        .await;
        assert_eq!(r.status(), 200, "{model}");
        assert_eq!(r.headers()["x-gateway-provider"], provider);
    }

    // Two requests a minute for the tiny key; the third is refused.
    assert_eq!(post(&env, Some("key-b"), chat("1")).await.status(), 200);
    assert_eq!(post(&env, Some("key-b"), chat("2")).await.status(), 200);
    let r = post(&env, Some("key-b"), chat("3")).await;
    assert_eq!(r.status(), 429);
    assert_eq!(
        r.json::<Value>().await.expect("json")["error"]["type"],
        "rate_limit_requests"
    );
}
