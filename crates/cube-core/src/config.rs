//! Settings for always-on mode, edited in the TUI and kept in config.json
//! under `dir()`: ~/Library/Application Support/Cube on macOS,
//! $XDG_CONFIG_HOME/cube (~/.config/cube) on Linux, %APPDATA%\\Cube on Windows. The
//! conversations are kept next to it (`sessions`): the engine writes those, the TUI this.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Where model requests go: a base URL (`…/v1`) or a full resource URL
    /// (`…/chat/completions`, `…/messages`). Empty: `CUBE_LLM_URL`, else OpenRouter.
    pub endpoint: String,
    /// Endpoints you typed, offered after the presets when stepping through them.
    pub added_endpoints: Vec<String>,
    /// A key for each endpoint, by URL. None for the one in use: read from
    /// its usual environment variable (`OPENROUTER_API_KEY`, …), else `CUBE_API_KEY`.
    pub api_keys: BTreeMap<String, String>,
    /// Older configs: one key for whichever endpoint was in use.
    #[serde(rename = "api_key", skip_serializing)]
    pub legacy_api_key: Option<String>,
    /// The model for each endpoint, by URL. None for the one in use: `CUBE_MODEL`,
    /// else the provider's usual one (`route::PRESETS`), else you choose.
    pub models: BTreeMap<String, String>,
    /// The model of the background agents for each endpoint. None for the one
    /// in use: the same as Cube's.
    pub agent_models: BTreeMap<String, String>,
    /// Older configs: one model for whichever endpoint was in use.
    #[serde(rename = "model", skip_serializing)]
    pub legacy_model: Option<String>,
    /// Request options by endpoint, then model: only those that differ from Cube's.
    pub request_options: BTreeMap<String, BTreeMap<String, cube_llm::options::Options>>,
    /// Tier 3: borrow the real cursor when nothing gentler works.
    pub allow_cursor: bool,
    /// What Cube looks at, and whether it may change windows itself.
    #[serde(rename = "capture_scope")]
    pub scope: crate::agent::Scope,
    /// Older configs: `true` meant whole displays.
    #[serde(rename = "whole_screen", skip_serializing)]
    pub legacy_whole_screen: Option<bool>,
    /// Always-on tools turned on or off, by name: only those that differ
    /// from `TOOLS`. One that's on is in the model's schema and allowed.
    pub tools: BTreeMap<String, bool>,
    /// Older configs: the shell tool's switch.
    #[serde(rename = "code_tools", skip_serializing)]
    pub legacy_shell: Option<bool>,
    /// Approval policy for action batches and shell commands.
    #[serde(rename = "ask_before")]
    pub approval_policy: crate::agent::ApprovalPolicy,
    /// Older configs: `true` meant ask before every action.
    #[serde(rename = "ask_every_action", skip_serializing)]
    pub legacy_ask_every: Option<bool>,
    /// Older configs: standing instructions, now the first thing you said.
    #[serde(rename = "brief", skip_serializing)]
    pub legacy_brief: Option<String>,
    /// Act only after this many seconds without a click, key or scroll from you.
    pub quiet_secs: f64,
    /// Look no more often than this, except right after a step of Cube's that worked.
    pub min_look_secs: f64,
    /// While you keep using the computer, still look this often (0: only in quiet moments).
    pub busy_look_secs: f64,
    /// Hold once the last hour's model spend reaches this (USD).
    pub budget_per_hour: f64,
    /// Security rules Cube ships, by id: only actions that differ from Redact.
    pub security: BTreeMap<String, crate::security::Action>,
    /// Security rules of your own, after Cube's.
    pub security_rules: Vec<crate::security::Rule>,
    /// Desktop notification for messages and approvals while you're elsewhere.
    pub notify: bool,
    /// Keep the conversation on disk (`sessions`); off, it is in memory only.
    pub save_sessions: bool,
    /// Say aloud what Cube tells you and asks.
    pub speak: bool,
    /// Where speech comes from: an OpenAI-compatible base URL (`…/v1`) that
    /// serves `/audio/speech`. Empty: the system voice.
    pub speech_url: String,
    pub speech_key: String,
    pub speech_model: String,
    pub speech_voice: String,
    /// The language you talk to Cube in, as a Whisper code ("en", "vi").
    /// Empty: whichever it hears.
    pub voice_language: String,
    /// Ask GitHub for a newer release at start; the TUI then offers it (builds from source never update).
    pub check_updates: bool,
    /// Use only what's saved here, never the environment (task mode).
    #[serde(skip)]
    pub settings_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            added_endpoints: Vec::new(),
            api_keys: BTreeMap::new(),
            legacy_api_key: None,
            models: BTreeMap::new(),
            agent_models: BTreeMap::new(),
            legacy_model: None,
            request_options: BTreeMap::new(),
            allow_cursor: false,
            scope: Default::default(),
            legacy_whole_screen: None,
            tools: BTreeMap::new(),
            legacy_shell: None,
            approval_policy: Default::default(),
            legacy_ask_every: None,
            legacy_brief: None,
            quiet_secs: 1.5,
            min_look_secs: 3.0,
            busy_look_secs: 30.0,
            budget_per_hour: 0.50,
            security: BTreeMap::new(),
            security_rules: Vec::new(),
            notify: true,
            save_sessions: true,
            speak: false,
            speech_url: String::new(),
            speech_key: String::new(),
            speech_model: "tts-1".into(),
            speech_voice: "alloy".into(),
            voice_language: String::new(),
            check_updates: true,
            settings_only: false,
        }
    }
}

