//! Slash commands in the message box. One table says what there is: the
//! parser, the list over the activity log and the help all read it. Only the
//! TUI has them: what an app or the voice sends is always a message.

/// What a command does (`App::command`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Compact,
    Clear,
    Cd,
    Rewind,
    Agents,
    Diff,
    Resume,
    Model,
    Effort,
    Update,
    Help,
    Exit,
}

/// A command as you type it.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub command: Command,
    /// Without the slash, in lowercase.
    pub name: &'static str,
    /// What may follow the name. None: nothing.
    pub takes: Option<&'static str>,
    pub about: &'static str,
}

pub const COMMANDS: &[Entry] = &[
    Entry { command: Command::Compact, name: "compact", takes: Some("what to keep"), about: "Summarize the conversation now, to free up context" },
    Entry { command: Command::Clear, name: "clear", takes: None, about: "Start a new session" },
    Entry { command: Command::Cd, name: "cd", takes: Some("folder"), about: "Choose the folder to work in, before your first message" },
    Entry { command: Command::Rewind, name: "rewind", takes: None, about: "Go back to before one of your messages, in a new session" },
    Entry { command: Command::Agents, name: "agents", takes: None, about: "See what background agents do, or stop one" },
    Entry { command: Command::Diff, name: "diff", takes: None, about: "See what changed in your files in this session" },
    Entry { command: Command::Resume, name: "resume", takes: None, about: "Open, rename or delete an older session" },
    Entry { command: Command::Model, name: "model", takes: None, about: "Choose the model" },
    Entry { command: Command::Effort, name: "effort", takes: Some("level"), about: "Set the reasoning effort" },
    Entry { command: Command::Update, name: "update", takes: None, about: "Install a newer version, if there is one" },
    Entry { command: Command::Help, name: "help", takes: None, about: "Commands and keys" },
    Entry { command: Command::Exit, name: "exit", takes: None, about: "Quit Cube" },
];

impl Entry {
    /// The command and what may follow it, as the list and the help show it.
    pub fn usage(&self) -> String {
        let takes = self.takes.map(|t| format!(" [{t}]")).unwrap_or_default();
        format!("/{}{takes}", self.name)
    }

    /// What choosing it in the list puts in the message box: ready for its
    /// text, if it takes any.
    pub fn filled(&self) -> String {
        format!("/{}{}", self.name, if self.takes.is_some() { " " } else { "" })
    }
}

/// What the message box holds.
#[derive(Debug, PartialEq)]
pub enum Parsed {
    /// Something for the model.
    Message,
    /// A command, and the text after it.
    Command(Command, Option<String>),
    /// Meant as a command, as far as anyone can tell, but it isn't one: why.
    Wrong(String),
}

/// How to send text that looks like a command.
const LITERALLY: &str = "Start with a space to send it as a message.";

/// Read `input` as typed, not trimmed: a space before the slash makes it a
/// message. So does more text after a word that is no command, and a path
/// (a file dropped on the terminal).
pub fn parse(input: &str) -> Parsed {
    let Some(rest) = input.strip_prefix('/') else { return Parsed::Message };
    let (name, text) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let text = text.trim();
    match COMMANDS.iter().find(|c| c.name == name) {
        Some(c) if text.is_empty() => Parsed::Command(c.command, None),
        Some(c) if c.takes.is_some() => Parsed::Command(c.command, Some(text.into())),
        Some(_) => Parsed::Wrong(format!("/{name} takes no text. {LITERALLY}")),
        None if text.is_empty() && !name.contains('/') => Parsed::Wrong(format!("There is no command /{name}. {LITERALLY}")),
        None => Parsed::Message,
    }
}

/// `text` for the message box, so that sending it sends it: with the space
/// it needs if it would be a command.
pub fn literal(text: &str) -> String {
    if parse(text) == Parsed::Message { text.into() } else { format!(" {text}") }
}

/// What was typed of the folder for `/cd`, once its name is.
pub fn folder(input: &str) -> Option<&str> {
    input.strip_prefix("/cd").filter(|rest| rest.starts_with(char::is_whitespace)).map(str::trim)
}

/// What was typed of the level for `/effort`, once its name is: `Some("")`
/// for a space and nothing after it, `Some("h")` for a partial level, `None`
/// for anything else, including bare `/effort`.
pub fn effort_argument(input: &str) -> Option<&str> {
    input.strip_prefix("/effort").filter(|rest| rest.starts_with(char::is_whitespace)).map(str::trim)
}

/// The levels to offer for `typed`, in the order given, with the provider
/// default first. `None` is the default; a level is offered only when it
/// starts with what was typed, case-insensitively.
pub fn effort_levels<'a>(typed: &str, levels: &[&'a str]) -> Vec<Option<&'a str>> {
    let typed = typed.to_ascii_lowercase();
    std::iter::once(None).chain(levels.iter().copied().map(Some)).filter(|level| level.unwrap_or("default").to_ascii_lowercase().starts_with(&typed)).collect()
}

/// The commands `input` may be the start of, while it is only that: a slash
/// and the start of a name.
pub fn matching(input: &str) -> Vec<&'static Entry> {
    let Some(name) = input.strip_prefix('/') else { return vec![] };
    COMMANDS.iter().filter(|c| c.name.starts_with(name)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_parses_like_other_commands_with_text() {
        assert_eq!(parse("/effort"), Parsed::Command(Command::Effort, None));
        assert_eq!(parse("/effort high"), Parsed::Command(Command::Effort, Some("high".into())));
        assert_eq!(parse("/effortx"), Parsed::Wrong(format!("There is no command /effortx. {LITERALLY}")));
        assert_eq!(effort_argument("/effort"), None);
        assert_eq!(effort_argument("/effort "), Some(""));
        assert_eq!(effort_argument("/effort h"), Some("h"));
        assert_eq!(effort_argument("/effort high"), Some("high"));
        assert_eq!(effort_argument("/model"), None);
    }

    #[test]
    fn effort_levels_filter_by_prefix_and_offer_default_first() {
        let levels = ["none", "minimal", "low", "medium", "high", "xhigh"];
        assert_eq!(effort_levels("", &levels), vec![None, Some("none"), Some("minimal"), Some("low"), Some("medium"), Some("high"), Some("xhigh")]);
        assert_eq!(effort_levels("h", &levels), vec![Some("high")]);
        assert_eq!(effort_levels("H", &levels), vec![Some("high")]);
        assert_eq!(effort_levels("d", &levels), vec![None]);
        assert_eq!(effort_levels("de", &levels), vec![None]);
        assert_eq!(effort_levels("m", &levels), vec![Some("minimal"), Some("medium")]);
        assert_eq!(effort_levels("ultra", &levels), Vec::<Option<&str>>::new());
        // Anthropic takes no `none` or `minimal`, and adds `max`.
        let anthropic = ["low", "medium", "high", "xhigh", "max"];
        assert_eq!(effort_levels("", &anthropic), vec![None, Some("low"), Some("medium"), Some("high"), Some("xhigh"), Some("max")]);
        assert_eq!(effort_levels("ma", &anthropic), vec![Some("max")]);
    }
}
