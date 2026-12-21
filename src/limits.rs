//! Per-key limits: requests per minute, tokens per minute, monthly budget.
//!
//! Counters live in memory, per gateway replica. With N replicas, each one
//! enforces its own share; set limits to (total / N), or put the counters in
//! Redis when exact global limits matter. Cloud gateways behave the same way:
//! Azure API Management, for one, counts tokens independently per gateway.

use crate::config::Key;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Default)]
struct Window {
    minute: u64,
    requests: u32,
    tokens: u64,
    month: u64,
    spend_micros: u64,
}

#[derive(Debug)]
pub struct KeyState {
    pub key: Key,
    window: Mutex<Window>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Denied {
    Requests,
    Tokens,
    Budget,
}

impl KeyState {
    pub fn new(key: Key) -> Self {
        Self {
            key,
            window: Mutex::new(Window::default()),
        }
    }

    /// Admit a request that is expected to use about `est_tokens` tokens.
    pub fn admit(&self, est_tokens: u64) -> Result<(), Denied> {
        self.admit_at(est_tokens, now_secs())
    }

    fn admit_at(&self, est_tokens: u64, now: u64) -> Result<(), Denied> {
        let mut w = self.window.lock().unwrap_or_else(|e| e.into_inner());
        let minute = now / 60;
        if w.minute != minute {
            w.minute = minute;
            w.requests = 0;
            w.tokens = 0;
        }
        let month = now / (30 * 24 * 3600);
        if w.month != month {
            w.month = month;
            w.spend_micros = 0;
        }
        if w.spend_micros as f64 / 1e6 >= self.key.monthly_budget_usd {
            return Err(Denied::Budget);
        }
        if w.requests >= self.key.rpm {
            return Err(Denied::Requests);
        }
        if w.tokens + est_tokens > self.key.tpm {
            return Err(Denied::Tokens);
        }
        w.requests += 1;
        w.tokens += est_tokens;
        Ok(())
    }

    /// Correct the estimate with what the provider reported, and add the cost.
    pub fn settle(&self, est_tokens: u64, actual_tokens: u64, cost_usd: f64) {
        let mut w = self.window.lock().unwrap_or_else(|e| e.into_inner());
        w.tokens = w.tokens.saturating_sub(est_tokens) + actual_tokens;
        w.spend_micros += (cost_usd * 1e6).round() as u64;
    }

    pub fn spend_usd(&self) -> f64 {
        let w = self.window.lock().unwrap_or_else(|e| e.into_inner());
        w.spend_micros as f64 / 1e6
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(rpm: u32, tpm: u64, budget: f64) -> Key {
        Key {
            id: "t".into(),
            key_sha256: "0".repeat(64),
            rpm,
            tpm,
            monthly_budget_usd: budget,
            allowed_models: vec![],
            allowed_tools: vec![],
            redact_pii: false,
        }
    }

    #[test]
    fn requests_per_minute_reset_each_minute() {
        let s = KeyState::new(key(2, 1_000_000, 100.0));
        assert!(s.admit_at(1, 60).is_ok());
        assert!(s.admit_at(1, 61).is_ok());
        assert_eq!(s.admit_at(1, 62), Err(Denied::Requests));
        assert!(s.admit_at(1, 120).is_ok());
    }

    #[test]
    fn tokens_are_settled_against_the_estimate() {
        let s = KeyState::new(key(100, 1_000, 100.0));
        assert!(s.admit_at(800, 60).is_ok());
        assert_eq!(s.admit_at(300, 60), Err(Denied::Tokens));
        s.settle(800, 200, 0.0);
        assert!(s.admit_at(300, 60).is_ok());
    }

    #[test]
    fn budget_stops_spend() {
        let s = KeyState::new(key(100, 1_000_000, 1.0));
        assert!(s.admit_at(1, 60).is_ok());
        s.settle(1, 1, 1.5);
        assert_eq!(s.admit_at(1, 61), Err(Denied::Budget));
    }
}
