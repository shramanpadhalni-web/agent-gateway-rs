//! The request path: authenticate, check, route with fallback, account, return.

use crate::auth::TokenSource;
use crate::config::{Config, Model, Provider};
use crate::limits::{Denied, KeyState};
use crate::metrics::Metrics;
use crate::policy;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Upstream {
    pub cfg: Provider,
    tokens: TokenSource,
    failures: AtomicU32,
    open_until_ms: AtomicU64,
}

pub struct AppState {
    pub cfg: Config,
    client: reqwest::Client,
    keys: HashMap<String, Arc<KeyState>>,
    models: HashMap<String, Model>,
    upstreams: HashMap<String, Upstream>,
    pub metrics: Metrics,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl AppState {
    pub fn new(cfg: Config) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(256)
            .tcp_nodelay(true)
            .build()?;
        let keys = cfg
            .keys
            .iter()
            .map(|k| {
                (
                    k.key_sha256.to_lowercase(),
                    Arc::new(KeyState::new(k.clone())),
                )
            })
            .collect();
        let models = cfg
            .models
            .iter()
            .map(|m| (m.name.clone(), m.clone()))
            .collect();
        let upstreams = cfg
            .providers
            .iter()
            .map(|p| {
                let u = Upstream {
                    cfg: p.clone(),
                    tokens: TokenSource::new(p.effective_auth()),
                    failures: AtomicU32::new(0),
                    open_until_ms: AtomicU64::new(0),
                };
                (p.name.clone(), u)
            })
            .collect();
        Ok(Self {
            cfg,
            client,
            keys,
            models,
            upstreams,
            metrics: Metrics::default(),
        })
    }

    fn breaker_open(&self, u: &Upstream) -> bool {
        u.open_until_ms.load(Ordering::Relaxed) > now_ms()
    }

    fn record(&self, u: &Upstream, ok: bool) {
        if ok {
            u.failures.store(0, Ordering::Relaxed);
            return;
        }
        let n = u.failures.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= self.cfg.breaker.failures {
            u.open_until_ms
                .store(now_ms() + self.cfg.breaker.cooldown_ms, Ordering::Relaxed);
            u.failures.store(0, Ordering::Relaxed);
            tracing::warn!(provider = %u.cfg.name, "circuit opened");
        }
    }
}

pub fn router(state: Arc<AppState>) -> axum::Router {
    axum::Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/models", get(models))
        .route("/healthz", get(|| async { "ok" }))
        .route("/metrics", get(metrics))
        .with_state(state)
}

fn err(status: StatusCode, kind: &str, msg: impl Into<String>) -> Response {
    let body = json!({"error": {"message": msg.into(), "type": kind, "code": status.as_u16()}});
    (status, Json(body)).into_response()
}

async fn models(State(s): State<Arc<AppState>>) -> Json<Value> {
    let data: Vec<Value> = s
        .cfg
        .models
        .iter()
        .map(|m| json!({"id": m.name, "object": "model", "owned_by": "gateway"}))
        .collect();
    Json(json!({"object": "list", "data": data}))
}

