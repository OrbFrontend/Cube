//! Secrets in what you write: swapped for the name of a shell variable before
//! the text is logged, saved or sent (`Handle::keep`), wherever it was typed.
//!
//! - `$CUBE_SECRET_GITHUB_TOKEN_7F3K` stands for the value in the conversation,
//!   on disk and in requests. The value is in this process's memory only, so
//!   once Cube has quit the name stands for nothing.
//! - The model is told nothing about them and trusted with nothing. A command
//!   has a value only if it names the variable and you allow that command
//!   (`tools::Tools::approve`); what is allowed for the session doesn't count.
//! - What the model reads goes through `Guard::scrub`, which takes the values
//!   out again: whole, in part, and in the encodings a command has at hand. That
//!   is for accidents. A command you allow can do anything with the value.
//!
//! Finding them: the security rules (known formats), then what the words around
//! it say (`password=`, `Bearer`, `user:…@host`), then what looks random. Hashes
//! in hex and UUIDs look like keys and are mostly commits: they count only when
//! the words say so.

use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::sync::{Arc, LazyLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

use regex::{Match, Regex};
use serde_json::Value;

use crate::security::{Guard, REDACTED, Rule};

const PREFIX: &str = "CUBE_SECRET_";

/// Bytes in a row of a value that count as a part of it.
const PART: usize = 12;

pub struct Secret {
    /// Its variable.
    pub name: String,
    /// What it seems to be: "GitHub token".
    pub what: String,
    value: String,
    /// Shorter than `PART`: how it can be written. Longer ones have `parts`.
    forms: Vec<String>,
    /// Each run of `PART` bytes in it, and in its encodings.
    parts: HashSet<[u8; PART]>,
}

impl Secret {
    /// The variable, as the shell reads it.
    fn reference(&self, then: Option<char>) -> String {
        let scope = if cfg!(windows) { "env:" } else { "" };
        // What follows would be read as more of the name.
        if then.is_some_and(|c| c.is_alphanumeric() || c == '_' || cfg!(windows) && c == ':') { format!("${{{scope}{}}}", self.name) } else { format!("${scope}{}", self.name) }
    }

    fn hidden(&self) -> Hidden {
        Hidden { name: self.name.clone(), what: self.what.clone() }
    }

    pub(crate) fn variable(&self) -> (&str, &str) {
        (&self.name, &self.value)
    }
}

/// The secrets of this Cube. One for the process: its agents, its sessions and
/// every rule that keeps text from the model share it.
struct Vault {
    guard: Arc<Guard>,
    secrets: Vec<Arc<Secret>>,
    /// What you took back: no secrets.
    plain: Vec<String>,
}

/// Read by many at once: with a hundred agents, one text after the other would
/// hold them all up.
static VAULT: LazyLock<RwLock<Vault>> = LazyLock::new(|| RwLock::new(Vault::new(&crate::config::Config::default().rules())));

fn vault() -> RwLockReadGuard<'static, Vault> {
    VAULT.read().unwrap_or_else(|e| e.into_inner())
}

fn change() -> RwLockWriteGuard<'static, Vault> {
    VAULT.write().unwrap_or_else(|e| e.into_inner())
}

/// Find by these rules from now on.
pub fn use_rules(rules: &[Rule]) {
    let guard = Arc::new(Guard::new(rules));
    change().guard = guard;
}

/// The security rules, for text that is about files and not for the model:
/// what an `edits` entry shows of them.
pub(crate) fn guard() -> Arc<Guard> {
    vault().guard.clone()
}

/// One that was hidden: its variable, and what it seems to be.
#[derive(Clone, Debug, PartialEq)]
pub struct Hidden {
    pub name: String,
    pub what: String,
}

/// `text` with its secrets hidden, and what they are.
pub fn hide(text: &str) -> (String, Vec<Hidden>) {
    change().hide(text)
}

/// You undid the hiding of `these`, which happened in the text you are writing:
/// what `text` shows again is no secret, and what has left it is one again.
pub fn take_back(text: &str, these: &[Hidden]) {
    change().take_back(text, these);
}

/// The secrets a command names. Err: a variable that stands for nothing.
pub(crate) fn named(cmd: &str) -> Result<Vec<Arc<Secret>>, String> {
    vault().named(cmd)
}

