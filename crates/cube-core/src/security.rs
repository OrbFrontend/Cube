//! Security rules: what Cube does when text it reads on screen matches a
//! pattern you set, before the model sees the screenshot. Each rule
//! redacts (blacks out the text and goes on), holds (shows the model
//! nothing until the text is gone) or stops (ends the run, pauses
//! always-on mode). Text is what OCR and the accessibility tree read, so a
//! rule catches what they catch: small or stylized text can slip through.
//! In text the model reads (window titles, shell output), every rule redacts,
//! and in what you write it hides (`secrets`).

use std::ops::Range;

use platform::ax::Rect;
use platform::screen::Frame;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Off,
    /// Black out the matched text and go on.
    #[default]
    Redact,
    /// Show the model nothing until the text is gone, then go on.
    Hold,
    /// End the run; pause always-on mode.
    Stop,
}

impl Action {
    pub const ALL: [Action; 4] = [Action::Redact, Action::Hold, Action::Stop, Action::Off];

    pub fn label(self) -> &'static str {
        match self {
            Action::Off => "Off",
            Action::Redact => "Redact",
            Action::Hold => "Hold",
            Action::Stop => "Stop",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Action::Off => "The rule is off.",
            Action::Redact => "Blacks out the matching text and goes on. The model is told what was hidden, never the text.",
            Action::Hold => "Shows the model nothing while the text is on screen, and goes on once it’s gone. A task run waits; it doesn’t end.",
            Action::Stop => "Ends a task run, or pauses always-on mode, and tells you.",
        }
    }
}

/// A rule of your own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    /// A regular expression (Rust syntax), matched against each line of
    /// text read on screen, as read and with its spaces removed.
    pub pattern: String,
    /// Optional: the rule covers everything from the matching line down to
    /// the line this matches (or the bottom of the picture), e.g. a key
    /// between its BEGIN and END lines.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub until: String,
    pub action: Action,
}

/// A rule Cube ships; `config.security` keeps only actions you changed.
pub struct Builtin {
    pub id: &'static str,
    pub name: &'static str,
    pub pattern: &'static str,
    pub until: &'static str,
}

/// A token's prefix is matched exactly; what follows as any run of
/// non-space, as OCR reads 0 as O or @, and l, I and 1 for one another.
pub const BUILTIN: [Builtin; 9] = [
    Builtin { id: "private_key", name: "Private key", pattern: r"(?i)BEGIN[A-Z ]*PRIVATE\s*KEY", until: r"(?i)END[A-Z ]*PRIVATE\s*KEY" },
    Builtin { id: "aws", name: "AWS access key", pattern: r"\b(?:AKIA|ASIA)[0-9A-Z@]{16}", until: "" },
    Builtin { id: "github", name: "GitHub token", pattern: r"\b(?:gh[pousr]_|github_pat_)\S{30,}", until: "" },
    Builtin { id: "sk", name: "API key (sk-…)", pattern: r"\bsk-\S{20,}", until: "" },
    Builtin { id: "slack", name: "Slack token", pattern: r"\b(?:xox[abeposr]|xapp)-\S{10,}", until: "" },
    Builtin { id: "google", name: "Google API key", pattern: r"\bA[Il1|]za\S{30,}", until: "" },
    Builtin { id: "stripe", name: "Stripe key", pattern: r"\b[rs]k_(?:live|test)_\S{20,}", until: "" },
    Builtin { id: "jwt", name: "JSON Web Token", pattern: r"\beyJ\S{10,}\.\S{10,}\.\S{10,}", until: "" },
    // GitLab, npm, Hugging Face, xAI, Groq, Perplexity, PyPI, DigitalOcean, Shopify, Linear, Notion, Figma, SendGrid, Telegram.
    Builtin { id: "services", name: "Service token", pattern: r"\b(?:(?:npm_|hf_|ntn_)[0-9A-Za-z@]{30,}|(?:glpat-|xai-|gsk_|pplx-|pypi-Ag|do[opr]_v1_|shp(?:at|ca|pa|ss)_|lin_api_|figd_)\S{20,}|SG\.\S{16,}\.\S{30,}|\d{8,10}:AA\S{30,})", until: "" },
];

/// Why a pattern can't be used, if it can't.
pub fn pattern_error(pattern: &str) -> Option<String> {
    compile(pattern).err()
}

