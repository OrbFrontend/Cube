//! Where a configured endpoint URL sends requests, and what the provider on
//! that route does differently. Ported from Orb's `endpoint_profiles.py` and
//! `providers/`: everything is read from the URL's shape, never the model name.

/// The wire protocol of a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Protocol {
    /// `POST …/chat/completions`
    OpenAi,
    /// Anthropic Messages, `POST …/messages`
    Anthropic,
}

/// How the key travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Auth {
    /// `Authorization: Bearer KEY`
    Bearer,
    /// `x-api-key: KEY` plus `anthropic-version`
    XApiKey,
}

/// One concrete resource resolved from a configured endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub protocol: Protocol,
    pub url: String,
    pub models_url: String,
    pub auth: Auth,
    /// The configured URL named this resource outright: no probing.
    pub authoritative: bool,
}

/// An endpoint Cube knows by its host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    pub name: &'static str,
    pub url: &'static str,
    /// The environment variable a key is read from when none is saved ("": none needed).
    pub key_var: &'static str,
    /// The model used until you choose one ("": you choose).
    pub model: &'static str,
    /// Where you make a key ("": none needed).
    pub keys_page: &'static str,
}

const fn p(name: &'static str, url: &'static str, key_var: &'static str, model: &'static str, keys_page: &'static str) -> Preset {
    Preset { name, url, key_var, model, keys_page }
}

/// The endpoints offered in settings.
pub const PRESETS: [Preset; 1] = [p("llama.cpp", "http://localhost:8080/v1", "", "", "")];

/// Not offered, but once you type their URL they still have their key
/// variable, usual model and keys page.
pub const KNOWN: [Preset; 4] = [
    p("OpenRouter", "https://openrouter.ai/api/v1", "OPENROUTER_API_KEY", "anthropic/claude-haiku-5.5", "https://openrouter.ai/settings/keys"),
    p("Anthropic", "https://api.anthropic.com/v1/messages", "ANTHROPIC_API_KEY", "claude-haiku-5-5", "https://console.anthropic.com/settings/keys"),
    p("OpenAI", "https://api.openai.com/v1", "OPENAI_API_KEY", "", "https://platform.openai.com/api-keys"),
    p("Google AI Studio", "https://generativelanguage.googleapis.com/v1beta/openai", "GEMINI_API_KEY", "", "https://aistudio.google.com/apikey"),
];

pub const DEFAULT_ENDPOINT: &str = PRESETS[0].url;

/// The default endpoint of older Cubes, which their configs don't name.
pub const OLD_DEFAULT_ENDPOINT: &str = KNOWN[0].url;

/// The provider an endpoint URL belongs to, by host, offered or not.
pub fn preset(url: &str) -> Option<Preset> {
    let host = split(url.trim()).map(|u| u.host.to_ascii_lowercase())?;
    PRESETS.into_iter().chain(KNOWN).find(|p| split(p.url).is_some_and(|u| u.host == host))
}

/// Whether the endpoint is on this machine, where servers rarely want a key.
pub fn is_local(url: &str) -> bool {
    split(url.trim()).is_some_and(|u| {
        let host = match u.host.rsplit_once(':') {
            Some((h, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) && (!h.contains('[') || h.ends_with(']')) => h,
            _ => u.host,
        };
        matches!(host, "localhost" | "[::1]") || host.starts_with("127.")
    })
}

struct Url<'a> {
    scheme: &'a str,
    host: &'a str,
    path: &'a str,
    /// With its leading `?`, or empty.
    query: &'a str,
}

fn split(url: &str) -> Option<Url<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = rest.split('#').next().unwrap_or("");
    let (rest, query) = rest.find('?').map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
    let (host, path) = rest.find('/').map_or((rest, ""), |i| (&rest[..i], &rest[i..]));
    (!host.is_empty()).then_some(Url { scheme, host, path, query })
}

fn with_path(u: &Url, path: &str) -> String {
    format!("{}://{}{path}{}", u.scheme, u.host, u.query)
}

fn clean(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

fn resource(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAi => "/chat/completions",
        Protocol::Anthropic => "/messages",
    }
}

fn resource_route(protocol: Protocol, url: &str, authoritative: bool) -> Route {
    let url = clean(url);
    let models_url = match split(url) {
        Some(u) => {
            let path = u.path.trim_end_matches('/');
            let base = path.strip_suffix(resource(protocol)).unwrap_or(path);
            with_path(&u, &format!("{base}/models"))
        }
        None => format!("{url}/models"),
    };
    let auth = if protocol == Protocol::Anthropic { Auth::XApiKey } else { Auth::Bearer };
    Route { protocol, url: url.to_string(), models_url, auth, authoritative }
}

