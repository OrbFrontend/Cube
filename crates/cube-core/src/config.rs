//! Settings for always-on mode, edited in the TUI and kept in config.json
//! under `dir()`: ~/Library/Application Support/Cube on macOS,
//! $XDG_CONFIG_HOME/cube (~/.config/cube) on Linux, %APPDATA%\\Cube on Windows. The
//! conversations are kept next to it (`sessions`): the engine writes those, the TUI this.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::access::Level;
use crate::mcp::Server;
use crate::skills::Mode;
use cube_llm::options::Options;
use cube_llm::route;

/// What a model is for. Each has an endpoint, a model and request options of
/// its own; keys belong to the endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Cube itself.
    Cube,
    /// The background agents: the same as Cube's in whatever you didn't set.
    Agents,
}

impl Role {
    pub const ALL: [Role; 2] = [Role::Cube, Role::Agents];

    /// Its row in Settings.
    pub fn label(self) -> &'static str {
        match self {
            Role::Cube => "Model",
            Role::Agents => "Subagent model",
        }
    }
}

/// Request options by endpoint, then model.
type OptionsBy = BTreeMap<String, BTreeMap<String, Options>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Where model requests go: a base URL (`…/v1`) or a full resource URL
    /// (`…/chat/completions`, `…/messages`). Empty: `CUBE_LLM_URL`, else llama.cpp on this machine.
    pub endpoint: String,
    /// Endpoints you typed, offered after the presets when stepping through them.
    pub added_endpoints: Vec<String>,
    /// A key for each endpoint, by URL. None for the one in use: read from
    /// its usual environment variable (`OPENROUTER_API_KEY`, …), else `CUBE_API_KEY`.
    pub api_keys: BTreeMap<String, String>,
    /// The model for each endpoint, by URL. None for the one in use: `CUBE_MODEL`,
    /// else the provider's usual one (`route::preset`), else you choose.
    pub models: BTreeMap<String, String>,
    /// Where the background agents' requests go. Empty: where Cube's do.
    pub agent_endpoint: String,
    /// The model of the background agents for each endpoint. None for the one
    /// in use: the same as Cube's if that is there too, else the provider's
    /// usual one.
    pub agent_models: BTreeMap<String, String>,
    /// Request options by endpoint, then model: only those that differ from Cube's.
    pub request_options: OptionsBy,
    /// The background agents': only those that differ from `request_options`.
    pub agent_options: OptionsBy,
    /// Tier 3: borrow the real cursor when nothing gentler works.
    pub allow_cursor: bool,
    /// With it on, move the cursor as a hand would (`cube_frame::glide`).
    pub human_cursor: bool,
    /// What Cube looks at, and whether it may change windows itself.
    #[serde(rename = "capture_scope")]
    pub scope: crate::agent::Scope,
    /// Always-on tools turned on or off, by name: only those that differ
    /// from `TOOLS`. One that's on is in the model's schema and allowed.
    pub tools: BTreeMap<String, bool>,
    /// What each MCP server may do without asking, by what it runs
    /// (`cube_mcp::Server::id`): only those that aren't on Ask.
    pub mcp_servers: BTreeMap<String, Level>,
    /// When the model gets each skill, by name: only those that aren't off.
    pub skills: BTreeMap<String, Mode>,
    /// The skills Cube put in place, by name, with a hash of what it wrote
    /// (`skills::Library::ship`).
    pub shipped_skills: BTreeMap<String, String>,
    /// Ask before each shell command where not all they do can be limited
    /// (Windows). Elsewhere `shell_access` alone says what is asked about.
    pub ask_commands: bool,
    /// What shell commands may do: a level for each privilege (`access`).
    pub shell_access: crate::access::Levels,
    /// What is open to them besides.
    pub shell_also: crate::access::Also,
    /// Shell commands run in no sandbox, with all you may do, and ask nothing:
    /// the three above don't count.
    pub yolo: bool,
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
    /// After a reply, have the model write a next message for you to take:
    /// one more call each time.
    pub suggest: bool,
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
    /// The language you talk to Cube in, as a tag ("en", "pt-BR"). Empty, or one
    /// TinyASR has no pack for: whichever it hears.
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
            models: BTreeMap::new(),
            agent_endpoint: String::new(),
            agent_models: BTreeMap::new(),
            request_options: BTreeMap::new(),
            agent_options: BTreeMap::new(),
            allow_cursor: false,
            human_cursor: false,
            scope: Default::default(),
            tools: BTreeMap::new(),
            mcp_servers: BTreeMap::new(),
            skills: BTreeMap::new(),
            shipped_skills: BTreeMap::new(),
            ask_commands: true,
            shell_access: Default::default(),
            shell_also: Default::default(),
            yolo: false,
            quiet_secs: 1.5,
            min_look_secs: 3.0,
            busy_look_secs: 30.0,
            budget_per_hour: 0.50,
            security: BTreeMap::new(),
            security_rules: Vec::new(),
            notify: true,
            suggest: true,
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

