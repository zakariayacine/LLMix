//! Safety net for requests larger than the model's context (off by default).
//!
//! Only used after llama-server has refused a request: its error gives the exact prompt
//! size, so normal requests cost nothing. Old tool results are shortened, oldest first;
//! instructions, user and assistant messages, and the latest messages are never touched.

use serde_json::Value;

/// The latest messages are what the model is working on: always sent whole.
const KEEP_LAST: usize = 6;
/// Characters kept from a shortened tool result.
const HEAD_CHARS: usize = 300;
/// Results below this size are not worth shortening.
const MIN_CHARS: usize = 800;
const NOTE: &str = "\n[… résultat raccourci par LLMix : contexte plein …]";
/// Prompt size aimed at, as a share of the context: leaves room for the answer.
const TARGET: f64 = 0.85;

/// `(prompt tokens, context size)` from llama-server's "exceeds the available context
/// size" error.
pub fn overflow(error: &Value) -> Option<(u64, u64)> {
    let e = error.get("error")?;
    let msg = e["message"].as_str().unwrap_or("");
    if e["type"] != "exceed_context_size_error" && !msg.contains("exceeds the available context size") {
        return None;
    }
    if let (Some(p), Some(c)) = (e["n_prompt_tokens"].as_u64(), e["n_ctx"].as_u64()) {
        return Some((p, c));
    }
    // "request (80120 tokens) exceeds the available context size (16384 tokens), ..."
    let mut n = msg.split('(').skip(1).filter_map(|s| s.split_whitespace().next()?.parse().ok());
    Some((n.next()?, n.next()?))
}

fn text_len(content: &Value) -> usize {
    match content {
        Value::String(s) => s.chars().count(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).map(|t| t.chars().count()).sum(),
        _ => 0,
    }
}

/// Characters sent to the model, roughly: every message and the tool definitions.
fn total_chars(req: &Value) -> usize {
    ["messages", "tools"].iter().filter_map(|k| req.get(*k)).map(|v| v.to_string().chars().count()).sum()
}

fn shorten(s: &mut String) {
    if s.chars().count() >= MIN_CHARS {
        *s = s.chars().take(HEAD_CHARS).chain(NOTE.chars()).collect();
    }
}

/// Shorten the oldest tool results until about `prompt` tokens become 85 % of `ctx`.
/// Returns how many were shortened (0 = nothing left to cut).
pub fn trim(req: &mut Value, prompt: u64, ctx: u64) -> u64 {
    let chars = total_chars(req) as f64;
    let target = ctx as f64 * TARGET;
    // Characters to remove, from this request's own characters-per-token ratio.
    let mut excess = chars * (1.0 - target / prompt.max(1) as f64);
    let Some(messages) = req.get_mut("messages").and_then(Value::as_array_mut) else { return 0 };
    let end = messages.len().saturating_sub(KEEP_LAST);
    let mut count = 0;
    for m in messages[..end].iter_mut().filter(|m| m["role"] == "tool") {
        if excess <= 0.0 {
            break;
        }
        let before = text_len(&m["content"]);
        match &mut m["content"] {
            Value::String(s) => shorten(s),
            Value::Array(parts) => {
                for p in parts {
                    if let Some(Value::String(s)) = p.get_mut("text") {
                        shorten(s);
                    }
                }
            }
            _ => {}
        }
        let saved = before - text_len(&m["content"]).min(before);
        if saved > 0 {
            count += 1;
            excess -= saved as f64;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_overflow_error() {
        let full = json!({"error": {"code": 400, "type": "exceed_context_size_error", "message": "x",
            "n_prompt_tokens": 80120, "n_ctx": 16384}});
        assert_eq!(overflow(&full), Some((80120, 16384)));
        let text = json!({"error": {"message":
            "request (97288 tokens) exceeds the available context size (4096 tokens), try increasing it"}});
        assert_eq!(overflow(&text), Some((97288, 4096)));
        assert_eq!(overflow(&json!({"error": {"message": "bad (1 tokens) (2 tokens)"}})), None);
        assert_eq!(overflow(&json!({"choices": []})), None);
    }

    fn conversation() -> Value {
        let mut m = vec![json!({"role": "system", "content": "s".repeat(5000)})];
        for i in 0..10 {
            m.push(json!({"role": "assistant", "content": "a".repeat(1000), "tool_calls": [{"id": i}]}));
            m.push(json!({"role": "tool", "tool_call_id": i, "content": "é".repeat(4000)}));
        }
        json!({ "messages": m })
    }

    #[test]
    fn shortens_the_oldest_tool_results_only_as_needed() {
        let mut r = conversation();
        let before = r.clone();
        // slightly too long: a few old results are enough
        let n = trim(&mut r, 11_000, 10_000);
        assert!((1..7).contains(&n), "{n}");
        let (a, b) = (r["messages"].as_array().unwrap(), before["messages"].as_array().unwrap());
        assert_eq!(a.len(), b.len(), "no message removed: tool calls keep their answers");
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            let cut = x["role"] == "tool" && i <= 2 * n as usize;
            assert_eq!(x != y, cut, "message {i}");
            assert_eq!(x["tool_call_id"], y["tool_call_id"]);
        }
        assert!(a[2]["content"].as_str().unwrap().ends_with(NOTE));
    }

    #[test]
    fn latest_messages_are_kept_and_nothing_left_returns_zero() {
        let mut r = conversation();
        let last: Vec<Value> = r["messages"].as_array().unwrap()[15..].to_vec();
        assert_eq!(trim(&mut r, 1_000_000, 1000), 7);
        assert_eq!(r["messages"].as_array().unwrap()[15..], last[..]);
        assert_eq!(trim(&mut r, 1_000_000, 1000), 0, "already shortened");
        assert_eq!(trim(&mut json!({"prompt": "x"}), 10, 5), 0);
    }

    #[test]
    fn content_parts_are_supported() {
        let mut m = vec![json!({"role": "tool", "content": [{"type": "text", "text": "x".repeat(9000)}]})];
        m.extend((0..KEEP_LAST).map(|_| json!({"role": "user", "content": "q"})));
        let mut r = json!({ "messages": m });
        assert_eq!(trim(&mut r, 4000, 1000), 1);
        assert!(r["messages"][0]["content"][0]["text"].as_str().unwrap().ends_with(NOTE));
    }
}