fn compile(pattern: &str) -> Result<Regex, String> {
    if pattern.trim().is_empty() {
        return Err("the pattern is empty".into());
    }
    let re = Regex::new(pattern).map_err(|e| first_line(&e.to_string()).to_string())?;
    if re.is_match("") { Err(EMPTY_MATCH.into()) } else { Ok(re) }
}

const EMPTY_MATCH: &str = "it matches empty text, so it would match everything";

struct Compiled {
    name: String,
    action: Action,
    pattern: Regex,
    until: Option<Regex>,
}

/// The rules that are on, compiled.
#[derive(Default)]
pub struct Guard {
    rules: Vec<Compiled>,
    /// Rules that couldn't be compiled: "name: why".
    pub errors: Vec<String>,
}

/// Text read on screen and where: the 0–1000 grid over the picture.
pub struct Seen<'a> {
    pub text: &'a str,
    pub at: Rect,
}

/// What the rules found in one picture.
#[derive(Debug, Default, PartialEq)]
pub struct Verdict {
    /// Areas to black out, on the 0–1000 grid over the picture.
    pub boxes: Vec<Rect>,
    /// Each rule that matched, once, with its action.
    pub hits: Vec<(String, Action)>,
}

impl Verdict {
    /// The strongest action among the hits.
    pub fn action(&self) -> Option<Action> {
        self.hits.iter().map(|h| h.1).max()
    }