fn base_route(protocol: Protocol, base: &str, authoritative: bool) -> Route {
    let base = clean(base);
    let url = match split(base) {
        Some(u) => with_path(&u, &format!("{}{}", u.path.trim_end_matches('/'), resource(protocol))),
        None => format!("{base}{}", resource(protocol)),
    };
    resource_route(protocol, &url, authoritative)
}

/// The route the URL's shape names, without probing.
pub fn deterministic(endpoint: &str) -> Route {
    let path = split(clean(endpoint)).map_or_else(|| clean(endpoint).to_lowercase(), |u| u.path.trim_end_matches('/').to_lowercase());
    if path.ends_with("/chat/completions") {
        return resource_route(Protocol::OpenAi, endpoint, true);
    }
    if path.ends_with("/messages") {
        return resource_route(Protocol::Anthropic, endpoint, true);
    }
    // Google's own OpenAI base path is as explicit as a resource URL.
    base_route(Protocol::OpenAi, endpoint, Dialect::of(endpoint) == Dialect::Google)
}

/// Routes to try in order. An explicit or learned route is the only one;
/// an ambiguous URL also tries the Messages sibling, the conventional `/v1`
/// at the host root, then Google's OpenAI base there. Callers move on on a
/// 404 or 405.
pub fn candidates(endpoint: &str, learned: Option<&Route>) -> Vec<Route> {
    if let Some(r) = learned {
        return vec![r.clone()];
    }
    let primary = deterministic(endpoint);
    let Some(u) = split(clean(endpoint)).filter(|_| !primary.authoritative) else { return vec![primary] };
    let root = format!("{}://{}", u.scheme, u.host);
    let mut out = vec![
        primary,
        base_route(Protocol::Anthropic, endpoint, false),
        base_route(Protocol::OpenAi, &format!("{root}/v1"), false),
        base_route(Protocol::Anthropic, &format!("{root}/v1"), false),
        base_route(Protocol::OpenAi, &format!("{root}/v1beta/openai"), false),
    ];
    let mut seen = std::collections::HashSet::new();
    out.retain(|r| seen.insert((r.protocol, r.url.clone())));
    out
}

/// The route's auth, and after a 401/403 a bounded alternative: an ambiguous
/// route may need the other family before the server says the resource is
/// wrong; an explicit OpenAI route keeps Bearer.
pub fn auth_families(route: &Route, status: u16) -> Vec<Auth> {
    let primary = route.auth;
    if status != 401 && status != 403 {
        return vec![primary];
    }
    if route.protocol != Protocol::Anthropic && route.authoritative {
        return vec![primary];
    }
    vec![primary, if primary == Auth::Bearer { Auth::XApiKey } else { Auth::Bearer }]
}

/// What a provider speaking OpenAI's protocol does differently. Generic is
/// the default for any route not recognized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// OpenAI's own API (and Azure's): refuses fields it doesn't know.
    OpenAi,
    /// Any other OpenAI-compatible server: local ones (llama.cpp, vLLM, …)
    /// read `chat_template_kwargs`.
    Generic,
    /// Routes each model to an upstream provider; keeps a session per run.
    OpenRouter,
    /// AI Studio's `/v1beta/openai` compatibility layer.
    Google,
    /// Z.ai (and Zhipu's bigmodel.cn): keeps earlier reasoning only when
    /// told `thinking.clear_thinking: false`.
    ZAi,
    /// DeepSeek's own API: with tools, HTTP 400 if an earlier reply comes
    /// without `reasoning_content`, also one another model wrote.
    DeepSeek,
}

impl Dialect {
    pub fn of(url: &str) -> Self {
        let segs: Vec<String> = split(clean(url)).map_or("", |u| u.path).split('/').filter(|s| !s.is_empty()).map(str::to_lowercase).collect();
        if segs.windows(2).any(|w| (w[0] == "v1beta" || w[0] == "v1alpha") && w[1] == "openai") {
            Dialect::Google
        } else if url.to_lowercase().contains("openrouter.ai") {
            Dialect::OpenRouter
        } else {
            let host = split(clean(url)).map(|u| u.host.to_ascii_lowercase()).unwrap_or_default();
            let host = host.rsplit_once(':').map_or(host.as_str(), |(h, _)| h);
            let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
            if host == "api.openai.com" || on("openai.azure.com") {
                Dialect::OpenAi
            } else if on("z.ai") || on("bigmodel.cn") {
                Dialect::ZAi
            } else if on("deepseek.com") {
                Dialect::DeepSeek
            } else {
                Dialect::Generic
            }
        }
    }

