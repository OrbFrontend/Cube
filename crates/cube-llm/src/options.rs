//! What a request asks of the model besides the conversation: sampling,
//! output length, reasoning effort, tool choice and any extra fields. Set for
//! each endpoint and model in Settings › Request options. Nothing here is
//! guessed from a provider's error text: a refusal shows the provider's words,
//! and you change the field here.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::route::{Dialect, Protocol};

/// A field Cube sends a value for unless told otherwise.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Param<T> {
    /// Cube's value. Absent in config.json.
    #[default]
    Cube,
    /// Not sent: the provider's default. `null` in config.json.
    Off,
    /// Yours.
    Set(T),
}

impl<T> Param<T> {
    pub fn is_cube(&self) -> bool {
        matches!(self, Param::Cube)
    }
}

impl<T: Serialize> Serialize for Param<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Param::Set(v) => v.serialize(s),
            _ => s.serialize_none(),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Param<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Option::<T>::deserialize(d)?.map_or(Param::Off, Param::Set))
    }
}

/// How the request asks for a tool call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoice {
    /// Cube's default. Claude can think before calling a tool. If the model
    /// answers in prose, Cube asks once more.
    #[default]
    Auto,
    /// Require a tool call (`required` on chat, `any` on Messages).
    Forced,
    /// No `tool_choice` field at all.
    Off,
}

impl ToolChoice {
    pub fn is_auto(&self) -> bool {
        *self == ToolChoice::Auto
    }
}

/// Cube's temperature.
pub const TEMPERATURE: f64 = 0.2;
/// Messages requires `max_tokens`: Cube's when none is set.
pub const MAX_TOKENS: u64 = 4096;
/// Fields that carry the conversation: extra fields never replace them.
pub const RESERVED: [&str; 5] = ["model", "messages", "tools", "system", "stream"];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    #[serde(skip_serializing_if = "Param::is_cube")]
    pub temperature: Param<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    /// None: Cube's (4096 on Messages, where it's required; else not sent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Effort, sent as each provider spells it (`low`, `medium`, `high`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(skip_serializing_if = "ToolChoice::is_auto")]
    pub tool_choice: ToolChoice,
    /// Don't send the model's reasoning back on its earlier turns, nor ask a
    /// local server's template to keep it (for a provider that refuses the
    /// reasoning fields on a request).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drop_reasoning: bool,
    /// Merged last, top level: a value adds or replaces a field, `null`
    /// removes one.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub extra: Map<String, Value>,
}

impl Options {
    pub fn is_default(&self) -> bool {
        *self == Options::default()
    }

    /// Messages refuses a changed temperature when Claude thinks.
    pub fn cube_temperature(&self, protocol: Protocol) -> Option<f64> {
        (protocol != Protocol::Anthropic || self.tool_choice == ToolChoice::Forced).then_some(TEMPERATURE)
    }

