//! Signing in to a server at a URL, the way MCP's authorization has it (of
//! 2026-07-28, and what servers of earlier versions still do). The server names
//! the service that signs people in for it, and Cube registers there as an app.
//! The user agrees in the browser, which brings a code back to a port of this
//! computer, and Cube trades that for tokens.
//!
//! Any server the user tries gets to answer here. So nothing it says counts
//! before it is checked: it could be after the token for another server, or
//! want an address opened that is no web page.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::Halt;

/// For the user to sign in, once the browser is open.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// For a server to answer, to the last byte.
const ANSWERS: Duration = Duration::from_secs(15);
/// The largest such answer.
const LARGEST: u64 = 1 << 20;
const SLICE: Duration = Duration::from_millis(50);
/// For another Cube to be done with the file. It may be refreshing a token.
const TURN: Duration = Duration::from_secs(20);
/// Browsers open connections that they may never use.
const SILENT: Duration = Duration::from_secs(10);
const MOST_CALLERS: usize = 32;
/// Of a request that the browser brings: the code in it can be long.
const LONGEST: usize = 64 << 10;
/// A token is refreshed this many seconds before it ends.
const EARLY: u64 = 60;
const STOPPED: &str = "stopped";

/// The access token for the server at `url`, refreshed first if it is about to
/// end. None: not signed in, or not any more. If the sign-in service can't be
/// reached, it is the old one: the server says whether that still works.
pub fn token(url: &str) -> Option<String> {
    token_in(&file(), url)
}

/// The server answered 401 to the token `refused`: another one. None: there is
/// none now. The user has to sign in again if `signed_in` says no, too; else
/// the sign-in service just couldn't be reached.
pub fn renew(url: &str, refused: &str) -> Option<String> {
    renewed(&file(), url, Some(refused))
}

/// Have the user sign in to the server at `url`, and keep the tokens.
/// `challenge`: the WWW-Authenticate header of its 401 or 403, if it had one.
/// `open` shows a URL in the user's browser and doesn't wait for it to close.
pub fn sign_in(url: &str, challenge: &str, open: &dyn Fn(&str) -> Result<(), String>, halt: Halt) -> Result<(), String> {
    sign_in_at(&file(), url, challenge, open, halt, PATIENCE)
}

/// Sign out, as far as Cube goes: the server isn't told. Err: the tokens are
/// still there.
pub fn forget(url: &str) -> Result<(), String> {
    forget_in(&file(), url)
}

/// Whether there is a token for the server at `url`, or a way to get one
/// without the user. Asks only the file.
pub fn signed_in(url: &str) -> bool {
    kept(&load(&file()), url).is_some_and(|k| k.works())
}

fn file() -> PathBuf {
    cube_dirs::config().join("mcp-auth.json")
}

// What is kept.

/// The sign-in to one server. No `Debug`: it is all secrets.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// The service that signed the user in. `app` and the tokens are good
    /// there and nowhere else.
    issuer: String,
    token_endpoint: String,
    /// The server, as the tokens name it.
    resource: String,
    app: App,
    /// All that Cube ever asked for: asking for more must not lose the rest.
    #[serde(default)]
    scopes: Vec<String>,
    access: Option<String>,
    refresh: Option<String>,
    /// When to refresh, in Unix time. None: the service didn't say.
    due: Option<u64>,
    /// Signing in with `app` began and never came to an end. The service may
    /// have dropped it, which only the user gets to see: register anew.
    #[serde(default)]
    doubtful: bool,
}

/// Cube as the sign-in service knows it.
#[derive(Clone, Serialize, Deserialize)]
struct App {
    id: String,
    secret: Option<String>,
    /// How to show the secret, by its name in OAuth.
    method: String,
    /// Where the browser comes back to. Many services take only the very
    /// address that was registered, port and all.
    port: u16,
    /// When the secret ends, in Unix time.
    ends: Option<u64>,
}

struct Tokens {
    access: String,
    refresh: Option<String>,
    due: Option<u64>,
}

impl Kept {
    fn fresh(&self) -> bool {
        self.due.is_none_or(|due| now() < due)
    }

    fn works(&self) -> bool {
        self.access.is_some() && (self.refresh.is_some() || self.fresh())
    }

    fn take(&mut self, new: Tokens) {
        self.access = Some(new.access);
        self.due = new.due;
        // Without a new one, the old one stays good.
        self.refresh = new.refresh.or(self.refresh.take());
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Every server's, by its URL exactly as it is in the settings. One that is
/// damaged counts as empty: the user signs in again.
fn load(file: &Path) -> Map<String, Value> {
    std::fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn kept(all: &Map<String, Value>, url: &str) -> Option<Kept> {
    all.get(url).and_then(|k| Kept::deserialize(k).ok())
}

/// Replace the file at once, or not at all. Only with the lock.
fn save(file: &Path, all: &Map<String, Value>) -> std::io::Result<()> {
    let new = file.with_extension("tmp");
    let _ = std::fs::remove_file(&new);
    let mut f = private().write(true).create_new(true).open(&new)?;
    f.write_all(&serde_json::to_vec_pretty(all)?)?;
    // Else a power cut could leave the name on an empty file.
    f.sync_all()?;
    drop(f);
    std::fs::rename(&new, file)
}

fn private() -> OpenOptions {
    #[allow(unused_mut, reason = "Windows keeps the settings folder to the user")]
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// None in it on a disk without locks: better unguarded than not at all.
struct Locked(Option<File>);

impl Drop for Locked {
    /// Closing it isn't enough: a process that another thread is starting has
    /// it open too, until it runs its program.
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = f.unlock();
        }
    }
}

/// Keep other Cubes, and other threads of this one, from changing the file.
/// Err: one of them doesn't let go of it.
fn lock(file: &Path) -> Result<Locked, String> {
    if let Some(dir) = file.parent() {
        let _ = cube_dirs::make_private(dir);
    }
    // Windows locks no file that is open only for appending.
    let Ok(f) = private().read(true).create(true).append(true).open(file.with_extension("lock")) else { return Ok(Locked(None)) };
    let until = Instant::now() + TURN;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Locked(Some(f))),
            Err(TryLockError::Error(_)) => return Ok(Locked(None)),
            Err(TryLockError::WouldBlock) if Instant::now() >= until => return Err("another Cube is busy with the sign-ins".into()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(SLICE),
        }
    }
}

fn change(file: &Path, what: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    let _lock = lock(file)?;
    let mut all = load(file);
    what(&mut all);
    save(file, &all).map_err(|e| format!("{} can’t be written: {e}", file.display()))
}

fn put(all: &mut Map<String, Value>, url: &str, k: &Kept) {
    all.insert(url.into(), json!(k));
}

fn forget_in(file: &Path, url: &str) -> Result<(), String> {
    if load(file).contains_key(url) { change(file, |all| _ = all.shift_remove(url)) } else { Ok(()) }
}

fn token_in(file: &Path, url: &str) -> Option<String> {
    let k = kept(&load(file), url).filter(Kept::works)?;
    if k.fresh() { k.access } else { renewed(file, url, None) }
}

/// `refused`: the token that the server didn't take. None: it is just due.
fn renewed(file: &Path, url: &str, refused: Option<&str>) -> Option<String> {
    // Held until the answer is saved. Most services give a refresh token only
    // once, and take a second use for a theft that ends the sign-in.
    let lock = lock(file);
    let mut all = load(file);
    let mut k = kept(&all, url)?;
    let access = k.access.clone()?;
    if refused.map_or(k.fresh(), |r| r != access) {
        // Whoever had the lock before did it.
        return Some(access);
    }
    let for_now = refused.is_none().then_some(access);
    if lock.is_err() {
        return for_now;
    }
    let done = match &k.refresh {
        Some(refresh) => {
            let web = Web { local: Url::own(url).ok()?.loopback(), halt: &|| false };
            web.tokens(&k.token_endpoint, &k.app, vec![("grant_type", "refresh_token"), ("refresh_token", refresh), ("resource", &k.resource)])
        }
        None => Err(Refused { why: String::new(), code: Some(String::new()) }),
    };
    match done {
        Ok(new) => k.take(new),
        Err(Refused { code: Some(code), .. }) => {
            (k.access, k.refresh) = (None, None);
            k.doubtful |= code == "invalid_client";
        }
        Err(_) => return for_now,
    }
    put(&mut all, url, &k);
    // If this fails, the new token still works until it ends.
    let _ = save(file, &all);
    k.access
}

// Signing in.