/// The always-on tools, in the order the model is given them, and whether
/// each is on until you change it. `agents` stands for three
/// (`subagent::main_tools`). None is needed to write to the user: the
/// model's words do that.
pub const TOOLS: [(&str, bool); 6] =
    [("computer", true), ("ask", true), ("idle", true), (crate::tools::NAME, false), (crate::subagent::TOOL, false), (crate::mcp::NAME, false)];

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
            KeySource::Missing => "No API key: add one in Settings › Model (Tab in cube)".into(),
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| set(&v))
}

/// What a setting says, unless it is blank.
fn set(value: &str) -> Option<String> {
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

/// Keep a value for an endpoint; a blank one is forgotten.
fn put(all: &mut BTreeMap<String, String>, endpoint: String, value: &str) {
    match set(value) {
        None => all.remove(&endpoint),
        Some(v) => all.insert(endpoint, v),
    };
}

impl Config {
    fn env(&self, name: &str) -> Option<String> {
        if self.settings_only { None } else { env(name) }
    }

    /// The endpoint in use: settings, else `CUBE_LLM_URL`, else the default.
    pub fn endpoint(&self) -> String {
        set(&self.endpoint).or_else(|| self.env("CUBE_LLM_URL")).unwrap_or_else(|| route::DEFAULT_ENDPOINT.into())
    }

    /// The endpoint `role` uses.
    pub fn endpoint_of(&self, role: Role) -> String {
        match role {
            Role::Cube => self.endpoint(),
            Role::Agents => set(&self.agent_endpoint).unwrap_or_else(|| self.endpoint()),
        }
    }

    /// The one chosen for it in settings; empty when none is.
    fn chosen(&mut self, role: Role) -> &mut String {
        match role {
            Role::Cube => &mut self.endpoint,
            Role::Agents => &mut self.agent_endpoint,
        }
    }

    /// The endpoints to step through: the presets, then the ones you added.
    pub fn endpoints(&self) -> Vec<String> {
        route::PRESETS.iter().map(|p| p.url.to_string()).chain(self.added_endpoints.iter().cloned()).collect()
    }

    /// Step `role` to the next endpoint, or with `way` -1 the one before. The
    /// background agents' start with none of their own: the same as Cube's.
    pub fn step_endpoint(&mut self, role: Role, way: i32) {
        self.keep_endpoint(role);
        let mut all = self.endpoints();
        let now = if role == Role::Agents {
            all.insert(0, String::new());
            self.agent_endpoint.trim().to_string()
        } else {
            self.endpoint_of(role)
        };
        let next = all.iter().position(|e| *e == now).map_or(0, |i| (i as i32 + way).rem_euclid(all.len() as i32));
        *self.chosen(role) = all.swap_remove(next as usize);
    }

    /// Use an endpoint you typed, keeping it among the ones to step through.
    pub fn set_endpoint(&mut self, role: Role, url: &str) {
        *self.chosen(role) = url.trim().to_string();
        self.keep_endpoint(role);
    }

    /// Keep the endpoint in settings among the ones to step through (older
    /// configs saved one without adding it).
    fn keep_endpoint(&mut self, role: Role) {
        let e = self.chosen(role).trim().to_string();
        if !e.is_empty() && !self.endpoints().contains(&e) {
            self.added_endpoints.push(e);
        }
    }

    /// Forget the endpoint `role` has in settings if it's one you added,
    /// moving to the one that takes its place in the list, else the one
    /// before it. The background agents go back to Cube's. Err: why it stays.
    pub fn delete_endpoint(&mut self, role: Role) -> Result<(), &'static str> {
        let e = self.chosen(role).trim().to_string();
        let Some(i) = self.added_endpoints.iter().position(|x| *x == e) else {
            return Err("Providers can’t be deleted, only URLs you added");
        };
        if role == Role::Agents && self.endpoint() == e {
            return Err("Cube uses this endpoint too. Delete it under Model.");
        }
        self.added_endpoints.remove(i);
        self.api_keys.remove(&e);
        self.models.remove(&e);
        self.agent_models.remove(&e);
        self.request_options.remove(&e);
        self.agent_options.remove(&e);
        if self.agent_endpoint.trim() == e {
            self.agent_endpoint.clear();
        }
        if role == Role::Cube {
            let all = self.endpoints();
            self.endpoint = all[(route::PRESETS.len() + i).min(all.len() - 1)].clone();
        }
        Ok(())
    }

    /// The key in use and where it came from.
    pub fn api_key(&self) -> (String, KeySource) {
        self.key_of(Role::Cube)
    }

    /// The key for `role`'s endpoint. An environment key goes only to the
    /// provider it's named for; `CUBE_API_KEY` to any endpoint, but only the
    /// one Cube uses: another role's can be another company's.
    pub fn key_of(&self, role: Role) -> (String, KeySource) {
        let endpoint = self.endpoint_of(role);
        if let Some(k) = self.api_keys.get(&endpoint).and_then(|k| set(k)) {
            return (k, KeySource::Settings);
        }
        let named = route::preset(&endpoint).map(|p| p.key_var).filter(|v| !v.is_empty());
        for var in named.into_iter().chain((endpoint == self.endpoint()).then_some("CUBE_API_KEY")) {
            if let Some(k) = self.env(var) {
                return (k, KeySource::Env(var));
            }
        }
        (String::new(), if route::is_local(&endpoint) { KeySource::NotNeeded } else { KeySource::Missing })
    }

    /// Save a key for `role`'s endpoint, whoever else uses that; empty forgets it.
    pub fn set_key(&mut self, role: Role, key: &str) {
        let endpoint = self.endpoint_of(role);
        put(&mut self.api_keys, endpoint, key);
    }

    /// The model in use: the one saved for this endpoint, else `CUBE_MODEL`,
    /// else the provider's usual one. Empty: none chosen yet.
    pub fn model(&self) -> String {
        self.model_of(Role::Cube)
    }

    /// The model `role` uses. Empty: none chosen yet.
    pub fn model_of(&self, role: Role) -> String {
        if let Some(m) = self.own_model(role) {
            return m;
        }
        let endpoint = self.endpoint_of(role);
        let usual = || route::preset(&endpoint).map_or("", |p| p.model).to_string();
        match role {
            Role::Cube => self.env("CUBE_MODEL").unwrap_or_else(usual),
            Role::Agents if endpoint == self.endpoint() => self.model(),
            Role::Agents => usual(),
        }
    }

    /// The model you chose for `role` on its endpoint.
    pub fn own_model(&self, role: Role) -> Option<String> {
        let models = match role {
            Role::Cube => &self.models,
            Role::Agents => &self.agent_models,
        };
        models.get(&self.endpoint_of(role)).and_then(|m| set(m))
    }

    /// Save the model for `role`'s endpoint; empty forgets it.
    pub fn set_model(&mut self, role: Role, model: &str) {
        let endpoint = self.endpoint_of(role);
        let models = match role {
            Role::Cube => &mut self.models,
            Role::Agents => &mut self.agent_models,
        };
        put(models, endpoint, model);
    }

    /// The request options for the endpoint and model in use.
    pub fn options(&self) -> Options {
        self.options_of(Role::Cube)
    }

    /// `role`'s request options. The background agents' are what you set for
    /// Cube on the same endpoint and model, until you change theirs.
    pub fn options_of(&self, role: Role) -> Options {
        let (e, m) = (self.endpoint_of(role), self.model_of(role));
        let of = |all: &OptionsBy| all.get(&e).and_then(|o| o.get(&m)).cloned();
        match role {
            Role::Cube => of(&self.request_options).unwrap_or_default(),
            Role::Agents => of(&self.agent_options).or_else(|| of(&self.request_options)).unwrap_or_default(),
        }
    }

    /// Set them for the endpoint and model in use; what would hold anyway is
    /// not kept.
    pub fn set_options(&mut self, role: Role, o: Options) {
        let (e, m) = (self.endpoint_of(role), self.model_of(role));
        let (all, otherwise) = match role {
            Role::Cube => (&mut self.request_options, Options::default()),
            Role::Agents => {
                let cubes = self.request_options.get(&e).and_then(|o| o.get(&m)).cloned();
                (&mut self.agent_options, cubes.unwrap_or_default())
            }
        };
        if o != otherwise {
            all.entry(e).or_default().insert(m, o);
        } else if let Some(models) = all.get_mut(&e) {
            models.remove(&m);
            if models.is_empty() {
                all.remove(&e);
            }
        }
    }

    /// Whether the background agents use what Cube does in every way.
    pub fn agents_follow(&self) -> bool {
        self.agent_endpoint.trim().is_empty() && self.own_model(Role::Agents).is_none() && self.options_of(Role::Agents) == self.options()
    }

    /// Let them: what you set for them on this endpoint goes.
    pub fn follow_cube(&mut self) {
        self.agent_endpoint.clear();
        self.set_model(Role::Agents, "");
        self.set_options(Role::Agents, self.options());
    }

    pub fn client(&self) -> cube_llm::Client {
        self.client_of(Role::Cube)
    }

    /// A client for Cube's model or the background agents'.
    pub fn client_of(&self, role: Role) -> cube_llm::Client {
        let mut c = cube_llm::Client::new(&self.endpoint_of(role), &self.key_of(role).0, &self.model_of(role));
        c.options = self.options_of(role);
        c
    }

    /// What shell commands may do with these settings. `granted`: what you
    /// allowed for the session.
    pub fn access(&self, granted: std::sync::Arc<std::sync::atomic::AtomicBool>) -> crate::access::Access {
        let in_use = [Role::Cube, Role::Agents].map(|r| self.key_of(r).0);
        crate::access::Access {
            levels: if self.yolo { crate::access::Levels::uniform(crate::access::Level::Allow) } else { self.shell_access.clone() },
            also: self.shell_also.clone(),
            asks_each: self.ask_commands && !crate::access::all_limited() && !self.yolo,
            yolo: self.yolo,
            granted,
            works_in: crate::tools::launched(),
            keys: self.api_keys.values().cloned().chain(in_use).chain([self.speech_key.clone()]).filter(|k| !k.trim().is_empty()).collect(),
            ..Default::default()
        }
    }

    /// Whether commands may do the same with `other`.
    pub fn same_access(&self, other: &Self) -> bool {
        self.yolo == other.yolo && self.ask_commands == other.ask_commands && self.shell_access == other.shell_access && self.shell_also == other.shell_also
    }

    /// What a provider can refuse: the endpoint, the key and the model.
    pub(crate) fn line(&self, role: Role) -> (String, String, String) {
        (self.endpoint_of(role), self.key_of(role).0, self.model_of(role))
    }

    /// Why requests can't go out yet: no key for an endpoint that needs one,
    /// or no model chosen.
    pub fn not_ready(&self) -> Option<String> {
        self.not_ready_of(Role::Cube)
    }

    /// The same for `role`'s.
    pub fn not_ready_of(&self, role: Role) -> Option<String> {
        self.missing_key(role).or_else(|| self.missing_model(role))
    }

    /// No key for an endpoint that needs one: what to do about it.
    pub fn missing_key(&self, role: Role) -> Option<String> {
        if self.key_of(role).1 != KeySource::Missing {
            return None;
        }
        let (e, row) = (self.endpoint_of(role), role.label());
        let p = route::preset(&e);
        let page = p.map(|p| p.keys_page).filter(|u| !u.is_empty()).map(|u| format!("{KEYS_PAGE}{u}.")).unwrap_or_default();
        let var = p.map(|p| p.key_var).filter(|v| !v.is_empty()).or((e == self.endpoint()).then_some("CUBE_API_KEY"));
        if self.settings_only {
            // Tasks don't read the environment: say so when the key is there.
            let ignored = var.into_iter().chain(["CUBE_API_KEY"]).find(|v| env(v).is_some());
            return Some(match ignored {
                Some(v) => format!("No API key saved for {e}. Tasks use only Settings, not {v}: save the key in Settings › {row} (Tab in cube)."),
                None => format!("No API key for {e}. Set one in Settings › {row} (Tab in cube).{page}"),
            });
        }
        let var = var.map(|v| format!(", or in {v}")).unwrap_or_default();
        Some(format!("No API key for {e}. Set one in Settings › {row} (Tab){var}.{page}"))
    }

    /// No model chosen for the endpoint (one with no usual model).
    pub fn missing_model(&self, role: Role) -> Option<String> {
        let tab = if self.settings_only { "Tab in cube" } else { "Tab" };
        self.model_of(role).is_empty().then(|| format!("No model chosen for {}. Choose one in Settings › {} ({tab}).", self.endpoint_of(role), role.label()))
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

/// A new folder's path in `settings` (`dir`) for shell commands' temporary
/// files, where no saved session has one. Never one that another Cube gets,
/// also if both start at the same moment: they would share what commands have
/// as `/tmp`, too (`access::private`).
pub fn scratch(settings: &std::path::Path) -> PathBuf {
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    settings.join(format!("work/{}-{}-{n}", crate::clock::now_ms(), std::process::id()))
}

/// Close the settings folder to everyone but you, making it if needed:
/// what Cube saw and did is kept there. Once, as Cube starts.
pub fn make_private() -> Result<(), String> {
    cube_dirs::make_private(&dir()).map_err(|e| format!("{}: {e}", dir().display()))
}

fn path() -> PathBuf {
    dir().join("config.json")
}

/// Whether there are settings that can't be read. `Config::load` takes the
/// defaults then.
pub(crate) fn damaged() -> bool {
    std::fs::read(path()).is_ok_and(|b| Config::parse(&b).is_none())
}

impl Config {
    pub fn load() -> Self {
        std::fs::read(path()).ok().and_then(|b| Self::parse(&b)).unwrap_or_default()
    }

    pub(crate) fn parse(json: &[u8]) -> Option<Self> {
        serde_json::from_slice(json).ok()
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

    /// These settings with what changed from `before` to `after`, and all else as it is.
    pub fn with_changes(&self, before: &Self, after: &Self) -> Self {
        if self == before {
            return after.clone();
        }
        let json = |c: &Self| serde_json::to_value(c).expect("settings are plain data");
        let mut all = json(self);
        carry(&json(before), &json(after), &mut all);
        Self::deserialize(all).unwrap_or_else(|_| after.clone())
    }

    /// For apps: all but the keys, which never leave Cube.
    pub fn without_keys(&self) -> Value {
        let mut all = serde_json::to_value(self).expect("settings are plain data");
        if let Value::Object(o) = &mut all {
            KEYS.iter().for_each(|k| _ = o.remove(*k));
        }
        all
    }

    /// These settings with an app's `change`: the fields to change, at any
    /// depth, with null for one to put back to its default (or, in a map, to
    /// forget). Err: what is wrong with it, without what it says: that can be a key.
    pub fn changed_by(&self, change: &Value) -> Result<Self, String> {
        let Value::Object(fields) = change else { return Err("needs \"settings\": an object with the settings to change".into()) };
        let mut all = serde_json::to_value(self).expect("settings are plain data");
        for (name, to) in fields {
            if all.get(name).is_none() {
                return Err(format!("there is no setting {name:?}"));
            }
            let one = serde_json::json!({ name: to });
            // One at a time, so the error can name it.
            merge(&mut all, &one);
            Self::deserialize(&all).map_err(|e| if KEYS.contains(&name.as_str()) { format!("{name} isn't what Cube expects") } else { format!("{name}: {e}") })?;
        }
        let mut c = Self::deserialize(&all).map_err(|e| e.to_string())?;
        c.settings_only = self.settings_only;
        // Left out where nothing is set, as from the TUI.
        for all in [&mut c.api_keys, &mut c.models, &mut c.agent_models] {
            all.retain(|_, v| !v.trim().is_empty());
        }
        // One that Cube had before and the user had set.
        c.tools.retain(|name, _| TOOLS.iter().any(|t| t.0 == name) || !self.tools.contains_key(name));
        for (name, on) in c.tools.clone() {
            if !TOOLS.iter().any(|t| t.0 == name) {
                return Err(format!("tools: there is no tool {name:?}"));
            }
            c.set_tool(&name, on);
        }
        if c.tools_on().is_empty() {
            return Err("tools: keep at least one on. With none, Cube can't answer a look".into());
        }
        // Which there are is `skills::refused`'s to say.
        c.skills.retain(|_, mode| *mode != Mode::Off);
        for (id, action) in c.security.clone() {
            if !crate::security::BUILTIN.iter().any(|b| b.id == id) {
                return Err(format!("security: there is no rule {id:?}"));
            }
            c.set_builtin_action(&id, action);
        }
        for r in &c.security_rules {
            let wrong = crate::security::pattern_error(&r.pattern).or_else(|| Some(&r.until).filter(|u| !u.is_empty()).and_then(|u| crate::security::pattern_error(u)));
            if let Some(e) = wrong {
                return Err(format!("security_rules: {:?}: {e}", r.name));
            }
        }
        // In the file, what can't be read counts as Block. Here it can be refused.
        if !c.shell_access.notes.is_empty() {
            return Err("shell_access: write, read, network, desktop and env must each be block, ask or allow".into());
        }
        if !c.shell_also.notes.is_empty() {
            return Err("shell_also: write, read, hosts and env must each be a list of strings".into());
        }
        for o in c.request_options.values().chain(c.agent_options.values()).flat_map(BTreeMap::values) {
            if let Some(k) = o.extra.keys().find(|k| cube_llm::options::RESERVED.contains(&k.as_str())) {
                return Err(format!("{k:?} carries the conversation and can't be set in a request's extra fields"));
            }
            if o.context.is_some_and(|n| n < LEAST_CONTEXT) {
                return Err(format!("context must be at least {LEAST_CONTEXT} tokens"));
            }
        }
        for (name, n, most) in [("quiet_secs", c.quiet_secs, HOUR), ("min_look_secs", c.min_look_secs, HOUR), ("busy_look_secs", c.busy_look_secs, HOUR), ("budget_per_hour", c.budget_per_hour, 1e6)] {
            if !(0.0..=most).contains(&n) {
                return Err(format!("{name} must be from 0 to {most}"));
            }
        }
        Role::ALL.iter().for_each(|&r| c.keep_endpoint(r));
        Ok(c)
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

    /// What this MCP server may do. In YOLO mode none asks: commands don't
    /// either, and one could start the same program. Block stays.
    pub fn mcp_level(&self, server: &Server) -> Level {
        match self.mcp_set(server) {
            Level::Ask if self.yolo => Level::Allow,
            level => level,
        }
    }

    /// The same as it is set, whatever YOLO mode makes of it.
    pub fn mcp_set(&self, server: &Server) -> Level {
        match self.mcp_servers.get(&server.base()) {
            Some(Level::Block) => Level::Block,
            _ => self.mcp_servers.get(&server.id()).copied().unwrap_or_default(),
        }
    }

    /// Only a change from Ask is kept. Allow ends when a script of the server's
    /// changes, Block doesn't.
    pub fn set_mcp_level(&mut self, server: &Server, level: Level) {
        let base = server.base();
        self.mcp_servers.retain(|id, _| Server::base_of(id) != base);
        match level {
            Level::Ask => None,
            Level::Allow => self.mcp_servers.insert(server.id(), level),
            Level::Block => self.mcp_servers.insert(base, level),
        };
    }

    /// When the model gets the skill `name`.
    pub fn skill_mode(&self, name: &str) -> Mode {
        self.skills.get(name).copied().unwrap_or_default()
    }

    /// Only one that isn't off is kept.
    pub fn set_skill(&mut self, name: &str, mode: Mode) {
        match mode {
            Mode::Off => self.skills.remove(name),
            _ => self.skills.insert(name.into(), mode),
        };
    }

    /// While you keep using the computer, Cube can look this often: never more
    /// often than `min_look_secs`. None: only in quiet moments.
    pub fn busy_look(&self) -> Option<f64> {
        (self.busy_look_secs > 0.0).then(|| self.busy_look_secs.max(self.min_look_secs))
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

/// The settings that hold keys.
const KEYS: [&str; 2] = ["api_keys", "speech_key"];

/// The longest wait an app can set, in seconds, and the smallest context, in tokens.
const HOUR: f64 = 3600.0;
const LEAST_CONTEXT: u64 = 8000;

/// Make `change` in `to` as JSON Merge Patch (RFC 7396) does: null removes.
fn merge(to: &mut Value, change: &Value) {
    let Value::Object(fields) = change else { return to.clone_from(change) };
    if !to.is_object() {
        *to = Value::Object(Default::default());
    }
    let Value::Object(all) = to else { return };
    for (k, v) in fields {
        if v.is_null() {
            all.remove(k);
        } else {
            merge(all.entry(k).or_insert(Value::Null), v);
        }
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

/// Open files readable only by you.
fn private() -> std::fs::OpenOptions {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut o = std::fs::File::options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// Open a file to add to or to lock: Windows locks none that is open only for
/// appending.
pub(crate) fn lock_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    private().read(true).create(true).append(true).open(path)
}

/// A file this Cube has locked, until it is dropped. Closing it isn't enough:
/// a process that another thread is starting has it open too until it runs its
/// program, and the lock would stay with it that long.
pub(crate) struct Locked(pub(crate) std::fs::File);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Keep other Cubes from changing the files beside `path` until it is dropped.
/// None on a disk without locks: better unguarded than not at all.
fn alone(path: &std::path::Path) -> Option<Locked> {
    let f = lock_file(&path.with_file_name("lock")).ok()?;
    f.lock().ok()?;
    Some(Locked(f))
}

/// Take the mouse and keyboard, which all Cubes with this settings folder
/// share: Err while another has them, None on a disk without locks.
pub(crate) fn take_desk(dir: &std::path::Path) -> Result<Option<Locked>, ()> {
    let Ok(f) = lock_file(&dir.join("acting")) else { return Ok(None) };
    match f.try_lock() {
        Ok(()) => Ok(Some(Locked(f))),
        Err(std::fs::TryLockError::WouldBlock) => Err(()),
        Err(_) => Ok(None),
    }
}

/// Say who has the mouse and keyboard now, and why, for a Cube that finds
/// them taken: `agent` is a subagent's name, empty for the main one. In a file
/// of its own, as Windows lets nobody read a locked one.
pub(crate) fn note_acting(dir: &std::path::Path, agent: &str, why: &str) {
    let note = serde_json::json!({"who": agent, "why": why.trim(), "since": crate::clock::time(crate::clock::now_ms()), "pid": std::process::id()});
    // Others do without it if this fails.
    let _ = write(&dir.join("acting.json"), &note);
}

/// Before the lock goes.
pub(crate) fn forget_acting(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("acting.json"));
}

/// Who has the mouse and keyboard, for the model. Read only while the lock is
/// taken: a file a crash left behind says nothing.
pub(crate) fn who_acts(dir: &std::path::Path) -> String {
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
    let open = || private().create(true).append(true).open(path);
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
    private().write(true).create_new(true).open(path)
}

/// Write JSON atomically, readable only by you: config.json can hold a key.
fn write(path: &std::path::Path, v: &impl Serialize) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = create_private(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    // Else a power cut could leave the name on an empty file (opensky 7308df6).
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Temp;

    /// Where not all is limited, Cube asks before each command until you say otherwise.
    #[test]
    fn commands_without_limits_ask_first() {
        let asks = |json: &[u8]| Config::parse(json).unwrap().access(Default::default()).asks_always();
        let some = !crate::access::all_limited();
        assert_eq!(asks(b"{}"), some);
        assert!(!asks(br#"{"ask_commands": false}"#));
    }

    #[test]
    fn an_app_changes_only_what_it_names() {
        use serde_json::json;
        let mut c = Config::default();
        c.set_key(Role::Cube, "sk-old");
        c.set_model(Role::Cube, "one");
        let e = c.endpoint();
        let to = c.changed_by(&json!({"speak": true, "models": {&e: "two"}, "tools": {"shell": true, "ask": true}, "added_endpoints": ["https://b.example/v1"]})).unwrap();
        assert!(to.speak && to.model() == "two" && to.tool_on(crate::tools::NAME) && to.api_key().0 == "sk-old");
        assert!(!to.tools.contains_key("ask"), "on by default: not kept");
        // Null puts back the default, and forgets a key.
        let to = to.changed_by(&json!({"speak": null, "api_keys": {&e: null}, "endpoint": "https://a.example/v1"})).unwrap();
        assert!(!to.speak && to.api_keys.is_empty());
        assert_eq!(to.added_endpoints, ["https://b.example/v1", "https://a.example/v1"], "one it typed is kept to step through");
        // A tool that Cube no longer has is forgotten, not held against the app.
        let old = Config { tools: [("gone".into(), false)].into(), ..Config::default() };
        let to = old.changed_by(&json!({"speak": true})).unwrap();
        assert!(to.speak && to.tools.is_empty());
    }

    #[test]
    fn an_app_hears_what_is_wrong_and_no_key() {
        use serde_json::json;
        let c = Config::default();
        for (change, says) in [
            (json!([1]), "needs \"settings\""),
            (json!({"speek": true}), "no setting \"speek\""),
            (json!({"speak": "yes"}), "speak: "),
            (json!({"quiet_secs": -1}), "quiet_secs must be"),
            (json!({"busy_look_secs": 1e300}), "busy_look_secs must be"),
            (json!({"capture_scope": "everything"}), "capture_scope: "),
            (json!({"tools": {"hammer": true}}), "no tool \"hammer\""),
            (json!({"tools": {"computer": false, "ask": false, "idle": false}}), "keep at least one on"),
            (json!({"shell_access": {"read": "maybe"}}), "block, ask or allow"),
            (json!({"shell_also": {"hosts": "a.org"}}), "list of strings"),
            (json!({"security": {"nothing": "off"}}), "no rule \"nothing\""),
            (json!({"security_rules": [{"name": "Bad", "pattern": "("}]}), "\"Bad\""),
            (json!({"request_options": {"e": {"m": {"extra": {"messages": []}}}}}), "\"messages\""),
            (json!({"request_options": {"e": {"m": {"context": 10}}}}), "context must be"),
        ] {
            let e = c.changed_by(&change).unwrap_err();
            assert!(e.contains(says), "{change}: {e}");
        }
        for change in [json!({"api_keys": "sk-secret"}), json!({"api_keys": {"e": ["sk-secret"]}}), json!({"speech_key": {"sk-secret": 1}})] {
            let e = c.changed_by(&change).unwrap_err();
            assert!(!e.contains("secret"), "{e}");
        }
        let c = c.changed_by(&json!({"api_keys": {"https://a.example/v1": "sk-secret"}, "speech_key": "sk-secret"})).unwrap();
        assert!(!c.without_keys().to_string().contains("secret"));
    }

    #[test]
    fn changes_from_two_sides_both_stay() {
        let was = Config::default();
        let (app, mine) = (Config { speak: true, ..was.clone() }, Config { yolo: true, ..was.clone() });
        let both = app.with_changes(&was, &mine);
        assert!(both.speak && both.yolo);
    }

    #[test]
    fn keys_go_only_where_they_belong() {
        // Settings win; environment keys are named for one provider.
        let mut c = Config { endpoint: "https://api.anthropic.com/v1/messages".into(), ..Config::default() };
        c.set_key(Role::Cube, " sk-x ");
        assert_eq!(c.api_key(), ("sk-x".into(), KeySource::Settings));
        let local = Config { endpoint: "http://localhost:11434/v1".into(), ..Config::default() };
        if std::env::var_os("CUBE_API_KEY").is_none() {
            assert_eq!(local.api_key(), (String::new(), KeySource::NotNeeded));
            let custom = Config { endpoint: "https://llm.example.com/v1".into(), ..Config::default() };
            assert_eq!(custom.api_key().1, KeySource::Missing);
        }
    }

    #[test]
    fn each_endpoint_keeps_its_own_key() {
        let a = route::PRESETS[0].url;
        let mut c = Config::default();
        c.set_endpoint(Role::Cube, a);
        c.set_key(Role::Cube, "sk-a");
        c.set_endpoint(Role::Cube, "http://gpu-box:9000/v1");
        c.set_key(Role::Cube, "sk-b");
        assert_eq!(c.api_key(), ("sk-b".into(), KeySource::Settings));
        c.set_endpoint(Role::Cube, a);
        assert_eq!(c.api_key().0, "sk-a");
        // Forgetting an added endpoint forgets its key; empty forgets one.
        c.set_endpoint(Role::Cube, "http://gpu-box:9000/v1");
        c.delete_endpoint(Role::Cube).unwrap();
        assert_eq!(c.api_keys.keys().collect::<Vec<_>>(), [a]);
        c.set_endpoint(Role::Cube, a);
        c.set_key(Role::Cube, " ");
        assert!(c.api_keys.is_empty());
    }

    #[test]
    fn debug_mode_is_off_in_releases_unless_asked_for() {
        assert!(debug_mode(None, false) && !debug_mode(None, true));
        assert!(debug_mode(Some(""), false) && !debug_mode(Some(""), true));
        assert!(debug_mode(Some("1"), true) && !debug_mode(Some("0"), false));
    }

    #[test]
    fn two_cubes_keep_each_others_settings() {
        let dir = Temp::new("cube-settings");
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
    }

    /// `alone` goes on without a lock where there are none, so only this
    /// shows that it takes one.
    #[test]
    fn one_cube_at_a_time_changes_the_files() {
        let dir = Temp::made("cube-alone");
        let one = alone(&dir.join("config.json"));
        let other = std::fs::File::open(dir.join("lock")).unwrap();
        assert!(one.is_some() && matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(one);
        assert!(other.try_lock().is_ok());
        drop(other);
    }

    #[test]
    fn one_cube_at_a_time_acts() {
        let dir = Temp::made("cube-desk");
        let one = take_desk(&dir);
        assert!(matches!(one, Ok(Some(_))) && take_desk(&dir).is_err());
        assert_eq!(who_acts(&dir), "another Cube is using the mouse and keyboard", "one from before names nobody");
        note_acting(&dir, "mail-search", " reading the invoice list ");
        let says = who_acts(&dir);
        assert!(says.starts_with("agent mail-search is using the mouse and keyboard (since ") && says.ends_with("): reading the invoice list"), "{says}");
        #[cfg(unix)]
        assert_eq!(crate::testing::mode(&dir.join("acting.json")), 0o600);
        std::fs::write(dir.join("acting.json"), r#"{"who":"mail-search","why":"","since":"","pid":0}"#).unwrap();
        assert_eq!(who_acts(&dir), "agent mail-search of another Cube is using the mouse and keyboard");
        note_acting(&dir, "", "opening the menu");
        drop(one);
        // A Cube that crashed leaves its note, but not the lock.
        assert!(matches!(take_desk(&dir), Ok(Some(_))) && dir.join("acting.json").exists());
    }
}