async fn metrics(State(s): State<Arc<AppState>>) -> Response {
    let mut body = s.metrics.render();
    for k in s.keys.values() {
        body.push_str(&format!(
            "gateway_key_spend_usd{{key=\"{}\"}} {}\n",
            k.key.id,
            k.spend_usd()
        ));
    }
    ([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

fn authenticate<'a>(s: &'a AppState, headers: &HeaderMap) -> Option<&'a Arc<KeyState>> {
    let token = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let hash = hex::encode(Sha256::digest(token.as_bytes()));
    s.keys.get(&hash)
}

fn cost(m: &Model, usage: &Value) -> (u64, u64, f64) {
    let input = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let usd = input as f64 * m.input_per_mtok / 1e6 + output as f64 * m.output_per_mtok / 1e6;
    (input, output, usd)
}

async fn chat(State(s): State<Arc<AppState>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(key) = authenticate(&s, &headers).cloned() else {
        return err(
            StatusCode::UNAUTHORIZED,
            "invalid_api_key",
            "missing or unknown API key",
        );
    };
    let mut req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, "invalid_request", e.to_string()),
    };
    let model_name = req
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(model) = s.models.get(&model_name).cloned() else {
        return err(
            StatusCode::NOT_FOUND,
            "model_not_found",
            format!("unknown model {model_name:?}"),
        );
    };
    if !key.key.allowed_models.is_empty() && !key.key.allowed_models.contains(&model_name) {
        return err(
            StatusCode::FORBIDDEN,
            "model_not_allowed",
            "this key may not use that model",
        );
    }
    let declared = policy::declared_tools(&req);
    if let Some(t) = policy::first_blocked(&declared, &key.key.allowed_tools) {
        s.metrics.add(
            "gateway_tool_blocked_total",
            &[("key", &key.key.id), ("where", "request")],
            1.0,
        );
        return err(
            StatusCode::FORBIDDEN,
            "tool_not_allowed",
            format!("tool {t:?} is not allowed for this key"),
        );
    }
    if key.key.redact_pii {
        let n = policy::redact_messages(&mut req);
        if n > 0 {
            s.metrics.add(
                "gateway_redactions_total",
                &[("key", &key.key.id)],
                f64::from(n),
            );
        }
    }
    let est = policy::estimate_tokens(&req);
    if let Err(d) = key.admit(est) {
        let (kind, msg) = match d {
            Denied::Requests => ("rate_limit_requests", "requests per minute exceeded"),
            Denied::Tokens => ("rate_limit_tokens", "tokens per minute exceeded"),
            Denied::Budget => ("budget_exceeded", "monthly budget exhausted"),
        };
        s.metrics.add(
            "gateway_denied_total",
            &[("key", &key.key.id), ("reason", kind)],
            1.0,
        );
        return err(StatusCode::TOO_MANY_REQUESTS, kind, msg);
    }
    let stream = req.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if stream {
        req["stream_options"] = json!({"include_usage": true});
    }

    let span = tracing::info_span!(
        "chat",
        gen_ai.operation.name = "chat",
        gen_ai.request.model = %model_name,
        gateway.key = %key.key.id,
        gen_ai.provider.name = tracing::field::Empty,
        gen_ai.usage.input_tokens = tracing::field::Empty,
        gen_ai.usage.output_tokens = tracing::field::Empty,
    );

    for route in &model.routes {
        let Some(up) = s.upstreams.get(&route.provider) else {
            continue;
        };
        if s.breaker_open(up) {
            continue;
        }
        req["model"] = Value::String(route.model.clone());
        let mut rb = s
            .client
            .post(format!(
                "{}/chat/completions",
                up.cfg.base_url.trim_end_matches('/')
            ))
            .timeout(Duration::from_millis(up.cfg.timeout_ms))
            .json(&req);
        match up.tokens.token(&s.client).await {
            Ok(Some(t)) => rb = rb.bearer_auth(t),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(provider = %up.cfg.name, error = %e, "could not get a provider token, trying next");
                s.record(up, false);
                s.metrics.add(
                    "gateway_fallback_total",
                    &[("from", &up.cfg.name), ("reason", "auth")],
                    1.0,
                );
                continue;
            }
        }
        let t0 = Instant::now();
        let resp = match rb.send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(provider = %up.cfg.name, error = %e, "upstream unreachable, trying next");
                s.record(up, false);
                s.metrics.add(
                    "gateway_fallback_total",
                    &[("from", &up.cfg.name), ("reason", "connect")],
                    1.0,
                );
                continue;
            }
        };
        let status = resp.status();
        if status.as_u16() == 429 || status.is_server_error() {
            s.record(up, false);
            s.metrics.add(
                "gateway_fallback_total",
                &[("from", &up.cfg.name), ("reason", status.as_str())],
                1.0,
            );
            continue;
        }
        s.record(up, true);
        span.record("gen_ai.provider.name", up.cfg.name.as_str());
        let labels_status = status.as_str().to_string();
        s.metrics.add(
            "gateway_requests_total",
            &[
                ("key", &key.key.id),
                ("model", &model_name),
                ("provider", &up.cfg.name),
                ("status", &labels_status),
            ],
            1.0,
        );
        let provider_hdr =
            HeaderValue::from_str(&up.cfg.name).unwrap_or(HeaderValue::from_static("unknown"));

        if !status.is_success() {
            // A client error from the provider is the caller's to fix: pass it through.
            key.settle(est, 0, 0.0);
            let bytes = resp.bytes().await.unwrap_or_default();
            return Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| {
                    err(
                        StatusCode::BAD_GATEWAY,
                        "upstream_error",
                        "bad upstream response",
                    )
                });
        }

        if !stream {
            let v: Value = match resp.json().await {
                Ok(v) => v,
                Err(e) => return err(StatusCode::BAD_GATEWAY, "upstream_error", e.to_string()),
            };
            s.metrics.add(
                "gateway_upstream_seconds_sum",
                &[("provider", &up.cfg.name)],
                t0.elapsed().as_secs_f64(),
            );
            let called = policy::called_tools(&v);
            if let Some(t) = policy::first_blocked(&called, &key.key.allowed_tools) {
                key.settle(est, est, 0.0);
                s.metrics.add(
                    "gateway_tool_blocked_total",
                    &[("key", &key.key.id), ("where", "response")],
                    1.0,
                );
                return err(
                    StatusCode::BAD_GATEWAY,
                    "tool_call_blocked",
                    format!("model called tool {t:?}, which this key may not use"),
                );
            }
            let (i, o, usd) = v
                .get("usage")
                .map(|u| cost(&model, u))
                .unwrap_or((0, 0, 0.0));
            span.record("gen_ai.usage.input_tokens", i);
            span.record("gen_ai.usage.output_tokens", o);
            account(&s, &key, &model_name, est, i, o, usd);
            tracing::info!(parent: &span, "served");
            let mut r = Json(v).into_response();
            r.headers_mut().insert("x-gateway-provider", provider_hdr);
            return r;
        }

        // Streaming: pass bytes through as they arrive, watching for tool calls
        // and the final usage chunk.
        let mut tap = StreamTap {
            s: s.clone(),
            key: key.clone(),
            model: model.clone(),
            model_name: model_name.clone(),
            est,
            buf: String::new(),
            settled: false,
            blocked: false,
        };
        let body_stream = resp.bytes_stream().map(move |chunk| match chunk {
            Ok(b) => Ok::<Bytes, std::io::Error>(tap.feed(b)),
            Err(e) => Err(std::io::Error::other(e)),
        });
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache")
            .header("x-gateway-provider", provider_hdr)
            .body(Body::from_stream(body_stream))
            .unwrap_or_else(|_| {
                err(
                    StatusCode::BAD_GATEWAY,
                    "upstream_error",
                    "stream setup failed",
                )
            });
    }

    key.settle(est, 0, 0.0);
    s.metrics
        .add("gateway_exhausted_total", &[("model", &model_name)], 1.0);
    err(
        StatusCode::BAD_GATEWAY,
        "all_providers_failed",
        "no provider could serve this request",
    )
}