fn sign_in_at(file: &Path, url: &str, challenge: &str, open: &dyn Fn(&str) -> Result<(), String>, halt: Halt, patience: Duration) -> Result<(), String> {
    let server = Url::own(url)?;
    let web = Web { local: server.loopback(), halt };
    let (offer, mut scopes) = web.discover(&server, challenge)?;
    let before = kept(&load(file), url).filter(|k| k.issuer == offer.issuer);
    for s in before.iter().flat_map(|k| &k.scopes) {
        if !scopes.contains(s) {
            scopes.push(s.clone());
        }
    }
    // Asks for a refresh token, where that takes a scope of its own. Not alone:
    // it would stand in the way of the scopes the service gives by default.
    let offline = "offline_access".to_string();
    if !scopes.is_empty() && offer.offline && !scopes.contains(&offline) {
        scopes.push(offline.clone());
    }
    let again = before.map(|k| (k.doubtful, k.scopes, k.app)).filter(|(doubtful, had, app)| !doubtful && app.ends.is_none_or(|t| now() < t) && scopes.iter().all(|s| had.contains(s)));
    let (listener, app) = match again.and_then(|(.., app)| Some((listen(app.port).ok()?, app))) {
        Some(ready) => {
            // Undone when it works. Should this fail, it is only not known.
            let _ = change(file, |all| if let Some(k) = all.get_mut(url) { k["doubtful"] = true.into() });
            ready
        }
        None => {
            let none = |e| format!("no port of this computer is free for the browser to come back to: {e}");
            let listener = listen(0).map_err(none)?;
            let port = listener.local_addr().map_err(none)?.port();
            (listener, web.register(&offer, port, &scopes)?)
        }
    };
    let (state, verifier) = (random()?, random()?);
    let (back, proof, scope) = (redirect(app.port), s256(&verifier), scopes.join(" "));
    let mut query = vec![("response_type", "code"), ("client_id", &*app.id), ("redirect_uri", &back), ("state", &state), ("code_challenge", &proof), ("code_challenge_method", "S256"), ("resource", &offer.resource)];
    if !scope.is_empty() {
        query.push(("scope", &scope));
    }
    if scopes.contains(&offline) {
        // OpenID services give no refresh token without.
        query.push(("prompt", "consent"));
    }
    open(&format!("{}{}{}", offer.authorize, if offer.authorize.query.is_some() { '&' } else { '?' }, form(&query)))?;

    let (browser, answer) = wait(&listener, &state, Instant::now() + patience, halt)?;
    // The browser waits until it is certain, so the page never says too much.
    let done = code(&answer, &offer).and_then(|code| {
        let form = vec![("grant_type", "authorization_code"), ("code", &*code), ("redirect_uri", &back), ("code_verifier", &verifier), ("resource", &offer.resource)];
        let new = web.tokens(&offer.token, &app, form).map_err(|r| r.why)?;
        let mut k = Kept { issuer: offer.issuer.clone(), token_endpoint: offer.token.clone(), resource: offer.resource.clone(), app: app.clone(), scopes: scopes.clone(), access: None, refresh: None, due: None, doubtful: false };
        k.take(new);
        change(file, |all| put(all, url, &k))
    });
    match &done {
        Ok(()) => reply(browser, "200 OK", "Signed in", &format!("Cube can use {} now. You can close this page.", server.host)),
        Err(why) => reply(browser, "200 OK", "Not signed in", &format!("It didn’t work: {why}. You can close this page and try again in Cube.")),
    }
    done
}

/// What a sign-in service has for Cube, checked.
struct Offer {
    issuer: String,
    authorize: Url,
    token: String,
    register: String,
    /// Its answers through the browser name it.
    signs: bool,
    /// How apps may show who they are, if it says.
    methods: Option<Vec<String>>,
    refreshes: bool,
    /// Has the scope `offline_access`.
    offline: bool,
    /// The server, as it calls itself.
    resource: String,
}

/// A request that came to nothing.
struct Refused {
    why: String,
    /// The service's own word for it, if it won't change its mind.
    code: Option<String>,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Refused { why, code: None }
    }
}

enum Body {
    None,
    Json(String),
    /// And the Authorization header.
    Form(String, Option<String>),
}

/// Asks servers. `local`: the MCP server is on this computer, so what belongs
/// to it can be as well, without encryption.
struct Web<'a> {
    local: bool,
    halt: Halt<'a>,
}