    /// The names of the rules with this action, for messages.
    pub fn names(&self, action: Action) -> String {
        self.hits.iter().filter(|h| h.1 == action).map(|h| h.0.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// Is the grid point inside an area to black out?
    pub fn covers(&self, x: f64, y: f64) -> bool {
        self.boxes.iter().any(|b| b.contains(x, y))
    }

    fn hit(&mut self, name: &str, action: Action) {
        if !self.hits.iter().any(|h| h.0 == name) {
            self.hits.push((name.to_string(), action));
        }
    }
}

impl Guard {
    pub fn new(rules: &[Rule]) -> Self {
        let mut g = Guard::default();
        for r in rules.iter().filter(|r| r.action != Action::Off) {
            let until = Some(&r.until).filter(|u| !u.trim().is_empty());
            match compile(&r.pattern).and_then(|p| Ok((p, until.map(|u| compile(u)).transpose()?))) {
                Ok((pattern, until)) => g.rules.push(Compiled { name: r.name.clone(), action: r.action, pattern, until }),
                Err(why) => g.errors.push(format!("{}: {why}", r.name)),
            }
        }
        g
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty() && !crate::secrets::any()
    }

    /// Where the rules match in what you write, and their names. Not as `scrub`
    /// has it: what is hidden is used again, so it is just the token.
    pub(crate) fn find(&self, text: &str) -> Vec<(Range<usize>, String)> {
        let mut out = vec![];
        for r in &self.rules {
            let ours = BUILTIN.iter().any(|b| b.pattern == r.pattern.as_str());
            let mut from = 0;
            while let Some(m) = r.pattern.find_at(text, from) {
                let (mut start, mut end) = (m.start(), m.end());
                if let Some(u) = &r.until {
                    end = u.find_at(text, end).map_or(text.len(), |e| e.end());
                    // A key's first and last line are of no use without these.
                    if ours {
                        start = text[..start].trim_end_matches('-').len();
                        end = text.len() - text[end..].trim_start_matches('-').len();
                    }
                } else if ours {
                    let more = |c: char| !(c.is_ascii_alphanumeric() || "_-.=/+~:@%".contains(c));
                    end = start + text[start..end].find(more).unwrap_or(end - start);
                    end = start + text[start..end].trim_end_matches(['.', ':']).len();
                }
                from = end.max(start + 1);
                out.push((start..end, r.name.clone()));
            }
        }
        out
    }

    /// Match every rule against the text read on screen.
    pub fn check(&self, seen: &[Seen]) -> Verdict {
        let mut v = Verdict::default();
        let wraps: Vec<_> = seen.iter().map(|s| wrapped(s, seen)).collect();
        for r in &self.rules {
            for (s, rest) in seen.iter().zip(&wraps) {
                if r.until.is_none()
                    && let Some(parts) = across(&r.pattern, s, rest)
                {
                    v.hit(&r.name, r.action);
                    v.boxes.extend(parts.into_iter().map(pad));
                    continue;
                }
                // A match in the text as read covers just its part of the
                // line; one found only with spaces taken out, the line.
                let at = match r.pattern.find(s.text) {
                    Some(m) if r.until.is_none() => part(s, m.start(), m.end()),
                    Some(_) => s.at,
                    None if matches(&r.pattern, s.text) => s.at,
                    None => continue,
                };
                v.hit(&r.name, r.action);
                let mut b = pad(at);
                if let Some(until) = &r.until {
                    // Down to the nearest closing line below, else the bottom;
                    // right to the edge, as the lines between can be longer;
                    // left to where the lines between start (OCR can drop
                    // the dashes that open the first).
                    let end = seen
                        .iter()
                        .filter(|e| e.at.y > s.at.y && matches(until, e.text))
                        .min_by(|a, b| a.at.y.total_cmp(&b.at.y))
                        .map_or(1000.0, |e| pad(e.at).y + pad(e.at).h);
                    let within = |e: &&Seen| (b.y..end).contains(&(e.at.y + e.at.h / 2.0)) && e.at.x < b.x;
                    let left = seen.iter().filter(within).map(|e| pad(e.at).x).fold(b.x, f64::min);
                    b = Rect { x: left, y: b.y, w: 1000.0 - left, h: end - b.y };
                }
                v.boxes.push(b);
            }
        }
        for s in seen {
            for (r, _) in crate::secrets::known(s.text) {
                v.hit(HIDDEN, Action::Redact);
                v.boxes.push(pad(part(s, r.start, r.end)));
            }
        }
        v
    }

    /// Text the model reads: what any rule matches becomes [redacted]
    /// (from a rule's pattern to its `until`, or the end). Also the names
    /// of the rules that matched. What you wrote and Cube hid (`secrets`) is
    /// its variable again; a part of it, or it in another encoding, [redacted].
    pub fn scrub(&self, text: &str) -> (String, Vec<String>) {
        let (mut out, _) = crate::secrets::scrub(text, false);
        let mut names = vec![];
        for r in &self.rules {
            let (mut any, mut from) = (false, 0);
            // Patterns never match empty text (`pattern_error`), and the
            // search goes on after each [redacted], so this ends.
            while let Some((start, end)) = r.pattern.find_at(&out, from).map(|m| (m.start(), m.end())) {
                let end = r.until.as_ref().map_or(end, |u| u.find_at(&out, end).map_or(out.len(), |e| e.end()));
                out.replace_range(start..end, REDACTED);
                from = start + REDACTED.len();
                any = true;
            }
            if any {
                names.push(r.name.clone());
            }
        }
        let (out, parts) = crate::secrets::scrub(&out, true);
        if parts {
            names.push(HIDDEN.into());
        }
        (out, names)
    }
}

pub const REDACTED: &str = "[redacted]";

/// The rule for what `secrets` hides, by the name it has with the others.
const HIDDEN: &str = "Hidden secret";

/// A regex error's last line, without its "error: ".
fn first_line(s: &str) -> &str {
    let l = s.lines().rfind(|l| !l.trim().is_empty()).unwrap_or(s).trim();
    l.strip_prefix("error: ").unwrap_or(l)
}

/// As read, or with the spaces OCR put inside a token taken out.
fn matches(re: &Regex, text: &str) -> bool {
    re.is_match(text) || (text.contains(char::is_whitespace) && re.is_match(&text.split_whitespace().collect::<String>()))
}

/// The lines a long token at the end of `s` may go on in: an app wraps it, and
/// what is left of it alone matches no rule.
fn wrapped<'a>(s: &Seen, seen: &'a [Seen<'a>]) -> Vec<&'a Seen<'a>> {
    let mut out: Vec<&Seen> = vec![];
    let mut at = s.at;
    while out.len() < 8 && out.last().is_none_or(|l| in_pieces(l.text)) {
        let down = |c: &Seen| (c.at.y + c.at.h / 2.0) - (at.y + at.h / 2.0);
        // A wrapped line starts where the one above does, or left of it.
        let below = |c: &&Seen| {
            (0.5 * at.h..=2.5 * at.h).contains(&down(c)) && (0.5 * at.h..=2.0 * at.h).contains(&c.at.h) && c.at.x <= at.x + at.h && token_end(c.text)
        };
        // In the nearest row, the one closest to it.
        let Some(row) = seen.iter().filter(below).map(down).min_by(f64::total_cmp) else { break };
        let Some(c) = seen.iter().filter(below).filter(|c| down(c) <= row + 0.5 * at.h).max_by(|a, b| a.at.x.total_cmp(&b.at.x)) else { break };
        out.push(c);
        at = c.at;
    }
    out
}

/// Whether a line's first word may be the rest of a token, not a word or a
/// setting's name: it has a digit, a dash or a capital inside.
fn token_end(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or("");
    let odd = |(i, c): (usize, char)| c.is_ascii_digit() || matches!(c, '-' | '_') || i > 0 && c.is_uppercase();
    !word.trim_end_matches('=').contains(['=', ':']) && word.char_indices().any(odd)
}

/// Whether text is one token, or one in which OCR read a space.
fn in_pieces(text: &str) -> bool {
    text.split_whitespace().all(token_end)
}

/// The lines of a match that goes on from `s` into `rest`, or past a space
/// that OCR read in it. Whole lines: the part of a token left in one is no
/// match in the text the model reads.
fn across(re: &Regex, s: &Seen, rest: &[&Seen]) -> Option<Vec<Rect>> {
    let compact = |t: &str| t.split_whitespace().collect::<String>();
    let (mut all, end) = match re.find(s.text) {
        // One that ends within the line is whole.
        Some(m) if !in_pieces(&s.text[m.end()..]) => return None,
        Some(m) => (s.text[..m.end()].to_string() + &compact(&s.text[m.end()..]), m.end()),
        None if matches(re, s.text) => (compact(s.text), compact(s.text).len()),
        None => (s.text.to_string(), s.text.len()),
    };
    let mut ends = vec![all.len()];
    for c in rest {
        all += &if in_pieces(c.text) { compact(c.text) } else { c.text.to_string() };
        ends.push(all.len());
    }
    let m = re.find(&all).filter(|m| m.start() < ends[0] && m.end() > end)?;
    let lines = ends.iter().take_while(|e| **e < m.end()).count();
    Some(std::iter::once(s.at).chain(rest.iter().map(|c| c.at)).take(lines + 1).collect())
}

/// OCR boxes hug the glyphs: a margin keeps their edges hidden too, short
/// of the lines above and below.
fn pad(r: Rect) -> Rect {
    let (mx, my) = ((r.h * 0.4).max(2.0), (r.h * 0.15).max(1.0));
    let x = (r.x - mx).max(0.0);
    let y = (r.y - my).max(0.0);
    Rect { x, y, w: (r.x + r.w + mx).min(1000.0) - x, h: (r.y + r.h + my).min(1000.0) - y }
}

/// Where bytes `start..end` of a line are, taking its characters as equally
/// wide, with a character to spare on each side (proportional fonts
/// differ), and to the line's end if the match is.
fn part(s: &Seen, start: usize, end: usize) -> Rect {
    let n = s.text.chars().count().max(1) as f64;
    let (a, b) = (s.text[..start].chars().count() as f64, s.text[..end].chars().count() as f64);
    let cw = s.at.w / n;
    let x0 = (s.at.x + cw * (a - 1.0)).max(s.at.x);
    let x1 = if b >= n { s.at.x + s.at.w } else { (s.at.x + cw * (b + 1.0)).min(s.at.x + s.at.w) };
    Rect { x: x0, w: x1 - x0, ..s.at }
}

/// The picture with the boxes (0–1000 grid) painted black.
pub fn black_out(frame: &Frame, boxes: &[Rect]) -> Frame {
    let (w, h) = (frame.width, frame.height);
    let mut px = frame.rgba().to_vec();
    for b in boxes {
        let x0 = ((b.x / 1000.0 * w as f64).floor().max(0.0) as usize).min(w);
        let x1 = (((b.x + b.w) / 1000.0 * w as f64).ceil().max(0.0) as usize).min(w);
        let y0 = ((b.y / 1000.0 * h as f64).floor().max(0.0) as usize).min(h);
        let y1 = (((b.y + b.h) / 1000.0 * h as f64).ceil().max(0.0) as usize).min(h);
        for row in px.chunks_exact_mut(w * 4).take(y1).skip(y0) {
            for p in row[x0 * 4..x1 * 4].as_chunks_mut::<4>().0 {
                *p = [0, 0, 0, 255];
            }
        }
    }
    let mut out = Frame::new(w, h, px, frame.bounds);
    (out.zoom, out.maybe_old) = (frame.zoom, frame.maybe_old);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Vec<Rule> {
        BUILTIN.iter().map(|b| Rule { name: b.name.into(), pattern: b.pattern.into(), until: b.until.into(), action: Action::Redact }).collect()
    }

    fn at(y: f64) -> Rect {
        Rect { x: 100.0, y, w: 300.0, h: 20.0 }
    }

    #[test]
    fn builtin_patterns_compile_and_catch_their_secrets() {
        let g = Guard::new(&rules());
        assert!(g.errors.is_empty(), "{:?}", g.errors);
        for (text, name) in [
            ("export OPENROUTER_API_KEY=sk-or-v1-0123456789abcdef0123", "API key (sk-…)"),
            ("AKIAIOSFODNN7EXAMPLE", "AWS access key"),
            ("ghp_0123456789abcdefghijklmnopqrstuvwxyz", "GitHub token"),
            // As OCR read real renderings: 0 as @, I as l.
            ("GITHUB_TOKEN=ghp_Ac9QeWJKY4@uvSwMFLZDe1f8rESQedUStPKR", "GitHub token"),
            ("MAPS_KEY=AlzaWIGSU8po_799NksnRH9ucAUsdMIHUvTCQCy", "Google API key"),
            ("-BEGIN RSA PRIVATE KEY-", "Private key"),
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "Private key"),
            ("sk-ant- api03 -0123456789abcdefghij", "API key (sk-…)"),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U", "JSON Web Token"),
        ] {
            let v = g.check(&[Seen { text, at: at(0.0) }]);
            assert_eq!(v.hits, vec![(name.to_string(), Action::Redact)], "{text}");
        }
        for text in ["git commit 3258a45", "sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", "task-runner", "Desk-top", "ASIAN MARKETS", "the sk-learn docs", "Alzheimer's"] {
            assert!(g.check(&[Seen { text, at: at(0.0) }]).hits.is_empty(), "{text}");
        }
    }

    #[test]
    fn a_token_covers_its_part_of_the_line() {
        let g = Guard::new(&rules());
        let line = "OPENROUTER_API_KEY=sk-or-v1-0123456789abcdef0123456789";
        let v = g.check(&[Seen { text: line, at: Rect { x: 0.0, y: 0.0, w: 540.0, h: 20.0 } }]);
        // 54 characters, 10 grid units each: the key starts at the 20th.
        assert!(!v.covers(150.0, 10.0) && v.covers(185.0, 10.0) && v.covers(539.0, 10.0));
        // Found only with the spaces taken out: the whole line.
        let v = g.check(&[Seen { text: "KEY: sk-or-v1-01234 56789abcdef0123456789", at: Rect { x: 0.0, y: 0.0, w: 410.0, h: 20.0 } }]);
        assert!(v.covers(5.0, 10.0));
    }

    #[test]
    fn a_key_is_covered_from_begin_to_end_and_across() {
        let g = Guard::new(&rules());
        let seen = [
            Seen { text: "-----BEGIN RSA PRIVATE KEY-----", at: at(100.0) },
            // OCR read the next line from further left.
            Seen { text: "Xs", at: Rect { x: 60.0, ..at(115.0) } },
            Seen { text: "MIIEowIBAAKCAQEA0Z3VS5JJcds3xfn", at: at(130.0) },
            Seen { text: "-----END RSA PRIVATE KEY-----", at: at(400.0) },
            Seen { text: "after", at: at(600.0) },
        ];
        let v = g.check(&seen);
        assert_eq!(v.boxes.len(), 1);
        assert!(v.covers(105.0, 140.0) && v.covers(990.0, 300.0) && v.covers(150.0, 410.0));
        assert!(v.covers(62.0, 120.0));
        assert!(!v.covers(150.0, 610.0) && !v.covers(40.0, 140.0));
        // No END in view: down to the bottom.
        assert!(g.check(&seen[..3]).covers(500.0, 990.0));
    }

    /// An editor or a terminal breaks a long key over lines (seen in Kate).
    #[test]
    fn a_wrapped_token_is_covered_to_its_end() {
        let g = Guard::new(&rules());
        fn row(text: &str, y: f64) -> Seen<'_> {
            Seen { text, at: Rect { x: 100.0, y, w: 300.0, h: 12.0 } }
        }
        let key = format!("KEY={}-{}", "sk", "a1B2".repeat(8));
        let covers = |first: &str, below: &[&str]| {
            let mut seen = vec![row(first, 100.0)];
            seen.extend(below.iter().zip(1..).map(|(t, i)| row(t, 100.0 + 17.0 * i as f64)));
            let v = g.check(&seen);
            (0..seen.len()).map(|i| v.covers(250.0, 106.0 + 17.0 * i as f64)).collect::<Vec<_>>()
        };
        assert_eq!(covers(&key, &["eHOx-Xfq-jQAA", "Zk9", "Component"]), [true, true, true, false]);
        // Broken so early that neither line alone matches.
        assert_eq!(covers("sk-ab-", &["a1B2a1B2a1B2a1B2a1B2a1B2"]), [true, true]);
        // A space that OCR read in it.
        assert_eq!(covers("sk-ab -a1B2a1B2a1B2a1B2a1B2a1B2", &["eHOx-Xfq", "done"]), [true, true, false]);
        assert_eq!(covers(&format!("{key} x9Qa"), &["eHOx-Xfq a1B2", "Zk9"]), [true, true, true]);
        for other in ["Component", "MODEL_NAME=x1", "https://a-b.example/c1", "done"] {
            assert_eq!(covers(&key, &[other]), [true, false], "{other}");
        }
        assert_eq!(covers("nothing here", &["eHOx-Xfq-jQAA"]), [false, false]);
        // Further down is another paragraph.
        assert!(!g.check(&[row(&key, 100.0), row("eHOx-Xfq", 150.0)]).covers(250.0, 156.0));
    }