/// The model on the default endpoint until you choose one.
pub const DEFAULT_MODEL: &str = cube_llm::route::PRESETS[0].model;

/// The always-on tools, in the order the model is given them, and whether
/// each is on until you change it. `agents` stands for three
/// (`subagent::main_tools`).
pub const TOOLS: [(&str, bool); 7] = [("computer", true), ("ask", true), ("idle", true), ("tell", true), ("end", true), (crate::tools::NAME, false), (crate::subagent::TOOL, false)];

/// Where a key in use came from.
#[derive(Clone, Debug, PartialEq)]
pub enum KeySource {
    Settings,
    Env(&'static str),
    /// None, on an endpoint on this machine: usually it wants none.
    NotNeeded,
    Missing,
}

impl KeySource {
    /// For setup checks.
    pub fn describe(&self) -> String {
        match self {
            KeySource::Settings => "API key saved in settings".into(),
            KeySource::Env(var) => format!("API key from {var}"),
            KeySource::NotNeeded => "No API key needed (endpoint on this machine)".into(),
            KeySource::Missing => "No API key: add one in Settings › API key (Tab in cube)".into(),
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

impl Config {
    fn env(&self, name: &str) -> Option<String> {
        if self.settings_only { None } else { env(name) }
    }

    /// The endpoint in use: settings, else `CUBE_LLM_URL`, else OpenRouter.
    pub fn endpoint(&self) -> String {
        Some(self.endpoint.trim().to_string()).filter(|e| !e.is_empty()).or_else(|| self.env("CUBE_LLM_URL")).unwrap_or_else(|| cube_llm::route::DEFAULT_ENDPOINT.into())
    }

    /// The endpoints to step through: the presets, then the ones you added.
    pub fn endpoints(&self) -> Vec<String> {
        cube_llm::route::PRESETS.iter().map(|p| p.url.to_string()).chain(self.added_endpoints.iter().cloned()).collect()
    }

    /// Use an endpoint you typed, keeping it among the ones to step through.
    pub fn set_endpoint(&mut self, url: &str) {
        self.endpoint = url.trim().to_string();
        self.keep_endpoint();
    }

    /// Keep the endpoint in settings among the ones to step through (older
    /// configs saved one without adding it).
    pub fn keep_endpoint(&mut self) {
        let e = self.endpoint.trim();
        if !e.is_empty() && !self.endpoints().iter().any(|x| x == e) {
            self.added_endpoints.push(e.to_string());
        }
    }

    /// Forget the endpoint in settings if it's one you added, moving to the
    /// one that takes its place in the list, else the one before it. False
    /// when it's a preset (or the default), which stays.
    pub fn delete_endpoint(&mut self) -> bool {
        let e = self.endpoint.trim().to_string();
        let Some(i) = self.added_endpoints.iter().position(|x| *x == e) else { return false };
        let at = cube_llm::route::PRESETS.len() + i;
        self.added_endpoints.remove(i);
        self.api_keys.remove(&e);
        self.models.remove(&e);
        self.agent_models.remove(&e);
        self.request_options.remove(&e);
        let all = self.endpoints();
        self.endpoint = all[at.min(all.len() - 1)].clone();
        true
    }

    /// The key in use and where it came from. An environment key goes only
    /// to the provider it's named for; `CUBE_API_KEY` to any endpoint.
    pub fn api_key(&self) -> (String, KeySource) {
        let endpoint = self.endpoint();
        if let Some(k) = self.api_keys.get(&endpoint).map(|k| k.trim()).filter(|k| !k.is_empty()) {
            return (k.into(), KeySource::Settings);
        }
        let named = cube_llm::route::preset(&endpoint).map(|p| p.key_var).filter(|v| !v.is_empty());
        for var in named.into_iter().chain(["CUBE_API_KEY"]) {
            if let Some(k) = self.env(var) {
                return (k, KeySource::Env(var));
            }
        }
        (String::new(), if cube_llm::route::is_local(&endpoint) { KeySource::NotNeeded } else { KeySource::Missing })
    }

    /// Save a key for the endpoint in use; empty forgets it.
    pub fn set_api_key(&mut self, key: &str) {
        match key.trim() {
            "" => self.api_keys.remove(&self.endpoint()),
            k => self.api_keys.insert(self.endpoint(), k.into()),
        };
    }

    /// The model in use: the one saved for this endpoint, else `CUBE_MODEL`,
    /// else the provider's usual one. Empty: none chosen yet.
    pub fn model(&self) -> String {
        let endpoint = self.endpoint();
        let saved = self.models.get(&endpoint).map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        saved.or_else(|| self.env("CUBE_MODEL")).unwrap_or_else(|| cube_llm::route::preset(&endpoint).map_or("", |p| p.model).into())
    }

    /// Save the model for the endpoint in use; empty forgets it.
    pub fn set_model(&mut self, model: &str) {
        match model.trim() {
            "" => self.models.remove(&self.endpoint()),
            m => self.models.insert(self.endpoint(), m.into()),
        };
    }

    /// The background agents' model on the endpoint in use.
    pub fn agent_model(&self) -> String {
        let saved = self.agent_models.get(&self.endpoint()).map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        saved.unwrap_or_else(|| self.model())
    }

    /// Save it; empty: the same as Cube's.
    pub fn set_agent_model(&mut self, model: &str) {
        match model.trim() {
            "" => self.agent_models.remove(&self.endpoint()),
            m => self.agent_models.insert(self.endpoint(), m.into()),
        };
    }

    /// The request options for the endpoint and model in use.
    pub fn options(&self) -> cube_llm::options::Options {
        self.options_of(&self.model())
    }

    /// The background agents'.
    pub(crate) fn agent_options(&self) -> cube_llm::options::Options {
        self.options_of(&self.agent_model())
    }

    fn options_of(&self, model: &str) -> cube_llm::options::Options {
        self.request_options.get(&self.endpoint()).and_then(|m| m.get(model)).cloned().unwrap_or_default()
    }

    /// Set them for the endpoint and model in use; Cube's defaults are not kept.
    pub fn set_options(&mut self, o: cube_llm::options::Options) {
        let (e, m) = (self.endpoint(), self.model());
        if o.is_default() {
            if let Some(models) = self.request_options.get_mut(&e) {
                models.remove(&m);
                if models.is_empty() {
                    self.request_options.remove(&e);
                }
            }
        } else {
            self.request_options.entry(e).or_default().insert(m, o);
        }
    }

    pub fn client(&self) -> cube_llm::Client {
        let mut c = cube_llm::Client::new(&self.endpoint(), &self.api_key().0, &self.model());
        c.options = self.options();
        c
    }

    /// The background agents' client.
    pub(crate) fn agent_client(&self) -> cube_llm::Client {
        let mut c = cube_llm::Client::new(&self.endpoint(), &self.api_key().0, &self.agent_model());
        c.options = self.agent_options();
        c
    }

    /// Why requests can't go out yet: no key for an endpoint that needs one,
    /// or no model chosen.
    pub fn not_ready(&self) -> Option<String> {
        self.missing_key().or_else(|| self.missing_model())
    }

    /// No key for an endpoint that needs one: what to do about it.
    pub fn missing_key(&self) -> Option<String> {
        if self.api_key().1 != KeySource::Missing {
            return None;
        }
        let e = self.endpoint();
        let p = cube_llm::route::preset(&e);
        let page = p.map(|p| p.keys_page).filter(|u| !u.is_empty()).map(|u| format!("{KEYS_PAGE}{u}.")).unwrap_or_default();
        let var = p.map(|p| p.key_var).filter(|v| !v.is_empty()).unwrap_or("CUBE_API_KEY");
        if self.settings_only {
            // Tasks don't read the environment: say so when the key is there.
            let ignored = [var, "CUBE_API_KEY"].into_iter().find(|v| env(v).is_some());
            return Some(match ignored {
                Some(v) => format!("No API key saved for {e}. Tasks use only Settings, not {v}: save the key in Settings › API key (Tab in cube)."),
                None => format!("No API key for {e}. Set one in Settings › API key (Tab in cube).{page}"),
            });
        }
        Some(format!("No API key for {e}. Set one in Settings › API key (Tab), or in {var}.{page}"))
    }

    /// No model chosen for this endpoint (one with no usual model).
    pub fn missing_model(&self) -> Option<String> {
        let e = self.endpoint();
        let tab = if self.settings_only { "Tab in cube" } else { "Tab" };
        self.model().is_empty().then(|| format!("No model chosen for {e}. Choose one in Settings › Model ({tab})."))
    }

    /// Setting the endpoint or key in use changes, which needs a new client.
    pub fn same_endpoint(&self, other: &Config) -> bool {
        self.endpoint() == other.endpoint() && self.api_key().0 == other.api_key().0
    }
}

/// Where a missing key's message goes on to the page that makes one.
pub const KEYS_PAGE: &str = " Make one at ";

/// Cube's settings folder (`cube_dirs::config`).
pub fn dir() -> PathBuf {
    cube_dirs::config()
}

/// Close the settings folder to everyone but you, making it if needed:
/// what Cube saw and did is kept there. Once, as Cube starts.
pub fn make_private() -> Result<(), String> {
    cube_dirs::make_private(&dir()).map_err(|e| format!("{}: {e}", dir().display()))
}

fn path() -> PathBuf {
    dir().join("config.json")
}

impl Config {
    pub fn load() -> Self {
        std::fs::read(path()).ok().and_then(|b| Self::parse(&b)).unwrap_or_default()
    }

    fn parse(json: &[u8]) -> Option<Self> {
        let mut c: Self = serde_json::from_slice(json).ok()?;
        if let Some(k) = c.legacy_api_key.take().filter(|k| !k.trim().is_empty()) {
            let e = c.endpoint();
            c.api_keys.entry(e).or_insert(k);
        }
        if let Some(m) = c.legacy_model.take().filter(|m| !m.trim().is_empty()) {
            let e = c.endpoint();
            c.models.entry(e).or_insert_with(|| m.trim().into());
        }
        if let Some(on) = c.legacy_shell.take() {
            c.set_tool(crate::tools::NAME, c.tools.get(crate::tools::NAME).copied().unwrap_or(on));
        }
        if c.legacy_whole_screen.take() == Some(true) {
            c.scope = crate::agent::Scope::Displays;
        }
        if c.legacy_ask_every.take() == Some(true) {
            c.approval_policy = crate::agent::ApprovalPolicy::Every;
        }
        Some(c)
    }

    /// Save what changed since `before`, as this Cube last read or saved it.
    /// Another Cube may have saved its own changes since: those stay.
    pub fn save(&self, before: &Self) -> Result<(), String> {
        self.save_to(&path(), before)
    }

    fn save_to(&self, path: &std::path::Path, before: &Self) -> Result<(), String> {
        std::fs::create_dir_all(path.parent().unwrap_or(path)).map_err(|e| e.to_string())?;
        let _alone = alone(path);
        let saved = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return write(path, self),
            Err(e) => return Err(e.to_string()),
        };
        let Some(saved) = Self::parse(&saved) else {
            // It may hold keys: kept, not written over.
            std::fs::copy(path, path.with_extension("damaged.json")).map_err(|e| e.to_string())?;
            return write(path, self);
        };
        let json = |c: &Self| serde_json::to_value(c).map_err(|e| e.to_string());
        let mut all = json(&saved)?;
        carry(&json(before)?, &json(self)?, &mut all);
        write(path, &Self::deserialize(all).map_err(|e| e.to_string())?)
    }

    /// Whether the always-on tool `name` is on.
    pub fn tool_on(&self, name: &str) -> bool {
        self.tools.get(name).copied().unwrap_or_else(|| TOOLS.iter().any(|&(t, on)| t == name && on))
    }

    /// Turn a tool on or off; only a change from its default is kept.
    pub fn set_tool(&mut self, name: &str, on: bool) {
        if TOOLS.iter().any(|&(t, d)| t == name && d == on) {
            self.tools.remove(name);
        } else {
            self.tools.insert(name.into(), on);
        }
    }

    /// The tools that are on, in `TOOLS` order.
    pub fn tools_on(&self) -> Vec<&'static str> {
        TOOLS.iter().map(|t| t.0).filter(|t| self.tool_on(t)).collect()
    }

    /// Every security rule, Cube's then yours, with the action in use.
    pub fn rules(&self) -> Vec<crate::security::Rule> {
        let ours = crate::security::BUILTIN.iter().map(|b| crate::security::Rule {
            name: b.name.into(),
            pattern: b.pattern.into(),
            until: b.until.into(),
            action: self.security.get(b.id).copied().unwrap_or_default(),
        });
        ours.chain(self.security_rules.iter().cloned()).collect()
    }

    /// Set the action of Cube's rule `id`, keeping only a change.
    pub fn set_builtin_action(&mut self, id: &str, action: crate::security::Action) {
        if action == crate::security::Action::default() {
            self.security.remove(id);
        } else {
            self.security.insert(id.to_string(), action);
        }
    }
}

/// What you told Cube, oldest first: (HH:MM:SS, text). Kept across restarts.
pub type Said = Vec<(String, String)>;

/// What Cube kept before it had sessions: what you told it, why the model
/// ended the conversation if it did, and when that was saved (ms since 1970).
pub(crate) struct Older {
    pub said: Said,
    pub ended: Option<String>,
    pub at: u64,
}

fn older_paths(dir: &std::path::Path) -> [PathBuf; 2] {
    ["said.json", "ended.json"].map(|f| dir.join(f))
}

/// What is in `dir` from an older Cube: None when there is nothing, or no more.
pub(crate) fn older(dir: &std::path::Path) -> Option<Older> {
    let [said, ended] = older_paths(dir);
    let at = std::fs::metadata(&said).and_then(|m| m.modified()).map(crate::clock::ms_of).ok()?;
    let said = serde_json::from_slice(&std::fs::read(said).ok()?).ok()?;
    let ended = std::fs::read(ended).ok().and_then(|b| serde_json::from_slice(&b).ok());
    Some(Older { said, ended, at })
}

/// A session has it all now.
pub(crate) fn remove_older(dir: &std::path::Path) {
    older_paths(dir).iter().for_each(|p| _ = std::fs::remove_file(p));
}

/// Debug mode: what the model was shown and what it answered is kept after
/// every model call (`agent::save_look`). On in builds from source; off in
/// GitHub releases, where that would wear the user's SSD and leave their
/// screen on it. `CUBE_DEBUG=1` or `0` says otherwise.
pub fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // Only the release workflow names a build.
    *ON.get_or_init(|| debug_mode(std::env::var("CUBE_DEBUG").ok().as_deref(), option_env!("CUBE_VERSION").is_some()))
}

fn debug_mode(asked: Option<&str>, release: bool) -> bool {
    match asked {
        None | Some("") => !release,
        Some(v) => v != "0",
    }
}

/// Make in `to` the changes that lead from `before` to `after`, and no others.
fn carry(before: &Value, after: &Value, to: &mut Value) {
    if before == after {
        return;
    }
    match (before, after, &mut *to) {
        (Value::Object(b), Value::Object(a), Value::Object(t)) => {
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                t.remove(k);
            }
            for (k, new) in a {
                match (b.get(k), t.get_mut(k)) {
                    (Some(old), Some(at)) => carry(old, new, at),
                    (Some(old), None) if old == new => {}
                    (None, Some(at)) if new.is_object() => carry(&Value::Object(Default::default()), new, at),
                    _ => _ = t.insert(k.clone(), new.clone()),
                }
            }
        }
        // Lists both changed: what went goes, what came is added.
        (Value::Array(b), Value::Array(a), Value::Array(t)) if t != b => {
            t.retain(|v| !b.contains(v) || a.contains(v));
            let new: Vec<_> = a.iter().filter(|v| !b.contains(v) && !t.contains(v)).cloned().collect();
            t.extend(new);
        }
        _ => *to = after.clone(),
    }
}