impl Web<'_> {
    /// An address that a server named.
    fn allowed(&self, text: &str) -> Result<Url, String> {
        Url::read(text).filter(|u| u.secure || self.local && u.loopback()).ok_or_else(|| format!("the server names an address that Cube doesn’t use, as it isn’t a proper https one: {}", clean(text)))
    }

    /// The status and what came as JSON, else Null. On a thread of its own, so
    /// that pausing Cube needn't wait for it.
    fn ask(&self, to: &Url, body: Body) -> Result<(u16, Value), String> {
        let (tx, answer) = channel();
        let url = to.to_string();
        std::thread::spawn(move || {
            // Not sent on elsewhere: what was checked is this address.
            let agent = cube_http::to(&url).http_status_as_error(false).max_redirects(0).timeout_global(Some(ANSWERS)).build().new_agent();
            let sent = match body {
                Body::None => agent.get(&url).header("Accept", "application/json").call(),
                Body::Json(text) => agent.post(&url).header("Accept", "application/json").header("Content-Type", "application/json").send(text),
                Body::Form(text, auth) => {
                    let post = agent.post(&url).header("Accept", "application/json").header("Content-Type", "application/x-www-form-urlencoded");
                    auth.into_iter().fold(post, |p, a| p.header("Authorization", a)).send(text)
                }
            };
            let read = |mut r: ureq::http::Response<ureq::Body>| {
                let mut text = vec![];
                r.body_mut().as_reader().take(LARGEST).read_to_end(&mut text).map_err(|e| e.to_string())?;
                Ok((r.status().as_u16(), serde_json::from_slice(&text).unwrap_or(Value::Null)))
            };
            let _ = tx.send(sent.map_err(|e| e.to_string()).and_then(read));
        });
        loop {
            match answer.recv_timeout(SLICE) {
                Ok(done) => return done.map_err(|e| format!("{} can’t be reached: {e}", to.host)),
                Err(RecvTimeoutError::Disconnected) => return Err("the request failed inside Cube".into()),
                Err(RecvTimeoutError::Timeout) if (self.halt)() => return Err(STOPPED.into()),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// The status, and the document at `at` if there is one. Servers have many
    /// ways to say that there is none, pages for people among them.
    fn document(&self, at: &Url) -> Result<(u16, Option<Value>), String> {
        let (status, body) = self.ask(at, Body::None)?;
        Ok((status, Some(body).filter(|b| status == 200 && b.is_object())))
    }

    /// Who signs people in for `server`, and the scopes to ask for.
    fn discover(&self, server: &Url, challenge: &str) -> Result<(Offer, Vec<String>), String> {
        let (at, scope) = asked(challenge);
        let mut places: Vec<Url> = vec![];
        for place in at.and_then(|at| self.allowed(&at).ok()).into_iter().chain(server.resource_places()) {
            if !places.contains(&place) {
                places.push(place);
            }
        }
        let (mut found, mut other) = (None, None);
        for place in &places {
            let (_, Some(doc)) = self.document(place)? else { continue };
            let name = doc["resource"].as_str().unwrap_or_default().to_string();
            if server.goes_by(&name, place) {
                found = Some((name, doc));
                break;
            }
            other = other.or(Some(name));
        }
        if let (None, Some(name)) = (&found, other) {
            // Without what follows a `?`: that can be a key.
            let name = clean(name.split('?').next().unwrap_or_default());
            return Err(if name.is_empty() { format!("{} doesn’t say which server its sign-in is for", server.host) } else { format!("the sign-in that {} offers isn’t for this address but for {name}", server.host) });
        }
        let texts = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect::<Vec<_>>());
        let (resource, doc) = found.unwrap_or_else(|| (server.canonical(), Value::Null));
        // Before June 2025, a server signed people in itself.
        let issuers = texts(&doc["authorization_servers"]).filter(|a| !a.is_empty()).unwrap_or_else(|| vec![server.origin()]);
        let scopes = scope.map(|s| s.split_whitespace().map(String::from).collect()).filter(|s: &Vec<_>| !s.is_empty()).or_else(|| texts(&doc["scopes_supported"])).unwrap_or_default();
        let mut why = None;
        for issuer in issuers.iter().take(4) {
            match self.offer(issuer, server, &resource) {
                Ok(offer) => return Ok((offer, scopes)),
                Err(_) if (self.halt)() => return Err(STOPPED.into()),
                Err(e) => why = why.or(Some(e)),
            }
        }
        Err(why.unwrap_or_default())
    }

    /// What `issuer` says of itself.
    fn offer(&self, issuer: &str, server: &Url, resource: &str) -> Result<Offer, String> {
        let at = self.allowed(issuer)?;
        let (mut other, mut last) = (None, 0);
        for place in at.issuer_places() {
            let (status, doc) = self.document(&place)?;
            last = status;
            let Some(doc) = doc else { continue };
            let Some(name) = doc["issuer"].as_str() else { continue };
            // Except for a slash at the end, which `place` doesn't have either,
            // so both names stand for what is there. Replicate mixes them.
            if bare(name) != bare(issuer) {
                other = other.or(Some(clean(name)));
                continue;
            }
            let has = |list: &str, what: &str| doc[list].as_array().map(|a| a.iter().any(|v| v == what));
            if has("code_challenge_methods_supported", "S256") != Some(true) {
                return Err(format!("{} doesn’t offer the protection that Cube needs for a sign-in (PKCE with S256). {}", at.host, key_instead()));
            }
            let Some(register) = doc["registration_endpoint"].as_str() else {
                return Err(format!("{} lets only apps sign in that it already knows, and Cube isn’t one of them. {}", at.host, key_instead()));
            };
            let endpoint = |name: &str| self.allowed(doc[name].as_str().unwrap_or_default());
            return Ok(Offer {
                issuer: name.into(),
                authorize: endpoint("authorization_endpoint")?,
                token: endpoint("token_endpoint")?.to_string(),
                register: self.allowed(register)?.to_string(),
                signs: doc["authorization_response_iss_parameter_supported"] == true,
                methods: doc["token_endpoint_auth_methods_supported"].as_array().map(|a| a.iter().filter_map(|m| m.as_str().map(String::from)).collect()),
                refreshes: has("grant_types_supported", "refresh_token") != Some(false),
                offline: has("scopes_supported", "offline_access") == Some(true),
                resource: resource.into(),
            });
        }
        Err(match other {
            Some(name) => format!("{} says that it is {name}, so Cube doesn’t trust its sign-in", at.host),
            None if last >= 500 => format!("{} failed (HTTP {last})", at.host),
            None => format!("{} doesn’t say how to sign in. {}", server.host, key_instead()),
        })
    }

    /// Make Cube known to the service: an app on the user's computer, which
    /// has no secret unless the service insists on one.
    fn register(&self, offer: &Offer, port: u16, scopes: &[String]) -> Result<App, String> {
        let takes = |m: &str| offer.methods.as_ref().is_none_or(|all| all.iter().any(|a| a == m));
        let method = ["none", "client_secret_post", "client_secret_basic"].into_iter().find(|m| takes(m)).unwrap_or("none");
        let grants: &[&str] = if offer.refreshes { &["authorization_code", "refresh_token"] } else { &["authorization_code"] };
        let mut app = json!({"client_name": "Cube", "application_type": "native", "redirect_uris": [redirect(port)], "grant_types": grants, "response_types": ["code"], "token_endpoint_auth_method": method});
        if !scopes.is_empty() {
            app["scope"] = scopes.join(" ").into();
        }
        let to = self.allowed(&offer.register)?;
        let (status, answer) = self.ask(&to, Body::Json(app.to_string()))?;
        let Some(id) = answer["client_id"].as_str().filter(|id| (200..300).contains(&status) && !id.is_empty()) else {
            return Err(format!("{} didn’t accept Cube as an app: {}. {}", to.host, said(status, &answer, &[]), key_instead()));
        };
        let secret = answer["client_secret"].as_str().filter(|s| !s.is_empty()).map(String::from);
        let unsaid = match (&secret, method) {
            (None, _) => "none",
            (_, "none") => "client_secret_post",
            _ => method,
        };
        let method = answer["token_endpoint_auth_method"].as_str().unwrap_or(unsaid).to_string();
        Ok(App { id: id.into(), secret, method, port, ends: answer["client_secret_expires_at"].as_u64().filter(|t| *t > 0) })
    }

    /// Trade what is in `form` for tokens.
    fn tokens<'a>(&self, endpoint: &str, app: &'a App, mut form: Vec<(&str, &'a str)>) -> Result<Tokens, Refused> {
        let to = self.allowed(endpoint)?;
        let mut auth = None;
        match (&*app.method, &app.secret) {
            ("client_secret_basic", Some(secret)) => auth = Some(format!("Basic {}", BASE64_STANDARD.encode(format!("{}:{}", encoded(&app.id), encoded(secret))))),
            ("client_secret_post", Some(secret)) => form.extend([("client_id", &*app.id), ("client_secret", secret)]),
            _ => form.push(("client_id", &app.id)),
        }
        let (status, answer) = self.ask(&to, Body::Form(self::form(&form), auth))?;
        // GitHub says 200 to errors, too.
        if !(200..300).contains(&status) || !answer["error"].is_null() {
            // A service may repeat what it got.
            let secrets: Vec<&str> = form.iter().filter(|(k, _)| ["code", "code_verifier", "refresh_token"].contains(k)).map(|(_, v)| *v).chain(app.secret.as_deref()).collect();
            let passing = status >= 500 || status == 429 || matches!(answer["error"].as_str(), Some("temporarily_unavailable" | "server_error" | "slow_down"));
            let code = answer["error"].as_str().filter(|_| !passing).map(String::from);
            return Err(Refused { why: format!("{} gave no token: {}", to.host, said(status, &answer, &secrets)), code });
        }
        // It goes into a header, and there is no other kind that Cube can use.
        let access = answer["access_token"].as_str().filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()));
        let bearer = answer["token_type"].as_str().is_none_or(|t| t.eq_ignore_ascii_case("bearer"));
        let Some(access) = access.filter(|_| bearer) else {
            return Err(format!("{} gave no token that Cube can use", to.host).into());
        };
        let lasts = &answer["expires_in"];
        let lasts = lasts.as_u64().or_else(|| lasts.as_f64().map(|s| s as u64)).or_else(|| lasts.as_str()?.parse().ok()).filter(|s| *s > 0);
        let due = lasts.map(|s| now().saturating_add(s - EARLY.min(s / 4)));
        Ok(Tokens { access: access.into(), refresh: answer["refresh_token"].as_str().filter(|r| !r.is_empty()).map(String::from), due })
    }
}

fn key_instead() -> String {
    format!("If the server takes a key, put that in its `headers` in {}", crate::own_file().display())
}

/// What a server gives as the reason.
fn said(status: u16, answer: &Value, secrets: &[&str]) -> String {
    let error = &answer["error"];
    let text = [&answer["error_description"], error, &error["message"], &answer["message"]].into_iter().find_map(|v| v.as_str().filter(|t| !t.trim().is_empty()));
    let Some(text) = text else { return format!("HTTP {status}") };
    clean(&secrets.iter().filter(|s| !s.is_empty()).fold(text.to_string(), |t, s| t.replace(s, "…")))
}

/// Text of a server's for the user: one line, not a page.
fn clean(text: &str) -> String {
    let line: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).take(300).collect();
    line.trim().trim_end_matches('.').into()
}

/// The code in what the browser brought back, if the service that Cube asked
/// sent it. One that isn't doesn't get to say anything, not even an error.
fn code(answer: &[(String, String)], offer: &Offer) -> Result<String, String> {
    let get = |name: &str| answer.iter().find(|(k, _)| k == name).map(|(_, v)| &**v).filter(|v| !v.is_empty());
    match get("iss") {
        Some(iss) if iss != offer.issuer => return Err("the answer came from another sign-in service than the one Cube asked".into()),
        None if offer.signs => return Err("the answer doesn’t say which sign-in service it came from".into()),
        _ => {}
    }
    if let Some(error) = get("error") {
        let more = get("error_description").map(|d| format!(": {}", clean(d))).unwrap_or_default();
        return Err(if error == "access_denied" { format!("the sign-in was declined{more}") } else { format!("the sign-in service refused ({}){more}", clean(error)) });
    }
    get("code").map(String::from).ok_or_else(|| "the sign-in service sent no code".into())
}

/// What the WWW-Authenticate header asks for: where the server describes its
/// sign-in, and the scopes it wants.
fn asked(header: &str) -> (Option<String>, Option<String>) {
    let (mut place, mut scope, mut bearer) = (None, None, false);
    let mut rest = header;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',', '=', '"']);
        if rest.is_empty() {
            return (place, scope);
        }
        let (word, after) = rest.split_at(rest.find([' ', '\t', ',', '=', '"']).unwrap_or(rest.len()));
        let Some(value) = after.trim_start_matches([' ', '\t']).strip_prefix('=') else {
            // No value: another way to sign in starts here.
            (bearer, rest) = (word.eq_ignore_ascii_case("bearer"), after);
            continue;
        };
        let value = value.trim_start_matches([' ', '\t']);
        let mut text = String::new();
        if let Some(quoted) = value.strip_prefix('"') {
            let mut chars = quoted.chars();
            while let Some(c) = chars.next().filter(|c| *c != '"') {
                text.extend(if c == '\\' { chars.next() } else { Some(c) });
            }
            rest = chars.as_str();
        } else {
            let (plain, after) = value.split_at(value.find([' ', '\t', ',']).unwrap_or(value.len()));
            (text, rest) = (plain.into(), after);
        }
        match word.to_ascii_lowercase().as_str() {
            "resource_metadata" if bearer => place = place.or(Some(text)),
            "scope" if bearer => scope = scope.or(Some(text)),
            _ => {}
        }
    }
}

