//! agent-gateway: an OpenAI-compatible gateway for AI traffic, in Rust.
//!
//! One binary, one config file. It authenticates callers, enforces per-key
//! request, token and budget limits, redacts PII, blocks tool calls a key may
//! not make, routes to providers in order with fallback and a circuit breaker,
//! streams responses through, and counts tokens and cost.

pub mod auth;
pub mod config;
pub mod gateway;
pub mod limits;
pub mod metrics;
pub mod policy;
