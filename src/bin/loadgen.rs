//! Closed-loop load generator: C concurrent clients, each sending requests back
//! to back for D seconds. Reports throughput and latency percentiles.
//!
//!   loadgen <url> <concurrency> <seconds> [bearer-token]

use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() >= 4,
        "usage: loadgen <url> <concurrency> <seconds> [token]"
    );
    let url = args[1].clone();
    let conc: usize = args[2].parse()?;
    let secs: u64 = args[3].parse()?;
    let token = args.get(4).cloned();
    let body = serde_json::json!({
        "model": "chat-default",
        "messages": [{"role": "user", "content": "Summarise the refund policy for order 1234 in two lines."}],
        "max_tokens": 64
    });
    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(conc)
        .build()?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    let body = Arc::new(body);

    let mut tasks = Vec::new();
    for _ in 0..conc {
        let (client, url, token, body) = (client.clone(), url.clone(), token.clone(), body.clone());
        tasks.push(tokio::spawn(async move {
            let mut lat = Vec::new();
            let mut errors = 0u64;
            while Instant::now() < deadline {
                let t0 = Instant::now();
                let mut rb = client.post(&url).json(&*body);
                if let Some(t) = &token {
                    rb = rb.bearer_auth(t);
                }
                match rb.send().await {
                    Ok(r) if r.status().is_success() => {
                        let _ = r.bytes().await;
                        lat.push(t0.elapsed().as_micros() as u64);
                    }
                    _ => errors += 1,
                }
            }
            (lat, errors)
        }));
    }
    let mut all = Vec::new();
    let mut errors = 0;
    for t in tasks {
        let (l, e) = t.await?;
        all.extend(l);
        errors += e;
    }
    all.sort_unstable();
    let pct = |p: f64| {
        all.get(((all.len() as f64 * p) as usize).min(all.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    };
    let mean = if all.is_empty() {
        0
    } else {
        all.iter().sum::<u64>() / all.len() as u64
    };
    println!(
        "{{\"requests\":{},\"errors\":{},\"rps\":{:.0},\"mean_us\":{},\"p50_us\":{},\"p99_us\":{}}}",
        all.len(),
        errors,
        all.len() as f64 / secs as f64,
        mean,
        pct(0.50),
        pct(0.99)
    );
    Ok(())
}