/// Where `text` has a secret, or a part of one, and whether it is the whole.
pub(crate) fn known(text: &str) -> Vec<(Range<usize>, Option<Arc<Secret>>)> {
    vault().known(text)
}

pub(crate) fn any() -> bool {
    vault().kept().next().is_some()
}

/// `text` with each whole secret as its variable, and with `parts` what is left
/// of others as [redacted]; and whether that was so.
pub(crate) fn scrub(text: &str, parts: bool) -> (String, bool) {
    vault().scrub(text, parts)
}

/// `value`, for a log, with the secrets in its texts hidden: a command can give
/// a file the name of one.
pub(crate) fn clean(value: Value) -> Value {
    fn each(v: &Vault, value: Value) -> Value {
        match value {
            Value::String(s) => Value::String(v.scrub(&s, true).0),
            Value::Array(all) => all.into_iter().map(|one| each(v, one)).collect(),
            Value::Object(all) => all.into_iter().map(|(k, one)| (k, each(v, one))).collect(),
            other => other,
        }
    }
    let v = vault();
    if v.kept().next().is_none() { value } else { each(&v, value) }
}

/// The secrets as an approval shows them.
pub(crate) fn shown(secrets: &[Arc<Secret>]) -> String {
    let one = |s: &Arc<Secret>| format!("{} (${}, {} characters)", crate::tools::visible(&s.what), s.name, s.value.chars().count());
    secrets.iter().map(one).collect::<Vec<_>>().join(", ")
}

impl Vault {
    fn new(rules: &[Rule]) -> Self {
        Self { guard: Arc::new(Guard::new(rules)), secrets: vec![], plain: vec![] }
    }

    fn hide(&mut self, text: &str) -> (String, Vec<Hidden>) {
        let (mut out, mut at, mut what) = (String::with_capacity(text.len()), 0, vec![]);
        for (r, label) in find(&self.guard, text) {
            let value = &text[r.clone()];
            if self.plain.iter().any(|p| flat(p) == flat(value)) {
                continue;
            }
            let s = self.add(value, &label);
            out += &text[at..r.start];
            out += &s.reference(text[r.end..].chars().next());
            at = r.end;
            what.push(s.hidden());
        }
        out += &text[at..];
        // One you wrote before, with nothing around it that says so.
        for (r, whole) in self.known(&out).into_iter().rev() {
            if let Some(s) = whole {
                let then = out[r.end..].chars().next();
                out.replace_range(r, &s.reference(then));
                what.push(s.hidden());
            }
        }
        (out, what)
    }

    fn add(&mut self, value: &str, what: &str) -> Arc<Secret> {
        if let Some(s) = self.secrets.iter().find(|s| s.value == value) {
            return s.clone();
        }
        let name = loop {
            let n = format!("{PREFIX}{}{}", kind(what), tag());
            if !self.secrets.iter().any(|s| s.name == n) {
                break n;
            }
        };
        let (forms, parts) = traces(value);
        let s = Arc::new(Secret { name, what: what.into(), value: value.into(), forms, parts });
        self.secrets.push(s.clone());
        s
    }

    fn take_back(&mut self, text: &str, these: &[Hidden]) {
        let text = flat(text);
        for s in self.secrets.iter().filter(|s| these.iter().any(|h| h.name == s.name)) {
            self.plain.retain(|p| *p != s.value);
            if text.contains(&flat(&s.value)) {
                self.plain.push(s.value.clone());
            }
        }
    }

    /// Those that are secrets: all but what you took back.
    fn kept(&self) -> impl Iterator<Item = &Arc<Secret>> {
        self.secrets.iter().filter(|s| !self.plain.contains(&s.value))
    }

    fn named(&self, cmd: &str) -> Result<Vec<Arc<Secret>>, String> {
        static NAME: LazyLock<Regex> = LazyLock::new(|| re(if cfg!(windows) { r"(?i)(\$\{?(?:env:)?)?\b(CUBE_SECRET_\w+)" } else { r"(\$\{?)?\b(CUBE_SECRET_\w+)" }));
        let mut out: Vec<Arc<Secret>> = vec![];
        for c in NAME.captures_iter(cmd) {
            let name = &c[2];
            match self.secrets.iter().find(|s| if cfg!(windows) { s.name.eq_ignore_ascii_case(name) } else { s.name == name }) {
                Some(s) if out.iter().any(|o| o.name == s.name) => {}
                Some(s) => out.push(s.clone()),
                // Empty, it would make another command: `rm -r /srv/$X`.
                None if c.get(1).is_some() => return Err(format!("${name} has no value. Secrets are forgotten when Cube quits: the user has to paste it again")),
                None => {}
            }
        }
        Ok(out)
    }

