//! Model requests: one per turn, streamed but read whole, one tool call or several back.
//!
//! Endpoints: any OpenAI-compatible `/chat/completions` or Anthropic Messages
//! endpoint. `route` reads which from the configured URL's shape (probing a
//! few same-host routes when it's ambiguous), `options` holds the fields you
//! set for each model, `anthropic` translates the request. Ported from Orb's
//! inference layer; see lab notes 21 and 23. A refusal of a field you set is
//! never acted on: its words reach you, and you change the field in
//! Settings › Model. One Cube adds by itself is left out (`refused`).
//!
//! Conversation: `transcript` keeps a run's looks, the model's calls (with
//! the reasoning it streamed) and their results, and builds each request
//! from them (lab 32).
//!
//! Prompt caching: tools and system never change within a run and end in a
//! breakpoint; the transcript only grows, and the look being sent carries the
//! second breakpoint, so each request reads the previous one's write.
//! Anthropic's lookback finds it as long as a turn adds fewer than 20 blocks.
//! After a reply of several calls the look it answered keeps its breakpoint.

pub mod anthropic;
mod circles;
pub mod errors;
pub mod options;
mod refused;
pub mod route;
mod stream;
pub mod transcript;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use base64::prelude::{BASE64_STANDARD, Engine as _};
use serde::Serialize;
use serde_json::{Map, Value, json};

use options::Options;
use refused::Refused;
use route::{Auth, Dialect, Protocol, Route};

/// How long a cache entry should outlive its last use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ttl {
    /// 5 minutes: turns of a task come seconds apart.
    Short,
    /// 1 hour: always-on looks can be minutes apart. Writes cost 2x, not 1.25x.
    Hour,
}

fn cache_control(ttl: Ttl) -> Value {
    match ttl {
        Ttl::Short => json!({"type":"ephemeral"}),
        Ttl::Hour => json!({"type":"ephemeral","ttl":"1h"}),
    }
}

/// The system prompt, ending in a cache breakpoint (it covers the tools too).
pub fn system_message(text: &str, ttl: Ttl) -> Value {
    json!({"role":"system", "content":[{"type":"text", "text":text, "cache_control":cache_control(ttl)}]})
}

/// A screenshot as an `image_url` part, its data URL built in its final buffer.
pub fn image_part(jpeg: &[u8]) -> Value {
    const PREFIX: &str = "data:image/jpeg;base64,";
    let mut url = String::with_capacity(PREFIX.len() + jpeg.len().div_ceil(3) * 4);
    url.push_str(PREFIX);
    BASE64_STANDARD.encode_string(jpeg, &mut url);
    let mut image = json!({"type":"image_url","image_url":{}});
    image["image_url"]["url"] = Value::String(url);
    image
}

/// Where providers put reasoning on an assistant message: llama.cpp reads
/// `reasoning_content`, vLLM `reasoning`, and OpenRouter needs
/// `reasoning_details` to keep signed reasoning valid. A reply's are replayed
/// under the names it came with.
pub const REASONING_FIELDS: [&str; 3] = ["reasoning_content", "reasoning", "reasoning_details"];
/// Cube's own field for Anthropic's thinking blocks (signatures included),
/// replayed as they came; never sent on chat/completions.
pub const ANTHROPIC_THINKING: &str = "anthropic_thinking";

/// Borrow messages directly, including potentially large screenshot URLs.
#[derive(Serialize)]
struct ChatBody<'a> {
    model: &'a str,
    messages: &'a [Value],
    tools: &'a Value,
    #[serde(flatten)]
    fields: serde_json::Map<String, Value>,
}

/// Seen on this endpoint for one model ("" for the whole endpoint). Kept for
/// the life of the client.
#[derive(Clone, Debug, Default)]
struct Facts {
    /// The route that last answered, so later calls skip probing.
    route: Option<Route>,
    /// The cache markers were refused: a 400/422 went away without them.
    cache_markers_refused: bool,
    /// Fields it refused by name, and took the request without.
    refused: Refused,
    /// The model's context in tokens, once asked: None inside if the
    /// endpoint's model list doesn't say.
    context: Option<Option<u64>>,
    /// The model list took too long: it isn't asked for the context before then.
    list_again: Option<Instant>,
    /// The most tokens the model writes in one reply, where that list says.
    output: Option<u64>,
    /// How long its last tool calls took to begin, latest last.
    took: Vec<Duration>,
}

/// A connection silent for this long is dead. There is no limit on a whole
/// reply: while a model thinks or writes a long argument, a stream can hold
/// nothing but a ping every 30 s (lab 73).
const QUIET: Duration = Duration::from_secs(180);
/// A call isn't given up sooner than this, however fast the model usually is.
const PATIENCE: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(20) };
/// Calls remembered to tell a model's pace, and how many it takes.
const PACE: std::ops::RangeInclusive<usize> = 3..=8;

/// How long try number `attempt` may take to begin before it is sent again: a
/// provider now and then never answers (lab 58), and OpenRouter's comments
/// keep the connection from going silent. None: the last try waits for as
/// long as anything comes.
fn patience(took: &[Duration], attempt: u32) -> Option<Duration> {
    let slowest = took.iter().max().filter(|_| took.len() >= *PACE.start());
    (attempt < 3).then(|| slowest.map_or(QUIET, |s| (*s * 4).max(PATIENCE)) * attempt)
}

/// How long a look waits for the model list once the reply is there.
const LIST_GRACE: Duration = Duration::from_secs(3);
/// When a list that took too long is asked for again.
const LIST_AGAIN: Duration = Duration::from_secs(5 * 60);

/// Sent once when a model answers in prose: some endpoints can't force a tool.
const NUDGE: &str = "Answer by calling one of the tools.";

/// The same where words alone are an answer too: there was no usable reply.
const NUDGE_OR_WORDS: &str = "Reply to the user in words, or call one of the tools.";

/// The same for a reply that went in circles (`circles`).
const STRAIGHT_ON: &str = "Your last reply repeated the same passage over and over, so it was stopped and nothing of it was kept. Think briefly this time.";

/// What `Client::prose` is asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Piece {
    /// Of the conversation, to shorten it.
    Summary,
    /// The user's next message, for them to take or leave.
    Message,
}

impl Piece {
    /// Its name in what the model reads.
    fn name(self) -> &'static str {
        match self {
            Piece::Summary => "summary",
            Piece::Message => "message",
        }
    }

    /// Where a tool call is required, what it starts with in the arguments.
    pub(crate) fn mark(self) -> &'static str {
        match self {
            Piece::Summary => "SUMMARY:",
            Piece::Message => "MESSAGE:",
        }
    }

    /// How it is to be answered. `must_call`: the request makes the model
    /// call a tool, as every other does.
    pub(crate) fn how(self, must_call: bool) -> String {
        if must_call {
            format!("Call any one tool, and in one of its text arguments write {} followed by the whole {}. The call isn't run, only read.", self.mark(), self.name())
        } else {
            "Answer in words. No tool calls: none is run now.".into()
        }
    }

    /// Sent once to a reply it isn't in.
    fn again(self, must_call: bool) -> String {
        if must_call { self.how(true) } else { format!("That reply called a tool, which wasn't run. Write the {} itself now, in words, without a tool call.", self.name()) }
    }

    /// It, in a call's arguments.
    fn find(self, args: &Value) -> Option<&str> {
        match args {
            Value::String(s) => s.split_once(self.mark()).map(|(_, s)| s),
            Value::Array(a) => a.iter().find_map(|v| self.find(v)),
            Value::Object(o) => o.values().find_map(|v| self.find(v)),
            _ => None,
        }
    }
}

/// What the retry says to a reply without a call. One that reached its length
/// limit hears so, or it would think as long again under the same limit.
fn nudge(reply: &ToolCall, ask: &str) -> String {
    if !reply.cut_off {
        return ask.into();
    }
    let at = if reply.output_tokens > 0 { format!(" ({} tokens, reasoning included)", reply.output_tokens) } else { String::new() };
    let lost = if reply.text.trim().is_empty() { ", and nothing of it was kept" } else { "" };
    format!("Your last reply reached its length limit{at} before it was complete{lost}. Think briefly this time. {ask}")
}

/// A stop flag's test, as `with_halt` takes it.
type Halt = Arc<dyn Fn() -> bool + Send + Sync>;

/// Who hears the reasoning of a tool call, as `with_thoughts` takes it.
type Thoughts = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// What the thread of an exchange sends back.
enum Came {
    /// A piece of the model's reasoning.
    Thought(String),
    /// How the exchange ended.
    End(Result<(u16, String), ureq::Error>),
}

pub struct Client {
    /// The agent new requests go out on, and its generation. A stopped call
    /// shuts down the agent it used and leaves a fresh one here.
    http: Mutex<(u64, ureq::Agent)>,
    /// As configured: a base URL or a full resource URL.
    pub endpoint: String,
    pub api_key: String,
    pub model: String,
    /// The fields set for this model in Settings.
    pub options: Options,
    /// One id per run: OpenRouter keeps a session on the provider holding its
    /// cache. Without it, routing keys on the first user message, which
    /// carries a new screenshot every turn.
    pub session: String,
    /// What each model was seen to refuse here; "" holds endpoint-wide facts.
    facts: Mutex<HashMap<String, Facts>>,
    /// Set when Cube quits: a call in flight or waiting to retry ends at once.
    abort: Arc<AtomicBool>,
    /// Like `abort`, with its own answer: Cube paused, the task cancelled.
    halt: Option<(Halt, String)>,
    thoughts: Option<Thoughts>,
    /// What to tell the user of a setting that isn't sent as it is, until it is
    /// taken (`take_notice`), and what was told last.
    notice: Mutex<(Option<String>, Option<String>)>,
    /// The HTTP status the last request ended on, if it failed on one, or
    /// `NO_ANSWER` or `IN_CIRCLES` (else 0).
    failed_status: AtomicU16,
}

/// In place of a status: the provider couldn't be reached, or hung up.
const NO_ANSWER: u16 = 1;
/// And when the reply went in circles, asked again too.
const IN_CIRCLES: u16 = 2;

/// What a call answers when it was aborted.
pub const ABORTED: &str = "Model request stopped: Cube is quitting";

/// How often a wait looks at the abort flag.
const SLICE: Duration = Duration::from_millis(100);

/// A fresh session id: process and start time, nothing about the user.
pub fn new_session() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("cube-{}-{t}", std::process::id())
}

/// The most calls of one reply that count. Reads of a dozen files come at once;
/// more than this is a model that lost track.
pub const MOST_CALLS: usize = 16;

/// A call after the first of its reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct More {
    pub name: String,
    pub args: Value,
    /// Its arguments can't be used, so it must not run.
    pub broken: Option<Broken>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Broken {
    /// The reply reached its length limit in this call.
    CutOff,
    /// Not JSON, and why.
    Unreadable(String),
}

/// A reply: its first tool call, those `more` after it, or words alone.
#[derive(Debug, Default)]
pub struct ToolCall {
    /// Empty: the model replied in words alone (`is_words`).
    pub name: String,
    pub args: Value,
    /// What the provider says the call cost (OpenRouter's `usage.cost`);
    /// None where the endpoint doesn't report it.
    pub cost: Option<f64>,
    /// Prompt tokens in all, and how many of them were read from the cache.
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    /// Tokens the model wrote, reasoning included.
    pub output_tokens: u64,
    /// Bytes of the request bodies sent for this call (the screenshots
    /// kept in the conversation go up again with every request).
    pub sent_bytes: usize,
    /// The assistant message to replay: content, reasoning under the names
    /// the provider used, and the calls.
    pub message: Value,
    /// The reasoning as text, where the provider sent it readable.
    pub reasoning: String,
    /// What the model wrote outside the call: text beside it, and the prose
    /// of an answer that came without one.
    pub text: String,
    /// The other calls of the reply, in the order written.
    pub more: Vec<More>,
    /// Calls past `MOST_CALLS`: they are nowhere else here.
    pub dropped: usize,
    /// The reply reached its length limit in this first call, or in its words:
    /// the arguments are missing or incomplete, so the call must not run.
    pub cut_off: bool,
}

impl ToolCall {
    /// A reply in words alone, without a call (`Client::reply`).
    pub fn is_words(&self) -> bool {
        self.name.is_empty()
    }

    /// Every call, in the order written. None for words alone.
    pub fn calls(&self) -> impl Iterator<Item = (&str, &Value)> {
        let first = (!self.is_words()).then_some((self.name.as_str(), &self.args));
        first.into_iter().chain(self.more.iter().map(|m| (m.name.as_str(), &m.args)))
    }