    /// Headers beyond auth. OpenRouter keeps a run on the provider holding
    /// its cache by session; without one, routing keys on the first user
    /// message, which carries a new screenshot every turn.
    pub fn extra_headers(self, session: &str) -> Vec<(&'static str, String)> {
        match self {
            Dialect::OpenRouter => vec![("X-Title", "Cube".into()), ("X-Session-Id", session.into())],
            _ => vec![],
        }
    }

    /// A catalogue id as generation expects it.
    pub fn normalize_model_id(self, id: &str) -> String {
        match self {
            Dialect::Google => id.strip_prefix("models/").unwrap_or(id).into(),
            _ => id.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(rs: &[Route]) -> Vec<(Protocol, &str)> {
        rs.iter().map(|r| (r.protocol, r.url.as_str())).collect()
    }

    #[test]
    fn explicit_shapes_are_authoritative() {
        let r = deterministic("https://api.anthropic.com/v1/messages/");
        assert_eq!((r.protocol, r.auth, r.authoritative), (Protocol::Anthropic, Auth::XApiKey, true));
        assert_eq!(r.models_url, "https://api.anthropic.com/v1/models");
        let r = deterministic("http://box:8080/v1/chat/completions?x=1");
        assert_eq!((r.protocol, r.authoritative, r.models_url.as_str()), (Protocol::OpenAi, true, "http://box:8080/v1/models?x=1"));
        let r = deterministic("https://generativelanguage.googleapis.com/v1beta/openai");
        assert_eq!((r.url.as_str(), r.authoritative), ("https://generativelanguage.googleapis.com/v1beta/openai/chat/completions", true));
        assert_eq!(candidates("https://api.anthropic.com/v1/messages", None).len(), 1);
    }

    #[test]
    fn ambiguous_urls_probe_the_host() {
        let rs = candidates("https://proxy.example/api", None);
        assert_eq!(
            urls(&rs),
            [
                (Protocol::OpenAi, "https://proxy.example/api/chat/completions"),
                (Protocol::Anthropic, "https://proxy.example/api/messages"),
                (Protocol::OpenAi, "https://proxy.example/v1/chat/completions"),
                (Protocol::Anthropic, "https://proxy.example/v1/messages"),
                (Protocol::OpenAi, "https://proxy.example/v1beta/openai/chat/completions"),
            ]
        );
        assert_eq!(rs[0].models_url, "https://proxy.example/api/models");
        // `/v1` itself: no duplicate of the root /v1 routes.
        assert_eq!(candidates("http://localhost:11434/v1", None).len(), 3);
        // A learned route is the only one.
        assert_eq!(candidates("https://proxy.example/api", Some(&rs[3])), [rs[3].clone()]);
    }

    #[test]
    fn auth_switches_only_on_evidence() {
        let explicit = deterministic("https://x/v1/chat/completions");
        assert_eq!(auth_families(&explicit, 401), [Auth::Bearer]);
        assert_eq!(auth_families(&deterministic("https://x/v1/messages"), 401), [Auth::XApiKey, Auth::Bearer]);
        assert_eq!(auth_families(&deterministic("https://x/v1"), 401), [Auth::Bearer, Auth::XApiKey]);
        assert_eq!(auth_families(&deterministic("https://x/v1"), 400), [Auth::Bearer]);
    }

    #[test]
    fn dialects_and_presets() {
        assert_eq!(Dialect::of("https://openrouter.ai/api/v1"), Dialect::OpenRouter);
        assert_eq!(Dialect::of("https://gw.example/v1beta/openai/chat/completions"), Dialect::Google);
        assert_eq!(Dialect::of("http://localhost:1234/v1"), Dialect::Generic);
        assert_eq!(Dialect::of("https://api.openai.com/v1"), Dialect::OpenAi);
        assert_eq!(Dialect::of("https://x.openai.azure.com/openai/deployments/d/chat/completions"), Dialect::OpenAi);
        assert_eq!(Dialect::of("https://api.z.ai/api/paas/v4"), Dialect::ZAi);
        assert_eq!(Dialect::of("https://open.bigmodel.cn/api/paas/v4"), Dialect::ZAi);
        assert_eq!(Dialect::of("http://notz.ai.example/v1"), Dialect::Generic);
        assert_eq!(Dialect::of("https://api.deepseek.com/v1"), Dialect::DeepSeek);
        assert_eq!(Dialect::Google.normalize_model_id("models/gemini-3"), "gemini-3");
        assert!(Dialect::OpenAi.extra_headers("s").is_empty());
        assert_eq!(preset("https://api.anthropic.com/v1").map(|p| p.key_var), Some("ANTHROPIC_API_KEY"));
        assert_eq!(preset("https://example.com"), None);
        assert!(is_local("http://localhost:11434/v1") && is_local("http://127.0.0.1:8080") && is_local("http://[::1]:1234/v1"));
        assert!(!is_local("https://openrouter.ai/api/v1"));
    }
}
