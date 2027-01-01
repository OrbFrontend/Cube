//! The scripts a command runs, as far as its text tells. `Tools::approve` looks
//! in them for hidden secrets that the command doesn't name, and shows you which
//! ones get those it does.
//!
//! It is a hint, not a limit: what it misses (`make`, `"$(dirname "$0")/x.sh"`)
//! gets no secret either, since `secrets::named` goes by the command alone. So
//! it knows the usual ways to run a script and little else of the shell's
//! language. A file that is only read, as in `cat x.sh`, is none.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Scripts of one command: each can run others.
const MOST: usize = 16;
/// Paths of one command that are looked at.
const LOOKS: usize = 64;
/// Bytes read of a script.
const LONGEST: u64 = 256 * 1024;
/// Commands in the text of others (`bash -c "…"`): one can name itself.
const DEEPEST: usize = 4;
/// Bytes of a variable that can be a path. Put together again and again, one
/// would fill the memory.
const PATH_MAX: usize = 4096;
/// What a command in a word prints: it isn't known, and no path has it.
const UNKNOWN: char = '\0';

pub(crate) struct Script {
    pub at: PathBuf,
    pub text: String,
}

/// A path as a command in this folder means it.
pub(crate) type Resolve<'a> = dyn Fn(&str, &Path) -> PathBuf + 'a;

/// The scripts that `cmd` runs from `folder`, and those that these run, each
/// once. `read`: the text of a file, if the command can read it.
pub(crate) fn run_by(cmd: &str, folder: &Path, path: &Resolve, read: &dyn Fn(&Path) -> Option<String>) -> Vec<Script> {
    let mut found: Vec<Script> = vec![];
    let mut next = VecDeque::from(Reader::new(folder, path).all(cmd));
    for _ in 0..LOOKS {
        let Some((at, folder)) = next.pop_front() else { break };
        if found.iter().any(|f| f.at == at) {
            continue;
        }
        let Some(text) = read(&at) else { continue };
        if for_a_shell(&at, &text) {
            next.extend(Reader::new(&folder, path).all(&text));
        }
        found.push(Script { at, text });
        if found.len() == MOST {
            break;
        }
    }
    found
}

/// What is in a script. None: it is a program, or can't be read.
pub(crate) fn text(file: File) -> Option<String> {
    let mut bytes = vec![];
    file.take(LONGEST).read_to_end(&mut bytes).ok()?;
    (!bytes.contains(&0)).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn for_a_shell(at: &Path, text: &str) -> bool {
    match text.lines().next().and_then(|l| l.strip_prefix("#!")) {
        Some(by) => by.contains("sh"),
        None => at.extension().is_none_or(|e| ["sh", "bash", "zsh", "ps1"].iter().any(|s| e.eq_ignore_ascii_case(s))),
    }
}

/// `text` without its here-documents: they are input, mostly files to write.
fn without_input(text: &str) -> String {
    static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:^|[^<])<<-?[ \t]*["'\\]?([A-Za-z_]\w*)"#).expect("a pattern of ours"));
    let lines: Vec<&str> = text.lines().collect();
    let (mut out, mut i) = (String::with_capacity(text.len()), 0);
    while i < lines.len() {
        out += lines[i];
        out.push('\n');
        i += 1;
        for c in START.captures_iter(lines[i - 1]) {
            // Without an end it is none: `1 << n`.
            i += lines[i..].iter().position(|l| l.trim() == &c[1]).map_or(0, |end| end + 1);
        }
    }
    out
}

/// What the next word of a command is.
#[derive(Clone, Copy, PartialEq)]
enum Next {
    Program,
    /// Of an interpreter: an option or a script. `shell`: one that takes `-c`.
    Script { shell: bool },
    /// A command as text.
    Command,
    /// Where `cd` goes.
    Folder,
    /// `NAME=value`, for `export`.
    Variable,
    /// Nothing that says what is run.
    Rest,
}

/// What goes on after a `)`.
struct Outer {
    quoted: bool,
    word: Option<String>,
    next: Next,
    folder: PathBuf,
}

struct Reader<'a> {
    path: &'a Resolve<'a>,
    folder: PathBuf,
    /// Those set to what is known.
    vars: HashMap<String, String>,
    next: Next,
    /// The next word is where input or output goes.
    redirected: bool,
    deep: usize,
    /// What is run, and the folder it is run in.
    found: Vec<(PathBuf, PathBuf)>,
}

