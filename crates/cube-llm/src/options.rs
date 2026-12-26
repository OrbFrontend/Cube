//! What a request asks of the model besides the conversation: sampling,
//! output length, reasoning effort, tool choice and any extra fields. Set for
//! each endpoint and model in Settings › Request options. What you didn't set
//! isn't sent, so the provider's own default holds. Nothing here is guessed
//! from a provider's error text: a refusal shows the provider's words, and you
//! change the field here.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::route::{Dialect, Protocol};

/// How the request asks for a tool call. If the model answers in prose, Cube
/// asks once more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoice {
    /// The model may call a tool or not: what providers do by themselves.
    Auto,
    /// Require a tool call (`required` on chat, `any` on Messages).
    Forced,
    /// No `tool_choice` field at all.
    #[default]
    Off,
}

impl ToolChoice {
    pub fn is_off(&self) -> bool {
        *self == ToolChoice::Off
    }
}

/// Messages requires `max_tokens`. Where you set none, that is the most the
/// model writes, as the endpoint lists it (`Client::max_tokens`), and this only
/// where it doesn't say.
pub const MAX_TOKENS: u64 = 128_000;
/// Fields that carry the conversation: extra fields never replace them.
pub const RESERVED: [&str; 5] = ["model", "messages", "tools", "system", "stream"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// None: not sent, but on Messages, where it's required, the model's maximum.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Effort, sent as each provider spells it (`low`, `medium`, `high`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "ToolChoice::is_off")]
    pub tool_choice: ToolChoice,
    /// Don't send the model's reasoning back on its earlier turns, nor ask a
    /// local server's template to keep it (for a provider that refuses the
    /// reasoning fields on a request).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drop_reasoning: bool,
    /// Tokens a request may hold before the oldest turns are summarized,
    /// never more than the endpoint lists. None: Cube's (`transcript::CONTEXT`).
    /// Not a request field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// Merged last, top level: a value adds or replaces a field, `null`
    /// removes one.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

pub fn token_count(n: u64) -> String {
    if n.is_multiple_of(1000) { format!("{}k", n / 1000) } else { n.to_string() }
}

impl Options {
    pub fn is_default(&self) -> bool {
        *self == Options::default()
    }

    /// Every field a request sends besides model, system, messages and tools,
    /// for the route's protocol and the endpoint's dialect: what you set, and
    /// what Cube needs to read the reply and keep the model's reasoning.
    pub fn fields(&self, protocol: Protocol, dialect: Dialect, has_tools: bool) -> Map<String, Value> {
        let mut f = Map::new();
        let anthropic = protocol == Protocol::Anthropic;
        if anthropic {
            f.insert("max_tokens".into(), self.max_tokens.unwrap_or(MAX_TOKENS).into());
        } else if let Some(n) = self.max_tokens {
            f.insert("max_tokens".into(), n.into());
        }
        match (anthropic, self.tool_choice) {
            (_, ToolChoice::Off) => {}
            // Messages takes a tool choice only alongside tools.
            (true, choice) if has_tools => {
                let kind = if choice == ToolChoice::Forced { "any" } else { "auto" };
                f.insert("tool_choice".into(), json!({"type":kind}));
            }
            (true, _) => {}
            (false, choice) => {
                f.insert("tool_choice".into(), if choice == ToolChoice::Forced { "required" } else { "auto" }.into());
            }
        }
        // Without it a stream can leave out the token counts. These two always
        // send them.
        if !anthropic && !matches!(dialect, Dialect::OpenRouter | Dialect::ZAi) {
            f.insert("stream_options".into(), json!({"include_usage":true}));
        }
        if let Some(t) = self.temperature {
            f.insert("temperature".into(), t.into());
        }
        if let Some(p) = self.top_p {
            f.insert("top_p".into(), p.into());
        }
        if let Some(effort) = self.reasoning.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
            match (anthropic, dialect) {
                (true, _) => f.insert("output_config".into(), json!({"effort":effort})),
                (false, Dialect::OpenRouter) => f.insert("reasoning".into(), json!({"effort":effort})),
                (false, _) => f.insert("reasoning_effort".into(), effort.into()),
            };
        }
        // Templates that drop reasoning before the latest user message would
        // drop all of it: every look is a user message (lab 32). Z.ai reads
        // its own switch, which also turns thinking on, so it isn't sent when
        // the effort says none.
        let thinks = self.reasoning.as_deref().is_none_or(|e| !e.trim().eq_ignore_ascii_case("none"));
        match dialect {
            _ if anthropic || self.drop_reasoning => {}
            Dialect::Generic => _ = f.insert("chat_template_kwargs".into(), json!({"preserve_thinking":true,"clear_thinking":false})),
            Dialect::ZAi if thinks => _ = f.insert("thinking".into(), json!({"type":"enabled","clear_thinking":false})),
            _ => {}
        }
        for (k, v) in &self.extra {
            if RESERVED.contains(&k.as_str()) {
                continue;
            }
            if v.is_null() {
                f.remove(k);
            } else {
                f.insert(k.clone(), v.clone());
            }
        }
        f
    }

    /// Whether every reply has to be a tool call, a summary too: that is sent
    /// with the same fields as any other request.
    pub fn must_call(&self) -> bool {
        match self.extra.get("tool_choice") {
            Some(c) => !matches!(c.as_str().or(c["type"].as_str()), None | Some("auto" | "none")),
            None => self.tool_choice == ToolChoice::Forced,
        }
    }

    /// One line on what you set, for the settings row.
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        if let Some(t) = self.temperature {
            parts.push(format!("temperature {t}"));
        }
        if let Some(p) = self.top_p {
            parts.push(format!("Top P {p}"));
        }
        if let Some(n) = self.max_tokens {
            parts.push(format!("max tokens {}", token_count(n)));
        }
        if let Some(r) = &self.reasoning {
            parts.push(format!("reasoning {r}"));
        }
        match self.tool_choice {
            ToolChoice::Auto => parts.push("tool choice auto".into()),
            ToolChoice::Forced => parts.push("tool choice required".into()),
            ToolChoice::Off => {}
        }
        if self.drop_reasoning {
            parts.push("keep reasoning off".into());
        }
        if let Some(n) = self.context.filter(|&n| n != crate::transcript::CONTEXT) {
            parts.push(format!("soft context limit {} tokens", token_count(n)));
        }
        if !self.extra.is_empty() {
            parts.push(format!("extra {}", self.extra.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        if parts.is_empty() { "Defaults".into() } else { parts.join(" · ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_when_a_call_is_required() {
        let of = |tool_choice, extra: Value| Options { tool_choice, extra: extra.as_object().unwrap().clone(), ..Default::default() }.must_call();
        assert!(of(ToolChoice::Forced, json!({})) && !of(ToolChoice::Auto, json!({})) && !of(ToolChoice::Off, json!({})));
        // An extra field is what is sent.
        for loose in [json!("auto"), json!("none"), json!({"type":"auto"}), Value::Null] {
            assert!(!of(ToolChoice::Forced, json!({"tool_choice":loose})));
        }
        for strict in [json!("required"), json!({"type":"any"}), json!({"type":"function","function":{"name":"tell"}})] {
            assert!(of(ToolChoice::Auto, json!({"tool_choice":strict})));
        }
    }

    #[test]
    fn what_you_did_not_set_is_not_sent() {
        let o = Options::default();
        assert!(o.fields(Protocol::OpenAi, Dialect::OpenRouter, true).is_empty());
        // Token counts in a stream, and the one field Messages requires.
        assert_eq!(Value::Object(o.fields(Protocol::OpenAi, Dialect::OpenAi, true)), json!({"stream_options":{"include_usage":true}}));
        assert_eq!(Value::Object(o.fields(Protocol::Anthropic, Dialect::OpenAi, true)), json!({"max_tokens":MAX_TOKENS}));
        assert_eq!(o.summary(), "Defaults");
        // A local server's template is asked to keep reasoning; never OpenAI's own.
        assert_eq!(o.fields(Protocol::OpenAi, Dialect::Generic, true)["chat_template_kwargs"], json!({"preserve_thinking":true,"clear_thinking":false}));
        assert!(o.fields(Protocol::OpenAi, Dialect::OpenRouter, true).get("chat_template_kwargs").is_none());
        let z = o.fields(Protocol::OpenAi, Dialect::ZAi, true);
        assert_eq!((z.get("chat_template_kwargs"), &z["thinking"]), (None, &json!({"type":"enabled","clear_thinking":false})));
        let none = Options { reasoning: Some("none".into()), ..Default::default() };
        assert!(none.fields(Protocol::OpenAi, Dialect::ZAi, true).get("thinking").is_none());
        let off = Options { drop_reasoning: true, ..Default::default() };
        assert!(off.fields(Protocol::OpenAi, Dialect::Generic, true).get("chat_template_kwargs").is_none());
        assert!(off.fields(Protocol::OpenAi, Dialect::ZAi, true).get("thinking").is_none());
        assert_eq!(off.summary(), "keep reasoning off");
        assert_eq!(serde_json::to_value(&off).unwrap(), json!({"drop_reasoning":true}));
    }

    #[test]
    fn tool_choice_and_temperature_are_yours() {
        let forced: Options = serde_json::from_value(json!({"tool_choice":"forced"})).unwrap();
        assert_eq!(serde_json::to_value(&forced).unwrap(), json!({"tool_choice":"forced"}));
        assert_eq!(forced.summary(), "tool choice required");
        assert_eq!(forced.fields(Protocol::OpenAi, Dialect::OpenAi, true)["tool_choice"], "required");
        let m = forced.fields(Protocol::Anthropic, Dialect::OpenAi, true);
        assert_eq!(m["tool_choice"], json!({"type":"any"}));
        assert!(!forced.fields(Protocol::Anthropic, Dialect::OpenAi, false).contains_key("tool_choice"), "only with tools");
        for tool_choice in [ToolChoice::Auto, ToolChoice::Forced, ToolChoice::Off] {
            for protocol in [Protocol::OpenAi, Protocol::Anthropic] {
                let mut o = Options { tool_choice, ..Default::default() };
                assert!(!o.fields(protocol, Dialect::OpenAi, true).contains_key("temperature"));
                o.temperature = Some(0.2);
                assert_eq!(o.fields(protocol, Dialect::OpenAi, true)["temperature"], 0.2);
            }
        }
    }

    #[test]
    fn yours_and_not_sent() {
        let o = Options {
            temperature: Some(0.0),
            top_p: Some(0.9),
            max_tokens: Some(2048),
            reasoning: Some("low".into()),
            tool_choice: ToolChoice::Auto,
            drop_reasoning: false,
            context: Some(64_000),
            extra: json!({"temperature":null,"provider":{"order":["x"]},"model":"nope"}).as_object().unwrap().clone(),
        };
        assert!(o.summary().contains("soft context limit 64k tokens"));
        assert_eq!(
            Value::Object(o.fields(Protocol::OpenAi, Dialect::OpenRouter, true)),
            json!({"max_tokens":2048,"tool_choice":"auto","top_p":0.9,"reasoning":{"effort":"low"},"provider":{"order":["x"]}})
        );
        assert_eq!(o.fields(Protocol::OpenAi, Dialect::OpenAi, true)["reasoning_effort"], "low");
        let m = o.fields(Protocol::Anthropic, Dialect::OpenAi, true);
        assert_eq!((&m["output_config"], &m["tool_choice"]["type"], &m["max_tokens"]), (&json!({"effort":"low"}), &json!("auto"), &json!(2048)));
        assert!(m.get("temperature").is_none());
        let off = Options { tool_choice: ToolChoice::Off, ..Default::default() };
        assert!(off.fields(Protocol::OpenAi, Dialect::OpenAi, true).get("tool_choice").is_none());
    }

    #[test]
    fn config_json_keeps_what_you_set() {
        // Older configs said "not sent" this way.
        let o: Options = serde_json::from_str(r#"{"temperature":null,"tool_choice":"off"}"#).unwrap();
        assert!(o.is_default());
        let o: Options = serde_json::from_str(r#"{"temperature":0.7,"tool_choice":"auto"}"#).unwrap();
        assert_eq!((o.temperature, o.tool_choice), (Some(0.7), ToolChoice::Auto));
        assert_eq!(serde_json::to_value(&o).unwrap(), json!({"temperature":0.7,"tool_choice":"auto"}));
        assert_eq!(serde_json::to_value(Options::default()).unwrap(), json!({}));
    }
}