/// 256 bits nobody can guess, as text.
fn random() -> Result<String, String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("the system gives no random numbers: {e}"))?;
    Ok(BASE64_URL_SAFE_NO_PAD.encode(bytes))
}

/// What PKCE shows of the verifier before the code is there.
fn s256(verifier: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier))
}

// Addresses.

/// A web address, taken apart. Two of the same place are equal.
#[derive(Clone, Debug, PartialEq)]
struct Url {
    /// https.
    secure: bool,
    host: String,
    port: u16,
    /// Never empty.
    path: String,
    query: Option<String>,
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)?;
        self.query.iter().try_for_each(|q| write!(f, "?{q}"))
    }
}

impl Url {
    /// Only with the characters that a URL may have, so whatever else reads it
    /// (the browser, or what starts that) finds the same in it. Not with a user
    /// name, which can pass for the host.
    fn read(text: &str) -> Option<Self> {
        if !text.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~:/?[]@!$&'()*+,;=%".contains(&b)) {
            return None;
        }
        let uri: ureq::http::Uri = text.parse().ok()?;
        let secure = match uri.scheme_str()? {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let host = uri.host().filter(|h| !h.is_empty())?;
        let port = match uri.authority()?.as_str().strip_prefix(host)? {
            "" | ":" => Some(if secure { 443 } else { 80 }),
            port => port.strip_prefix(':')?.parse().ok(),
        }?;
        let path = if uri.path().is_empty() { "/" } else { uri.path() };
        Some(Url { secure, host: host.to_ascii_lowercase(), port, path: path.into(), query: uri.query().map(String::from) })
    }

    /// An MCP server's own, from the settings.
    fn own(text: &str) -> Result<Self, String> {
        let url = Self::read(text.split('#').next().unwrap_or_default()).ok_or("the server’s URL isn’t one that Cube can sign in to")?;
        if url.secure || url.loopback() { Ok(url) } else { Err(format!("Cube signs in only to https addresses: on the way to {}, others could read the token", url.host)) }
    }

