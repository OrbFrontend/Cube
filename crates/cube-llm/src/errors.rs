//! A provider's rejection as one sentence for you to read. Nothing decides
//! anything from these words. Ported from Orb's `inference/errors.py`.

use serde_json::Value;

/// Long enough for a provider's sentence, short enough that an HTML error
/// page can't become the headline.
const SENTENCE_LIMIT: usize = 300;

/// One clean sentence from an error body: OpenRouter's upstream `metadata.raw`
/// first, then `error.message`, then any short string in it.
pub fn sentence(text: &str) -> String {
    sentence_at(text, 0)
}

fn sentence_at(text: &str, depth: u8) -> String {
    let text = text.trim();
    let Ok(v) = serde_json::from_str::<Value>(text) else { return squash(text) };
    let mut found = String::new();
    let error = &v["error"];
    if error.is_object() {
        if depth < 3
            && let Some(raw) = first_string(&error["metadata"]["raw"])
        {
            found = sentence_at(&raw, depth + 1);
        }
        for key in ["message", "detail", "code", "type"] {
            if found.is_empty() {
                found = first_string(&error[key]).unwrap_or_default();
            }
        }
    } else if let Some(s) = error.as_str() {
        found = s.into();
    }
    for key in ["message", "detail"] {
        if found.is_empty() {
            found = first_string(&v[key]).unwrap_or_default();
        }
    }
    if found.is_empty() {
        found = walk_strings(&v);
    }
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
