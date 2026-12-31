//! Several calls in one reply: which of them run, the same for Cube, its
//! agents and `cube agent`.
//!
//! They run in the order written, one after the other, as the shell keeps its
//! folder from one to the next. One that fails doesn't keep the rest from
//! running. They don't once you decline one, or one has a result to read first
//! (an answer, the screen), nor when you pause meanwhile, or an agent gets a
//! message. What you write to Cube is read after them. A call has to say that
//! the next one may run (`went`): `rest` holds why it doesn't until then. Each
//! that doesn't run hears why, as providers want a result for every call.

use cube_llm::{Broken, ToolCall};

use crate::agent;

/// Why the call after this one doesn't run.
pub(crate) type Rest = Result<(), &'static str>;

/// The call before it didn't say that the next one may run.
pub(crate) const AFTER: &str = "Not run: a call before it in your reply was not approved, or has a result to read first. Make this one again if it still fits.";
const AFTER_SCREEN: &str = "Not run: nothing runs after computer in the same reply. See what it did first.";
const SCREEN_FIRST: &str = "Not run: the calls before it may have changed the screen. Look first, then call computer on its own.";
const ALONE: &str = "Not run: it counts only on its own. Read what the other calls did first.";
const UNREAD: &str = "Not shown to the user: you wrote it before the results of your other calls. Read them first.";

/// A call that can't run whatever came before it.
#[derive(Debug, PartialEq)]
pub(crate) enum Not {
    /// It doesn't go with the others. They run without it.
    Fits(&'static str),
    /// There is no telling what it asks for.
    Broken(String),
}

/// For each call of a reply, why it can't run beside the others.
/// - `computer` acts on what the last look showed: only before anything else
///   ran, and nothing runs after it.
/// - `idle` and `done` end the work, so not in a reply that goes on with it.
/// - `tell` hands over the turn when it is alone. Before other calls it is a
///   word to the user, after them it would speak of results nobody read.
pub(crate) fn plan(call: &ToolCall) -> Vec<Option<Not>> {
    let ends = |name: &str| matches!(name, "idle" | "done");
    // A leading tell can report progress while idle keeps watching.
    let works = call.calls().enumerate().any(|(i, (name, _))| !(ends(name) || i == 0 && name == "tell"));
    let (mut ran, mut told, mut screen) = (false, false, None);
    let broken = [None].into_iter().chain(call.more.iter().map(|m| m.broken.as_ref()));
    let one = |((name, _), broken): ((&str, _), Option<&Broken>)| {
        let why = match broken {
            Some(Broken::CutOff) => return Some(Not::Broken(agent::cut_off(call, name))),
            Some(Broken::Unreadable(why)) => return Some(Not::Broken(format!("Not run: its arguments are not JSON ({why})."))),
            None if screen.is_some() => screen,
            None if ends(name) && (works || ran || (name == "done" && told)) => Some(ALONE),
            None if name == "tell" && (ran || told) => Some(UNREAD),
            None if name == "computer" && ran => {
                screen = Some(AFTER);
                Some(SCREEN_FIRST)
            }
            None => None,
        };
        if why.is_none() {
            (ran, told) = (ran || name != "tell", told || name == "tell");
            if name == "computer" {
                screen = Some(AFTER_SCREEN);
            }
        }
        why.map(Not::Fits)
    };
    call.calls().zip(broken).map(one).collect()
}

/// The rule, for the system prompt of a model that has the tools `on`.
pub(crate) fn rule(on: &[&str]) -> String {
    let mut lines = vec![];
    if [crate::tools::NAME, crate::subagent::TOOL, crate::mcp::NAME].iter().any(|t| on.contains(t)) {
        lines.push("Group independent calls. They run in order even on failure.");
    }
    if on.contains(&crate::tools::NAME) {
        lines.push("Use one shell command for steps that must stop on failure.");
    }
    if on.contains(&"computer") {
        lines.push("Keep all computer steps in one call, separate from other actions.");
    }
    if on.contains(&"idle") {
        lines.push("Don't combine idle with actions.");
    }
    if on.contains(&"done") {
        lines.push("Call done alone.");
    }
    lines.join(" ")
}

/// What the next look says of calls past `cube_llm::MOST_CALLS`.
pub(crate) fn dropped(call: &ToolCall) -> Option<String> {
    (call.dropped > 0).then(|| format!("The last {} calls of your reply were left out: only the first {} of a reply count.", call.dropped, cube_llm::MOST_CALLS))
}

#[cfg(test)]
mod tests {
    use cube_llm::More;

    use super::*;

    fn reply(names: &[&str]) -> ToolCall {
        let more = names[1..].iter().map(|n| More { name: n.to_string(), ..More::default() }).collect();
        ToolCall { name: names[0].into(), more, ..ToolCall::default() }
    }

    #[test]
    fn what_goes_with_what() {
        let (no, go) = (|why| Some(Not::Fits(why)), None);
        for (names, expected) in [
            (&["shell"][..], vec![go]),
            (&["computer"], vec![None]),
            (&["idle"], vec![None]),
            (&["done"], vec![None]),
            (&["shell", "view_image", "edit_file", "start_agent", "ask"], vec![None, None, None, None, None]),
            // Nothing after the screen, and the screen after nothing.
            (&["computer", "shell", "computer"], vec![None, no(AFTER_SCREEN), no(AFTER_SCREEN)]),
            (&["shell", "computer", "shell"], vec![None, no(SCREEN_FIRST), no(AFTER)]),
            (&["idle", "computer"], vec![no(ALONE), None]),
            // What ends the work waits for the results.
            (&["shell", "done"], vec![None, no(ALONE)]),
            (&["idle", "shell", "shell"], vec![no(ALONE), None, None]),
            (&["idle", "idle"], vec![None, no(ALONE)]),
            (&["tell", "shell"], vec![None, None]),
            (&["tell", "computer"], vec![None, None]),
            (&["shell", "tell"], vec![None, no(UNREAD)]),
            (&["idle", "tell"], vec![no(ALONE), None]),
            (&["tell", "idle"], vec![None, None]),
            (&["tell", "idle", "shell"], vec![None, no(ALONE), None]),
            (&["tell", "done"], vec![None, no(ALONE)]),
            (&["tell", "tell"], vec![None, no(UNREAD)]),
        ] {
            assert_eq!(plan(&reply(names)), expected, "{names:?}");
        }
    }

    #[test]
    fn a_call_half_there_never_runs() {
        let mut r = reply(&["shell", "edit_file", "shell"]);
        r.more[0].broken = Some(Broken::Unreadable("expected a comma".into()));
        r.more[1].broken = Some(Broken::CutOff);
        let [None, Some(Not::Broken(json)), Some(Not::Broken(cut))] = &plan(&r)[..] else { panic!("{:?}", plan(&r)) };
        assert!(json.contains("expected a comma") && cut.contains("before the `shell` call was complete"), "{json} {cut}");
    }
}