    fn known(&self, text: &str) -> Vec<(Range<usize>, Option<Arc<Secret>>)> {
        let mut all: Vec<(Range<usize>, Option<Arc<Secret>>)> = vec![];
        for s in self.kept() {
            // A short one is a word like others: not within a longer word.
            let apart = |r: &Range<usize>| {
                let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                s.value.len() >= PART || !word(text[..r.start].chars().next_back()) && !word(text[r.end..].chars().next())
            };
            let whole = text.match_indices(&s.value).map(|(i, v)| i..i + v.len()).filter(apart);
            all.extend(whole.map(|r| (r, Some(s.clone()))));
            for f in &s.forms {
                all.extend(text.match_indices(f).map(|(i, v)| (i..i + v.len(), None)));
            }
            if s.parts.is_empty() {
                continue;
            }
            let mut run: Option<Range<usize>> = None;
            for (i, w) in text.as_bytes().windows(PART).enumerate() {
                if !s.parts.contains(w) {
                    continue;
                }
                match &mut run {
                    Some(r) if i <= r.end => r.end = i + PART,
                    _ => all.extend(run.replace(i..i + PART).map(|r| (r, None))),
                }
            }
            all.extend(run.map(|r| (r, None)));
        }
        for (r, whole) in &mut all {
            *r = text.floor_char_boundary(r.start)..text.ceil_char_boundary(r.end);
            if whole.is_none() {
                // What is left of it at the ends is too short to be known.
                let more = |c: &u8| c.is_ascii_alphanumeric() || b"+/_=-%".contains(c);
                r.start -= text.as_bytes()[..r.start].iter().rev().take(PART - 1).take_while(|c| more(c)).count();
                r.end += text.as_bytes()[r.end..].iter().take(PART - 1).take_while(|c| more(c)).count();
            }
        }
        // Where they overlap, the whole one, with what sticks out of it.
        all.sort_by_key(|(r, s)| (r.start, s.is_none(), std::cmp::Reverse(r.end)));
        let mut out: Vec<(Range<usize>, Option<Arc<Secret>>)> = vec![];
        for (r, s) in all {
            match out.last_mut() {
                Some((o, was)) if r.start < o.end => {
                    if r.end > o.end {
                        o.end = r.end;
                        *was = None;
                    }
                }
                _ => out.push((r, s)),
            }
        }
        out
    }

    fn scrub(&self, text: &str, parts: bool) -> (String, bool) {
        let (mut out, mut any) = (text.to_string(), false);
        for (r, whole) in self.known(text).into_iter().rev() {
            match whole {
                Some(s) => {
                    let then = out[r.end..].chars().next();
                    out.replace_range(r, &s.reference(then));
                }
                None if parts => {
                    out.replace_range(r, REDACTED);
                    any = true;
                }
                None => {}
            }
        }
        (out, any)
    }
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a pattern of ours")
}

/// On one line, as the message box has it.
fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The middle of a variable's name, from what it is.
fn kind(what: &str) -> String {
    let words = what.split('(').next().unwrap_or(what);
    let upper: String = words.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    let mut out = String::new();
    for w in upper.split('_').filter(|w| !w.is_empty() && !matches!(*w, "CUBE" | "SECRET")) {
        if out.len() + w.len() > 24 {
            break;
        }
        out += w;
        out.push('_');
    }
    out
}

/// Tells two of a kind apart, and those of another run of Cube, which old
/// conversations name.
fn tag() -> String {
    const OF: &[u8] = b"23456789BCDFGHJKLMNPQRSTVWXZ";
    let mut n = std::hash::RandomState::new().build_hasher().finish();
    (0..4).map(|_| {
        let c = OF[(n % OF.len() as u64) as usize];
        n /= OF.len() as u64;
        c as char
    }).collect()
}