impl<'a> Reader<'a> {
    fn new(folder: &Path, path: &'a Resolve<'a>) -> Self {
        Self { path, folder: folder.into(), vars: HashMap::new(), next: Next::Program, redirected: false, deep: 0, found: vec![] }
    }

    fn all(mut self, text: &str) -> Vec<(PathBuf, PathBuf)> {
        self.read(&without_input(text));
        self.found
    }

    fn read(&mut self, text: &str) {
        let c: Vec<char> = text.chars().collect();
        let (mut i, mut quoted, mut word, mut outer) = (0, false, None::<String>, Vec::<Outer>::new());
        while let Some(&now) = c.get(i) {
            i += 1;
            let then = c.get(i).copied();
            match now {
                '"' => {
                    quoted = !quoted;
                    word.get_or_insert_default();
                }
                '$' if then == Some('(') => {
                    i += 1;
                    let mut word = word.take().unwrap_or_default();
                    word.push(UNKNOWN);
                    outer.push(Outer { quoted, word: Some(word), next: self.next, folder: self.folder.clone() });
                    (quoted, self.next) = (false, Next::Program);
                }
                '$' => i += self.variable(&c[i..], word.get_or_insert_default()),
                // PowerShell escapes with a backtick, and paths have backslashes.
                '\\' | '`' if (now == '`') == cfg!(windows) => {
                    i += 1;
                    if then != Some('\n') {
                        word.get_or_insert_default().extend(then);
                    }
                }
                _ if quoted => word.get_or_insert_default().push(now),
                '\'' => {
                    let end = c[i..].iter().position(|c| *c == '\'').map_or(c.len(), |n| i + n);
                    word.get_or_insert_default().extend(&c[i..end]);
                    i = end + 1;
                }
                '#' if word.is_none() => i += c[i..].iter().take_while(|c| **c != '\n').count(),
                '<' | '>' => {
                    // The 2 of `2>` is no word.
                    self.end(word.take().filter(|w| !w.chars().all(|c| c.is_ascii_digit())));
                    i += c[i..].iter().take_while(|c| "<>&|-".contains(**c)).count();
                    self.redirected = true;
                }
                '&' if then == Some('>') => self.end(word.take()),
                '(' => {
                    self.end(word.take());
                    outer.push(Outer { quoted, word: None, next: Next::Rest, folder: self.folder.clone() });
                    (self.next, self.redirected) = (Next::Program, false);
                }
                ')' => {
                    self.end(word.take());
                    self.redirected = false;
                    match outer.pop() {
                        Some(o) => (quoted, word, self.next, self.folder) = (o.quoted, o.word, o.next, o.folder),
                        // Of a `case`.
                        None => self.next = Next::Program,
                    }
                }
                '\n' | ';' | '&' | '|' | '`' => {
                    self.end(word.take());
                    (self.next, self.redirected) = (Next::Program, false);
                }
                _ if now.is_whitespace() => self.end(word.take()),
                _ => word.get_or_insert_default().push(now),
            }
        }
        self.end(word);
    }

    /// The variable that `c` starts with, after its `$`, put into `word`: its
    /// value, or its name where that isn't known. How long it is.
    fn variable(&self, c: &[char], word: &mut String) -> usize {
        let braced = c.first() == Some(&'{');
        let name: String = c.iter().skip(usize::from(braced)).take_while(|c| if braced { **c != '}' } else { c.is_alphanumeric() || **c == '_' }).collect();
        let long = name.chars().count() + if braced { 2 } else { 0 };
        match self.vars.get(&name) {
            Some(value) => *word += value,
            // `$HOME/x` is a path that `Resolve` knows.
            None => word.extend(['$'].into_iter().chain(name.chars())),
        }
        if word.len() > PATH_MAX {
            *word = UNKNOWN.into();
        }
        long.min(c.len())
    }