    /// Take the calls of a reply that ended at its length limit, if `cut_off`:
    /// the last one is only half there. False: there are none.
    fn take_calls(&mut self, mut calls: Vec<More>, cut_off: bool) -> bool {
        if let Some(last) = calls.last_mut().filter(|_| cut_off) {
            last.broken = Some(Broken::CutOff);
        }
        self.dropped = calls.len().saturating_sub(MOST_CALLS);
        calls.truncate(MOST_CALLS);
        self.cut_off = cut_off && calls.len() < 2;
        let mut calls = calls.into_iter();
        let first = calls.next();
        let called = first.is_some();
        More { name: self.name, args: self.args, .. } = first.unwrap_or_default();
        self.more = calls.collect();
        called
    }

    /// "1830/4102 tokens cached, 96 out, 412 KB sent" for logs.
    pub fn usage_note(&self) -> String {
        format!("{}/{} tokens cached, {} out, {} KB sent", self.cached_tokens, self.prompt_tokens, self.output_tokens, self.sent_bytes.div_ceil(1024))
    }

    /// Replay both answers as one turn. Only the second reply's reasoning
    /// belongs to the tool call.
    fn prepend_prose(&mut self, prose: &str) {
        let parts = [prose, &self.text];
        self.text = parts.into_iter().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
        self.message["content"] = self.text.clone().into();
    }
}

/// An answer in words (`Client::prose`).
#[derive(Debug)]
pub struct Prose {
    pub text: String,
    pub cost: Option<f64>,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
}

/// Whether the reply ended at a length limit, not where the model meant to.
fn cut_off(v: &Value) -> bool {
    let stop = v["choices"][0]["finish_reason"].as_str().or(v["stop_reason"].as_str()).unwrap_or("");
    matches!(stop, "length" | "max_tokens" | "model_context_window_exceeded")
}