/// What gives a value away: see `Secret::forms` and `Secret::parts`.
fn traces(value: &str) -> (Vec<String>, HashSet<[u8; PART]>) {
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let url = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    if value.len() < PART {
        let mut forms = vec![base64(value.as_bytes()), base64(format!("{value}\n").as_bytes()), hex(value.as_bytes()), url(value)];
        forms.retain(|f| f != value);
        return (forms, HashSet::new());
    }
    let mut parts = HashSet::new();
    let mut take = |s: &[u8]| {
        for w in s.windows(PART) {
            // Padding and rulers are in everything.
            if w.iter().collect::<HashSet<_>>().len() >= 5 {
                parts.insert(<[u8; PART]>::try_from(w).expect("that long"));
            }
        }
    };
    // Every key of a kind has the same first and last line.
    let lines: Vec<&str> = value.lines().map(str::trim).filter(|l| !l.starts_with("-----")).collect();
    for l in &lines {
        take(l.as_bytes());
        take(l.bytes().rev().collect::<Vec<_>>().as_slice());
        take(url(l).as_bytes());
    }
    let whole = lines.join("\n");
    take(hex(whole.as_bytes()).as_bytes());
    take(hex(whole.as_bytes()).to_uppercase().as_bytes());
    // Whatever is before it moves it along in the groups of three.
    for skip in 0..3 {
        let b = base64(&whole.as_bytes()[skip..]);
        // The last group has what comes after it, too.
        let b = &b[..b.len() - 4];
        take(b.as_bytes());
        take(b.replace('+', "-").replace('/', "_").as_bytes());
    }
    (vec![], parts)
}

