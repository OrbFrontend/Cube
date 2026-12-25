//! The strace route: its log, read once the command has ended.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::{Log, clean, real};

pub fn args(log: &Path, detached: bool) -> Vec<String> {
    let mut v: Vec<String> = ["/usr/bin/strace", "-f", "-qq", "-y", "--seccomp-bpf", "-e", "signal=none", "-e",
        "trace=open,openat,openat2,creat,truncate,rename,renameat,renameat2,unlink,unlinkat,rmdir,mkdir,mkdirat,link,linkat,symlink,symlinkat,io_uring_setup,chdir,fchdir",
        "-o"].map(String::from).into();
    v.push(log.display().to_string());
    if detached { v.push("-D".into()); }
    v.push("--".into());
    v
}

/// C escapes in a string or after `-y`.
fn unescape(s: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() { out.push(b[i]); i += 1; continue; }
        let oct: String = s[i + 1..].chars().take(3).take_while(|c| c.is_digit(8)).collect();
        if !oct.is_empty() { out.push(u32::from_str_radix(&oct, 8).unwrap() as u8); i += 1 + oct.len(); continue; }
        out.push(match b[i + 1] { b'n' => b'\n', b't' => b'\t', b'r' => b'\r', c => c });
        i += 2;
    }
    std::ffi::OsString::from_vec(out).into()
}

/// Quoted strings, each with the folder `-y` wrote just before it.
fn paths(args: &str) -> Vec<(Option<PathBuf>, PathBuf)> {
    let (mut out, mut dir, mut i) = (Vec::new(), None, 0);
    let b = args.as_bytes();
    while i < b.len() {
        let close = match b[i] { b'"' => b'"', b'<' => b'>', _ => { i += 1; continue } };
        let start = i + 1;
        i = start;
        while i < b.len() && b[i] != close { i += if b[i] == b'\\' { 2 } else { 1 }; }
        let s = unescape(args.get(start..i.min(b.len())).unwrap_or(""));
        if close == b'>' { dir = Some(s) } else { out.push((dir.take(), s)) }
        i += 1;
    }
    out
}

pub fn parse(file: &Path, dir: &Path) -> Log {
    let text = String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).into_owned();
    let mut log = Log::default();
    let mut half: HashMap<&str, String> = HashMap::new();
    // chdir is followed per process; a child's starts at the work dir (strace
    // doesn't say who forked it without tracing clone).
    let mut cwd: HashMap<&str, PathBuf> = HashMap::new();
    for line in text.lines() {
        let Some((pid, rest)) = line.split_once(' ') else { continue };
        let rest = rest.trim_start();
        let whole = if let Some(s) = rest.strip_suffix("<unfinished ...>") { half.insert(pid, s.into()); continue }
            else if rest.starts_with("<... ") { half.remove(pid).unwrap_or_default() + rest.split_once("resumed>").map_or("", |r| r.1) }
            else { rest.to_string() };
        let (Some((name, _)), Some((args, ret))) = (whole.split_once('('), whole.rsplit_once(" = ")) else { continue };
        log.events += 1;
        if ret.starts_with('-') || ret.starts_with('?') { continue; }
        if name == "io_uring_setup" { log.uring = true; continue; }
        let here = cwd.get(pid).cloned().unwrap_or_else(|| dir.into());
        let mut ps: Vec<PathBuf> = paths(args).into_iter().map(|(d, p)| d.unwrap_or_else(|| here.clone()).join(p)).collect();
        match name {
            "chdir" => { if let Some(p) = ps.pop() { cwd.insert(pid, clean(&p)); } continue }
            "fchdir" => { if let Some((_, d)) = args.split_once('<') { cwd.insert(pid, unescape(d.trim_end_matches([')', '>', ' ']))); } continue }
            "link" | "linkat" | "symlink" | "symlinkat" => { ps.drain(..ps.len().saturating_sub(1)); }
            _ => {}
        }
        let open = name.starts_with("open");
        if open && (args.contains("O_DIRECTORY") || args.contains("O_PATH")) { continue; }
        let write = !open || ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC"].iter().any(|f| args.contains(f));
        for p in ps {
            let p = real(&clean(&p), open);
            if !write && p.is_dir() { continue; }
            let s = log.seen.entry(p).or_default();
            if write { s.write = true } else { s.read = true }
        }
    }
    log
}