fn account(s: &AppState, key: &KeyState, model: &str, est: u64, i: u64, o: u64, usd: f64) {
    key.settle(est, i + o, usd);
    s.metrics.add(
        "gateway_tokens_total",
        &[
            ("key", &key.key.id),
            ("model", model),
            ("direction", "input"),
        ],
        i as f64,
    );
    s.metrics.add(
        "gateway_tokens_total",
        &[
            ("key", &key.key.id),
            ("model", model),
            ("direction", "output"),
        ],
        o as f64,
    );
    s.metrics.add(
        "gateway_cost_usd_total",
        &[("key", &key.key.id), ("model", model)],
        usd,
    );
}

struct StreamTap {
    s: Arc<AppState>,
    key: Arc<KeyState>,
    model: Model,
    model_name: String,
    est: u64,
    buf: String,
    settled: bool,
    blocked: bool,
}

impl StreamTap {
    /// Inspect a chunk of SSE bytes and return what the client should get.
    fn feed(&mut self, b: Bytes) -> Bytes {
        if self.blocked {
            return Bytes::new();
        }
        self.buf.push_str(&String::from_utf8_lossy(&b));
        while let Some(pos) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=pos).collect();
            let Some(data) = line.trim_end().strip_prefix("data: ") else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let called = policy::called_tools(&v);
            if let Some(t) = policy::first_blocked(&called, &self.key.key.allowed_tools) {
                self.blocked = true;
                self.s.metrics.add(
                    "gateway_tool_blocked_total",
                    &[("key", &self.key.key.id), ("where", "stream")],
                    1.0,
                );
                let e = json!({"error": {"type": "tool_call_blocked", "message": format!("model called tool {t:?}, which this key may not use")}});
                self.finish(0, 0, 0.0);
                return Bytes::from(format!("data: {e}\n\ndata: [DONE]\n\n"));
            }
            if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                let (i, o, usd) = cost(&self.model, u);
                self.finish(i, o, usd);
            }
        }
        b
    }

    fn finish(&mut self, i: u64, o: u64, usd: f64) {
        if !self.settled {
            self.settled = true;
            account(&self.s, &self.key, &self.model_name, self.est, i, o, usd);
        }
    }
}

impl Drop for StreamTap {
    fn drop(&mut self) {
        // Stream ended without a usage chunk: keep the estimate on the books.
        if !self.settled {
            self.key.settle(self.est, self.est, 0.0);
        }
    }
}
