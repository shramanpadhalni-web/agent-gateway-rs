//! What the gateway changes or checks in a request before a model sees it,
//! and in a response before the caller sees it.
//!
//! - PII redaction reuses ctxpack-core from part 1, so the rules are the same
//!   ones the parity tests there already pin down.
//! - The tool firewall: a key that lists `allowed_tools` may only declare those
//!   tools, and the model may only call those tools. The model proposes; the
//!   gateway decides.

use serde_json::Value;

/// Redact PII in the text of user and tool messages. Returns items redacted.
pub fn redact_messages(body: &mut Value) -> u32 {
    let mut n = 0;
    let Some(msgs) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return 0;
    };
    for m in msgs {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        if role != "user" && role != "tool" {
            continue;
        }
        match m.get_mut("content") {
            Some(Value::String(s)) => n += redact_str(s),
            Some(Value::Array(parts)) => {
                for p in parts {
                    if p.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(Value::String(s)) = p.get_mut("text")
                    {
                        n += redact_str(s);
                    }
                }
            }
            _ => {}
        }
    }
    n
}

fn redact_str(s: &mut String) -> u32 {
    let (out, r) = ctxpack_core::redact(s);
    *s = out;
    r.email + r.card + r.phone
}

/// Tool names the request declares.
pub fn declared_tools(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .map(|ts| {
            ts.iter()
                .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Tool names called in a non-streaming response, or in one streaming chunk.
pub fn called_tools(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(choices) = body.get("choices").and_then(Value::as_array) {
        for c in choices {
            for path in ["/message/tool_calls", "/delta/tool_calls"] {
                if let Some(calls) = c.pointer(path).and_then(Value::as_array) {
                    for call in calls {
                        if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                            out.push(name.to_string());
                        }
                    }
                }
            }
        }
    }
    out
}

/// The first name not on the allow-list, if the list is in force.
pub fn first_blocked<'a>(names: &'a [String], allowed: &[String]) -> Option<&'a str> {
    if allowed.is_empty() {
        return None;
    }
    names
        .iter()
        .find(|n| !allowed.contains(n))
        .map(String::as_str)
}

/// Rough token estimate before the call: 4 characters per token.
pub fn estimate_tokens(body: &Value) -> u64 {
    let chars = body
        .get("messages")
        .map(|m| m.to_string().len())
        .unwrap_or(0) as u64;
    let max_out = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(256);
    chars / 4 + max_out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn redacts_user_and_tool_text_only() {
        let mut b = json!({"messages": [
            {"role": "system", "content": "admin is ops@corp.example"},
            {"role": "user", "content": "I am jo@x.io"},
            {"role": "tool", "content": [{"type": "text", "text": "card 4111 1111 1111 1111"}]}
        ]});
        assert_eq!(redact_messages(&mut b), 2);
        assert_eq!(b["messages"][0]["content"], "admin is ops@corp.example");
        assert_eq!(b["messages"][1]["content"], "I am [EMAIL]");
        assert_eq!(b["messages"][2]["content"][0]["text"], "card [CARD]");
    }

    #[test]
    fn firewall_blocks_unlisted_tools() {
        let req = json!({"tools": [
            {"type": "function", "function": {"name": "search_docs"}},
            {"type": "function", "function": {"name": "wire_transfer"}}
        ]});
        let names = declared_tools(&req);
        let allowed = vec!["search_docs".to_string()];
        assert_eq!(first_blocked(&names, &allowed), Some("wire_transfer"));
        assert_eq!(first_blocked(&names, &[]), None);
    }

    #[test]
    fn finds_tool_calls_in_responses_and_deltas() {
        let full = json!({"choices": [{"message": {"tool_calls": [{"function": {"name": "a"}}]}}]});
        let delta = json!({"choices": [{"delta": {"tool_calls": [{"function": {"name": "b"}}]}}]});
        assert_eq!(called_tools(&full), ["a"]);
        assert_eq!(called_tools(&delta), ["b"]);
    }
}