    #[test]
    fn the_strongest_action_wins_and_off_rules_are_left_out() {
        let mut r = rules();
        r[1].action = Action::Hold;
        r[2].action = Action::Off;
        let g = Guard::new(&r);
        let seen = [Seen { text: "sk-0123456789abcdefghijklmn", at: at(0.0) }, Seen { text: "AKIAIOSFODNN7EXAMPLE", at: at(50.0) }, Seen { text: "ghp_0123456789abcdefghijklmnopqrstuvwxyz", at: at(90.0) }];
        let v = g.check(&seen);
        assert_eq!(v.action(), Some(Action::Hold));
        assert_eq!(v.names(Action::Hold), "AWS access key");
        assert_eq!(v.hits.len(), 2);
    }

    #[test]
    fn broken_rules_are_reported_not_dropped_silently() {
        let g = Guard::new(&[Rule { name: "Mine".into(), pattern: "(".into(), ..Default::default() }, Rule { name: "Empty".into(), ..Default::default() }]);
        assert!(g.rules.is_empty());
        assert_eq!(g.errors.len(), 2);
        assert!(g.errors[0].starts_with("Mine: ") && g.errors[1] == "Empty: the pattern is empty");
        assert!(pattern_error("(").is_some() && pattern_error("abc").is_none() && pattern_error(" ").is_some());
    }