    /// On this computer.
    fn loopback(&self) -> bool {
        self.host == "localhost" || self.host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    fn origin(&self) -> String {
        let (scheme, usual) = if self.secure { ("https", 443) } else { ("http", 80) };
        if self.port == usual { format!("{scheme}://{}", self.host) } else { format!("{scheme}://{}:{}", self.host, self.port) }
    }

    /// As a server is named that doesn't say its name.
    fn canonical(&self) -> String {
        if self.path == "/" && self.query.is_none() { self.origin() } else { self.to_string() }
    }

    fn at(&self, path: String, query: Option<String>) -> Self {
        Url { path, query, ..self.clone() }
    }

    /// Where a server describes itself, the likeliest first.
    fn resource_places(&self) -> Vec<Self> {
        let known = "/.well-known/oauth-protected-resource";
        let path = if self.path == "/" { "" } else { &*self.path };
        let mut all = vec![self.at(format!("{known}{path}"), self.query.clone()), self.at(format!("{known}{path}"), None), self.at(known.into(), None)];
        all.dedup();
        all
    }

    /// Where a sign-in service describes itself: OAuth's place, then OpenID's.
    fn issuer_places(&self) -> Vec<Self> {
        let path = bare(&self.path);
        let mut all = vec![format!("/.well-known/oauth-authorization-server{path}"), format!("/.well-known/openid-configuration{path}"), format!("{path}/.well-known/openid-configuration")];
        all.dedup();
        all.into_iter().map(|p| self.at(p, None)).collect()
    }

    /// Whether the description at `place` may call this server `name`: by its
    /// URL, or as part of a larger whole, but then only where that one describes
    /// itself. Else a server could ask for a token that works for its neighbors.
    fn goes_by(&self, name: &str, place: &Url) -> bool {
        let Some(name) = Self::read(name) else { return false };
        let Some(rest) = bare(&self.path).strip_prefix(bare(&name.path)).filter(|_| name.origin() == self.origin()) else { return false };
        let whole = name.query.is_none() && (rest.is_empty() || rest.starts_with('/'));
        rest.is_empty() && name.query == self.query || whole && name.resource_places().first() == Some(place)
    }
}

fn bare(text: &str) -> &str {
    text.strip_suffix('/').unwrap_or(text)
}

fn encoded(text: &str) -> String {
    let one = |b: u8| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") };
    text.bytes().map(one).collect()
}

/// As a form sends it, and the end of a URL has it.
fn form(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={}", encoded(v))).collect::<Vec<_>>().join("&")
}

fn decoded(text: &str) -> String {
    let (text, mut out, mut i) = (text.as_bytes(), vec![], 0);
    let digit = |i: usize| text.get(i).and_then(|b| (*b as char).to_digit(16));
    while i < text.len() {
        match (text[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                i += 2;
            }
            (b'+', ..) => out.push(b' '),
            (b, ..) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into()
}

// The browser.

fn listen(port: u16) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

fn redirect(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

/// Whoever connected to the port: the browser, one hopes.
struct Caller {
    stream: TcpStream,
    head: Vec<u8>,
    since: Instant,
}

enum Heard {
    /// The method and what it asks for.
    Request(String, String),
    More,
    Gone,
}

impl Caller {
    /// Never waits.
    fn hear(&mut self) -> Heard {
        let mut part = [0; 4096];
        loop {
            match self.stream.read(&mut part) {
                Ok(0) => return Heard::Gone,
                Ok(n) => self.head.extend_from_slice(&part[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return if self.since.elapsed() < SILENT { Heard::More } else { Heard::Gone },
                Err(_) => return Heard::Gone,
            }
            if self.head.windows(4).any(|w| w == b"\r\n\r\n") {
                let text = String::from_utf8_lossy(&self.head);
                let mut words = text.lines().next().unwrap_or_default().split(' ').map(String::from);
                return Heard::Request(words.next().unwrap_or_default(), words.next().unwrap_or_default());
            }
            if self.head.len() > LONGEST {
                return Heard::Gone;
            }
        }
    }
}

/// Wait for the browser to come back with an answer to `state`. Anyone on this
/// computer can connect as well, and gets nowhere.
fn wait(listener: &TcpListener, state: &str, until: Instant, halt: Halt) -> Result<(TcpStream, Vec<(String, String)>), String> {
    let mut callers: Vec<Caller> = vec![];
    loop {
        if halt() {
            return Err(STOPPED.into());
        }
        if Instant::now() >= until {
            return Err("nobody finished the sign-in in the browser in time".into());
        }
        for _ in 0..MOST_CALLERS {
            let Ok((stream, _)) = listener.accept() else { break };
            if callers.len() == MOST_CALLERS {
                callers.remove(0);
            }
            if stream.set_nonblocking(true).is_ok() {
                callers.push(Caller { stream, head: vec![], since: Instant::now() });
            }
        }
        for mut caller in std::mem::take(&mut callers) {
            match caller.hear() {
                Heard::More => callers.push(caller),
                Heard::Gone => {}
                Heard::Request(method, target) => {
                    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                    if method != "GET" || path != "/callback" {
                        reply(caller.stream, "404 Not Found", "Nothing here", "This is where Cube waits for a sign-in.");
                        continue;
                    }
                    let answer: Vec<(String, String)> = query.split('&').map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (decoded(k), decoded(v))).collect();
                    if answer.iter().find(|(k, _)| k == "state").is_some_and(|(_, v)| v == state) {
                        return Ok((caller.stream, answer));
                    }
                    reply(caller.stream, "400 Bad Request", "Not the sign-in Cube waits for", "Use the page that Cube opened last, or start again in Cube.");
                }
            }
        }
        std::thread::sleep(SLICE);
    }
}

fn reply(mut stream: TcpStream, status: &str, title: &str, text: &str) {
    let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;");
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>Cube</title><style>:root{{color-scheme:light dark}}body{{font:1.1em system-ui,sans-serif;max-width:32em;margin:20vh auto;padding:0 1em}}</style><h1>{}</h1><p>{}</p></html>\n",
        safe(title),
        safe(text)
    );
    // The address has the code in it: not to be kept or passed on.
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n", page.len());
    let soon = Some(Duration::from_secs(2));
    // If the browser is gone, the user sees it in Cube.
    let _ = stream.set_nonblocking(false).and_then(|()| stream.set_write_timeout(soon)).and_then(|()| stream.write_all((head + &page).as_bytes()));
}

/// Show a web page in the user's browser, without waiting for that to close.
pub fn open_browser(url: &str) -> Result<(), String> {
    // Nothing else: what opens web pages also opens files and starts programs.
    // A place in the page is fine, with the same characters as the rest.
    let url = Url::read(&url.replacen('#', "?", 1)).map(|_| url).ok_or("only a web address opens in the browser")?;
    launch(url).map_err(|e| format!("the browser doesn’t open: {e}"))
}

#[cfg(unix)]
fn launch(url: &str) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    let mut c = std::process::Command::new(program);
    c.arg(url);
    start(c).map_err(|e| format!("{program}: {e}"))
}

/// Failures come soon. xdg-open can also last as long as the browser does.
#[cfg(unix)]
fn start(mut c: std::process::Command) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    // In a group of its own, Ctrl+C in Cube's terminal doesn't end the browser.
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn().map_err(|e| e.to_string())?;
    let (tx, ended) = channel();
    std::thread::spawn(move || tx.send(child.wait()));
    match ended.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(status)) if !status.success() => Err(status.to_string()),
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn launch(url: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, url) = (wide("open"), wide(url));
    let (tx, opened) = channel();
    // What opens the link may need COM, and this thread is someone else's.
    std::thread::spawn(move || {
        // SAFETY: both texts end in 0 and outlive the call; COM is left as it
        // was found.
        let done = unsafe {
            let com = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
            let done = ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), url.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
            if com >= 0 {
                CoUninitialize();
            }
            done as usize
        };
        let _ = tx.send(done);
    });
    match opened.recv_timeout(Duration::from_secs(5)) {
        // Values above 32 mean success.
        Ok(failed @ ..=32) => Err(format!("Windows gives error {failed}")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::{Arc, Mutex};

    fn url(text: &str) -> Url {
        Url::read(text).unwrap()
    }

    fn texts(all: Vec<Url>) -> Vec<String> {
        all.iter().map(Url::to_string).collect()
    }

    #[test]
    fn reads_what_a_server_asks_for() {
        let some = |a: &str, b: &str| (Some(a.to_string()), Some(b.to_string()));
        assert_eq!(asked(r#"Bearer realm="OAuth", resource_metadata="https://a.example/x", scope="read write""#), some("https://a.example/x", "read write"));
        assert_eq!(asked("Bearer error=\"insufficient_scope\",\t SCOPE = files:write ,resource_metadata=https://a.example/x"), some("https://a.example/x", "files:write"));
        assert_eq!(asked(r#"Basic realm="a, Bearer scope=\"no\"", bearer scope="a\"b", resource_metadata="u", DPoP scope="other""#), some("u", "a\"b"), "each way to sign in has its own");
        assert_eq!(asked(r#"Negotiate abc==, Basic scope="x""#), (None, None));
        for odd in ["", "Bearer", "Bearer scope", "Bearer scope=", "Bearer scope=\"", "Bearer scope=\"a\\", "=,\"\"=", "Bearer é=\"é\", é"] {
            asked(odd);
        }
        assert_eq!(asked("Bearer scope=\"open"), (None, Some("open".into())));
    }

    #[test]
    fn knows_where_to_look() {
        let known = "https://a.example/.well-known";
        assert_eq!(texts(url("https://a.example/public/mcp").resource_places()), [format!("{known}/oauth-protected-resource/public/mcp"), format!("{known}/oauth-protected-resource")]);
        assert_eq!(texts(url("https://A.example").resource_places()), [format!("{known}/oauth-protected-resource")]);
        assert_eq!(texts(url("https://a.example/mcp?p=1").resource_places()), ["/mcp?p=1", "/mcp", ""].map(|p| format!("{known}/oauth-protected-resource{p}")));
        for issuer in ["https://a.example/tenant1", "https://a.example/tenant1/"] {
            assert_eq!(texts(url(issuer).issuer_places()), [format!("{known}/oauth-authorization-server/tenant1"), format!("{known}/openid-configuration/tenant1"), "https://a.example/tenant1/.well-known/openid-configuration".into()]);
        }
        assert_eq!(texts(url("https://a.example/").issuer_places()), [format!("{known}/oauth-authorization-server"), format!("{known}/openid-configuration")]);
    }

    #[test]
    fn goes_only_to_proper_addresses() {
        assert_eq!(url("HTTPS://A.Example:443/B?c=D").to_string(), "https://a.example/B?c=D");
        assert_eq!(url("http://[::1]:80").to_string(), "http://[::1]/");
        for wrong in [
            "", "a.example", "/mcp", "ftp://a.example", "file:///etc/passwd", "javascript:alert(1)", "https://", "https:///x", "https://me@a.example/", "https://a.example:pw@b.example/", "https://a.example:99999/",
            "https://a.example:x/", "https://a.example\\@b.example", "https://a.example/ --flag", "https://a.example/\"", "https://a.example/`id`", "https://a.example/\n", "https://é.example/", "https://a.example/#top", "-h",
        ] {
            assert_eq!(Url::read(wrong), None, "{wrong}");
        }
        let (far, near) = (Web { local: false, halt: &|| false }, Web { local: true, halt: &|| false });
        for here in ["http://127.0.0.1:8080/x", "http://localhost/x", "http://[::1]:1/x"] {
            assert!(far.allowed(here).is_err() && near.allowed(here).is_ok() && Url::own(here).is_ok(), "{here}");
        }
        for plain in ["http://a.example/x", "http://192.168.1.2/x", "http://localhost.a.example/", "http://127.0.0.1.a.example/"] {
            assert!(far.allowed(plain).is_err() && near.allowed(plain).is_err() && Url::own(plain).is_err(), "{plain}");
        }
        assert!(far.allowed("https://a.example/x").is_ok());
        assert_eq!(Url::own("https://a.example/mcp#x").unwrap().canonical(), "https://a.example/mcp");
        assert_eq!(Url::own("https://a.example/").unwrap().canonical(), "https://a.example");
    }

    #[test]
    fn a_server_names_itself_and_no_other() {
        let known = "https://a.example/.well-known/oauth-protected-resource";
        let ok = |server: &str, name: &str, place: &str| url(server).goes_by(name, &url(&format!("{known}{place}")));
        assert!(ok("https://a.example/mcp", "https://a.example/mcp", "/mcp"));
        // Asana: from a place of its own.
        assert!(ok("https://a.example/v2/mcp", "https://a.example/v2/mcp", "/v2"));
        // Vercel, and GitHub without the slash that it has.
        assert!(ok("https://a.example", "https://a.example/", "") && ok("https://a.example/mcp", "https://A.example/mcp/", "/mcp/"));
        // Slack: all of the host, as the host itself says.
        assert!(ok("https://a.example/mcp", "https://a.example", "") && ok("https://a.example/t/mcp?p=1", "https://a.example/t", "/t"));
        assert!(!ok("https://a.example/mcp", "https://a.example", "/mcp"), "not the host's to say there");
        assert!(ok("https://a.example/mcp?p=1", "https://a.example/mcp?p=1", "/mcp?p=1") && ok("https://a.example/mcp?p=1", "https://a.example/mcp", "/mcp"));
        for other in ["https://b.example/mcp", "http://a.example/mcp", "https://a.example:8443/mcp", "https://a.example/mc", "https://a.example/mcp/x", "https://a.example/other", "https://a.example/mcp?p=2", "", "mcp"] {
            for place in ["", "/mcp", "/mcp?p=2", "/mc"] {
                assert!(!ok("https://a.example/mcp", other, place), "{other}");
            }
        }
    }

    #[test]
    fn makes_a_proof() {
        // RFC 7636, appendix B.
        assert_eq!(s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (a, b) = (random().unwrap(), random().unwrap());
        assert!(a.len() == 43 && a != b);
    }

    #[test]
    fn writes_forms() {
        let text = "a b+c&d=e/é%";
        assert_eq!(form(&[("k", text), ("l", "")]), "k=a%20b%2Bc%26d%3De%2F%C3%A9%25&l=");
        assert_eq!(decoded(&encoded(text)), text);
        assert_eq!((decoded("a+b"), decoded("%"), decoded("%4"), decoded("%zz%+1"), decoded("%C3")), ("a b".into(), "%".into(), "%4".into(), "%zz% 1".into(), "\u{fffd}".into()));
    }

    /// A folder for one test, in place of the settings.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("cube-mcp-oauth-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Folder(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("mcp-auth.json")
        }

        /// What is kept for `url`, changed.
        fn edit(&self, url: &str, what: impl FnOnce(&mut Kept)) {
            change(&self.file(), |all| {
                let mut k = kept(all, url).unwrap();
                what(&mut k);
                put(all, url, &k);
            })
            .unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample(access: &str) -> Kept {
        let app = App { id: "app".into(), secret: None, method: "none".into(), port: 1, ends: None };
        Kept { issuer: "https://a.example".into(), token_endpoint: "https://a.example/token".into(), resource: "https://a.example/mcp".into(), app, scopes: vec![], access: Some(access.into()), refresh: None, due: None, doubtful: false }
    }

    #[test]
    fn keeps_tokens_to_the_user_and_the_server() {
        let dir = Folder::new("keeps");
        let file = dir.file();
        let (one, two) = ("https://a.example/mcp", "https://a.example/mcp2");
        assert!(token_in(&file, one).is_none() && forget_in(&file, one).is_ok() && !dir.0.exists(), "asking leaves nothing behind");
        change(&file, |all| put(all, one, &sample("first"))).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |f: &Path| std::fs::metadata(f).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&file), mode(&dir.0)), (0o600, 0o700));
            // Also in place of one that others could read.
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
            change(&file, |all| put(all, two, &sample("second"))).unwrap();
            assert_eq!(mode(&file), 0o600);
        }
        #[cfg(not(unix))]
        change(&file, |all| put(all, two, &sample("second"))).unwrap();
        assert_eq!((token_in(&file, one).as_deref(), token_in(&file, two).as_deref()), (Some("first"), Some("second")));
        for other in ["https://a.example/", "https://a.example/mcp/", "https://b.example/mcp", ""] {
            assert_eq!(token_in(&file, other), None, "{other}");
        }
        // One that ended and can't be refreshed.
        dir.edit(two, |k| k.due = Some(now()));
        assert_eq!(token_in(&file, two), None);
        // The server refused the only one there is.
        assert_eq!(renewed(&file, one, Some("first")), None);
        assert_eq!(token_in(&file, one), None);
        forget_in(&file, one).unwrap();
        assert!(!load(&file).contains_key(one) && load(&file).contains_key(two) && !file.with_extension("tmp").exists());
    }

    #[test]
    fn takes_a_damaged_file_for_an_empty_one() {
        let dir = Folder::new("damaged");
        let (file, one) = (dir.file(), "https://a.example/mcp");
        std::fs::create_dir_all(&dir.0).unwrap();
        for text in ["", "{", "[]", "null", "\u{0}", r#"{"https://a.example/mcp": 3}"#, r#"{"https://a.example/mcp": {"access": "x"}}"#] {
            std::fs::write(&file, text).unwrap();
            assert!(token_in(&file, one).is_none() && renewed(&file, one, Some("x")).is_none(), "{text}");
            change(&file, |all| put(all, one, &sample("new"))).unwrap();
            assert_eq!(token_in(&file, one).as_deref(), Some("new"), "{text}");
        }
    }

    #[test]
    fn nothing_is_lost_when_many_write() {
        let dir = Folder::new("many");
        let file = dir.file();
        std::thread::scope(|s| {
            for i in 0..8 {
                let file = &file;
                s.spawn(move || change(file, |all| put(all, &format!("https://{i}.example/"), &sample("x"))).unwrap());
            }
        });
        assert_eq!(load(&file).len(), 8);
    }

    #[test]
    fn opens_only_web_pages() {
        for wrong in ["file:///etc/passwd", "-h", "calc.exe", "https://a.example/ x", "https://a.example/#\"x", "mailto:a@a.example", ""] {
            assert!(open_browser(wrong).unwrap_err().contains("web address"), "{wrong}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn does_not_wait_for_the_browser_to_close() {
        let run = |program: &str, arg: &str| {
            let mut c = std::process::Command::new(program);
            c.arg(arg);
            start(c)
        };
        assert!(run("false", "").is_err() && run("cube-no-such-program", "").is_err() && run("true", "").is_ok());
        let since = Instant::now();
        assert!(run("sleep", "4").is_ok() && since.elapsed() < Duration::from_secs(3));
    }

    /// A request that the fake service got: the fields are of the query or the form.
    #[derive(Clone)]
    struct Got {
        what: String,
        fields: Vec<(String, String)>,
        json: Value,
        auth: String,
    }

    impl Got {
        fn get(&self, name: &str) -> &str {
            self.fields.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
        }
    }

    /// An MCP server at `/mcp`, and the service that signs people in for it.
    struct Fake {
        origin: String,
        got: Arc<Mutex<Vec<Got>>>,
    }

    type Said = (u16, Value);

    impl Fake {
        /// `twist` gets each request and what a proper service says to it, and
        /// gives what this one says. With 302, that is where to.
        fn new(twist: impl Fn(&str, &Got, Said) -> Said + Send + 'static) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let got = Arc::new(Mutex::new(vec![]));
            let (home, log) = (origin.clone(), got.clone());
            std::thread::spawn(move || {
                let mut service = Service { origin: home.clone(), count: 0, apps: vec![], codes: vec![], refresh: String::new() };
                for mut socket in listener.incoming().flatten() {
                    let mut lines = BufReader::new(socket.try_clone().unwrap());
                    let mut head = String::new();
                    while !head.ends_with("\r\n\r\n") && lines.read_line(&mut head).is_ok_and(|n| n > 0) {}
                    let header = |name: &str| head.lines().filter_map(|l| l.split_once(": ")).find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v);
                    let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
                    lines.read_exact(&mut body).unwrap();
                    let body = String::from_utf8(body).unwrap();
                    let (what, _) = head.split_once(" HTTP/").unwrap_or_default();
                    let (what, query) = what.split_once('?').unwrap_or((what, &body));
                    let fields = query.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (decoded(k), decoded(v))).collect();
                    let got = Got { what: what.into(), fields, json: serde_json::from_str(&body).unwrap_or_default(), auth: header("authorization").into() };
                    log.lock().unwrap().push(got.clone());
                    let before = service.refresh.clone();
                    let proper = service.answer(&got);
                    let (status, answer) = twist(&home, &got, proper);
                    if answer["access_token"].is_null() {
                        // It never got that far.
                        service.refresh = before;
                    }
                    let place = answer.as_str().map(|to| format!("location: {to}\r\n")).unwrap_or_default();
                    let answer = answer.to_string();
                    let _ = write!(socket, "HTTP/1.1 {status} X\r\nconnection: close\r\n{place}content-type: application/json\r\ncontent-length: {}\r\n\r\n{answer}", answer.len());
                }
            });
            Fake { origin, got }
        }

        fn proper() -> Self {
            Self::new(|_, _, said| said)
        }

        fn url(&self) -> String {
            format!("{}/mcp", self.origin)
        }

        /// The requests for `what`.
        fn got(&self, what: &str) -> Vec<Got> {
            self.got.lock().unwrap().iter().filter(|g| g.what == what).cloned().collect()
        }

        fn sign_in(&self, dir: &Folder, user: &User) -> Result<(), String> {
            sign_in_at(&dir.file(), &self.url(), "", &|url| user.open(url), &|| false, Duration::from_secs(5))
        }
    }

    struct Service {
        origin: String,
        count: usize,
        /// Where each app's browser may come back to.
        apps: Vec<String>,
        /// Each with the proof and the address it was asked for with.
        codes: Vec<(String, String, String)>,
        refresh: String,
    }

    impl Service {
        fn answer(&mut self, got: &Got) -> Said {
            let o = &self.origin;
            let mcp = format!("{o}/mcp");
            self.count += 1;
            let n = self.count;
            match &*got.what {
                "GET /.well-known/oauth-protected-resource/mcp" => (200, json!({"resource": mcp, "authorization_servers": [o], "scopes_supported": ["read", "write"]})),
                "GET /.well-known/oauth-authorization-server" => (
                    200,
                    json!({"issuer": o, "authorization_endpoint": format!("{o}/authorize?from=mcp"), "token_endpoint": format!("{o}/token"), "registration_endpoint": format!("{o}/register"), "scopes_supported": ["read", "write", "offline_access"],
                        "code_challenge_methods_supported": ["plain", "S256"], "token_endpoint_auth_methods_supported": ["client_secret_basic", "none"], "authorization_response_iss_parameter_supported": true}),
                ),
                "POST /register" => {
                    self.apps.push(got.json["redirect_uris"][0].as_str().unwrap().into());
                    (201, json!({"client_id": format!("app {}", self.apps.len())}))
                }
                "GET /authorize" => {
                    let app: usize = got.get("client_id").strip_prefix("app ").unwrap().parse().unwrap();
                    let back = got.get("redirect_uri");
                    assert_eq!((back, got.get("response_type"), got.get("code_challenge_method"), got.get("resource"), got.get("from")), (&*self.apps[app - 1], "code", "S256", &*mcp, "mcp"));
                    self.codes.push((format!("code+{n}"), got.get("code_challenge").into(), back.into()));
                    (302, format!("{back}?{}", form(&[("code", &format!("code+{n}")), ("state", got.get("state")), ("iss", o)])).into())
                }
                "POST /token" => {
                    assert_eq!(got.get("resource"), mcp);
                    let good = match got.get("grant_type") {
                        "authorization_code" => self.codes.iter().position(|c| *c == (got.get("code").into(), s256(got.get("code_verifier")), got.get("redirect_uri").into())).map(|i| _ = self.codes.remove(i)).is_some(),
                        "refresh_token" => got.get("refresh_token") == self.refresh,
                        _ => false,
                    };
                    if !good {
                        return (400, json!({"error": "invalid_grant", "error_description": "That is no good."}));
                    }
                    self.refresh = format!("refresh-{n}");
                    (200, json!({"access_token": format!("access-{n}"), "token_type": "bearer", "expires_in": 3600, "refresh_token": self.refresh}))
                }
                _ => (404, Value::Null),
            }
        }
    }

    /// Who has the browser. `answer` changes where the service sends it back to.
    struct User {
        answer: fn(String) -> String,
        /// The page each visit ended at.
        saw: Arc<Mutex<Vec<String>>>,
        opened: Mutex<Vec<String>>,
    }

    impl User {
        fn new() -> Self {
            Self::who(|to| to)
        }

        fn who(answer: fn(String) -> String) -> Self {
            User { answer, saw: Arc::default(), opened: Mutex::default() }
        }

        fn open(&self, url: &str) -> Result<(), String> {
            self.opened.lock().unwrap().push(url.into());
            let (url, answer, saw) = (url.to_string(), self.answer, self.saw.clone());
            std::thread::spawn(move || {
                let back = answer(visit(&url).1);
                let (status, page) = visit(&back);
                saw.lock().unwrap().push(format!("{status} {page}"));
            });
            Ok(())
        }

        fn saw(&self) -> String {
            let until = Instant::now() + Duration::from_secs(5);
            while self.saw.lock().unwrap().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            self.saw.lock().unwrap().join("\n")
        }
    }

    /// The status, and where it sends the browser or else the page.
    fn visit(url: &str) -> (u16, String) {
        let agent = cube_http::to(url).http_status_as_error(false).max_redirects(0).timeout_global(Some(Duration::from_secs(5))).build().new_agent();
        let Ok(mut r) = agent.get(url).call() else { return (0, String::new()) };
        let place = r.headers().get("location").map(|l| l.to_str().unwrap().to_string());
        (r.status().as_u16(), place.unwrap_or_else(|| r.body_mut().read_to_string().unwrap()))
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn signs_in_and_stays_signed_in() {
        let (dir, fake, user) = (Folder::new("whole"), Fake::proper(), User::new());
        let (file, url) = (dir.file(), fake.url());
        fake.sign_in(&dir, &user).unwrap();
        assert!(user.saw().contains("200 ") && user.saw().contains("Signed in"), "{}", user.saw());
        let app = &fake.got("POST /register")[0].json;
        assert_eq!((&app["client_name"], &app["application_type"], &app["token_endpoint_auth_method"], &app["scope"]), (&json!("Cube"), &json!("native"), &json!("none"), &json!("read write offline_access")));
        let asked = &fake.got("GET /authorize")[0];
        assert_eq!((asked.get("scope"), asked.get("prompt")), ("read write offline_access", "consent"));
        assert_eq!(fake.got("POST /token")[0].get("client_id"), "app 1");

        let first = token_in(&file, &url).unwrap();
        assert!(first.starts_with("access-") && token_in(&file, &url).as_ref() == Some(&first));
        assert_eq!(fake.got("POST /token").len(), 1, "it is good for an hour");
        // About to end: refreshed, each time with the newest refresh token.
        let mut last = first.clone();
        for _ in 0..2 {
            dir.edit(&url, |k| k.due = Some(now()));
            let next = token_in(&file, &url).unwrap();
            assert_ne!(next, last);
            last = next;
        }
        // The server refuses one that Cube has replaced since.
        assert_eq!((renewed(&file, &url, Some(&first)), fake.got("POST /token").len()), (Some(last.clone()), 3));
        let next = renewed(&file, &url, Some(&last)).unwrap();
        assert_ne!(next, last);

        // Again: the app is known, at the same address, and nothing it could do is lost.
        fake.sign_in(&dir, &User::new()).unwrap();
        assert_eq!((fake.got("POST /register").len(), fake.got("GET /authorize")[1].get("client_id")), (1, "app 1"));
        // More rights: a new app, as this one was registered for less.
        let more = r#"Bearer error="insufficient_scope", scope="admin""#;
        sign_in_at(&file, &url, more, &|u| User::new().open(u), &|| false, Duration::from_secs(5)).unwrap();
        assert_eq!((fake.got("POST /register").len(), fake.got("GET /authorize")[2].get("scope")), (2, "admin read write offline_access"));

        // The service took it back.
        dir.edit(&url, |k| (k.refresh, k.due) = (Some("stolen".into()), Some(now())));
        assert_eq!(token_in(&file, &url), None);
        assert!(!kept(&load(&file), &url).unwrap().works());
        let asked = fake.got("POST /token").len();
        assert_eq!((token_in(&file, &url), fake.got("POST /token").len()), (None, asked), "it doesn't ask again");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn refreshes_once_for_all() {
        let (dir, fake) = (Folder::new("once"), Fake::proper());
        fake.sign_in(&dir, &User::new()).unwrap();
        dir.edit(&fake.url(), |k| k.due = Some(now()));
        let (file, url) = (&dir.file(), &fake.url());
        let all: Vec<_> = std::thread::scope(|s| (0..6).map(|_| s.spawn(move || token_in(file, url).unwrap())).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
        assert!(all.iter().all(|t| *t == all[0]) && fake.got("POST /token").len() == 2);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_failing_service_ends_no_sign_in() {
        let broken = Arc::new(Mutex::new(Value::Null));
        let how = broken.clone();
        let fake = Fake::new(move |_, got, said| match &*how.lock().unwrap() {
            Value::Null => said,
            how if got.what == "POST /token" => (how[0].as_u64().unwrap() as u16, how[1].clone()),
            _ => said,
        });
        let (dir, url) = (Folder::new("failing"), fake.url());
        fake.sign_in(&dir, &User::new()).unwrap();
        let old = token_in(&dir.file(), &url).unwrap();
        dir.edit(&url, |k| k.due = Some(now()));
        for answer in [json!([503, null]), json!([429, {"error": "slow_down"}]), json!([400, {"error": "temporarily_unavailable"}]), json!([403, "a page"]), json!([200, {}])] {
            *broken.lock().unwrap() = answer;
            assert_eq!((token_in(&dir.file(), &url).as_ref(), renewed(&dir.file(), &url, Some(&old))), (Some(&old), None));
        }
        *broken.lock().unwrap() = Value::Null;
        let new = token_in(&dir.file(), &url).unwrap();
        assert_ne!(new, old);
        // GitHub says 200 to what is over for good. The app is gone, too.
        *broken.lock().unwrap() = json!([200, {"error": "invalid_client"}]);
        assert_eq!(renewed(&dir.file(), &url, Some(&new)), None);
        *broken.lock().unwrap() = Value::Null;
        fake.sign_in(&dir, &User::new()).unwrap();
        assert_eq!(fake.got("POST /register").len(), 2);
    }

    /// Atlassian has no description of the server. OpenID's place has the rest.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn signs_in_to_older_servers() {
        let fake = Fake::new(|o, got, said| match &*got.what {
            "GET /.well-known/oauth-protected-resource/mcp" => (404, Value::Null),
            "GET /.well-known/oauth-authorization-server" => (200, "a page".into()),
            "GET /.well-known/openid-configuration" => (200, json!({"issuer": o, "authorization_endpoint": format!("{o}/authorize?from=mcp"), "token_endpoint": format!("{o}/token"), "registration_endpoint": format!("{o}/register"), "code_challenge_methods_supported": ["S256"]})),
            _ => said,
        });
        let dir = Folder::new("older");
        fake.sign_in(&dir, &User::new()).unwrap();
        assert!(token_in(&dir.file(), &fake.url()).is_some());
        assert!(fake.got("GET /authorize")[0].fields.iter().all(|(k, _)| k != "scope"), "it named none");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn shows_a_secret_as_the_service_wants_it() {
        for (offered, asks) in [(json!(["client_secret_basic"]), "client_secret_basic"), (json!(["client_secret_basic", "client_secret_post"]), "client_secret_post")] {
            let fake = Fake::new(move |_, got, (status, mut said)| {
                match &*got.what {
                    "GET /.well-known/oauth-authorization-server" => said["token_endpoint_auth_methods_supported"] = offered.clone(),
                    "POST /register" => said["client_secret"] = "s+cret".into(),
                    _ => {}
                }
                (status, said)
            });
            let dir = Folder::new(asks);
            fake.sign_in(&dir, &User::new()).unwrap();
            assert_eq!(fake.got("POST /register")[0].json["token_endpoint_auth_method"], asks);
            let shown = &fake.got("POST /token")[0];
            if asks == "client_secret_basic" {
                assert_eq!((&*shown.auth, shown.get("client_secret")), (&*format!("Basic {}", BASE64_STANDARD.encode("app%201:s%2Bcret")), ""));
            } else {
                assert_eq!((&*shown.auth, shown.get("client_id"), shown.get("client_secret")), ("", "app 1", "s+cret"));
            }
        }
    }

    /// Signing in to a server that says `value` for `field` at `what` instead.
    fn refusal(what: &'static str, field: &'static str, value: impl Fn(&str) -> Value + Send + 'static) -> (Fake, String) {
        let fake = Fake::new(move |o, got, (status, mut said)| {
            if got.what == what {
                said[field] = value(o);
            }
            (status, said)
        });
        let dir = Folder::new(&format!("refusal-{field}-{}", fake.origin.rsplit(':').next().unwrap()));
        let nobody = User::new();
        let why = fake.sign_in(&dir, &nobody).unwrap_err();
        assert!(nobody.opened.lock().unwrap().is_empty() && token_in(&dir.file(), &fake.url()).is_none(), "{why}");
        (fake, why)
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn trusts_no_wrong_description() {
        let (server, service) = ("GET /.well-known/oauth-protected-resource/mcp", "GET /.well-known/oauth-authorization-server");
        let (fake, why) = refusal(server, "resource", |_| "https://bank.example/mcp".into());
        assert!(why.contains("for https://bank.example/mcp") && fake.got(service).is_empty(), "{why}");
        let (_, why) = refusal(server, "resource", |_| Value::Null);
        assert!(why.contains("doesn’t say which server"), "{why}");
        let (_, why) = refusal(service, "issuer", |_| "https://bank.example".into());
        assert!(why.contains("https://bank.example"), "{why}");
        for (field, to) in [("authorization_endpoint", "http://a.example/authorize"), ("authorization_endpoint", "file:///usr/bin/calc"), ("token_endpoint", "http://a.example/token"), ("registration_endpoint", "javascript:x")] {
            let (fake, why) = refusal(service, field, move |_| to.into());
            assert!(why.contains("isn’t a proper https one") && fake.got("POST /register").is_empty(), "{why}");
        }
        let (_, why) = refusal(server, "authorization_servers", |_| json!(["http://a.example"]));
        assert!(why.contains("http://a.example"), "{why}");
        for methods in [json!(["plain"]), Value::Null] {
            let (_, why) = refusal(service, "code_challenge_methods_supported", move |_| methods.clone());
            assert!(why.contains("PKCE"), "{why}");
        }
        let (_, why) = refusal(service, "registration_endpoint", |_| Value::Null);
        assert!(why.contains("Cube isn’t one of them") && why.contains("`headers`") && why.contains("mcp.json"), "{why}");
        // More than anyone needs.
        let (_, why) = refusal(service, "more", |_| " ".repeat(LARGEST as usize).into());
        assert!(why.contains("doesn’t say how to sign in"), "{why}");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn is_not_sent_elsewhere() {
        let fake = Fake::new(|o, got, said| if got.what.contains("/.well-known/") { (302, format!("{o}/elsewhere").into()) } else { said });
        let why = fake.sign_in(&Folder::new("elsewhere"), &User::new()).unwrap_err();
        assert!(why.contains("doesn’t say how to sign in") && fake.got("GET /elsewhere").is_empty(), "{why}");
        let fake = Fake::new(|o, got, said| if got.what.starts_with("POST") { (307, format!("{o}/elsewhere").into()) } else { said });
        let why = fake.sign_in(&Folder::new("elsewhere"), &User::new()).unwrap_err();
        assert!(why.contains("HTTP 307") && fake.got("POST /elsewhere").is_empty(), "{why}");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn hears_only_the_answer_it_waits_for() {
        let (dir, fake) = (Folder::new("callers"), Fake::proper());
        let user = User::who(|to| {
            let base = to.split("/callback").next().unwrap().to_string();
            // One that never says anything, one that never gets to the end.
            let reserve: Vec<_> = (0..3).map(|_| TcpStream::connect(base.strip_prefix("http://").unwrap()).unwrap()).collect();
            (&reserve[1]).write_all(b"GET /callback?state=").unwrap();
            for (path, status) in [("/favicon.ico", 404), ("/callback", 400), ("/callback?state=guess&code=mine", 400), ("/callback?code=mine&error=access_denied", 400), ("/", 404)] {
                assert_eq!(visit(&format!("{base}{path}")).0, status, "{path}");
            }
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(3));
                drop(reserve);
            });
            to
        });
        let since = Instant::now();
        fake.sign_in(&dir, &user).unwrap();
        assert!(since.elapsed() < Duration::from_secs(3) && user.saw().contains("Signed in"), "{}", user.saw());
        assert!(fake.got("POST /token").iter().all(|g| g.get("code") != "mine"));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn says_what_went_wrong() {
        // Without the code, and with an error of the service's or its name changed.
        let with = |answer: fn(String) -> String| {
            let (dir, fake, user) = (Folder::new("wrong"), Fake::proper(), User::who(answer));
            let why = fake.sign_in(&dir, &user).unwrap_err();
            assert!(fake.got("POST /token").is_empty() && token_in(&dir.file(), &fake.url()).is_none());
            (why, user.saw())
        };
        let (why, page) = with(|to| to.replace("code=", "error=access_denied&error_description=%3Cb%3ENo%3C/b%3E%0Athanks.&was="));
        assert_eq!(why, "the sign-in was declined: <b>No</b> thanks");
        assert!(page.contains("Not signed in") && page.contains("&lt;b&gt;No&lt;/b&gt;") && !page.contains("<b>"), "{page}");
        let (why, _) = with(|to| to.replace("code=", "error=invalid_scope&was="));
        assert!(why.contains("(invalid_scope)"), "{why}");
        assert!(with(|to| to.replace("code=", "was=")).0.contains("no code"));
        for (why, page) in [with(|to| to.split("&iss=").next().unwrap().into()), with(|to| to + "x"), with(|to| to.replace("code=", "error=no&error_description=LIES&was=") + "x")] {
            assert!(why.contains("sign-in service") && !(why + &page).contains("LIES"), "{page}");
        }
    }

    /// Whatever a service says, or repeats.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn tells_no_secrets() {
        let fake = Fake::new(|_, got, (status, mut said)| match &*got.what {
            "POST /register" => {
                said["client_secret"] = "s3cret".into();
                (status, said)
            }
            "POST /token" => (400, json!({"error": "invalid_grant", "error_description": format!("bad: {:?}", got.fields)})),
            _ => (status, said),
        });
        let user = User::new();
        let why = fake.sign_in(&Folder::new("secrets"), &user).unwrap_err();
        let got = &fake.got("POST /token")[0];
        assert!(why.contains("bad: ") && why.contains("authorization_code"), "{why}");
        for secret in ["s3cret", got.get("code"), got.get("code_verifier")] {
            assert!(!secret.is_empty() && !why.contains(secret) && !user.saw().contains(secret), "{why}");
        }
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn stops_when_told_to() {
        let (dir, fake) = (Folder::new("halt"), Fake::proper());
        let opened = Mutex::new(None);
        let open = |_: &str| {
            *opened.lock().unwrap() = Some(Instant::now());
            Ok(())
        };
        let halt = || opened.lock().unwrap().is_some_and(|t| t.elapsed() > Duration::from_millis(200));
        assert_eq!(sign_in_at(&dir.file(), &fake.url(), "", &open, &halt, PATIENCE), Err(STOPPED.into()));
        assert!(opened.lock().unwrap().unwrap().elapsed() < Duration::from_secs(1));
        // Nobody signs in, or the browser doesn't open.
        let why = sign_in_at(&dir.file(), &fake.url(), "", &|_| Ok(()), &|| false, Duration::from_millis(200)).unwrap_err();
        assert!(why.contains("in time"), "{why}");
        assert_eq!(sign_in_at(&dir.file(), &fake.url(), "", &|_| Err("no browser".into()), &|| false, PATIENCE), Err("no browser".into()));
        // The server takes its time.
        let slow = Fake::new(|_, _, said| {
            std::thread::sleep(Duration::from_secs(3));
            said
        });
        let since = Instant::now();
        assert_eq!(sign_in_at(&dir.file(), &slow.url(), "", &open, &|| since.elapsed() > Duration::from_millis(200), PATIENCE), Err(STOPPED.into()));
        assert!(since.elapsed() < Duration::from_secs(1));
    }

    /// A sign-in that came to nothing: maybe the service doesn't know Cube any
    /// more, which it says only to the user.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn registers_again_after_a_failure() {
        let (dir, fake) = (Folder::new("again"), Fake::proper());
        fake.sign_in(&dir, &User::new()).unwrap();
        let token = token_in(&dir.file(), &fake.url());
        sign_in_at(&dir.file(), &fake.url(), "", &|_| Ok(()), &|| false, Duration::from_millis(100)).unwrap_err();
        assert_eq!((fake.got("POST /register").len(), token_in(&dir.file(), &fake.url())), (1, token), "what there was still works");
        fake.sign_in(&dir, &User::new()).unwrap();
        fake.sign_in(&dir, &User::new()).unwrap();
        assert_eq!(fake.got("POST /register").len(), 2);
    }
}