    /// Every field a request sends besides model, system, messages and tools,
    /// for the route's protocol and the endpoint's dialect.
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
                f.insert("tool_choice".into(), json!({"type":kind,"disable_parallel_tool_use":true}));
            }
            (true, _) => {}
            (false, choice) => {
                f.insert("tool_choice".into(), if choice == ToolChoice::Forced { "required" } else { "auto" }.into());
            }
        }
        if !anthropic {
            f.insert("parallel_tool_calls".into(), false.into());
        }
        let temperature = match self.temperature {
            Param::Cube => self.cube_temperature(protocol),
            Param::Set(t) => Some(t),
            Param::Off => None,
        };
        if let Some(t) = temperature {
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

    /// One line on what differs from Cube's, for the settings row.
    pub fn summary(&self) -> String {
        let num = |v: f64| format!("{v}");
        let mut parts = vec![];
        match &self.temperature {
            Param::Cube => {}
            Param::Off => parts.push("temperature not sent".into()),
            Param::Set(t) => parts.push(format!("temperature {}", num(*t))),
        }
        if let Some(p) = self.top_p {
            parts.push(format!("top_p {}", num(p)));
        }
        if let Some(n) = self.max_tokens {
            parts.push(format!("max tokens {n}"));
        }
        if let Some(r) = &self.reasoning {
            parts.push(format!("reasoning {r}"));
        }
        match self.tool_choice {
            ToolChoice::Auto => {}
            ToolChoice::Forced => parts.push("tool choice forced".into()),
            ToolChoice::Off => parts.push("tool choice not sent".into()),
        }
        if self.drop_reasoning {
            parts.push("reasoning not kept".into());
        }
        if !self.extra.is_empty() {
            parts.push(format!("extra {}", self.extra.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
        if parts.is_empty() { "Cube’s defaults".into() } else { parts.join(" · ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubes_defaults_on_each_protocol() {
        let o = Options::default();
        assert_eq!(Value::Object(o.fields(Protocol::OpenAi, Dialect::OpenAi, true)), json!({"tool_choice":"auto","parallel_tool_calls":false,"temperature":0.2}));
        assert_eq!(
            Value::Object(o.fields(Protocol::Anthropic, Dialect::OpenAi, true)),
            json!({"max_tokens":4096,"tool_choice":{"type":"auto","disable_parallel_tool_use":true}})
        );
        assert!(o.fields(Protocol::Anthropic, Dialect::OpenAi, false).get("tool_choice").is_none());
        assert_eq!(o.summary(), "Cube’s defaults");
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
        assert_eq!(off.summary(), "reasoning not kept");
        assert_eq!(serde_json::to_value(&off).unwrap(), json!({"drop_reasoning":true}));
    }

    #[test]
    fn forced_and_explicit_temperature() {
        let forced: Options = serde_json::from_value(json!({"tool_choice":"forced"})).unwrap();
        assert_eq!(serde_json::to_value(&forced).unwrap(), json!({"tool_choice":"forced"}));
        assert_eq!(forced.summary(), "tool choice forced");
        assert_eq!(forced.fields(Protocol::OpenAi, Dialect::OpenAi, true)["tool_choice"], "required");
        let m = forced.fields(Protocol::Anthropic, Dialect::OpenAi, true);
        assert_eq!(m["tool_choice"]["type"], "any");
        assert_eq!(m["temperature"], TEMPERATURE);
        for tool_choice in [ToolChoice::Auto, ToolChoice::Off] {
            let mut o = Options { tool_choice, ..Default::default() };
            assert!(!o.fields(Protocol::Anthropic, Dialect::OpenAi, true).contains_key("temperature"));
            o.temperature = Param::Set(TEMPERATURE);
            assert_eq!(o.fields(Protocol::Anthropic, Dialect::OpenAi, true)["temperature"], TEMPERATURE);
        }
    }

    #[test]
    fn yours_and_not_sent() {
        let o = Options {
            temperature: Param::Off,
            top_p: Some(0.9),
            max_tokens: Some(2048),
            reasoning: Some("low".into()),
            tool_choice: ToolChoice::Auto,
            drop_reasoning: false,
            extra: json!({"parallel_tool_calls":null,"provider":{"order":["x"]},"model":"nope"}).as_object().unwrap().clone(),
        };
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
    fn config_json_keeps_three_states() {
        let o: Options = serde_json::from_str(r#"{"temperature":null,"tool_choice":"auto"}"#).unwrap();
        assert_eq!((o.temperature.clone(), o.tool_choice), (Param::Off, ToolChoice::Auto));
        assert_eq!(serde_json::to_value(&o).unwrap(), json!({"temperature":null}));
        let o: Options = serde_json::from_str(r#"{"temperature":0.7}"#).unwrap();
        assert_eq!(o.temperature, Param::Set(0.7));
        assert_eq!(serde_json::to_value(Options::default()).unwrap(), json!({}));
    }
}