/// Keep other Cubes from changing the files beside `path` until it is dropped.
/// None on a disk without locks: better unguarded than not at all.
fn alone(path: &std::path::Path) -> Option<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    // Windows locks no file that is open only for appending.
    o.read(true).create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let f = o.open(path.with_file_name("lock")).ok()?;
    f.lock().ok()?;
    Some(f)
}

/// Take the mouse and keyboard, which all Cubes share: Err while another has
/// them, None on a disk without locks.
pub(crate) fn take_desk() -> Result<Option<std::fs::File>, ()> {
    take_desk_in(&dir())
}

fn take_desk_in(dir: &std::path::Path) -> Result<Option<std::fs::File>, ()> {
    let mut o = std::fs::OpenOptions::new();
    // Windows locks no file that is open only for appending.
    o.read(true).create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let Ok(f) = o.open(dir.join("acting")) else { return Ok(None) };
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Err(()),
        Err(_) => Ok(None),
    }
}

/// Say who has the mouse and keyboard now, and why, for a Cube that finds
/// them taken: `agent` is a subagent's name, empty for the main one. In a file
/// of its own, as Windows lets nobody read a locked one.
pub(crate) fn note_acting(agent: &str, why: &str) {
    note_acting_in(&dir(), agent, why);
}

fn note_acting_in(dir: &std::path::Path, agent: &str, why: &str) {
    let note = serde_json::json!({"who": agent, "why": why.trim(), "since": crate::clock::time(crate::clock::now_ms()), "pid": std::process::id()});
    // Others do without it if this fails.
    let _ = write(&dir.join("acting.json"), &note);
}