fn base64(bytes: &[u8]) -> String {
    const OF: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = u32::from_be_bytes([0, c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)]);
        for i in 0..4 {
            out.push(if i <= c.len() { OF[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

// ---- finding them ---------------------------------------------------------------

/// Words for a secret, in a name.
const WORDS: &str = "passwd|password|passphrase|passwort|pwd|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|auth[_-]?key|account[_-]?key|encryption[_-]?key|credential|signature";

/// The secrets in `text`, in order and apart, and what each is.
fn find(guard: &Guard, text: &str) -> Vec<(Range<usize>, String)> {
    let mut all: Vec<(Range<usize>, String)> = guard.find(text);
    all.extend(said(text));
    all.extend(random(text));
    // Sorted so that of two in one place the first found names it; together
    // they are hidden to where the longer ends.
    all.sort_by_key(|(r, _)| r.start);
    let mut out: Vec<(Range<usize>, String)> = vec![];
    for (r, what) in all {
        match out.last_mut() {
            Some((o, _)) if r.start < o.end => o.end = o.end.max(r.end),
            _ => out.push((r, what)),
        }
    }
    out
}

/// Those that the words around them give away.
fn said(text: &str) -> Vec<(Range<usize>, String)> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| re(&format!(r#"(?i)([\w.-]*(?:{WORDS})[\w.-]*)["'`]?(\s*(?:=>|:=|=|:)\s*)(?:"([^"\n]+)"|'([^'\n]+)'|`([^`\n]+)`|([^\s"'`]+?)(?:[;,&][\w.-]+=|[\s"'`]|$))"#)));
    static FLAG: LazyLock<Regex> = LazyLock::new(|| re(&format!(r#"(?i)--([\w-]*(?:{WORDS})[\w-]*)\s+(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"'`]+))"#)));
    static USER: LazyLock<Regex> = LazyLock::new(|| re(r#"\s(?:-u|--user)\s+["']?[^\s:"']+:([^\s"']+)"#));
    static URL: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b[a-z][a-z0-9+.-]*://[^\s/:@"']*:([^\s/"']+)@"#));
    static HEADER: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\bauthorization["']?\s*[:=]\s*["']?(?:(?:bearer|basic|token|digest|apikey)\s+)?([^\s"',]{8,})"#));
    static BEARER: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bbearer\s+([A-Za-z0-9._~+/=-]{16,})"));
    static IS: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(password|passphrase|passcode|passwd|pwd|pw|token|secret|(?:api|access|secret|private)[ _-]?key)\b(?:\s+(?:for|of|to|on|at)\s+\S+(?:\s+\S+)?)?\s+(?:is|was)\s*:?\s*["'`]?([^\s"'`]+)"#));
    static AFTER: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)\b(password|passphrase|passwd)\s+["'`]?([^\s"'`:=]+)"#));

    let mut out = vec![];
    let mut put = |m: Option<Match>, what: &str, fits: &dyn Fn(&str) -> bool| {
        let Some(m) = m else { return };
        let value = m.as_str().trim_end_matches(['.', ',', ';', ':', ')']);
        if !value.is_empty() && !stands_for(value) && fits(value) {
            out.push((m.start()..m.start() + value.len(), what.to_string()));
        }
    };
    // An unquoted one ends where another starts: `Password=x;Server=y`,
    // `?token=x&page=2`. That one is looked at in its turn.
    let mut from = 0;
    while let Some(c) = NAMED.captures_at(text, from) {
        let last = (3..=6).find_map(|g| c.get(g)).expect("one of them");
        from = last.end();
        if names_something_else(&c[1]) {
            // `token_url=…?token=x`
            from = last.start();
            continue;
        }
        // `KEY=value` as in an .env file; `key: value` and `key = value` are
        // code as well, where a plain word is a name or a type.
        let tight = &c[2] == "=";
        let quoted = (3..=5).find_map(|g| c.get(g));
        put(quoted, &c[1], &|v| v.len() >= 4 && (!v.contains(' ') || is_password(&c[1])));
        put(c.get(6), &c[1], &|v| assigned(&c[1], v, tight));
    }
    for c in FLAG.captures_iter(text).filter(|c| !names_something_else(&c[1])) {
        put((2..=4).find_map(|g| c.get(g)), &c[1], &|v| v.len() >= 4 && !v.starts_with('-') && !code(v));
    }
    for c in USER.captures_iter(text).chain(URL.captures_iter(text)) {
        put(c.get(1), "Password", &|_| true);
    }
    for c in HEADER.captures_iter(text) {
        put(c.get(1), "Authorization", &|_| true);
    }
    for c in BEARER.captures_iter(text) {
        put(c.get(1), "Bearer token", &|v| v.bytes().any(|b| b.is_ascii_digit()));
    }
    let letter = |v: &str| v.chars().any(char::is_alphabetic);
    let digit = |v: &str| v.chars().any(|c| c.is_ascii_digit());
    let odd = |v: &str| v.contains(['!', '@', '#', '$', '%', '^', '&', '*']);
    for c in IS.captures_iter(text) {
        put(c.get(2), &c[1], &|v| v.len() >= 4 && !code(v) && (letter(v) && (digit(v) || odd(v)) || is_password(&c[1]) && digit(v)));
    }
    for c in AFTER.captures_iter(text) {
        put(c.get(2), &c[1], &|v| v.len() >= 6 && !code(v) && letter(v) && digit(v));
    }
    out
}

fn is_password(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.contains("pass") || k.contains("pwd") || k == "pw"
}

/// `max_tokens`, `token_url`, `secret_name`: about one, or many.
fn names_something_else(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    let last = k.rsplit(['_', '-', '.']).next().unwrap_or(&k);
    k.contains("cube_secret_")
        || k.ends_with("tokens")
        || matches!(last, "id" | "name" | "url" | "uri" | "path" | "file" | "type" | "count" | "limit" | "length" | "len" | "size" | "env" | "field" | "policy" | "expiry" | "expires" | "ttl" | "version")
}

/// Not a value but what one goes in for: `$TOKEN`, `<your key>`, `****`.
fn stands_for(v: &str) -> bool {
    let low = v.to_ascii_lowercase();
    let first = low.chars().next().unwrap_or(' ');
    v.contains(PREFIX)
        // A password can start with these, but not go on like a name.
        || first == '$' && v[1..].starts_with(|c: char| c == '{' || c == '(' || c.is_ascii_uppercase()) && v[1..].chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || "_{}():".contains(c))
        || low.starts_with("$env:") || low.starts_with("${{") || low.starts_with("{{") || low.starts_with("$(")
        || first == '<' && low.contains('>') || first == '%' && low.len() > 2 && low.ends_with('%')
        || low.chars().all(|c| c == first)
        || low.starts_with("...") || low.starts_with('…') || low.starts_with(REDACTED)
        || low.starts_with("your") || low.starts_with("my_") || low.starts_with("xxx")
        || matches!(&low[..], "none" | "null" | "nil" | "true" | "false" | "undefined" | "string" | "required" | "optional" | "password" | "secret" | "token" | "hidden")
}

/// An expression or a type, not a value.
fn code(v: &str) -> bool {
    static CODE: LazyLock<Regex> = LazyLock::new(|| re(r"^&?(?:[A-Za-z_]\w*(?:::|\.))*[A-Za-z_]\w*[(<\[]|^[A-Za-z_]+(?:(?:::|\.)[A-Za-z_]+)+$|^(?:sha|md|utf|base|aes|bcrypt|argon)-?\d+$"));
    CODE.is_match(v)
}

/// Whether what `key` is set to, without quotes, is a value.
fn assigned(key: &str, v: &str, tight: bool) -> bool {
    let low = v.to_ascii_lowercase();
    let path = ["/", "~/", "./", "../"].iter().any(|p| v.starts_with(p)) && !shuffled(v);
    if v.len() < 4 || code(v) || path || low.starts_with("http://") || low.starts_with("https://") {
        return false;
    }
    if v.bytes().all(|b| b.is_ascii_digit()) {
        return is_password(key);
    }
    if v.chars().all(|c| c.is_ascii_alphabetic() || c == '_' || c == '-') {
        // `password=password`, `token=user_token`: a name, passed on.
        return tight && v.len() >= 6 && !["pass", "pwd", "token", "secret", "key"].iter().any(|w| low.contains(w));
    }
    true
}

/// Those with nothing to tell them by but that nobody would write them.
fn random(text: &str) -> Vec<(Range<usize>, String)> {
    static RUN: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z0-9+/_-]{20,512}={0,2}"));
    static PUBLIC: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)-----BEGIN [A-Z0-9 ]*(?:CERTIFICATE|PUBLIC KEY|SIGNATURE|MESSAGE)[A-Z0-9 ]*-----.*?(?:-----END [A-Z0-9 ]+-----|$)"));
    let public: Vec<Range<usize>> = PUBLIC.find_iter(text).map(|m| m.range()).collect();
    let fits = |r: &Range<usize>| {
        let v = &text[r.clone()];
        let word = text[..r.start].rfind(char::is_whitespace).map_or(0, |i| i + 1);
        let before = &text[word..r.start];
        let low = v.to_ascii_lowercase();
        // An address, a path, a checksum or a public key.
        let other = before.contains("://") || before.ends_with(['/', '~']) || v.starts_with('/') || low.starts_with("sha") && low.contains('-') || v.starts_with("AAAA");
        !other && !v.contains(PREFIX) && !public.iter().any(|p| p.contains(&r.start)) && shuffled(v)
    };
    RUN.find_iter(text).map(|m| m.range()).filter(fits).map(|r| (r, "Likely key".to_string())).collect()
}

/// Whether letters and digits change as they do in a key, not as in
/// `getUserById2` or `node18-alpine`.
fn shuffled(v: &str) -> bool {
    let all: Vec<u8> = v.bytes().filter(u8::is_ascii_alphanumeric).collect();
    let class = |b: &u8| if b.is_ascii_digit() { 0 } else if b.is_ascii_lowercase() { 1 } else { 2 };
    let count = |c: i32| all.iter().filter(|b| class(b) == c).count();
    let (digits, lower, upper) = (count(0), count(1), count(2));
    let distinct = all.iter().collect::<HashSet<_>>().len();
    if all.len() < 20 || distinct < 10 || all.iter().all(u8::is_ascii_hexdigit) {
        return false;
    }
    let share = |of: &dyn Fn(i32, i32) -> bool| all.windows(2).filter(|w| of(class(&w[0]), class(&w[1]))).count() as f64 / (all.len() - 1) as f64;
    let turns = share(&|a, b| a != b);
    // Words are small letters in a row, however many are strung together.
    let words = share(&|a, b| a == 1 && b == 1) > 0.35;
    if lower > 0 && upper > 0 { !words && (digits >= 2 && turns >= 0.4 || digits == 1 && turns >= 0.5) } else { all.len() >= 24 && digits >= 4 && turns >= 0.3 }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Nobody's key: made from `seed`, and unlike any other test's.
    pub(crate) fn made_up(seed: u64, len: usize) -> String {
        const OF: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut n = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len).map(|_| {
            n ^= n << 13;
            n ^= n >> 7;
            n ^= n << 17;
            OF[(n >> 32) as usize % OF.len()] as char
        }).collect()
    }

    fn new() -> Vault {
        Vault::new(&crate::config::Config::default().rules())
    }

    #[test]
    fn secrets_of_many_formats_are_hidden_whole() {
        let k = |n| made_up(7, n);
        let hex: String = (0..32).map(|i| char::from_digit((i * 7 + 3) % 16, 16).unwrap()).collect();
        let key = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n{}\n-----END OPENSSH PRIVATE KEY-----", made_up(3, 70), made_up(4, 40));
        // Each with its secret between «».
        for text in [
            format!("use «sk-ant-api03-{}» please", k(40)),
            format!("«ghp_{}», and go", k(36)),
            format!("gitlab: «glpat-{}».", k(20)),
            format!("«npm_{}»", k(36)),
            format!("«hf_{}»", k(34)),
            format!("«xai-{}»", k(60)),
            format!("«gsk_{}»", k(52)),
            format!("«SG.{}.{}»", k(22), k(43)),
            format!("«xapp-1-A{}»", k(30)),
            format!("bot «123456789:AA{}»", k(33)),
            format!("here is the key «{}»", k(40)),
            format!("{{\"key\":\"«sk-{}»\",\"n\":1}}", k(40)),
            format!("AWS_SECRET_ACCESS_KEY=«{}/{}»", k(20), k(19)),
            "DB_PASSWORD=«hunter2pass»".into(),
            "DB_PASSWORD=«correcthorse»".into(),
            "password: «hunter2»".into(),
            "\"client_secret\": \"«abcd-efgh»\"".into(),
            "password = '«two words»'".into(),
            // What the guide says to write.
            "it is password=\"«tree»\"".into(),
            "Server=db;Password=«a1b2c3»;Database=x".into(),
            format!("https://x.io/cb?access_token=«{hex}»&page=2"),
            format!("api_key: «{hex}»"),
            "postgres://bob:«hunter2pass»@db.example.com/x".into(),
            "redis://:«p4ss»@localhost:6379".into(),
            "curl -u bob:«hunter2» https://x.io".into(),
            "mysql --password «hunter2» -e x".into(),
            format!("Authorization: Bearer «{hex}»"),
            format!("curl -H 'Authorization: Basic «{}»'", base64(b"bob:hunter2pass")),
            "my password is «hunter2!»".into(),
            "the password for bob is «hunter2», log in".into(),
            "log in as bob password «hunter22»".into(),
            format!("deploy with «{key}» now"),
        ] {
            let value = &text[text.find('«').unwrap() + 2..text.find('»').unwrap()];
            let (out, hidden) = new().hide(&text.replace(['«', '»'], ""));
            assert_eq!(hidden.len(), 1, "{text}: {out}");
            let expected = text.replace(&format!("«{value}»"), "${}").replace("{}", "");
            let shown = Secret { name: hidden[0].name.clone(), what: String::new(), value: String::new(), forms: vec![], parts: HashSet::new() }.reference(None);
            assert_eq!(out.replace(&shown, "$"), expected, "just that is hidden");
        }
    }

    #[test]
    fn keys_of_no_known_format_are_mostly_found() {
        for (len, least) in [(24, 85), (32, 93), (40, 96), (64, 98)] {
            let found = (1..=1000).filter(|n| shuffled(&made_up(*n, len))).count();
            assert!(found >= least * 10, "{found} of 1000 with {len} characters");
        }
    }

    #[test]
    fn other_text_stays() {
        for text in [
            "Open Firefox and look for a password manager",
            "The password is wrong, reset the token please",
            "revert 41437a3f0c5e2b1d9a8c7e6f5a4b3c2d1e0f9a8b, then 9f86d081884c7d659a2feaa0c55ad015",
            "id 123e4567-e89b-12d3-a456-426614174000",
            "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "\"integrity\": \"sha512-z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg==\"",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJl3dIeudNqd0DPMRD6OIh65tjkxFNOtwGcWB2gCgPhk me@host",
            "https://docs.google.com/document/d/1aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7bC9dE0/edit",
            "/nix/store/b6gvzjyb2pg0kjfwrjmg1vfhh54ad73z-hello",
            "fn login(user: &str, password: String, token: Option<String>) -> Result<Token>",
            "login(password=password, token=self.token, secret=get_secret())",
            "max_tokens: 4096, token_count=1234567, secret_name=prod-db-2",
            "export GITHUB_TOKEN=$GITHUB_TOKEN; API_KEY=<your-key> SECRET=${SECRET}",
            "API_KEY=your_api_key_here1 PASSWORD=******** token: null",
            "getUserById2WithLongNameAndOther3Things in src/components/Button2/IndexPage3View.tsx",
            "node18-alpine3-slim-20231010-build-image and basic understanding of authorization",
            "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAu1SU1LfVLPHCozMxH2Mo\n-----END PUBLIC KEY-----",
            "I moved the cursor. [Image 1] is what I see: 12:30, 3.14, C:\\Users\\me",
        ] {
            assert_eq!(new().hide(text), (text.into(), vec![]));
        }
    }

    #[test]
    fn hiding_again_changes_nothing_and_one_secret_has_one_name() {
        let mut v = new();
        let key = format!("ghp_{}", made_up(11, 36));
        let (once, hidden) = v.hide(&format!("TOKEN={key}\nand {key}"));
        assert!(!once.contains(&key) && hidden.len() == 2 && hidden[0] == hidden[1], "{once}");
        assert_eq!(hidden[0].what, "GitHub token");
        assert!(hidden[0].name.starts_with("CUBE_SECRET_GITHUB_TOKEN_"));
        assert_eq!(v.hide(&once), (once.clone(), vec![]));
        // In other words, with none that say so.
        let (_, first) = v.hide("password: hunter2");
        let (again, second) = v.hide("is it hunter2 or hunter22?");
        assert!(first == second && !again.contains("hunter2 ") && again.ends_with("or hunter22?"), "{again}");
        // Letters right after it aren't more of its name.
        let (out, _) = v.scrub("hunter2_x", false);
        assert!(out.starts_with("${") && out.ends_with("}_x"), "{out}");
    }

    #[test]
    fn output_has_no_secret_in_it_however_it_is_written() {
        let mut v = new();
        let key = format!("ghp_{}", made_up(5, 36));
        let name = v.hide(&key).1[0].name.clone();
        assert!(v.scrub(&format!("a {key} b"), true).0.contains(&name));
        let hex: String = key.bytes().map(|b| format!("{b:02x}")).collect();
        let back: String = key.chars().rev().collect();
        for (what, out) in [
            ("a part", key[..20].to_string()),
            ("the end", key[25..].to_string()),
            ("hex", hex.clone()),
            ("HEX", hex.to_uppercase()),
            ("reversed", back),
            ("base64", base64(key.as_bytes())),
            ("base64 after one", base64(format!("x{key}").as_bytes())),
            ("base64 after two", base64(format!("Bearer: {key}\n").as_bytes())),
        ] {
            let (clean, any) = v.scrub(&format!("é{out}é"), true);
            assert!(any && clean.contains(REDACTED) && clean.len() < 30, "{what}: {clean}");
        }
        v.hide("password=hunter2");
        for out in ["aHVudGVyMg==", "aHVudGVyMgo=", "68756e74657232"] {
            assert_eq!(v.scrub(out, true).0, REDACTED);
        }
        let plain = "nothing here: test result: ok. 12 passed; AAAAAAAAAAAAAAAAAAAA ----------------";
        assert_eq!(v.scrub(plain, true), (plain.into(), false));
    }

    #[test]
    fn what_you_take_back_is_no_secret() {
        let mut v = new();
        let id = made_up(21, 32);
        let (hid, these) = v.hide(&id);
        assert!(hid != id);
        v.take_back(&format!("look up {id}"), &these);
        assert_eq!(v.hide(&id), (id.clone(), vec![]));
        assert_eq!(v.scrub(&id, true), (id.clone(), false));
        // Undone once more, with the paste.
        v.take_back("look up", &these);
        assert_eq!(v.hide(&id).0, hid);
        // Only what was hidden in this text.
        v.take_back(&id, &[]);
        assert_eq!(v.hide(&id).0, hid);
    }

    #[test]
    fn a_command_has_to_name_a_secret_that_is_there() {
        let mut v = new();
        let name = v.hide("password=hunter2").1[0].name.clone();
        let found = v.named(&format!("echo ${name} \"${{{name}}}\"")).unwrap();
        assert!(found.len() == 1 && found[0].variable() == (&name, "hunter2"));
        assert!(v.named("ls").unwrap().is_empty() && v.named("grep -r CUBE_SECRET_ src").unwrap().is_empty());
        let e = v.named("rm -r /srv/$CUBE_SECRET_OLD_2222").err().unwrap();
        assert!(e.contains("$CUBE_SECRET_OLD_2222 has no value"), "{e}");
    }
}