/// A request in flight when the Mac sleeps can hang on a dead connection
/// after wake: time it out and retry instead. Status codes are read by the
/// caller: a refusal's text says what to change.
fn agent(endpoint: &str) -> ureq::Agent {
    cube_http::to(endpoint)
        .timeout_resolve(Some(Duration::from_secs(20)))
        .timeout_connect(Some(Duration::from_secs(20)))
        // Turns can be over ureq's 15 s apart: keep the connection rather
        // than shake hands again. One the server closed meanwhile is noticed
        // before it is used.
        .max_idle_age(Duration::from_secs(60))
        .timeout_per_read(Some(QUIET))
        .timeout_per_write(Some(QUIET))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

impl Client {
    pub fn new(endpoint: &str, api_key: &str, model: &str) -> Self {
        Self {
            http: Mutex::new((0, agent(endpoint.trim()))),
            endpoint: endpoint.trim().to_string(),
            api_key: api_key.trim().to_string(),
            model: model.trim().to_string(),
            options: Options::default(),
            session: new_session(),
            facts: Default::default(),
            abort: Default::default(),
            halt: None,
            thoughts: None,
            notice: Default::default(),
            failed_status: AtomicU16::new(0),
        }
    }

    /// Share an abort flag: once it's set, calls end with `ABORTED` instead
    /// of waiting for a response or a retry.
    pub fn with_abort(mut self, abort: Arc<AtomicBool>) -> Self {
        self.abort = abort;
        self
    }

    /// A client for a call beside this one's: the same endpoint, model and
    /// options, and what was learned about them, on a connection of its own.
    /// Its calls end when this one's do, and once `stop` holds. How they end
    /// says nothing here (`unserved`).
    pub fn beside(&self, stop: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        let halt = self.halt.as_ref().map(|(h, _)| h.clone());
        Self {
            options: self.options.clone(),
            session: self.session.clone(),
            facts: Mutex::new(self.facts.lock().unwrap().clone()),
            ..Self::new(&self.endpoint, &self.api_key, &self.model)
        }
        .with_abort(self.abort.clone())
        .with_halt(move || stop() || halt.as_ref().is_some_and(|h| h()), "Model request stopped: no longer needed")
    }

    /// A second test that ends calls the same way while it holds, answering
    /// `why` (pausing: the call is dropped, Cube goes on later).
    pub fn with_halt(mut self, halt: impl Fn() -> bool + Send + Sync + 'static, why: impl Into<String>) -> Self {
        self.halt = Some((Arc::new(halt), why.into()));
        self
    }

    /// Have `hear` told what the model thinks while it answers a tool call, on
    /// the thread that made the call and never after it returned. None: a
    /// request goes out, and what came for the one before is no part of its reply.
    pub fn with_thoughts(mut self, hear: impl Fn(Option<&str>) + Send + Sync + 'static) -> Self {
        self.thoughts = Some(Arc::new(hear));
        self
    }

    /// What the user should know of the requests since it was last asked: the
    /// provider refused the reasoning effort they set, and got another. Told
    /// once for each change.
    pub fn take_notice(&self) -> Option<String> {
        self.notice.lock().unwrap().0.take()
    }

    /// A request with `fields` was taken: whether it had the effort that is set.
    fn compare_effort(&self, fields: &Map<String, Value>) {
        let set = self.options.reasoning.as_deref().map(str::trim).filter(|s| !s.is_empty() && !refused::effort_is_yours(&self.options.extra));
        let sent = refused::sent_effort(fields, &self.options.extra);
        let news = set.filter(|s| !sent.as_ref().is_some_and(|e| e.eq_ignore_ascii_case(s))).map(|set| {
            let instead = sent.map_or("the provider’s default".into(), |e| format!("“{e}”"));
            format!("{} doesn’t take the reasoning effort “{set}”, so Cube uses {instead}", self.model)
        });
        let mut notice = self.notice.lock().unwrap();
        if notice.1 != news {
            *notice = (news.clone(), news);
        }
    }

    /// Why calls end now, if they do.
    fn stopped(&self) -> Option<&str> {
        if self.abort.load(Ordering::SeqCst) {
            return Some(ABORTED);
        }
        self.halt.as_ref().filter(|(h, _)| h()).map(|(_, why)| why.as_str())
    }

    /// Sleep before a retry, unless stopped.
    fn pause(&self, d: Duration) -> Result<(), String> {
        let end = Instant::now() + d;
        loop {
            if let Some(why) = self.stopped() {
                return Err(why.into());
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(SLICE));
        }
    }

    /// Run one blocking HTTP exchange on its own thread, so a stop needn't
    /// wait for the provider. Stopped, nothing goes out; stopped meanwhile,
    /// its connection is closed and an answer that came is not read. The same
    /// once `give_up` says so of the time waited, which ends as a timeout.
    /// `thought` gets what `send` passes to its own, on this thread: nothing
    /// of an exchange that was given up comes later.
    fn exchange(&self, give_up: impl Fn(Duration) -> bool, thought: impl Fn(&str), send: impl FnOnce(&ureq::Agent, &dyn Fn(&str)) -> Result<(u16, String), ureq::Error> + Send + 'static) -> Result<Result<(u16, String), ureq::Error>, String> {
        if let Some(why) = self.stopped() {
            return Err(why.into());
        }
        let start = Instant::now();
        let (tx, rx) = mpsc::channel();
        let (generation, http) = self.http.lock().unwrap().clone();
        let used = http.clone();
        std::thread::spawn(move || {
            let done = send(&used, &|t| _ = tx.send(Came::Thought(t.into())));
            let _ = tx.send(Came::End(done));
        });
        loop {
            if let Some(why) = self.stopped() {
                self.cut(generation, http);
                return Err(why.into());
            }
            match rx.recv_timeout(SLICE) {
                Ok(Came::Thought(t)) => thought(&t),
                // Stopped as it came: the stop wins, and the connection is done with.
                Ok(Came::End(r)) => return self.stopped().map_or(Ok(r), |why| Err(why.into())),
                Err(mpsc::RecvTimeoutError::Timeout) if give_up(start.elapsed()) => {
                    self.cut(generation, http);
                    return Ok(Err(ureq::Error::Timeout(ureq::Timeout::Global)));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("Model request failed: the request thread stopped".into()),
            }
        }
    }

    /// Close every connection of the agent a stopped call used, so the
    /// provider sees the call go (a local server stops generating, and the
    /// next call needn't queue behind it) and its thread ends (one still
    /// connecting ends at the connect timeout). Calls stopped together share
    /// the agent: it is replaced once.
    fn cut(&self, generation: u64, used: ureq::Agent) {
        let mut http = self.http.lock().unwrap();
        if http.0 == generation {
            *http = (generation + 1, used.config().new_agent());
        }
        drop(http);
        used.shutdown();
    }

    /// Go the way the system's proxy setting says now, if that changed.
    fn follow_proxy(&self) {
        let proxy = cube_http::proxy_to(&self.endpoint);
        let mut http = self.http.lock().unwrap();
        if http.1.config().proxy() != proxy.as_ref() {
            *http = (http.0 + 1, agent(&self.endpoint));
        }
    }

    fn load(&self, model: &str) -> Facts {
        self.facts.lock().unwrap().get(model).cloned().unwrap_or_default()
    }

    /// The model list and the reply can arrive in either order.
    fn update(&self, model: &str, change: impl FnOnce(&mut Facts)) {
        change(self.facts.lock().unwrap().entry(model.to_string()).or_default());
    }

    fn headers(&self, r: &Route, auth: Auth) -> Vec<(&'static str, String)> {
        let mut h = vec![];
        match auth {
            _ if self.api_key.is_empty() => {}
            Auth::Bearer => h.push(("Authorization", format!("Bearer {}", self.api_key))),
            Auth::XApiKey => h.push(("x-api-key", self.api_key.clone())),
        }
        if auth == Auth::XApiKey {
            h.push(("anthropic-version", "2023-06-01".into()));
        }
        h.extend(Dialect::of(&r.url).extra_headers(&self.session));
        h
    }

    /// `max_tokens` where the route requires one and you set none: the most
    /// the model writes, as far as the endpoint's model list said. One that
    /// gives the whole context leaves no room for a conversation.
    fn max_tokens(&self, r: &Route) -> Option<u64> {
        self.needs_maximum(r).then(|| {
            let known = self.load(&self.model);
            known.output.filter(|o| known.context.flatten().is_none_or(|c| *o < c)).unwrap_or(options::MAX_TOKENS)
        })
    }

    fn needs_maximum(&self, r: &Route) -> bool {
        r.protocol == Protocol::Anthropic && self.options.max_tokens.is_none()
    }

    /// The routes to try, best first.
    fn routes(&self) -> Vec<Route> {
        let learned = self.load(&self.model).route.or_else(|| self.load("").route);
        route::candidates(&self.endpoint, learned.as_ref())
    }

    /// Every field of a request on this route besides model, messages and
    /// tools, without the refused ones. `max_tokens` is sent where you set none.
    fn fields(&self, r: &Route, tools: &Value, max_tokens: Option<u64>, refused: &Refused) -> Map<String, Value> {
        let has_tools = tools.as_array().is_some_and(|t| !t.is_empty());
        let mut o = Options { max_tokens: self.options.max_tokens.or(max_tokens), ..self.options.clone() };
        o.reasoning = o.reasoning.and_then(|e| refused.effort(r.protocol, &e).map(String::from));
        let mut fields = o.fields(r.protocol, Dialect::of(&self.endpoint), has_tools);
        if r.protocol == Protocol::OpenAi {
            fields.insert("stream".into(), true.into());
            refused.strip(&mut fields, &o.extra);
        }
        fields
    }

    /// The request body for this route, with or without cache markers.
    /// `fields` are its own (`fields`), `refused` what else to leave out.
    fn body(&self, r: &Route, messages: &[Value], tools: &Value, markers: bool, fields: Map<String, Value>, refused: &Refused) -> Result<Vec<u8>, String> {
        let dialect = Dialect::of(&self.endpoint);
        let encode = |e: serde_json::Error| format!("Could not encode the model request: {e}");
        match r.protocol {
            Protocol::OpenAi => {
                let thinks = |v: &Value| v.get(ANTHROPIC_THINKING).is_some();
                let foreign = messages.iter().any(|m| thinks(m) || m["tool_calls"].as_array().is_some_and(|c| c.iter().any(thinks)));
                let mut messages = if markers && !foreign { Cow::Borrowed(messages) } else { Cow::Owned(for_chat(messages, markers)) };
                if dialect == Dialect::DeepSeek {
                    say_reasoning(messages.to_mut());
                }
                if refused.any_replayed() {
                    refused.strip_replayed(messages.to_mut());
                }
                let messages = &messages;
                serde_json::to_vec(&ChatBody { model: &self.model, messages, tools, fields }).map_err(encode)
            }
            Protocol::Anthropic => {
                let mut body = anthropic::body(&self.model, messages, tools, fields, markers)?;
                body["stream"] = true.into();
                serde_json::to_vec(&body).map_err(encode)
            }
        }
    }

    /// POST, retrying dropped connections. Any HTTP status comes back with
    /// its body, a streamed reply put together. `sent` counts the bytes of
    /// every attempt. A tool call that takes far longer to begin than the
    /// model's last ones is sent again; one that has begun may take its time.
    fn post(&self, r: &Route, auth: Auth, body: Vec<u8>, sent: &mut usize, prose: bool) -> Result<(u16, String), String> {
        let body: Arc<[u8]> = body.into();
        let took = if prose { vec![] } else { self.load(&self.model).took };
        let mut attempt = 0;
        loop {
            attempt += 1;
            let start = Instant::now();
            *sent += body.len();
            let (url, headers, body, protocol) = (r.url.clone(), self.headers(r, auth), body.clone(), r.protocol);
            let begun = Arc::new(OnceLock::new());
            let (seen, limit) = (begun.clone(), patience(&took, attempt));
            let give_up = |waited| limit.is_some_and(|l| waited >= l) && begun.get().is_none();
            let hear = |t: Option<&str>| {
                if let Some(thoughts) = self.thoughts.as_ref().filter(|_| !prose) {
                    thoughts(t);
                }
            };
            hear(None);
            let res = self.exchange(give_up, |t| hear(Some(t)), move |http, thought| {
                let mut req = http.post(&url).header("Content-Type", "application/json");
                for (k, v) in headers {
                    req = req.header(k, v);
                }
                let mut resp = req.send(&body[..])?;
                let status = resp.status().as_u16();
                if status >= 400 {
                    return resp.body_mut().read_to_string().map(|t| (status, t));
                }
                let reply = stream::read(resp.body_mut().as_reader(), protocol, || _ = seen.set(start.elapsed()), thought)?;
                Ok((status, reply))
            })?;
            match res {
                Ok(x) => {
                    if !prose && x.0 < 400 {
                        self.update(&self.model, |Facts { took, .. }| {
                            took.push(begun.get().copied().unwrap_or(start.elapsed()));
                            took.drain(..took.len().saturating_sub(*PACE.end()));
                        });
                    }
                    return Ok(x);
                }
                Err(e) if attempt < 3 => {
                    eprintln!("Model request failed: {e}. Retrying model request.");
                    self.follow_proxy();
                    self.pause(Duration::from_millis(800 * attempt as u64))?;
                }
                Err(e) => {
                    self.failed_status.store(NO_ANSWER, Ordering::Relaxed);
                    return Err(format!("Model request failed: {e}"));
                }
            }
        }
    }

    /// Send until a route answers: retry 429/5xx, swap auth once on a
    /// 401/403 where the route is ambiguous, move to the next route on a
    /// 404/405, leave out a field of Cube's own that is refused by name
    /// (`refused.rs`), lower a refused reasoning effort, and as a last resort drop
    /// the cache markers. But for those two only status codes decide; the provider's words go into the error as
    /// they are.
    /// Ok: the answer, its protocol and the bytes sent for it, retries included.
    /// `prose`: an answer in words, whose time says nothing about a tool call's. It
    /// changes nothing that is sent.
    fn request(&self, messages: &[Value], tools: &Value, prose: bool) -> Result<(Value, Protocol, usize), String> {
        let model = self.model.clone();
        if model.is_empty() {
            return Err("No model is selected. Pick one in Settings.".into());
        }
        self.failed_status.store(0, Ordering::Relaxed);
        let routes = self.routes();
        // Known before the first request, so that every one says the same.
        if matches!(&routes[..], [r] if self.needs_maximum(r)) {
            self.context_tokens();
        }
        let mut markers = !self.load(&model).cache_markers_refused;
        let mut withdrawn = false;
        let mut refused = self.load(&model).refused;
        // The configured URL's own answer: the one to show if no route works.
        let mut first: Option<String> = None;
        let mut sent = 0;
        'routes: for (i, r) in routes.iter().enumerate() {
            let (mut auth, mut auth_retried, mut transient) = (r.auth, false, 0);
            loop {
                let max_tokens = self.max_tokens(r);
                let fields = self.fields(r, tools, max_tokens, &refused);
                let body = self.body(r, messages, tools, markers, fields.clone(), &refused)?;
                let (mut status, text) = self.post(r, auth, body, &mut sent, prose)?;
                if status < 400 {
                    let Ok(v) = serde_json::from_str::<Value>(&text) else {
                        return Err(format!("Could not read the model response: {}", errors::sentence(&text)));
                    };
                    // OpenRouter can answer 200 with an error object, and any
                    // stream can end in one.
                    let Some(e) = v.get("error").filter(|e| !e.is_null()) else {
                        self.compare_effort(&fields);
                        self.update(&model, |f| {
                            f.cache_markers_refused |= withdrawn;
                            f.refused.add(refused);
                            f.route = Some(r.clone());
                        });
                        return Ok((v, r.protocol, sent));
                    };
                    status = e["code"].as_u64().filter(|c| (400..600).contains(c)).unwrap_or(502) as u16;
                }
                if (status == 429 || status >= 500) && transient < 2 {
                    transient += 1;
                    eprintln!("Model provider answered HTTP {status}. Retrying model request.");
                    self.pause(Duration::from_millis(1500 * transient))?;
                    continue;
                }
                if !auth_retried && let Some(other) = route::other_auth(r, status) {
                    (auth, auth_retried) = (other, true);
                    continue;
                }
                if matches!(status, 404 | 405) && i + 1 < routes.len() {
                    eprintln!("Model endpoint probe: {} answered HTTP {status}; trying {}", r.url, routes[i + 1].url);
                    first.get_or_insert_with(|| self.describe(r, status, &text));
                    continue 'routes;
                }
                // Messages refuses more `max_tokens` than the model writes.
                // While probing it was sent before the model list was asked.
                if max_tokens.is_some() && (status == 400 || status == 422) {
                    self.context_tokens();
                    if self.max_tokens(r) != max_tokens {
                        eprintln!("Model recovery: HTTP {status}; retrying with the model's own output limit.");
                        continue;
                    }
                }
                if r.protocol == Protocol::OpenAi
                    && let Some(name) = refused.learn(status, &text, &fields, &self.options.extra, messages)
                {
                    eprintln!("Model recovery: HTTP {status}; retrying without {name}, which it refused.");
                    continue;
                }
                if let Some(level) = refused.learn_effort(Dialect::of(&self.endpoint), status, &text, &fields, &self.options.extra) {
                    eprintln!("Model recovery: HTTP {status}; retrying without the reasoning effort {level}, which it refused.");
                    continue;
                }
                // A strict schema can refuse the markers' shape: learned only
                // if the unmarked retry is accepted.
                if markers && (status == 400 || status == 422) {
                    markers = false;
                    withdrawn = true;
                    eprintln!("Model recovery: HTTP {status}; retrying without cache markers.");
                    continue;
                }
                self.failed_status.store(status, Ordering::Relaxed);
                return Err(match first {
                    Some(f) if matches!(status, 404 | 405) => format!("{f} ({} other routes on this host answered {status} too.)", routes.len() - 1),
                    _ => self.describe(r, status, &text),
                });
            }
        }
        Err(first.unwrap_or_else(|| format!("No route answered at {}", self.endpoint)))
    }

    fn describe(&self, r: &Route, status: u16, text: &str) -> String {
        let said = errors::sentence(&errors::redact(text, &self.api_key));
        let hint = match status {
            401 | 403 if self.api_key.is_empty() => " No API key is set: add one in Settings.",
            401 | 403 => " Check the API key in Settings.",
            402 => " Your account there may be out of credits.",
            404 | 405 => " Check the endpoint URL and the model in Settings.",
            400 | 422 => " Check the model in Settings, or the request options set for it there.",
            _ => "",
        };
        format!("Model provider returned HTTP {status} for {} at {}: {said}.{hint}", self.model, r.url)
    }

    /// Whether the last request was refused for its credentials (HTTP 401 or
    /// 403): asking again with the same key would be refused again.
    pub fn auth_refused(&self) -> bool {
        matches!(self.failed_status.load(Ordering::Relaxed), 401 | 403)
    }

    /// Whether the last request failed because the provider isn't serving
    /// you: it refused the key, the credits ran out, it limits your rate, it
    /// is down, or nothing answered. By status alone: providers differ in
    /// which they answer when (out of credits is 402 at OpenRouter and 429 at
    /// OpenAI), and what to do is the same. Wait, then send it again.
    pub fn unserved(&self) -> bool {
        matches!(self.failed_status.load(Ordering::Relaxed), 401..=403 | 429 | 500..=599 | NO_ANSWER)
    }

    /// Whether it turned you away or wasn't reached, rather than being down itself.
    pub fn turned_away(&self) -> bool {
        self.unserved() && !matches!(self.failed_status.load(Ordering::Relaxed), 500..=599)
    }

    /// For tests of what waits for a provider: as if the last request had
    /// ended on this status.
    #[doc(hidden)]
    pub fn fail_with(&self, status: u16) {
        self.failed_status.store(status, Ordering::Relaxed);
    }

    /// Whether the last request was refused for what is in it (HTTP 400 or
    /// 422): sent again as it is, it is refused again.
    pub fn unaccepted(&self) -> bool {
        matches!(self.failed_status.load(Ordering::Relaxed), 400 | 422)
    }

    /// Whether the last call failed because the model's reply went in circles,
    /// twice: asked the same again, it most likely would once more.
    pub fn went_in_circles(&self) -> bool {
        self.failed_status.load(Ordering::Relaxed) == IN_CIRCLES
    }

    /// One request; the model must answer with a tool call. A model
    /// that answers in prose, or whose reply went in circles, is asked once more.
    pub fn one_tool_call(&self, messages: &[Value], tools: &Value) -> Result<ToolCall, String> {
        self.answer(messages, tools, false)
    }

    /// One request, answered with tool calls or in words alone, whichever
    /// the model chose. Only an empty, cut-off or circling reply is asked for again.
    pub fn reply(&self, messages: &[Value], tools: &Value) -> Result<ToolCall, String> {
        self.answer(messages, tools, true)
    }

    fn answer(&self, messages: &[Value], tools: &Value, words: bool) -> Result<ToolCall, String> {
        let complete = |called: bool, r: &ToolCall| called || words && !r.cut_off && !r.text.trim().is_empty();
        let ask = if words { NUDGE_OR_WORDS } else { NUDGE };
        let (v, protocol, mut sent) = self.request(messages, tools, false)?;
        let circled = stream::went_in_circles(&v);
        let (mut called, mut reply) = parse(&v, protocol)?;
        if circled && !called || !complete(called, &reply) {
            eprintln!("{} answered without {}; asking again.", self.model, if words { "a complete reply" } else { "a tool call" });
            let nudge = if circled { format!("{STRAIGHT_ON} {ask}") } else { nudge(&reply, ask) };
            let mut again = messages.to_vec();
            // Reasoning without text (mostly a reply cut off in it) isn't
            // sent back. Messages accepts it before a user turn, but its docs
            // don't say the model goes on from it; others may refuse it.
            if !reply.text.trim().is_empty() {
                if self.options.drop_reasoning {
                    transcript::strip_reasoning(&mut reply.message);
                }
                again.push(reply.message);
            }
            again.push(json!({"role":"user","content":nudge}));
            let (v, protocol, sent_again) = self.request(&again, tools, false)?;
            if stream::went_in_circles(&v) {
                if circled {
                    self.failed_status.store(IN_CIRCLES, Ordering::Relaxed);
                }
                return Err(format!("{} repeated the same passage over and over, so its reply was stopped", self.model));
            }
            let second;
            (called, second) = parse(&v, protocol)?;
            // A reply that was stopped never got to say what it cost.
            let cost = if circled { second.cost } else { reply.cost.zip(second.cost).map(|(a, b)| a + b) };
            let prose = reply.text;
            reply = ToolCall { cost, output_tokens: reply.output_tokens + second.output_tokens, ..second };
            // Words that broke off are written again in full.
            if !words {
                reply.prepend_prose(&prose);
            }
            sent += sent_again;
        }
        if !called && reply.cut_off {
            return Err(format!("{} reached its output limit before its reply was complete. Check its Max output tokens in Settings.", self.model));
        }
        if !complete(called, &reply) {
            if words {
                return Err(format!("{} sent an empty reply", self.model));
            }
            let text: String = reply.text.chars().take(300).collect();
            return Err(format!("{} answered without a tool call: {text}", self.model));
        }
        Ok(ToolCall { sent_bytes: sent, ..reply })
    }

    /// A summary, or another `piece`, answered in words. It is sent like any look, down to the
    /// tool choice: some providers drop the prompt cache over a difference,
    /// and some refuse `none`. So the model can call a tool all the same,
    /// which isn't run, and is asked once more. Where it has to call one, the
    /// piece is in the call. An answer cut off at the token limit is
    /// refused: its end is missing.
    pub fn prose(&self, piece: Piece, messages: &[Value], tools: &Value) -> Result<Prose, String> {
        let must_call = self.options.must_call();
        let words = |(called, r): &(bool, ToolCall)| match called {
            false => Some(r.text.clone()),
            true if must_call => piece.find(&r.args).map(Into::into),
            true => None,
        };
        let name = piece.name();
        let circled = |v: &Value| stream::went_in_circles(v).then(|| format!("{} repeated the same passage over and over in the {name}, so it was stopped", self.model));
        let (mut v, mut protocol, _) = self.request(messages, tools, true)?;
        if circled(&v).is_some() {
            let mut again = messages.to_vec();
            again.push(json!({"role":"user","content":format!("{STRAIGHT_ON} Write the {name} now. {}", piece.how(must_call))}));
            (v, protocol, _) = self.request(&again, tools, true)?;
            if let Some(why) = circled(&v) {
                return Err(why);
            }
        }
        let mut reply = parse(&v, protocol)?;
        if words(&reply).is_none() && !reply.1.cut_off {
            eprintln!("{} called a tool instead of writing the {name}; asking again.", self.model);
            let mut again = messages.to_vec();
            again.push(json!({"role":"user","content":piece.again(must_call)}));
            let (v, protocol, _) = self.request(&again, tools, true)?;
            if let Some(why) = circled(&v) {
                return Err(why);
            }
            let first = reply.1.cost;
            reply = parse(&v, protocol)?;
            reply.1.cost = first.zip(reply.1.cost).map(|(a, b)| a + b);
        }
        let text = words(&reply);
        let (_, reply) = reply;
        if reply.cut_off {
            return Err(format!("The {name} reached the model’s output limit. Check its Max output tokens in Settings."));
        }
        eprintln!("Wrote a {name}: {}/{} tokens cached, {} out.", reply.cached_tokens, reply.prompt_tokens, reply.output_tokens);
        let Some(text) = text else { return Err(format!("{} called a tool instead of writing the {name}.", self.model)) };
        let text = text.trim().to_string();
        if text.is_empty() {
            return Err(format!("{} returned an empty {name}.", self.model));
        }
        Ok(Prose { text, cost: reply.cost, prompt_tokens: reply.prompt_tokens, cached_tokens: reply.cached_tokens })
    }

    /// Whether calls end now: Cube is quitting, or the halt holds.
    pub fn is_stopped(&self) -> bool {
        self.stopped().is_some()
    }

    /// Only trimming needs the context, so the first look can ask for it
    /// while the model answers, unless the request itself waits for that list.
    /// `words`: a reply in words alone is an answer too (`reply`).
    pub fn call_for_look(&self, messages: &[Value], tools: &Value, words: bool) -> (Result<ToolCall, String>, Option<u64>) {
        if self.load(&self.model).context.is_some() || matches!(&self.routes()[..], [r] if self.needs_maximum(r)) {
            let reply = self.answer(messages, tools, words);
            return (reply, self.load(&self.model).context.flatten());
        }
        let replied: Mutex<Option<Instant>> = Mutex::default();
        std::thread::scope(|s| {
            let context = s.spawn(|| self.context_unless(|| replied.lock().unwrap().is_some_and(|t| t.elapsed() >= LIST_GRACE)));
            let reply = self.answer(messages, tools, words);
            *replied.lock().unwrap() = Some(Instant::now());
            (reply, context.join().unwrap())
        })
    }

    /// Model ids the endpoint lists, sorted. Models an endpoint says can't
    /// take images (OpenRouter lists input modalities) are left out.
    pub fn list_models(&self) -> Result<Vec<String>, String> {
        let (r, data) = self.model_entries(|| false).map_err(|e| e.why)?;
        let dialect = Dialect::of(&r.url);
        let mut ids: Vec<String> = data
            .iter()
            .filter(|m| m["architecture"]["input_modalities"].as_array().is_none_or(|a| a.iter().any(|x| x == "image")))
            .filter_map(|m| m["id"].as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(|id| dialect.normalize_model_id(id))
            .collect();
        ids.sort_by_key(|s| s.to_lowercase());
        ids.dedup();
        Ok(ids)
    }

    /// How many tokens this model's context holds, where the endpoint's
    /// model list says; asked once per model. What a server runs with comes
    /// before what the model takes: llama.cpp's `context_length` is its
    /// training size, often far more than the server holds (`meta.n_ctx`).
    pub fn context_tokens(&self) -> Option<u64> {
        self.context_unless(|| false)
    }

    /// `context_tokens`, given up once `late` says so.
    fn context_unless(&self, late: impl Fn() -> bool) -> Option<u64> {
        let known = self.load(&self.model);
        if let Some(context) = known.context {
            return context;
        }
        if known.list_again.is_some_and(|t| Instant::now() < t) {
            return None;
        }
        let asked = Instant::now();
        let (context, output) = match self.model_entries(late) {
            Ok((r, data)) => {
                let dialect = Dialect::of(&r.url);
                let entry = data.iter().find(|m| m["id"].as_str().is_some_and(|id| dialect.normalize_model_id(id.trim()) == self.model));
                (entry.and_then(context_of), entry.and_then(output_of))
            }
            Err(e) if e.answered => (None, None),
            // Stopped, or the endpoint out of reach: asked again next time. One
            // that hangs would hold up every look, so not at the next.
            Err(_) => {
                if self.stopped().is_none() && asked.elapsed() >= LIST_GRACE {
                    self.update(&self.model, |f| f.list_again = Some(Instant::now() + LIST_AGAIN));
                }
                return None;
            }
        };
        self.update(&self.model, |f| (f.context, f.output) = (Some(context), output));
        context
    }

    /// The endpoint's model list as it answers it, and the route that did.
    /// Walks the same routes as a request and remembers the one that answers.
    /// `late`: no longer worth waiting for.
    fn model_entries(&self, late: impl Fn() -> bool) -> Result<(Route, Vec<Value>), NoList> {
        let learned = self.load("").route;
        let mut seen = std::collections::HashSet::new();
        let mut last = None;
        for r in route::candidates(&self.endpoint, learned.as_ref()) {
            if !seen.insert((r.models_url.clone(), r.auth)) {
                continue;
            }
            // Anthropic pages its list, 20 by default.
            let url = if r.protocol == Protocol::Anthropic {
                format!("{}{}limit=1000", r.models_url, if r.models_url.contains('?') { '&' } else { '?' })
            } else {
                r.models_url.clone()
            };
            let (get, headers) = (url.clone(), self.headers(&r, r.auth));
            let (status, text) = self
                .exchange(|_| late(), |_| {}, move |http, _| {
                    let mut req = http.get(&get).config().timeout_global(Some(Duration::from_secs(20))).build();
                    for (k, v) in headers {
                        req = req.header(k, v);
                    }
                    let mut resp = req.call()?;
                    let status = resp.status().as_u16();
                    resp.body_mut().with_config().limit(64 << 20).read_to_string().map(|t| (status, t))
                })
                .and_then(|r| r.map_err(|e| format!("Could not reach {url}: {e}")))
                .map_err(|why| NoList { why, answered: false })?;
            if status >= 400 {
                last = Some(format!("{url} answered HTTP {status}: {}", errors::sentence(&errors::redact(&text, &self.api_key))));
                continue;
            }
            let Some(data) = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("data").and_then(Value::as_array).cloned()) else {
                last = Some(format!("{url} didn't answer with a model list"));
                continue;
            };
            self.update("", |f| f.route = Some(r.clone()));
            return Ok((r, data));
        }
        Err(NoList { why: last.unwrap_or_else(|| format!("{} didn't answer with a model list", self.endpoint)), answered: true })
    }
}

struct NoList {
    why: String,
    /// False: the call was stopped, or the endpoint is out of reach.
    answered: bool,
}

/// The first of these that is a number above 0.
fn first_count(entry: &Value, pointers: &[&str]) -> Option<u64> {
    pointers.iter().find_map(|p| entry.pointer(p)?.as_u64().filter(|n| *n > 0))
}

/// A model's context in tokens from its model-list entry: what the server
/// runs with (llama.cpp's `meta.n_ctx`, vLLM's `max_model_len`, LM Studio's
/// `loaded_context_length`) before what the model takes (`context_length`,
/// as OpenRouter lists it, `context_window`, `max_input_tokens`). llama.cpp
/// lists its training size as `context_length`; while a model is unloaded
/// its router has no `meta`, but names the `--ctx-size` it will load with.
fn context_of(entry: &Value) -> Option<u64> {
    let running = first_count(entry, &["/meta/n_ctx", "/max_model_len", "/loaded_context_length"]);
    if running.is_some() {
        return running;
    }
    if entry["owned_by"] == "llamacpp" {
        let args = entry["status"]["args"].as_array()?;
        let size = args.windows(2).find(|w| w[0] == "--ctx-size" || w[0] == "-c")?;
        return size[1].as_str()?.parse().ok().filter(|n| *n > 0);
    }
    first_count(entry, &["/context_length", "/context_window", "/max_input_tokens"])
}

/// The most a model writes in one reply, from its model-list entry: Anthropic
/// lists `max_tokens`, OpenRouter `top_provider.max_completion_tokens`.
fn output_of(entry: &Value) -> Option<u64> {
    first_count(entry, &["/max_tokens", "/top_provider/max_completion_tokens"])
}

/// Take these fields off a reply. Anthropic's thinking can also be on a call.
fn remove_replayed(reply: &mut Value, fields: &[&str]) {
    if let Some(o) = reply.as_object_mut() {
        fields.iter().for_each(|k| _ = o.remove(*k));
    }
    for c in reply.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        c.remove(ANTHROPIC_THINKING);
    }
}