    fn end(&mut self, word: Option<String>) {
        let Some(w) = word else { return };
        if std::mem::take(&mut self.redirected) {
            return;
        }
        let option = w.len() > 1 && w.starts_with('-');
        let next = self.next;
        match next {
            Next::Program | Next::Variable if self.sets(&w) => {}
            Next::Program => self.next = self.program(&w),
            Next::Script { shell } if option => {
                let short = !w.starts_with("--");
                match w.chars().last() {
                    Some('c') if short => self.next = if shell { Next::Command } else { Next::Rest },
                    Some('o') if short && shell => self.redirected = true, // `-o pipefail`
                    Some('e' | 'm') if short && !shell => self.next = Next::Rest,
                    _ => {}
                }
            }
            // `deno run x.ts`, `uv run x.py`.
            Next::Script { shell: false } if w == "run" => {}
            Next::Script { .. } => {
                self.runs(&w);
                self.next = Next::Rest;
            }
            Next::Command => {
                if self.deep < DEEPEST {
                    let folder = self.folder.clone();
                    (self.next, self.deep) = (Next::Program, self.deep + 1);
                    self.read(&without_input(&w));
                    (self.folder, self.deep) = (folder, self.deep - 1);
                }
                self.next = Next::Rest;
            }
            Next::Folder if option => {}
            Next::Folder => {
                self.folder = (self.path)(&w, &self.folder);
                self.next = Next::Rest;
            }
            // What a function does.
            Next::Rest if w == "{" => self.next = Next::Program,
            Next::Variable | Next::Rest => {}
        }
    }