/// Before the lock goes.
pub(crate) fn forget_acting() {
    let _ = std::fs::remove_file(dir().join("acting.json"));
}

/// Who has the mouse and keyboard, for the model. Read only while the lock is
/// taken: a file a crash left behind says nothing.
pub(crate) fn who_acts() -> String {
    who_acts_in(&dir())
}

fn who_acts_in(dir: &std::path::Path) -> String {
    let note: Value = std::fs::read(dir.join("acting.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let text = |key: &str| note[key].as_str().unwrap_or("").to_string();
    let here = note["pid"].as_u64() == Some(std::process::id().into());
    let who = match (text("who"), here) {
        (name, true) if !name.is_empty() => format!("agent {name}"),
        (name, false) if !name.is_empty() => format!("agent {name} of another Cube"),
        (_, true) => "the main agent".into(),
        _ => "another Cube".into(),
    };
    let since = if text("since").is_empty() { String::new() } else { format!(" (since {})", text("since")) };
    let why = if text("why").is_empty() { String::new() } else { format!(": {}", text("why")) };
    format!("{who} is using the mouse and keyboard{since}{why}")
}

/// How big a log in the settings folder grows before a new one starts.
const LOG_BYTES: u64 = 1 << 20;

/// Open the log `name` (audit.jsonl, cube.log) in the settings folder for
/// appending, readable only by you, making the folder if needed. Past
/// `LOG_BYTES` it is kept as `<stem>.1.<ext>`, replacing the one before, and
/// a new one starts: a log never takes more than twice `LOG_BYTES`.
pub fn open_log(name: &str) -> Option<std::fs::File> {
    open_capped(&dir().join(name), LOG_BYTES)
}

fn open_capped(path: &std::path::Path, cap: u64) -> Option<std::fs::File> {
    let full = || std::fs::metadata(path).is_ok_and(|m| m.len() >= cap);
    // Looked at again once no other Cube can be doing the same: a second
    // rename would put the new log over the full one.
    if full() && let _alone = alone(path) && full() {
        let ext = path.extension().map_or_else(String::new, |e| format!(".{}", e.to_string_lossy()));
        let _ = std::fs::rename(path, path.with_extension(format!("1{ext}")));
    }
    let open = || {
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o.open(path)
    };
    open()
        .or_else(|_| {
            std::fs::create_dir_all(path.parent().unwrap_or(path))?;
            open()
        })
        .ok()
}

/// Make a new file only you can read, never through a file or link that is
/// already there.
pub(crate) fn create_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

/// Write JSON atomically, readable only by you: config.json can hold a key.
fn write(path: &std::path::Path, v: &impl Serialize) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = create_private(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::ApprovalPolicy;

    #[test]
    fn request_options_per_endpoint_and_model() {
        let mut c = Config::default();
        let o = cube_llm::options::Options { top_p: Some(0.9), ..Default::default() };
        c.set_options(o.clone());
        assert_eq!(c.options(), o);
        let saved = serde_json::to_value(&c).unwrap();
        assert_eq!(saved["request_options"], serde_json::json!({"https://openrouter.ai/api/v1": {DEFAULT_MODEL: {"top_p": 0.9}}}));
        assert_eq!(Config::parse(saved.to_string().as_bytes()).unwrap().options(), o);
        c.endpoint = "https://api.openai.com/v1".into();
        assert!(c.options().is_default());
        c.endpoint = String::new();
        c.set_options(Default::default());
        assert!(c.request_options.is_empty());
    }

    #[test]
    fn ask_before_reads_old_and_new_configs() {
        assert_eq!(Config::parse(br#"{"ask_every_action": true}"#).unwrap().approval_policy, ApprovalPolicy::Every);
        assert_eq!(Config::parse(br#"{"ask_every_action": false}"#).unwrap().approval_policy, ApprovalPolicy::Effects);
        assert_eq!(Config::parse(br#"{"ask_before": "never"}"#).unwrap().approval_policy, ApprovalPolicy::Never);
        let c = Config { approval_policy: ApprovalPolicy::Never, ..Config::default() };
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains(r#""ask_before":"never""#) && !json.contains("ask_every_action"));
        assert_eq!(Config::parse(json.as_bytes()).unwrap(), c);
        assert!(!ApprovalPolicy::Never.requires_approval(&["send".into()]));
        assert!(ApprovalPolicy::Effects.requires_approval(&["send".into()]) && !ApprovalPolicy::Effects.requires_approval(&[]));
        assert!(ApprovalPolicy::Every.requires_approval(&[]));
    }

    #[test]
    fn capture_scope_reads_old_and_new_configs() {
        use crate::agent::Scope;
        assert_eq!(Config::parse(b"{}").unwrap().scope, Scope::Window);
        assert_eq!(Config::parse(br#"{"whole_screen": false}"#).unwrap().scope, Scope::Window);
        assert_eq!(Config::parse(br#"{"whole_screen": true}"#).unwrap().scope, Scope::Displays);
        for scope in Scope::ALL {
            let c = Config { scope, ..Config::default() };
            let json = serde_json::to_string(&c).unwrap();
            assert!(!json.contains("whole_screen"), "{json}");
            assert_eq!(Config::parse(json.as_bytes()).unwrap(), c);
        }
        assert_eq!(Config::parse(br#"{"capture_scope": "auto"}"#).unwrap().scope, Scope::Auto);
    }

    #[test]
    fn keys_go_only_where_they_belong() {
        // Settings win; environment keys are named for one provider.
        let mut c = Config { endpoint: "https://api.anthropic.com/v1/messages".into(), ..Config::default() };
        c.set_api_key(" sk-x ");
        assert_eq!(c.api_key(), ("sk-x".into(), KeySource::Settings));
        let local = Config { endpoint: "http://localhost:11434/v1".into(), ..Config::default() };
        if std::env::var_os("CUBE_API_KEY").is_none() {
            assert_eq!(local.api_key(), (String::new(), KeySource::NotNeeded));
            let custom = Config { endpoint: "https://llm.example.com/v1".into(), ..Config::default() };
            assert_eq!(custom.api_key().1, KeySource::Missing);
        }
        // Older configs have neither field.
        let old = Config::parse(br#"{"model": "x/y"}"#).unwrap();
        assert_eq!((old.endpoint.as_str(), old.api_keys.len(), old.model()), ("", 0, "x/y".to_string()));
    }

    #[test]
    fn settings_only_ignores_the_environment() {
        // Whatever this shell has set, none of it counts.
        let mut c = Config { endpoint: "https://llm.example.com/v1".into(), settings_only: true, ..Config::default() };
        assert_eq!((c.api_key().1, c.model()), (KeySource::Missing, String::new()));
        let said = c.missing_key().unwrap();
        assert!(said.contains("Settings › API key"), "{said}");
        assert_eq!(c.not_ready(), Some(said));
        c.set_api_key("sk-saved");
        assert_eq!((c.api_key(), c.missing_key()), (("sk-saved".into(), KeySource::Settings), None));
        assert!(c.not_ready().is_some_and(|e| e.contains("Settings › Model")));
        c.set_model("my/model");
        assert_eq!(c.not_ready(), None);
        let local = Config { endpoint: "http://localhost:11434/v1".into(), settings_only: true, ..Config::default() };
        assert_eq!(local.missing_key(), None);
    }

    #[test]
    fn each_endpoint_keeps_its_own_key() {
        let a = cube_llm::route::PRESETS[0].url;
        let mut c = Config::default();
        c.set_endpoint(a);
        c.set_api_key("sk-a");
        c.set_endpoint("http://gpu-box:9000/v1");
        c.set_api_key("sk-b");
        assert_eq!(c.api_key(), ("sk-b".into(), KeySource::Settings));
        c.set_endpoint(a);
        assert_eq!(c.api_key().0, "sk-a");
        // Forgetting an added endpoint forgets its key; empty forgets one.
        c.set_endpoint("http://gpu-box:9000/v1");
        assert!(c.delete_endpoint());
        assert_eq!(c.api_keys.keys().collect::<Vec<_>>(), [a]);
        c.set_endpoint(a);
        c.set_api_key(" ");
        assert!(c.api_keys.is_empty());
        // An older config's one key goes to the endpoint it was used with.
        let old = Config::parse(br#"{"endpoint": "https://api.anthropic.com/v1/messages", "api_key": "sk-old"}"#).unwrap();
        assert_eq!(old.api_keys.get("https://api.anthropic.com/v1/messages").map(String::as_str), Some("sk-old"));
        assert!(!serde_json::to_string(&old).unwrap().contains(r#""api_key""#));
    }

    #[test]
    fn each_endpoint_keeps_its_own_model() {
        if std::env::var_os("CUBE_MODEL").is_some() {
            return;
        }
        let [router, anthropic, openai, ..] = cube_llm::route::PRESETS;
        let mut c = Config::default();
        assert_eq!(c.model(), router.model);
        // A provider's usual model until you choose; none where it has none.
        c.set_endpoint(anthropic.url);
        assert_eq!(c.model(), anthropic.model);
        c.set_endpoint(openai.url);
        assert_eq!((c.model(), c.missing_model().is_some()), (String::new(), true));
        c.set_model("gpt-x");
        c.set_endpoint(router.url);
        assert_eq!(c.model(), router.model);
        c.set_endpoint(openai.url);
        assert_eq!(c.model(), "gpt-x");
        // Forgetting an added endpoint forgets its model.
        c.set_endpoint("http://gpu-box:9000/v1");
        c.set_model("local/m");
        assert!(c.delete_endpoint());
        assert!(!c.models.contains_key("http://gpu-box:9000/v1"));
        // An older config's one model goes to the endpoint it was used with.
        let old = Config::parse(br#"{"endpoint": "http://localhost:11434/v1", "model": "qwen"}"#).unwrap();
        assert_eq!(old.models.get("http://localhost:11434/v1").map(String::as_str), Some("qwen"));
        assert!(!serde_json::to_string(&old).unwrap().contains(r#""model""#));
    }

    #[test]
    fn typed_endpoints_are_added_after_the_presets() {
        let n = cube_llm::route::PRESETS.len();
        let mut c = Config::default();
        c.set_endpoint(" http://gpu-box:9000/v1 ");
        c.set_endpoint(cube_llm::route::PRESETS[1].url);
        c.set_endpoint("http://gpu-box:9000/v1");
        assert_eq!(c.added_endpoints, ["http://gpu-box:9000/v1"]);
        assert_eq!((c.endpoints().len(), c.endpoints()[n].as_str()), (n + 1, "http://gpu-box:9000/v1"));
        let back = Config::parse(serde_json::to_string(&c).unwrap().as_bytes()).unwrap();
        assert_eq!(back.added_endpoints, c.added_endpoints);
        // Only the selected one goes; the next added one takes its place,
        // else the one before it.
        c.set_endpoint("http://b/v1");
        c.set_endpoint("http://c/v1");
        c.set_endpoint("http://b/v1");
        assert!(c.delete_endpoint());
        assert_eq!((c.added_endpoints.clone(), c.endpoint.as_str()), (vec!["http://gpu-box:9000/v1".to_string(), "http://c/v1".into()], "http://c/v1"));
        assert!(c.delete_endpoint());
        assert_eq!(c.endpoint, "http://gpu-box:9000/v1");
        assert!(c.delete_endpoint());
        assert_eq!((c.endpoints().len(), c.endpoint.as_str()), (n, cube_llm::route::PRESETS[n - 1].url));
        assert!(!c.delete_endpoint());
        assert_eq!(c.endpoint, cube_llm::route::PRESETS[n - 1].url);
    }

    #[test]
    fn tools_keep_only_changes_and_read_the_old_shell_switch() {
        let mut c = Config::default();
        assert_eq!(c.tools_on(), ["computer", "ask", "idle", "tell", "end"]);
        c.set_tool("idle", false);
        c.set_tool(crate::tools::NAME, true);
        assert_eq!(c.tools_on(), ["computer", "ask", "tell", "end", crate::tools::NAME]);
        let json = serde_json::to_value(&c).unwrap();
        assert_eq!(json["tools"], serde_json::json!({"idle": false, "shell": true}));
        assert!(json.get("code_tools").is_none());
        assert_eq!(Config::parse(json.to_string().as_bytes()).unwrap(), c);
        c.set_tool("idle", true);
        c.set_tool(crate::tools::NAME, false);
        assert!(c.tools.is_empty());
        // Older configs: the shell switch, unless tools already say.
        assert!(Config::parse(br#"{"code_tools": true}"#).unwrap().tool_on(crate::tools::NAME));
        assert!(!Config::parse(br#"{"code_tools": true, "tools": {"shell": false}}"#).unwrap().tool_on(crate::tools::NAME));
        assert_eq!(Config::parse(br#"{"code_tools": false}"#).unwrap(), Config::default());
    }

    #[test]
    fn old_brief_is_read_but_not_written() {
        let c = Config::parse(br#"{"brief": "pick the kindest option"}"#).unwrap();
        assert_eq!(c.legacy_brief.as_deref(), Some("pick the kindest option"));
        assert!(!serde_json::to_string(&c).unwrap().contains("brief"));
    }

    #[test]
    fn debug_mode_is_off_in_releases_unless_asked_for() {
        assert!(debug_mode(None, false) && !debug_mode(None, true));
        assert!(debug_mode(Some(""), false) && !debug_mode(Some(""), true));
        assert!(debug_mode(Some("1"), true) && !debug_mode(Some("0"), false));
    }

    #[test]
    fn two_cubes_keep_each_others_settings() {
        let dir = std::env::temp_dir().join(format!("cube-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let read = || Config::parse(&std::fs::read(&path).unwrap()).unwrap();
        let rule = |name: &str| crate::security::Rule { name: name.into(), pattern: name.into(), ..Default::default() };
        let start = Config { security_rules: vec![rule("old")], ..Config::default() };
        start.save_to(&path, &start).unwrap();
        // Both started from the same settings, and neither reads the other's.
        let mut one = start.clone();
        one.api_keys.insert("https://one/v1".into(), "key one".into());
        one.security_rules.push(rule("one"));
        one.quiet_secs = 3.0;
        one.save_to(&path, &start).unwrap();
        let mut two = start.clone();
        two.api_keys.insert("https://two/v1".into(), "key two".into());
        two.security_rules = vec![rule("two")];
        two.notify = false;
        two.save_to(&path, &start).unwrap();
        let both = read();
        assert_eq!(both.api_keys.values().collect::<Vec<_>>(), ["key one", "key two"]);
        assert_eq!(both.security_rules, [rule("one"), rule("two")]);
        assert_eq!((both.quiet_secs, both.notify), (3.0, false));
        // What one takes back goes, and only that.
        let mut less = one.clone();
        less.api_keys.clear();
        less.save_to(&path, &one).unwrap();
        assert_eq!(read().api_keys.values().collect::<Vec<_>>(), ["key two"]);
        // One that can't be read is kept.
        std::fs::write(&path, "{ \"api_keys\": oops").unwrap();
        less.save_to(&path, &less).unwrap();
        assert!(read() == less && std::fs::read_to_string(dir.join("config.damaged.json")).unwrap().contains("oops"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `alone` goes on without a lock where there are none, so only this
    /// shows that it takes one.
    #[test]
    fn one_cube_at_a_time_changes_the_files() {
        let dir = std::env::temp_dir().join(format!("cube-alone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let one = alone(&dir.join("config.json"));
        let other = std::fs::File::open(dir.join("lock")).unwrap();
        assert!(one.is_some() && matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(one);
        assert!(other.try_lock().is_ok());
        drop(other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_cube_at_a_time_acts() {
        let dir = std::env::temp_dir().join(format!("cube-desk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let one = take_desk_in(&dir);
        assert!(matches!(one, Ok(Some(_))) && take_desk_in(&dir).is_err());
        assert_eq!(who_acts_in(&dir), "another Cube is using the mouse and keyboard", "one from before names nobody");
        note_acting_in(&dir, "mail-search", " reading the invoice list ");
        let says = who_acts_in(&dir);
        assert!(says.starts_with("agent mail-search is using the mouse and keyboard (since ") && says.ends_with("): reading the invoice list"), "{says}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("acting.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(dir.join("acting.json"), r#"{"who":"mail-search","why":"","since":"","pid":0}"#).unwrap();
        assert_eq!(who_acts_in(&dir), "agent mail-search of another Cube is using the mouse and keyboard");
        note_acting_in(&dir, "", "opening the menu");
        drop(one);
        // A Cube that crashed leaves its note, but not the lock.
        assert!(matches!(take_desk_in(&dir), Ok(Some(_))) && dir.join("acting.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_log_rolls_over_once() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("cube-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("audit.jsonl");
        let old = dir.join("audit.1.jsonl");
        // The folder is made on first use.
        writeln!(open_capped(&path, 8).unwrap(), "first").unwrap();
        writeln!(open_capped(&path, 8).unwrap(), "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
        // Full: it becomes the older log, replacing the one before.
        std::fs::write(&old, "oldest\n").unwrap();
        writeln!(open_capped(&path, 8).unwrap(), "third").unwrap();
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "first\nsecond\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "third\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