    #[test]
    fn scrub_hides_text_through_the_closing_line() {
        let g = Guard::new(&rules());
        let key = "id_ed25519:\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEA\n-----END OPENSSH PRIVATE KEY-----\ndone";
        let (out, names) = g.scrub(key);
        assert_eq!(out, "id_ed25519:\n-----[redacted]-----\ndone");
        assert_eq!(names, vec!["Private key"]);
        let (out, _) = g.scrub("a sk-0123456789abcdefghijklmn b sk-zyxwvutsrqponmlkjihgfedc");
        assert_eq!(out, "a [redacted] b [redacted]");
        assert_eq!(g.scrub("nothing here").1, Vec::<String>::new());
    }

    #[test]
    fn black_out_paints_only_the_boxes() {
        let f = Frame::new(10, 10, vec![200; 400], Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 });
        let out = black_out(&f, &[Rect { x: 0.0, y: 0.0, w: 500.0, h: 500.0 }]);
        let px = |x: usize, y: usize| &out.rgba()[(y * 10 + x) * 4..(y * 10 + x) * 4 + 4];
        assert_eq!(px(0, 0), [0, 0, 0, 255]);
        assert_eq!(px(4, 4), [0, 0, 0, 255]);
        assert_eq!(px(5, 5), [200; 4]);
        assert!(!out.shares_pixels(&f));
    }
}