    /// Whether the word is `NAME=value`, which is kept.
    fn sets(&mut self, word: &str) -> bool {
        let Some((name, value)) = word.split_once('=') else { return false };
        if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return false;
        }
        // What sudo, ssh and git start to get a password.
        if name.ends_with("ASKPASS") {
            self.runs(value);
        }
        self.vars.insert(name.into(), value.into());
        true
    }

    /// What comes after `word`, which is where a program is named.
    fn program(&mut self, word: &str) -> Next {
        // An option or the time of one that runs another: `timeout -k 5 10 x`.
        if word.starts_with(|c: char| c == '-' || c.is_ascii_digit()) {
            return Next::Program;
        }
        match word.rsplit(['/', '\\']).next().unwrap_or(word) {
            "!" | "{" | "}" | "if" | "then" | "elif" | "else" | "while" | "until" | "do" | "time" => Next::Program,
            "exec" | "command" | "builtin" | "nohup" | "setsid" | "env" | "sudo" | "doas" | "timeout" | "nice" => Next::Program,
            "export" | "declare" | "typeset" | "local" | "readonly" => Next::Variable,
            "cd" | "pushd" => Next::Folder,
            "." | "source" | "sh" | "bash" | "zsh" | "dash" | "ksh" => Next::Script { shell: true },
            "node" | "deno" | "bun" | "uv" | "perl" | "ruby" | "php" | "osascript" | "pwsh" | "powershell" => Next::Script { shell: false },
            name if name.starts_with("python") => Next::Script { shell: false },
            _ => {
                // Without one, it is looked for in $PATH.
                if word.contains('/') || cfg!(windows) && word.contains('\\') {
                    self.runs(word);
                }
                Next::Rest
            }
        }
    }

    fn runs(&mut self, named: &str) {
        // Without the `.` of `./x.sh`.
        let at = (self.path)(named, &self.folder).components().collect();
        self.found.push((at, self.folder.clone()));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The scripts `cmd` runs from /w, of these files.
    fn run(cmd: &str, files: &[(&str, &str)]) -> Vec<String> {
        let read = |at: &Path| files.iter().find(|(f, _)| Path::new(f) == at).map(|(_, text)| text.to_string());
        let all = run_by(cmd, Path::new("/w"), &|named, folder| folder.join(named), &read);
        all.iter().map(|s| s.at.display().to_string()).collect()
    }

    #[test]
    fn the_usual_ways_to_run_a_script() {
        let files = [("/w/a.sh", "echo a"), ("/w/d/b.py", "print()"), ("/w/d/a.sh", "echo d")];
        for cmd in [
            "./a.sh", "/w/a.sh", "sh a.sh", "bash -eu -o pipefail a.sh x", "/bin/bash ./a.sh", ". ./a.sh", "source a.sh",
            "echo hi; ./a.sh", "true && ./a.sh | tail", "X=1 ./a.sh", "sudo -A ./a.sh", "timeout 10 ./a.sh", "env A=b nohup ./a.sh &",
            "if ./a.sh; then echo; fi", "for i in 1 2; do ./a.sh; done", "f() { ./a.sh; }; f", "case x in x) ./a.sh;; esac",
            "out=$(./a.sh)", "echo \"is $(./a.sh 2>&1)\"", "echo `./a.sh`", "(cd d); ./a.sh", "W=/w; \"$W/a.sh\" 'bash -s'", "W=/w\n\"${W}\"/a.sh",
            "bash -c './a.sh'", "bash -lc \"cd /w && ./a.sh\"", "./a.sh >/dev/null 2>&1", "2>/dev/null ./a.sh", "&>/dev/null ./a.sh", "./\\\na.sh",
            "export SSH_ASKPASS=/w/a.sh X=1; ssh host", "SUDO_ASKPASS=\"/w/a.sh\" sudo -A true", "echo 1 # it's\n./a.sh", "cat <<'E' | ./a.sh\nx\nE",
            "cat <<E\n$(x\nE\n./a.sh", "echo $((1 << n))\n./a.sh", "cat <<< x; ./a.sh",
        ] {
            assert_eq!(run(cmd, &files), ["/w/a.sh"], "{cmd}");
        }
        for cmd in ["python3 d/b.py", "python3.12 -u d/b.py", "uv run d/b.py", "cd d && python b.py", "cd d; cd /w; cd d; ./b.py"] {
            assert_eq!(run(cmd, &files), ["/w/d/b.py"], "{cmd}");
        }
        assert_eq!(run("cd d && ./a.sh", &files), ["/w/d/a.sh"]);
    }

    #[test]
    fn a_file_that_is_only_named_is_not_run() {
        let files = [("/w/a.sh", "echo a")];
        for cmd in [
            "cat a.sh", "cat ./a.sh", "ls -l /w/a.sh", "chmod +x ./a.sh", "grep x ./a.sh", "echo 'sh a.sh'", "echo \"; ./a.sh\"", "# ./a.sh",
            "cat > b.sh <<'EOF'\n./a.sh\nEOF", "echo > ./a.sh", "ssh host ./a.sh", "python3 -c 'x' ./a.sh", "python3 -m x ./a.sh", "\"$(dirname \"$0\")/w/a.sh\"",
            "F=./a.sh; wc $F", "a.sh", "$X/w/a.sh",
        ] {
            assert!(run(cmd, &files).is_empty(), "{cmd}");
        }
    }

    #[test]
    fn a_script_can_run_others() {
        let files = [
            ("/w/mac", "#!/bin/sh\nexport SSH_ASKPASS=\"/w/ask.sh\" SSH_ASKPASS_REQUIRE=force\nexec ssh host \"$@\"\n"), ("/w/ask.sh", "#!/bin/sh\necho x\n"),
            ("/w/loop", "./loop; sh d/in.sh"), ("/w/d/in.sh", "cd d; ./far"), ("/w/d/far", "#!/usr/bin/env python3\n./mac\n"),
        ];
        assert_eq!(run("./mac 'bash -s' <<'EOF'\n./loop\nEOF", &files), ["/w/mac", "/w/ask.sh"]);
        assert_eq!(run("./loop", &files), ["/w/loop", "/w/d/in.sh", "/w/d/far"], "each once, from where it is run");
    }

    /// What nobody writes ends all the same.
    #[test]
    fn it_ends_soon_whatever_it_reads() {
        assert!(run("A='bash -c \"$A\"'; bash -c \"$A\"", &[]).is_empty());
        let grows = format!("A=aaaaaaaaaaaaaaaa; {} $A/x", "A=$A$A$A$A; ".repeat(200));
        assert!(run(&grows, &[]).is_empty());
        for cmd in ["", "$", "${", "\"", "'", "\\", "$(", ")", "((", "<", "&>", "`", "cd", "sh -c", "export =", "<<", "é$é/ü '"] {
            run(cmd, &[("/w/a.sh", "")]);
        }
        let text: String = (0..100).map(|n| format!("./{n}.sh\n")).collect();
        let many: Vec<(String, String)> = (0..100).map(|n| (format!("/w/{n}.sh"), text.clone())).collect();
        let many: Vec<(&str, &str)> = many.iter().map(|(f, t)| (&**f, &**t)).collect();
        assert_eq!(run("./0.sh", &many).len(), MOST);
    }
}
