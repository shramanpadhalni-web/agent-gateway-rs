//! A deterministic stand-in for a model provider, for tests, benchmarks and demos.
//!
//! Speaks enough of the OpenAI chat-completions API: JSON and streamed (SSE)
//! responses, usage counts, and tool calls. No model, no network, no key.
//!
//! Environment:
//!   MOCK_LISTEN      address to bind (default 127.0.0.1:9001)
//!   MOCK_LATENCY_MS  delay before answering (default 0)
//!   MOCK_FAIL_EVERY  return 503 on every Nth request (default 0 = never)
//!   MOCK_TOOL        if set and the request declares tools, call this tool
//!   MOCK_REQUIRE_BEARER  if set, answer 401 unless this bearer token is sent
//!
//! It also serves stand-in token endpoints for the GKE metadata server and
//! Entra ID, so workload-identity auth can be tested without a cloud.

use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

struct Mock {
    latency: Duration,
    fail_every: u64,
    tool: Option<String>,
    require: Option<String>,
    n: AtomicU64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let env = |k: &str| std::env::var(k).ok();
    let mock = Arc::new(Mock {
        latency: Duration::from_millis(
            env("MOCK_LATENCY_MS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
        ),
        fail_every: env("MOCK_FAIL_EVERY")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        tool: env("MOCK_TOOL"),
        require: env("MOCK_REQUIRE_BEARER"),
        n: AtomicU64::new(0),
    });
    let listen = env("MOCK_LISTEN").unwrap_or_else(|| "127.0.0.1:9001".into());
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(move |headers: axum::http::HeaderMap, body: Bytes| handle(mock.clone(), headers, body)),
        )
        .route(
            "/computeMetadata/v1/instance/service-accounts/default/token",
            axum::routing::get(|| async {
                Json(json!({"access_token": "mock-gcp-token", "expires_in": 3599, "token_type": "Bearer"}))
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|body: String| async move {
                if body.contains("client_assertion=federated-jwt") && body.contains("grant_type=client_credentials") {
                    Json(json!({"access_token": "mock-entra-token", "expires_in": 3599, "token_type": "Bearer"}))
                        .into_response()
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                }
            }),
        )
        .route("/healthz", axum::routing::get(|| async { "ok" }));
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    eprintln!("mock-llm listening on {listen}");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn handle(m: Arc<Mock>, headers: axum::http::HeaderMap, body: Bytes) -> Response {
    if let Some(want) = &m.require {
        let got = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if got != format!("Bearer {want}") {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error": {"message": "bad token"}})),
            )
                .into_response();
        }
    }
    let n = m.n.fetch_add(1, Ordering::Relaxed) + 1;
    if !m.latency.is_zero() {
        tokio::time::sleep(m.latency).await;
    }
    if m.fail_every > 0 && n.is_multiple_of(m.fail_every) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"message": "mock overload"}})),
        )
            .into_response();
    }
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = req
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("mock")
        .to_string();
    let prompt_tokens = req
        .get("messages")
        .map(|v| v.to_string().len() / 4)
        .unwrap_or(0) as u64;
    let echo = req
        .pointer("/messages")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(80)
        .collect::<String>();
    let tool = m.tool.clone().filter(|_| req.get("tools").is_some());
    let completion_tokens = 16u64;
    let usage = json!({"prompt_tokens": prompt_tokens, "completion_tokens": completion_tokens,
                       "total_tokens": prompt_tokens + completion_tokens});

    if req.get("stream").and_then(Value::as_bool).unwrap_or(false) {
        let mut out = String::new();
        let mut push = |v: Value| out.push_str(&format!("data: {v}\n\n"));
        match &tool {
            Some(t) => push(
                json!({"id": "mock", "object": "chat.completion.chunk", "model": model,
                "choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "call_1", "type": "function",
                "function": {"name": t, "arguments": "{}"}}]}}]}),
            ),
            None => {
                for word in ["You", " said:", " ", &echo] {
                    push(
                        json!({"id": "mock", "object": "chat.completion.chunk", "model": model,
                        "choices": [{"index": 0, "delta": {"content": word}}]}),
                    );
                }
            }
        }
        push(
            json!({"id": "mock", "object": "chat.completion.chunk", "model": model, "choices": [], "usage": usage}),
        );
        out.push_str("data: [DONE]\n\n");
        return Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(out))
            .unwrap_or_default();
    }

    let message = match &tool {
        Some(t) => {
            json!({"role": "assistant", "content": null, "tool_calls": [{"id": "call_1", "type": "function",
                     "function": {"name": t, "arguments": "{}"}}]})
        }
        None => json!({"role": "assistant", "content": format!("You said: {echo}")}),
    };
    Json(
        json!({"id": "mock", "object": "chat.completion", "model": model,
        "choices": [{"index": 0, "message": message, "finish_reason": "stop"}], "usage": usage}),
    )
    .into_response()
}
