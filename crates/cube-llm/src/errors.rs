//! A provider's rejection as one sentence for you to read. Only `refused.rs`
//! decides anything from a provider's words, and `status` from its codes. Ported from Orb's `inference/errors.py`.

use serde_json::Value;

/// Long enough for a provider's sentence, short enough that an HTML error
/// page can't become the headline.
const SENTENCE_LIMIT: usize = 300;

/// One clean sentence from an error body: OpenRouter's upstream `metadata.raw`
/// first, then `error.message`, then any short string in it.
pub fn sentence(text: &str) -> String {
    sentence_at(text, 0)
}

/// The error a reply holds in place of an answer, or in the middle of one.
/// Some gateways put it on the choice (opensky 0081803).
pub(crate) fn in_reply(v: &Value) -> Option<&Value> {
    [&v["error"], &v["choices"][0]["error"]].into_iter().find(|e| !e.is_null())
}

/// The HTTP status an error in a reply stands for. Its code can be the number,
/// also as text, or a word for a limit or used up credits, which are 429 at
/// OpenAI (opensky b41cae3). 502: it doesn't say.
pub(crate) fn status(e: &Value) -> u16 {
    const LIMITS: [&str; 7] = ["rate_limit", "quota", "credit", "billing", "spend_limit", "usage_limit", "slow_down"];
    let code = &e["code"];
    let number = code.as_u64().or_else(|| code.as_str()?.trim().parse().ok()).filter(|n| (400..600).contains(n));
    let limit = |v: &Value| v.as_str().is_some_and(|s| LIMITS.iter().any(|w| s.contains(w)));
    number.map_or(if limit(code) || limit(&e["type"]) { 429 } else { 502 }, |n| n as u16)
}

fn sentence_at(text: &str, depth: u8) -> String {
    let text = text.trim();
    let Ok(v) = serde_json::from_str::<Value>(text) else { return squash(text) };
    let error = &v["error"];
    let upstream = || first_string(&error["metadata"]["raw"]).filter(|_| depth < 3).map(|raw| sentence_at(&raw, depth + 1));
    let any = |v: &Value, keys: &[&str]| keys.iter().find_map(|k| first_string(&v[k]));
    let found = upstream()
        .filter(|s| !s.is_empty())
        .or_else(|| any(error, &["message", "detail", "code", "type"]))
        .or_else(|| error.as_str().filter(|s| !s.is_empty()).map(String::from))
        .or_else(|| any(&v, &["message", "detail"]))
        .unwrap_or_else(|| walk_strings(&v));
    squash(&found)
}

fn first_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Array(a) => a.iter().find_map(|x| x.as_str().map(String::from)),
        _ => None,
    }
}

/// Every short string in a body, outermost first.
fn walk_strings(v: &Value) -> String {
    let mut found: Vec<String> = vec![];
    let mut queue = std::collections::VecDeque::from([v]);
    let mut visited = 0;
    while let Some(node) = queue.pop_front() {
        visited += 1;
        if found.len() >= 6 || visited > 200 {
            break;
        }
        match node {
            Value::String(s) => {
                let t = s.trim();
                if !t.is_empty() && t.len() <= SENTENCE_LIMIT && !found.iter().any(|f| f == t) {
                    found.push(t.into());
                }
            }
            Value::Object(o) => queue.extend(o.values()),
            Value::Array(a) => queue.extend(a.iter()),
            _ => {}
        }
    }
    found.join("; ")
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(SENTENCE_LIMIT).collect()
}

/// `text` with the key blanked, so it can go in a log.
pub fn redact(text: &str, key: &str) -> String {
    if key.len() < 4 { text.to_string() } else { text.replace(key, "[redacted]") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_prefers_the_upstream_words() {
        let or = r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"error\":{\"message\":\"temperature is not supported\"}}"}}}"#;
        assert_eq!(sentence(or), "temperature is not supported");
        assert_eq!(sentence(r#"{"type":"error","error":{"type":"invalid_request_error","message":"bad  thing"}}"#), "bad thing");
        assert_eq!(sentence(r#"{"detail":["first","second"]}"#), "first");
        assert_eq!(sentence("plain\ntext"), "plain text");
        assert_eq!(redact("key sk-123456 here", "sk-123456"), "key [redacted] here");
    }
}