/// Messages for chat/completions without Cube's Anthropic field; without
/// `markers`, also as a strict server takes them: no breakpoints, and a
/// system prompt as plain text.
fn for_chat(messages: &[Value], markers: bool) -> Vec<Value> {
    messages
        .iter()
        .map(|m| {
            let mut m = m.clone();
            remove_replayed(&mut m, &[ANTHROPIC_THINKING]);
            if markers {
                return m;
            }
            let system = m["role"] == "system";
            if let Some(parts) = m["content"].as_array_mut() {
                for p in parts.iter_mut() {
                    if let Some(p) = p.as_object_mut() {
                        p.remove("cache_control");
                    }
                }
                if system {
                    let text: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                    let text = text.join("\n\n");
                    m["content"] = Value::String(text);
                }
            }
            m
        })
        .collect()
}

/// An empty `reasoning_content` on every reply that comes without one: another
/// model's, one without reasoning, or with Keep reasoning off (opensky c32dcb3).
fn say_reasoning(messages: &mut [Value]) {
    for m in messages.iter_mut().filter(|m| m["role"] == "assistant") {
        if m.get("reasoning_content").is_none() {
            m["reasoning_content"] = "".into();
        }
    }
}

/// The answer, and whether it calls a tool: if not, `name` and `args` are empty.
fn parse(v: &Value, protocol: Protocol) -> Result<(bool, ToolCall), String> {
    if protocol == Protocol::Anthropic {
        return Ok(anthropic::reply(v));
    }
    let msg = &v["choices"][0]["message"];
    if !msg.is_object() {
        return Err(format!("Could not read the model response: {}", v.to_string().chars().take(300).collect::<String>()));
    }
    let cut_off = cut_off(v);
    // One without a name is no call. Without a first one, there is none.
    let named = |c: &&Value| c["function"]["name"].is_string();
    let all = msg["tool_calls"].as_array().filter(|c| c.first().is_some_and(|c| named(&c)));
    let mut asked: Vec<Value> = all.into_iter().flatten().filter(named).cloned().collect();
    let (n, mut calls) = (asked.len(), vec![]);
    for (i, c) in asked.iter_mut().enumerate() {
        let f = &mut c["function"];
        let (args, broken) = match &f["arguments"] {
            Value::Null => (json!({}), None),
            Value::String(s) if s.trim().is_empty() => (json!({}), None),
            Value::String(s) => match serde_json::from_str(s) {
                Ok(args) => (args, None),
                // Cut off inside the arguments: there is a call, but not what it says.
                Err(_) if cut_off && i + 1 == n => (json!({}), Some(Broken::CutOff)),
                Err(e) if i == 0 => return Err(format!("bad tool arguments: {e}")),
                Err(e) => (json!({}), Some(Broken::Unreadable(e.to_string()))),
            },
            other => (other.clone(), None),
        };
        // Half a JSON object is no call a provider takes back.
        if broken.is_some() || cut_off && i + 1 == n || f["arguments"].as_str().is_none_or(|a| a.trim().is_empty()) {
            f["arguments"] = args.to_string().into();
        }
        calls.push(More { name: f["name"].as_str().unwrap_or_default().into(), args, broken });
        c["type"] = "function".into();
    }
    asked.truncate(MOST_CALLS);
    let usage = &v["usage"];
    let text = msg["content"].as_str().unwrap_or("").to_string();
    // The message as it would be replayed: only the calls that count, their
    // arguments as strings, everything else the provider put on them kept
    // (Gemini signs a call inside it).
    let mut message = json!({"role":"assistant","content":text});
    for k in REASONING_FIELDS {
        if ![Value::Null, "".into(), json!([])].contains(&msg[k]) {
            message[k] = msg[k].clone();
        }
    }
    if !asked.is_empty() {
        message["tool_calls"] = asked.into();
    }
    let reasoning = msg["reasoning_content"].as_str().or(msg["reasoning"].as_str()).unwrap_or("").to_string();
    let mut answer = ToolCall {
        cost: usage["cost"].as_f64(),
        prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
        cached_tokens: usage["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
        output_tokens: usage["completion_tokens"].as_u64().unwrap_or(0),
        message,
        reasoning,
        text,
        ..Default::default()
    };
    Ok((answer.take_calls(calls, cut_off), answer))
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread::JoinHandle;

    use super::*;

    #[test]
    fn screenshot_part_keeps_its_padding() {
        for (jpeg, encoded) in [(&[255][..], "/w=="), (&[255, 216], "/9g="), (&[255, 216, 255], "/9j/")] {
            assert_eq!(image_part(jpeg), json!({"type":"image_url", "image_url":{"url": format!("data:image/jpeg;base64,{encoded}")}}));
        }
        assert_eq!(
            system_message("sys", Ttl::Short)["content"],
            json!([{"type":"text","text":"sys","cache_control":{"type":"ephemeral"}}])
        );
    }

    fn chat(calls: Value, finish: &str) -> Result<ToolCall, String> {
        parse(&json!({"choices":[{"message":{"content":"","reasoning_details":[{"data":"sig"}],"tool_calls":calls},"finish_reason":finish}],"usage":{"cost":0.5}}), Protocol::OpenAi).map(|r| r.1)
    }

    fn asked(id: &str, name: &str, arguments: &str) -> Value {
        json!({"id":id,"function":{"name":name,"arguments":arguments},"extra_content":{"signature":id}})
    }

    #[test]
    fn a_reply_of_several_calls() {
        let r = chat(json!([asked("a", "shell", "{\"command\":\"ls\"}"), asked("b", "idle", ""), asked("c", "tell", "{\"message\":")]), "tool_calls").unwrap();
        assert_eq!(r.calls().map(|(n, a)| (n, a.to_string())).collect::<Vec<_>>(), [("shell", "{\"command\":\"ls\"}".into()), ("idle", "{}".into()), ("tell", "{}".to_string())]);
        assert!(r.more[0].broken.is_none() && matches!(r.more[1].broken, Some(Broken::Unreadable(_))));
        assert_eq!((r.cost, r.dropped, r.cut_off), (Some(0.5), 0, false));
        // Sent back whole: what the provider signed is on each, and JSON in all.
        assert_eq!(r.message["reasoning_details"], json!([{"data":"sig"}]));
        for (c, id) in r.message["tool_calls"].as_array().unwrap().iter().zip(["a", "b", "c"]) {
            assert_eq!((&c["id"], &c["type"], &c["extra_content"]["signature"]), (&json!(id), &json!("function"), &json!(id)));
            assert!(serde_json::from_str::<Value>(c["function"]["arguments"].as_str().unwrap()).unwrap().is_object());
        }
        assert!(chat(json!([asked("a", "shell", "{")]), "tool_calls").unwrap_err().contains("bad tool arguments"), "alone, it is asked for again");
    }

    /// The last call of a reply that reached its limit never counts as whole,
    /// even if it reads as JSON.
    #[test]
    fn a_reply_cut_off_in_a_later_call() {
        for end in ["{\"command\":\"rm -rf /tmp/x", "{}", ""] {
            let one = chat(json!([asked("a", "shell", end)]), "length").unwrap();
            assert!(one.cut_off && one.more.is_empty());
            let two = chat(json!([asked("a", "shell", "{\"command\":\"ls\"}"), asked("b", "shell", end)]), "length").unwrap();
            assert_eq!((two.cut_off, &two.args, &two.more[0].broken), (false, &json!({"command":"ls"}), &Some(Broken::CutOff)));
            assert_eq!(two.message["tool_calls"][1]["function"]["arguments"], "{}");
        }
        let many = chat((0..MOST_CALLS + 3).map(|i| asked(&i.to_string(), "shell", "{}")).collect(), "tool_calls").unwrap();
        assert_eq!((many.dropped, many.calls().count(), many.message["tool_calls"].as_array().unwrap().len()), (3, MOST_CALLS, MOST_CALLS));
    }

    #[test]
    fn context_from_the_model_list() {
        // llama.cpp: the server's context, not the training size.
        for (entry, context) in [
            (json!({"id":"m","owned_by":"llamacpp","context_length":1048576,"meta":{"n_ctx":32768,"n_ctx_train":1048576}}), Some(32768)),
            // Unloaded on llama.cpp's router: the size it will load with, else unknown.
            (json!({"id":"g","owned_by":"llamacpp","context_length":262144,"status":{"value":"unloaded","args":["--port","0","--ctx-size","26384"]}}), Some(26384)),
            (json!({"id":"g","owned_by":"llamacpp","context_length":262144,"status":{"args":[]}}), None),
            (json!({"id":"m","max_model_len":16384}), Some(16384)),
            (json!({"id":"m","context_length":200000}), Some(200000)),
            (json!({"id":"m","meta":{"n_ctx":0}}), None),
        ] {
            assert_eq!(context_of(&entry), context, "{entry}");
        }
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn two_turns_share_one_connection() {
        let (client, server) = stub("/v1", |listener| {
            let mut reader = accept(&listener);
            drop(listener); // Any attempt to open a second connection will fail.
            for turn in 1..=2 {
                let (_, headers, body) = read_request(&mut reader);
                assert!(headers.starts_with("post /v1/chat/completions http/1.1"));
                assert!(headers.contains("content-type: application/json"));
                assert!(headers.contains("authorization: bearer local-test"));
                // OpenRouter's headers go to OpenRouter only.
                assert!(!headers.contains("x-session-id"));
                assert_eq!(
                    body,
                    json!({
                        "model": "test", "messages": [{"role":"user","content":turn.to_string()}], "tools": [],
                        "stream": true, "stream_options": {"include_usage": true},
                        "chat_template_kwargs": {"preserve_thinking": true, "clear_thinking": false}
                    })
                );
                // Streamed or not, the connection is free again after it.
                let head = "HTTP/1.1 200 OK\r\n";
                match (turn, streamed("idle"), tool("idle")) {
                    (1, body, _) => write!(reader.get_mut(), "{head}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len()),
                    (_, _, body) => write!(reader.get_mut(), "{head}Content-Length: {}\r\n\r\n{body}", body.len()),
                }
                .unwrap();
            }
        });
        for turn in 1..=2 {
            let msg = json!({"role":"user","content":turn.to_string()});
            assert_eq!(client.one_tool_call(&[msg], &json!([])).unwrap().name, "idle");
        }
        server.join().unwrap();
    }

    fn test_client(endpoint: String) -> Client {
        let mut c = Client::new(&endpoint, "local-test", "test");
        connect(&mut c, None, Duration::from_secs(3));
        c.session = "s1".into();
        c
    }

    /// Another agent: through `proxy`, and with this limit on one silence.
    fn connect(c: &mut Client, proxy: Option<ureq::Proxy>, quiet: Duration) {
        c.http = Mutex::new((0, ureq::Agent::config_builder().proxy(proxy).timeout_per_read(Some(quiet)).http_status_as_error(false).build().new_agent()));
    }

    /// A client of a server that does what `serve` says, on a thread of its own.
    fn stub<T: Send + 'static>(path: &str, serve: impl FnOnce(TcpListener) -> T + Send + 'static) -> (Client, JoinHandle<T>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = test_client(format!("http://{}{path}", listener.local_addr().unwrap()));
        (client, std::thread::spawn(move || serve(listener)))
    }

    fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        BufReader::new(socket)
    }

    fn answer(to: &mut BufReader<TcpStream>, status: u16, body: &str) {
        write!(to.get_mut(), "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    /// What was asked: request line, lowercased headers, JSON body (Null if none).
    type Seen = Vec<(String, String, Value)>;

    fn read_request(reader: &mut impl std::io::BufRead) -> (String, String, Value) {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).unwrap(), 0);
        }
        let line = head.lines().next().unwrap().to_string();
        let headers = head.to_ascii_lowercase();
        let len = headers.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        (line, headers, if len == 0 { Value::Null } else { serde_json::from_slice(&body).unwrap() })
    }

    /// Answers each request in turn, one connection each.
    fn serve(path: &str, replies: Vec<(u16, String)>) -> (Client, JoinHandle<Seen>) {
        stub(path, |listener| {
            let one = |(status, body): (u16, String)| {
                let mut reader = accept(&listener);
                let asked = read_request(&mut reader);
                answer(&mut reader, status, &body);
                asked
            };
            replies.into_iter().map(one).collect()
        })
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_call_never_answered_is_sent_again() {
        // Silence, and a provider that hangs behind OpenRouter's comments.
        for first_says in ["", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n: OPENROUTER PROCESSING\n\n"] {
            let (c, server) = stub("/v1", |quiet| {
                let mut first = accept(&quiet);
                read_request(&mut first);
                first.get_mut().write_all(first_says.as_bytes()).unwrap();
                let mut second = accept(&quiet);
                read_request(&mut second);
                answer(&mut second, 200, &tool("idle"));
                drop(first);
            });
            c.update("test", |f| f.took = vec![Duration::from_millis(10); 3]);
            let start = Instant::now();
            assert_eq!(c.one_tool_call(&[json!({"role":"user","content":"x"})], &json!([])).unwrap().name, "idle");
            assert!(start.elapsed() < Duration::from_secs(3), "given up before the connection's own limit");
            assert_eq!(c.load("test").took.len(), 4);
            server.join().unwrap();
        }
    }

    /// Each request starts the reasoning over, and only a tool call's is passed on.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn reasoning_is_heard_while_the_model_answers() {
        let thinks = |t: &str| format!("data: {}\n\n", json!({"choices":[{"delta":{"reasoning_content":t}}]}));
        let words = json!({"choices":[{"message":{"content":"Done."}}]}).to_string();
        // The first one breaks off.
        let (c, server) = serve("/v1", vec![(200, thinks("Hm")), (200, thinks("A dia") + &thinks("log.") + &streamed("idle")), (200, thinks("Hm") + &streamed("idle")), (200, words)]);
        let heard = Arc::new(Mutex::new(vec![]));
        let to = heard.clone();
        let c = c.with_thoughts(move |t| to.lock().unwrap().push(t.map(String::from)));
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap().reasoning, "A dialog.");
        let got = std::mem::take(&mut *heard.lock().unwrap());
        assert_eq!(got.iter().map(Option::as_deref).collect::<Vec<_>>(), [None, Some("Hm"), None, Some("A dia"), Some("log.")]);
        assert_eq!(c.prose(Piece::Summary, &turn(), &json!([])).unwrap().text, "Done.");
        assert!(heard.lock().unwrap().is_empty());
        server.join().unwrap();
    }

    /// A VPN program that ends leaves its proxy dead: the next try goes the
    /// way the system says now.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_retry_follows_the_proxy_setting() {
        let gone = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap();
        let (mut c, server) = stub("/v1", |listener| {
            let mut only = accept(&listener);
            read_request(&mut only);
            answer(&mut only, 200, &streamed("idle"));
        });
        connect(&mut c, Some(ureq::Proxy::new(&format!("http://{gone}")).unwrap()), Duration::from_secs(3));
        assert_eq!(c.one_tool_call(&[json!({"role":"user","content":"hi"})], &json!([])).unwrap().name, "idle");
        server.join().unwrap();
    }

    /// However quick the model's last calls were, and past what the
    /// connection allows for one silence.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_that_has_begun_may_take_its_time() {
        let silence = PATIENCE;
        let (mut c, server) = stub("/v1", move |listener| {
            let mut only = accept(&listener);
            drop(listener); // Sent again, it would fail.
            read_request(&mut only);
            let (first, rest) = (json!({"choices":[{"delta":{"content":"So"}}]}), streamed("idle"));
            write!(only.get_mut(), "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: {first}\n\n").unwrap();
            for _ in 0..12 {
                std::thread::sleep(silence / 4);
                only.get_mut().write_all(b": ping\n\n").unwrap();
            }
            only.get_mut().write_all(rest.as_bytes()).unwrap();
        });
        connect(&mut c, None, silence);
        c.update("test", |f| f.took = vec![Duration::from_millis(1); 3]);
        let call = c.one_tool_call(&turn(), &json!([])).unwrap();
        assert_eq!((call.name.as_str(), call.text.as_str()), ("idle", "So"));
        server.join().unwrap();
        assert!(*c.load("test").took.last().unwrap() < silence, "the pace is how long it took to begin");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_broken_stream_is_sent_again() {
        let whole = streamed("idle");
        let half = whole.split_inclusive("\n\n").next().unwrap().to_string();
        let error = json!({"error":{"type":"overloaded_error","message":"Overloaded"}});
        let (c, server) = serve("/v1", vec![(200, half.clone()), (200, format!("{half}data: {error}\n\n")), (200, whole)]);
        let call = c.one_tool_call(&turn(), &json!([])).unwrap();
        assert_eq!((call.name.as_str(), call.args), ("idle", json!({"note":"n"})));
        assert_eq!(server.join().unwrap().len(), 3);
    }

    /// A call to `name` as a chat stream.
    fn streamed(name: &str) -> String {
        let pieces = [json!({"name":name,"arguments":"{\"note\""}), json!({"arguments":":\"n\"}"})];
        let mut out: String = pieces.iter().map(|f| format!("data: {}\n\n", json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":f}]}}]}))).collect();
        out += &format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}));
        out
    }

    fn tool(name: &str) -> String {
        json!({"choices":[{"message":{"tool_calls":[{"function":{"name":name,"arguments":"{}"}}]}}]}).to_string()
    }

    fn turn() -> Vec<Value> {
        transcript::Transcript::new("Goal: g", Ttl::Short).messages(&Client::new("http://x", "", "m"), "sys", &transcript::Look { text: "now".into(), ..Default::default() })
    }

    #[test]
    fn a_refusal_says_whether_waiting_helps() {
        let c = test_client("http://x".into());
        for (statuses, unserved, unaccepted) in [
            (&[0, 404][..], false, false),
            (&[400, 422], false, true),
            (&[401, 402, 403, 429, 500, 503, 529, NO_ANSWER], true, false),
        ] {
            for status in statuses {
                c.fail_with(*status);
                assert_eq!((c.unserved(), c.unaccepted()), (unserved, unaccepted), "{status}");
            }
        }
        let r = route::candidates("http://x/v1", None).remove(0);
        assert!(c.describe(&r, 402, r#"{"error":{"message":"Insufficient credits"}}"#).contains("Insufficient credits. Your account there may be out of credits."));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_refused_request_and_a_server_that_is_gone_are_told_apart() {
        let (c, server) = serve("/v1", vec![(402, "no credits".into()), (400, "bad".into()), (400, "bad without cache markers".into()), (200, tool("idle"))]);
        let ask = || c.one_tool_call(&[json!({"role":"user","content":"x"})], &json!([]));
        assert!(ask().is_err() && c.unserved() && !c.unaccepted(), "out of credits");
        assert!(ask().is_err() && c.unaccepted() && !c.unserved(), "a bad request");
        assert!(ask().is_ok() && !c.unserved() && !c.unaccepted(), "one that works clears it");
        server.join().unwrap();
        assert!(ask().is_err() && c.unserved(), "nobody answers");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn probes_routes_then_remembers_the_one_that_answered() {
        let (c, server) = serve("/proxy", vec![
            (404, "Cannot POST /proxy/chat/completions".into()),
            (404, "Cannot POST /proxy/messages".into()),
            (200, tool("idle")),
            (200, tool("tell")),
        ]);
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap().name, "idle");
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap().name, "tell");
        let seen = server.join().unwrap();
        let lines: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(lines, ["POST /proxy/chat/completions HTTP/1.1", "POST /proxy/messages HTTP/1.1", "POST /v1/chat/completions HTTP/1.1", "POST /v1/chat/completions HTTP/1.1"]);
        assert!(seen[1].1.contains("x-api-key: local-test") && seen[1].1.contains("anthropic-version: 2023-06-01"));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn sends_your_options_and_shows_a_refusal() {
        let refusal = json!({"error":{"message":"Unsupported parameter: 'temperature' is not supported with this model.","param":"temperature"}});
        let (mut c, server) = serve("/v1/chat/completions", vec![(400, refusal.to_string()), (400, refusal.to_string()), (200, tool("idle"))]);
        c.options.temperature = Some(0.2);
        let err = c.one_tool_call(&turn(), &json!([])).unwrap_err();
        assert!(err.contains("HTTP 400") && err.contains("'temperature' is not supported") && err.contains("request options"), "{err}");
        c.options = serde_json::from_value(json!({"reasoning":"low","tool_choice":"auto","extra":{"parallel_tool_calls":false}})).unwrap();
        c.one_tool_call(&turn(), &json!([])).unwrap();
        let seen = server.join().unwrap();
        // You set it: the field stays until you change it.
        assert_eq!((seen[0].2["temperature"].clone(), seen[1].2["temperature"].clone()), (json!(0.2), json!(0.2)));
        let b = &seen[2].2;
        assert!(b.get("temperature").is_none() && b["parallel_tool_calls"] == false);
        assert_eq!((&b["tool_choice"], &b["reasoning_effort"]), (&json!("auto"), &json!("low")));
    }

    /// Down a level for each refusal. What was taken is sent from then on, and
    /// the user hears of it once, and again after setting the refused one anew.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_refused_effort_steps_down_and_is_told() {
        let refusal = |level: &str| (400, json!({"error":{"message":format!("reasoning_effort '{level}' is not supported with this model")}}).to_string());
        let taken = || (200, tool("idle"));
        let (mut c, server) = serve("/v1/chat/completions", vec![refusal("xhigh"), refusal("high"), taken(), taken(), taken(), taken()]);
        let set = |level: &str| Options { reasoning: Some(level.into()), ..Default::default() };
        let told = "test doesn’t take the reasoning effort “xhigh”, so Cube uses “medium”";
        for (level, notice) in [("xhigh", Some(told)), ("xhigh", None), ("low", None), ("xhigh", Some(told))] {
            c.options = set(level);
            c.one_tool_call(&turn(), &json!([])).unwrap();
            assert_eq!(c.take_notice().as_deref(), notice, "{level}");
        }
        let sent: Vec<_> = server.join().unwrap().into_iter().map(|s| s.2["reasoning_effort"].clone()).collect();
        assert_eq!(sent, ["xhigh", "high", "medium", "medium", "low", "medium"]);
    }

    /// Messages: a model without effort is asked once, not level by level.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn an_effort_messages_doesnt_take_is_left_out() {
        let refusal = json!({"error":{"type":"invalid_request_error","message":"This model does not support the effort parameter."}});
        let reply = json!({"content":[{"type":"tool_use","id":"t","name":"idle","input":{}}],"usage":{"input_tokens":5}});
        let (mut c, server) = serve("/v1/messages", vec![(400, refusal.to_string()), (200, reply.to_string())]);
        c.options = Options { reasoning: Some("max".into()), max_tokens: Some(900), ..Default::default() };
        c.one_tool_call(&turn(), &json!([])).unwrap();
        assert!(c.take_notice().is_some_and(|n| n.ends_with("so Cube uses the provider’s default")));
        let seen = server.join().unwrap();
        assert_eq!((&seen[0].2["output_config"], seen[1].2.get("output_config")), (&json!({"effort":"max"}), None));
    }

    /// A strict server names one field of Cube's per refusal. All are left
    /// out from then on, and the cache markers stay.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn leaves_out_its_own_fields_when_refused() {
        let refusal = |name: &str| (400, json!({"error":{"message":format!("property '{name}' is unsupported")}}).to_string());
        let replayed = (400, json!({"error":{"message":"'messages.1' : property 'reasoning' is unsupported"}}).to_string());
        let (mut c, server) = serve("/v1/chat/completions", vec![refusal("chat_template_kwargs"), refusal("stream_options"), replayed, (200, tool("idle")), (200, tool("idle"))]);
        c.options.temperature = Some(0.2);
        let messages = [
            json!({"role":"user","content":[{"type":"text","text":"x","cache_control":{"type":"ephemeral"}}]}),
            json!({"role":"assistant","content":"Hm.","reasoning":"A dialog."}),
            json!({"role":"user","content":"y"}),
        ];
        c.one_tool_call(&messages, &json!([])).unwrap();
        c.one_tool_call(&messages, &json!([])).unwrap();
        let seen = server.join().unwrap();
        assert!(seen[0].2.get("chat_template_kwargs").is_some() && seen[1].2.get("chat_template_kwargs").is_none());
        assert!(seen[1].2.get("stream_options").is_some() && seen[2].2.get("stream_options").is_none());
        assert_eq!(seen[2].2["messages"][1]["reasoning"], "A dialog.");
        for (_, _, b) in &seen[3..] {
            assert!(b.get("chat_template_kwargs").is_none() && b.get("stream_options").is_none() && b["messages"][1].get("reasoning").is_none());
            assert_eq!(b["temperature"], 0.2);
            assert!(b["messages"][0]["content"][0].get("cache_control").is_some());
        }
    }

    /// OpenAI streams some models only to organizations it has verified.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn asks_for_a_reply_in_one_piece_when_it_may_not_stream() {
        let refusal = json!({"error":{"message":"Your organization must be verified to stream this model.","type":"invalid_request_error","param":"stream","code":"unsupported_value"}});
        let (c, server) = serve("/v1/chat/completions", vec![(400, refusal.to_string()), (200, tool("idle")), (200, tool("idle"))]);
        for _ in 0..2 {
            assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap().name, "idle");
        }
        let seen = server.join().unwrap();
        assert_eq!(seen[0].2["stream"], true);
        assert!(seen[1..].iter().all(|(_, _, b)| b.get("stream").is_none() && b.get("stream_options").is_none()));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn the_configured_routes_error_when_none_answers() {
        let (c, server) = serve("/proxy", vec![
            (404, r#"{"error":{"message":"model 'nope' not found"}}"#.into()),
            (404, "Not Found".into()),
            (404, "Not Found".into()),
            (405, "Not Found".into()),
            (404, "Not Found".into()),
        ]);
        let err = c.one_tool_call(&turn(), &json!([])).unwrap_err();
        assert!(err.contains("/proxy/chat/completions") && err.contains("model 'nope' not found") && err.contains("4 other routes"), "{err}");
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn anthropic_route() {
        let reply = json!({"content":[{"type":"tool_use","id":"t","name":"tell","input":{"text":"hi"}}],"usage":{"input_tokens":5,"cache_read_input_tokens":100}});
        let (mut c, server) = serve("/v1/messages", vec![(404, "{}".into()), (200, reply.to_string())]);
        c.options.tool_choice = options::ToolChoice::Auto;
        let call = c.one_tool_call(&turn(), &json!([{"type":"function","function":{"name":"tell","parameters":{"type":"object"}}}])).unwrap();
        assert_eq!((call.name.as_str(), call.args, call.cost, call.prompt_tokens, call.cached_tokens), ("tell", json!({"text":"hi"}), None, 105, 100));
        let seen = server.join().unwrap();
        assert!(seen[0].0.starts_with("GET /v1/models"));
        assert_eq!(seen[1].0, "POST /v1/messages HTTP/1.1");
        assert!(seen[1].1.contains("x-api-key: local-test") && !seen[1].1.contains("authorization"));
        assert_eq!((&seen[1].2["tool_choice"], &seen[1].2["max_tokens"]), (&json!({"type":"auto"}), &json!(options::MAX_TOKENS)), "the list didn't say");
        assert!(seen[1].2.get("temperature").is_none());
        assert_eq!(seen[1].2["system"][0]["cache_control"]["type"], "ephemeral");
    }

    /// From the first request on, and never one of Cube's own.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn messages_gets_the_models_own_maximum() {
        for (listed, sent) in [(700, 700), (300_000, 300_000), (400_000, options::MAX_TOKENS)] {
            let list = json!({"data":[{"id":"test","max_input_tokens":400_000,"max_tokens":listed}]}).to_string();
            let reply = json!({"content":[{"type":"tool_use","id":"t","name":"idle","input":{}}]}).to_string();
            let (mut c, server) = serve("/v1/messages", vec![(200, list), (200, reply.clone()), (200, reply)]);
            let (call, context) = c.call_for_look(&turn(), &json!([]), false);
            assert_eq!((call.unwrap().name.as_str(), context), ("idle", Some(400_000)));
            // Yours comes before it.
            c.options.max_tokens = Some(900);
            c.one_tool_call(&turn(), &json!([])).unwrap();
            let seen = server.join().unwrap();
            assert!(seen[0].0.starts_with("GET /v1/models"));
            assert_eq!((&seen[1].2["max_tokens"], &seen[2].2["max_tokens"]), (&json!(sent), &json!(900)));
        }
    }

    /// Found only by probing, it is sent before the list was asked. The
    /// markers aren't blamed for the refusal, and later requests know.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_model_that_writes_less_gets_its_own_maximum() {
        let refusal = json!({"error":{"message":"max_tokens: too many"}}).to_string();
        let list = json!({"data":[{"id":"test","max_input_tokens":9000,"max_tokens":700}]}).to_string();
        let reply = json!({"content":[{"type":"tool_use","id":"t","name":"idle","input":{}}]}).to_string();
        let (c, server) = serve("/v1", vec![(404, "{}".into()), (400, refusal), (200, list), (200, reply.clone()), (200, reply)]);
        c.one_tool_call(&turn(), &json!([])).unwrap();
        c.one_tool_call(&turn(), &json!([])).unwrap();
        assert_eq!(c.context_tokens(), Some(9000));
        let seen = server.join().unwrap();
        assert!(seen[1].2["max_tokens"].as_u64() > Some(700) && seen[2].0.starts_with("GET /v1/models"));
        for (_, _, body) in &seen[3..] {
            assert_eq!(body["max_tokens"], 700);
            assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
        }
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn unmarked_retry_then_the_providers_words() {
        let (c, server) = serve("/v1/chat/completions", vec![
            (400, r#"{"error":{"message":"messages[0].content: invalid type"}}"#.into()),
            (400, r#"{"error":{"message":"context length exceeded"}}"#.into()),
        ]);
        let err = c.one_tool_call(&turn(), &json!([])).unwrap_err();
        assert!(err.contains("HTTP 400") && err.contains("context length exceeded"), "{err}");
        let seen = server.join().unwrap();
        assert_eq!(seen[1].2["messages"][0]["content"], "sys");
        assert!(!seen[1].2.to_string().contains("cache_control"));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn prose_answer_is_asked_again() {
        let prose = json!({"choices":[{"message":{"content":"I'd idle.","reasoning_content":"Nothing changed."}}],"usage":{"cost":0.001,"completion_tokens":30}});
        let mut call = serde_json::from_str::<Value>(&tool("idle")).unwrap();
        call["usage"] = json!({"cost":0.002,"completion_tokens":12});
        let (c, server) = serve("/v1", vec![(200, prose.to_string()), (200, call.to_string())]);
        let got = c.one_tool_call(&turn(), &json!([])).unwrap();
        assert_eq!((got.name.as_str(), got.cost), ("idle", Some(0.003)));
        assert_eq!((got.message["content"].as_str(), got.text.as_str()), (Some("I'd idle."), "I'd idle."));
        assert!(got.message.get("reasoning_content").is_none());
        let seen = server.join().unwrap();
        assert_eq!(seen[1].2["messages"][2], json!({"role":"assistant","content":"I'd idle.","reasoning_content":"Nothing changed."}));
        assert_eq!(seen[1].2["messages"][3], json!({"role":"user","content":NUDGE}));
        // Both requests count: what was written and what went up.
        assert_eq!(got.output_tokens, 42);
        assert_eq!(got.sent_bytes, seen.iter().map(|s| s.2.to_string().len()).sum::<usize>());
    }

    /// Where words are an answer, one request is enough. Without any, or cut
    /// off in them, the model is asked once more, and what broke off isn't kept.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn words_alone_are_a_reply() {
        let words = |text: &str, finish: &str| json!({"choices":[{"message":{"content":text,"reasoning_content":"Hm."},"finish_reason":finish}],"usage":{"cost":0.001}}).to_string();
        let (c, server) = serve("/v1", vec![(200, words("It is 42.", "stop"))]);
        let got = c.reply(&turn(), &json!([])).unwrap();
        assert_eq!((got.is_words(), got.text.as_str(), got.cost), (true, "It is 42.", Some(0.001)));
        assert_eq!(server.join().unwrap().len(), 1);
        for (text, finish) in [("", "stop"), ("It is", "length")] {
            let (c, server) = serve("/v1", vec![(200, words(text, finish)), (200, words("It is 42.", "stop"))]);
            let got = c.reply(&turn(), &json!([])).unwrap();
            assert_eq!((got.is_words(), got.text.as_str()), (true, "It is 42."));
            let last = server.join().unwrap()[1].2["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
            assert!(last.contains(NUDGE_OR_WORDS) && last.contains("length limit") == (finish == "length"), "{last}");
        }
        let (c, server) = serve("/v1", vec![(200, words("", "stop")), (200, words(" ", "stop"))]);
        assert!(c.reply(&turn(), &json!([])).unwrap_err().contains("empty reply"));
        server.join().unwrap();
    }

    /// The reply is there, the model list never comes: the look goes on, and
    /// the next one doesn't ask for the list again.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_model_list_that_hangs_holds_up_no_look() {
        let (c, server) = stub("/v1", |listener| {
            let (mut held, mut replies) = (vec![], 0);
            while replies < 2 {
                let mut reader = accept(&listener);
                if read_request(&mut reader).0.starts_with("GET") {
                    held.push(reader);
                } else {
                    answer(&mut reader, 200, &tool("idle"));
                    replies += 1;
                }
            }
            held.len()
        });
        for within in [LIST_GRACE + Duration::from_secs(3), LIST_GRACE] {
            let start = Instant::now();
            let (call, context) = c.call_for_look(&turn(), &json!([]), false);
            assert_eq!((call.unwrap().name.as_str(), context), ("idle", None));
            assert!(start.elapsed() < within, "{:?}", start.elapsed());
        }
        assert_eq!(server.join().unwrap(), 1);
    }

    /// Asked the same way again, it would run into the same limit.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_cut_off_before_its_call_hears_so() {
        let cut = |text: &str| json!({"choices":[{"message":{"content":text,"reasoning_content":"First, the"},"finish_reason":"length"}],"usage":{"completion_tokens":30}}).to_string();
        for (text, kept) in [("", false), ("I'll open", true)] {
            let (c, server) = serve("/v1", vec![(200, cut(text)), (200, tool("idle"))]);
            let got = c.one_tool_call(&turn(), &json!([])).unwrap();
            assert_eq!((got.name.as_str(), got.cut_off), ("idle", false));
            let seen = server.join().unwrap();
            let sent = seen[1].2["messages"].as_array().unwrap();
            assert_eq!(sent.iter().any(|m| m["role"] == "assistant"), kept, "reasoning alone isn't sent back");
            let last = sent.last().unwrap();
            assert_eq!(last["role"], "user");
            assert_ne!(last["content"], NUDGE);
        }
    }

    /// The connection is closed, so the server stops, and the model is asked
    /// once more, on both protocols. Twice in a row is an error of its own.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_that_goes_in_circles_is_stopped() {
        let chat = |t: &str| json!({"choices":[{"delta":{"reasoning_content":t}}]});
        let messages = |t: &str| json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":t}});
        for (path, event, again) in [("/v1", &chat as &dyn Fn(&str) -> Value, false), ("/v1/messages", &messages, true)] {
            let line = format!("data: {}\n\n", event("Wait, let me check the button again. "));
            let (mut c, server) = stub(path, move |listener| {
                [true, again].map(|endless| {
                    let mut reader = accept(&listener);
                    let asked = read_request(&mut reader).2;
                    if !endless {
                        answer(&mut reader, 200, &format!("data: {}\n\n{}", json!({"choices":[],"usage":{"cost":0.5}}), streamed("idle")));
                        return asked;
                    }
                    reader.get_mut().set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                    write!(reader.get_mut(), "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").unwrap();
                    let end = loop {
                        if let Err(e) = reader.get_mut().write_all(line.as_bytes()) {
                            break e.kind();
                        }
                    };
                    assert!(!matches!(end, std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut), "it was closed, not just left unread");
                    asked
                })
            });
            // Set, so that Messages doesn't ask for the model list first.
            c.options.max_tokens = Some(1024);
            let got = c.one_tool_call(&turn(), &json!([]));
            assert_eq!(c.went_in_circles(), again);
            assert!(!c.unserved() && !c.unaccepted(), "no reason to wait for the provider");
            match got {
                Ok(call) => assert_eq!((call.name.as_str(), again, call.cost), ("idle", false, Some(0.5)), "what is known of the cost"),
                Err(e) => assert!(again && e.contains("over and over"), "{e}"),
            }
            let asked = server.join().unwrap();
            let last = asked[1]["messages"].as_array().unwrap().last().unwrap().to_string();
            assert!(last.contains(STRAIGHT_ON), "{last}");
            assert!(!asked[1].to_string().contains("check the button"), "nothing of it is sent back");
        }
    }

    #[test]
    fn prose_retry_and_replay_on_messages() {
        let (_, first) = anthropic::reply(&json!({"content":[
            {"type":"thinking","thinking":"First","signature":"one"},
            {"type":"text","text":"Ready."}
        ]}));
        let look = json!({"role":"user","content":"look"});
        let retry = [look.clone(), first.message, json!({"role":"user","content":NUDGE})];
        let body = |msgs: &[Value]| anthropic::body("m", msgs, &json!([]), Default::default(), false).unwrap();
        let b = body(&retry);
        assert_eq!(b["messages"][1], json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"First","signature":"one"},
            {"type":"text","text":"Ready."}
        ]}));
        assert_eq!(b["messages"][2], json!({"role":"user","content":[{"type":"text","text":NUDGE}]}));

        let (_, mut second) = anthropic::reply(&json!({"content":[
            {"type":"thinking","thinking":"Second","signature":"two"},
            {"type":"text","text":"Waiting."},
            {"type":"tool_use","id":"t","name":"idle","input":{}}
        ]}));
        second.prepend_prose(&first.text);
        assert_eq!(second.message["content"], "Ready.\n\nWaiting.");
        assert_eq!(second.text, "Ready.\n\nWaiting.");
        let replay = [look, second.message, json!({"role":"tool","tool_call_id":"t","content":"ok"})];
        assert_eq!(body(&replay)["messages"][1], json!({"role":"assistant","content":[
            {"type":"thinking","thinking":"Second","signature":"two"},
            {"type":"text","text":"Ready.\n\nWaiting."},
            {"type":"tool_use","id":"t","name":"idle","input":{}}
        ]}));
    }

    #[test]
    fn deepseek_gets_reasoning_on_every_reply() {
        let messages = [
            json!({"role":"user","content":"look"}),
            json!({"role":"assistant","content":"","tool_calls":[]}),
            json!({"role":"tool","tool_call_id":"x","content":"ok"}),
            json!({"role":"assistant","content":"","reasoning_content":"A dialog.","tool_calls":[]}),
        ];
        let sent = |endpoint: &str, markers| {
            let c = Client::new(endpoint, "", "m");
            let route = route::candidates(endpoint, None).remove(0);
            let none = Refused::default();
            let body = c.body(&route, &messages, &json!([]), markers, c.fields(&route, &json!([]), None, &none), &none).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()["messages"].clone()
        };
        for markers in [false, true] {
            let m = sent("https://api.deepseek.com", markers);
            assert_eq!((&m[1]["reasoning_content"], &m[3]["reasoning_content"]), (&json!(""), &json!("A dialog.")));
            assert!(m[0].get("reasoning_content").is_none() && m[2].get("reasoning_content").is_none());
            assert_eq!(sent("http://localhost:1234/v1", markers), json!(messages), "other servers get the reply as it was");
        }
    }

    /// The second look carries the first call back with its reasoning, under
    /// the name the server used, and the call's result.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn reasoning_comes_back_on_the_next_request() {
        let first = json!({"choices":[{"message":{"content":null,"reasoning_content":"A dialog is open.",
            "tool_calls":[{"id":"abc","function":{"name":"idle","arguments":"{\"note\":\"n\"}"}}]}}]});
        let (c, server) = serve("/v1", vec![(200, first.to_string()), (200, tool("tell"))]);
        let mut t = transcript::Transcript::new("", Ttl::Short);
        let look = |n: &str| transcript::Look { text: n.into(), ..Default::default() };
        let call = c.one_tool_call(&t.messages(&c, "sys", &look("1")), &json!([])).unwrap();
        assert_eq!(call.reasoning, "A dialog is open.");
        t.push(&c, look("1"), &call);
        t.note("watching");
        c.one_tool_call(&t.messages(&c, "sys", &look("2")), &json!([])).unwrap();
        let seen = server.join().unwrap();
        let m = &seen[1].2["messages"];
        assert_eq!(
            m[2],
            json!({"role":"assistant","content":"","reasoning_content":"A dialog is open.",
                "tool_calls":[{"id":"abc","type":"function","function":{"name":"idle","arguments":"{\"note\":\"n\"}"}}]})
        );
        assert_eq!(m[3], json!({"role":"tool","tool_call_id":"abc","content":"watching"}));
        assert_eq!(m[4]["content"][0]["text"], "2");
    }

    /// The call is there, marked, on both protocols, and what goes back to
    /// the provider is valid.
    #[test]
    fn a_reply_cut_off_inside_its_call_is_marked() {
        let chat = |args: &str, finish: &str| json!({"choices":[{"message":{"tool_calls":[{"id":"a","function":{"name":"shell","arguments":args}}]},"finish_reason":finish}]});
        let half = r#"{"command":"cat > notes.txt <<'E'\nfirst"#;
        let (called, r) = parse(&chat(half, "length"), Protocol::OpenAi).unwrap();
        assert!(called && r.cut_off);
        assert_eq!((r.name.as_str(), &r.args, &r.message["tool_calls"][0]["function"]["arguments"]), ("shell", &json!({}), &json!("{}")));
        assert!(parse(&chat(half, "tool_calls"), Protocol::OpenAi).is_err(), "bad arguments that weren't cut are an error");
        assert!(!parse(&chat("{}", "tool_calls"), Protocol::OpenAi).unwrap().1.cut_off);
        let messages = |stop: &str| json!({"content":[{"type":"tool_use","id":"t","name":"shell","input":{}}],"stop_reason":stop});
        assert!(parse(&messages("max_tokens"), Protocol::Anthropic).unwrap().1.cut_off);
        assert!(!parse(&messages("tool_use"), Protocol::Anthropic).unwrap().1.cut_off);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_summary_is_asked_in_words_and_a_cut_one_is_refused() {
        let words = |finish: &str| json!({"choices":[{"message":{"content":" Opened Notes. "},"finish_reason":finish}],"usage":{"prompt_tokens":900,"cost":0.001}}).to_string();
        let (c, server) = serve("/v1", vec![(200, words("stop")), (200, words("length")), (200, json!({"choices":[{"message":{"content":""}}]}).to_string())]);
        let tools = json!([{"type":"function","function":{"name":"idle","parameters":{"type":"object"}}}]);
        let p = c.prose(Piece::Summary, &turn(), &tools).unwrap();
        assert_eq!((p.text.as_str(), p.prompt_tokens, p.cost), ("Opened Notes.", 900, Some(0.001)));
        assert!(c.prose(Piece::Summary, &turn(), &tools).unwrap_err().contains("Max output tokens"));
        assert!(c.prose(Piece::Summary, &turn(), &tools).unwrap_err().contains("empty summary"));
        assert_eq!(server.join().unwrap()[0].2["tools"], tools);
    }

    /// Whatever a look sends, its summary sends: anything else can cost the
    /// prompt cache, or be refused.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_summary_is_sent_like_a_look() {
        let said = json!({"choices":[{"message":{"content":"Opened Notes."}}],"content":[{"type":"text","text":"Opened Notes."}]}).to_string();
        let called = |args: Value| {
            let chat = json!([{"message":{"tool_calls":[{"id":"a","function":{"name":"tell","arguments":args.to_string()}}]}}]);
            json!({"choices":chat,"content":[{"type":"tool_use","id":"a","name":"tell","input":args}],"usage":{"cost":0.001}}).to_string()
        };
        let tools = json!([{"type":"function","function":{"name":"tell","parameters":{"type":"object"}}}]);
        let extra = json!({"tool_choice":{"type":"any"},"seed":7}).as_object().unwrap().clone();
        for path in ["/v1/chat/completions", "/v1/messages"] {
            for options in [
                Options::default(),
                Options { tool_choice: options::ToolChoice::Off, reasoning: Some("low".into()), ..Default::default() },
                Options { tool_choice: options::ToolChoice::Forced, max_tokens: Some(900), ..Default::default() },
                Options { extra: extra.clone(), ..Default::default() },
            ] {
                let must_call = options.must_call();
                let summary = called(json!({"to":[{"message":"SUMMARY: Opened Notes."}]}));
                let (mut c, server) = serve(path, vec![(200, called(json!({}))), (200, called(json!({"message":"Next."}))), (200, if must_call { summary } else { said.clone() })]);
                c.options = options;
                c.update("test", |f| f.context = Some(None));
                c.one_tool_call(&turn(), &tools).unwrap();
                let p = c.prose(Piece::Summary, &turn(), &tools).unwrap();
                assert_eq!(p.text, "Opened Notes.");
                let mut seen: Vec<Value> = server.join().unwrap().into_iter().map(|s| s.2).collect();
                assert_eq!(seen[1], seen[0], "{path}");
                // The second time too, after what is already there.
                let asked = seen[2]["messages"].as_array_mut().unwrap().pop().unwrap();
                let first = seen[0]["messages"].as_array().unwrap().last().unwrap().clone();
                if path.ends_with("completions") {
                    assert_eq!(seen[2], seen[0]);
                    assert_eq!(asked["content"], Piece::Summary.again(must_call));
                } else {
                    // Messages has one user turn there, with both.
                    assert!(asked["content"].as_array().unwrap().starts_with(first["content"].as_array().unwrap()), "{asked}");
                }
            }
        }
        // A message for the user is asked for the same way, by its own name.
        let (mut c, server) = serve("/v1", vec![(200, called(json!({"message":"MESSAGE: Any gaps left?"})))]);
        c.options.tool_choice = options::ToolChoice::Forced;
        let beside = c.beside(|| false);
        assert_eq!(beside.prose(Piece::Message, &turn(), &tools).unwrap().text, "Any gaps left?");
        assert_eq!(server.join().unwrap()[0].2["tool_choice"], "required");
        assert!(c.beside(|| true).is_stopped() && !c.is_stopped());
        // It won't stop calling tools: no summary, rather than a wrong one.
        let (c, server) = serve("/v1", vec![(200, called(json!({}))), (200, called(json!({})))]);
        let e = c.prose(Piece::Summary, &turn(), &tools).unwrap_err();
        assert!(e.contains("called a tool instead"), "{e}");
        server.join().unwrap();
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn the_first_look_keeps_both_route_and_context() {
        // Either request can arrive first.
        let mut reply: Value = serde_json::from_str(&tool("idle")).unwrap();
        reply["data"] = json!([{"id":"test","context_length":32768}]);
        let (c, server) = serve("/v1", vec![(200, reply.to_string()); 2]);
        let (call, context) = c.call_for_look(&turn(), &json!([]), false);
        assert_eq!((call.unwrap().name.as_str(), context), ("idle", Some(32768)));
        server.join().unwrap();
        assert!(c.load("test").route.is_some());
        assert_eq!(c.context_tokens(), context);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn lists_models_and_keeps_the_route() {
        let list = json!({"data":[
            {"id":"b/vision","architecture":{"input_modalities":["text","image"]}},
            {"id":"a/text-only","architecture":{"input_modalities":["text"]}},
            {"id":"A/plain"}
        ]});
        let (mut c, server) = serve("/v1", vec![(200, list.to_string()), (200, tool("idle")), (200, list.to_string())]);
        assert_eq!(c.list_models().unwrap(), ["A/plain", "b/vision"]);
        c.one_tool_call(&turn(), &json!([])).unwrap();
        // The context is asked once per model, and the list may not say.
        c.model = "A/plain".into();
        assert_eq!((c.context_tokens(), c.context_tokens()), (None, None));
        let seen = server.join().unwrap();
        assert_eq!((seen[0].0.as_str(), seen[1].0.as_str(), seen.len()), ("GET /v1/models HTTP/1.1", "POST /v1/chat/completions HTTP/1.1", 3));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn abort_ends_a_call_the_provider_never_answers() {
        // Take the request, then say nothing.
        let (c, _) = stub("/v1", |listener| {
            let _held = listener.accept();
            std::thread::sleep(Duration::from_secs(10));
        });
        let abort = Arc::new(AtomicBool::new(false));
        let c = c.with_abort(abort.clone());
        let flag = abort.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::SeqCst);
        });
        let t = Instant::now();
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap_err(), ABORTED);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        // Retry sleeps end too.
        assert_eq!(c.pause(Duration::from_secs(5)).unwrap_err(), ABORTED);
    }

    /// A halt ends waits with its own answer, and lifts again; quitting wins over it.
    #[test]
    fn halt_ends_waits_with_its_reason() {
        let (halt, abort) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
        let h = halt.clone();
        let c = test_client("http://localhost:1/v1".into()).with_abort(abort.clone()).with_halt(move || h.load(Ordering::SeqCst), "paused");
        let t = Instant::now();
        assert_eq!(c.pause(Duration::from_secs(5)).unwrap_err(), "paused");
        assert!(t.elapsed() < Duration::from_millis(50));
        abort.store(true, Ordering::SeqCst);
        assert_eq!(c.pause(Duration::from_secs(5)).unwrap_err(), ABORTED);
        halt.store(false, Ordering::SeqCst);
        abort.store(false, Ordering::SeqCst);
        assert!(c.pause(Duration::from_millis(1)).is_ok());
    }

    /// A paused call hangs up on the provider rather than leaving the
    /// request running unread, and the next call goes out on a fresh agent.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_stopped_call_closes_its_connection() {
        use std::io::Read;
        let (hung_up, saw) = mpsc::channel();
        let halt = Arc::new(AtomicBool::new(false));
        let (pause, h) = (halt.clone(), halt.clone());
        let (c, server) = stub("/v1", move |listener| {
            // Take the request, pause once it is in, say nothing, and note
            // when the client hangs up.
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = [0; 1 << 16];
            let closed = loop {
                match socket.read(&mut buf) {
                    Ok(0) => break true,
                    Ok(_) => pause.store(true, Ordering::SeqCst),
                    Err(_) => break false,
                }
            };
            hung_up.send(closed).unwrap();
            // The next call: answered once its request is in.
            let mut next = accept(&listener);
            read_request(&mut next);
            answer(&mut next, 200, &tool("idle"));
        });
        let c = c.with_halt(move || h.load(Ordering::SeqCst), "paused");
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap_err(), "paused");
        assert_eq!(saw.recv_timeout(Duration::from_secs(1)), Ok(true), "the provider saw the call go");
        halt.store(false, Ordering::SeqCst);
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap().name, "idle");
        server.join().unwrap();
    }

    /// Stopped, a call sends nothing, and the model list it didn't get is
    /// asked for again rather than remembered as saying nothing.
    #[test]
    fn a_stopped_call_sends_nothing_and_learns_nothing() {
        let abort = Arc::new(AtomicBool::new(true));
        let c = test_client("http://localhost:1/v1".into()).with_abort(abort.clone());
        let sent = Arc::new(AtomicBool::new(false));
        let s = sent.clone();
        assert_eq!(c.exchange(|_| false, |_| {}, move |_, _| {
            s.store(true, Ordering::SeqCst);
            Ok((200, String::new()))
        })
        .unwrap_err(), ABORTED);
        assert!(!sent.load(Ordering::SeqCst));
        assert_eq!(c.one_tool_call(&turn(), &json!([])).unwrap_err(), ABORTED);
        assert_eq!(c.context_tokens(), None);
        assert!(c.load("test").context.is_none());
        assert!(c.load("").route.is_none());
    }
}
