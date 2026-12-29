//! The shell tool on Windows: Windows PowerShell, run as the user and held to
//! a `Plan` (`sandbox`). It used to run in an AppContainer (lab 20) that could
//! write only in the work dir, without a way to ask for more: models were
//! asked to write elsewhere and couldn't (lab 56).
//! A job object holds the whole process tree, so a timeout (or Cube quitting)
//! ends every process the command started.

use std::ffi::c_void;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_TIMEOUT};
use windows::Win32::Security::SECURITY_ATTRIBUTES;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS, JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
    JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use cube_frame::output::{self, Text, settle_lines};
pub use cube_frame::sandbox::plain as plain_path;

use crate::sandbox::{self, Limited, Plan};
use crate::win::wide;

#[derive(Debug)]
pub struct Output {
    /// None: stopped, at the timeout or by `halt`.
    pub code: Option<i32>,
    /// `halt` stopped it.
    pub halted: bool,
    /// Something was still running and was stopped: the command itself, or
    /// what it had started, once it had ended.
    pub stopped: bool,
    pub stdout: Text,
    pub stderr: Text,
}

/// Inheritable pipe: (read end for Cube, write end for the child).
fn pipe() -> Result<(HANDLE, HANDLE), String> {
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: true.into() };
    let (mut r, mut w) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut r, &mut w, Some(&sa), 0).map_err(|e| format!("pipe: {e}"))?;
        // Only the child's end is inherited.
        let _ = SetHandleInformation(r, HANDLE_FLAG_INHERIT.0, windows::Win32::Foundation::HANDLE_FLAGS(0));
    }
    Ok((r, w))
}

fn drain(h: HANDLE) -> std::thread::JoinHandle<Text> {
    let mut f = unsafe { File::from_raw_handle(h.0) };
    std::thread::spawn(move || {
        let mut out = output::Output::default();
        let mut buf = [0; 16384];
        while let Ok(n @ 1..) = f.read(&mut buf) {
            out.push(&buf[..n]);
        }
        out.into_text()
    })
}

/// A finished stderr as text.
fn plain(t: Text) -> Text {
    // A gap inside a CLIXML block: the rest of the block starts anew after it.
    let open = |s: &str| s.rfind("<Objs ").is_some_and(|i| !s[i..].contains("</Objs>"));
    let tail = if t.dropped > 0 && open(&t.head) { format!("#< CLIXML\n<Objs {}", t.tail) } else { t.tail };
    Text { tail, ..t }.map(plain_stderr)
}

fn powershell() -> PathBuf {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Base64 of the command as UTF-16LE: what `-EncodedCommand` takes, so no
/// quoting can go wrong.
fn encoded(cmd: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = cmd.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// Runs before each command: UTF-8 output (pipes would get the OEM code
/// page), no progress records, and text files read and written as UTF-8. On its
/// own Windows PowerShell takes them for the ANSI code page, garbling what
/// isn't ASCII, and `>` writes UTF-16. The UTF-8 it writes has a BOM: it knows
/// no other (lab 77). Named one by one, as `*:Encoding` would reach cmdlets
/// whose `-Encoding` means something else.
const PRELUDE: &str = "$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$ProgressPreference = 'SilentlyContinue'
'Get-Content','Set-Content','Add-Content','Out-File','Import-Csv','Export-Csv' | ForEach-Object { $PSDefaultParameterValues[\"${_}:Encoding\"] = 'utf8' }
";

/// The most UTF-16 units `CreateProcessW` takes, with the 0 at the end.
const LINE_MAX: usize = 32_767;

/// The command line: no profile, no prompts, scripts allowed (they're
/// approved one by one). PowerShell starts in the process's current
/// directory, the work dir.
fn command_line(script: &str) -> String {
    format!("\"{}\" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}", powershell().display(), encoded(script))
}

/// A script too long for a command line, in a file that goes when this does.
struct ScriptFile(PathBuf);

impl ScriptFile {
    /// `dir`: a temporary folder that the command can read.
    fn new(script: &str, dir: &Path) -> std::io::Result<Self> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let name = format!("cube-command-{}-{since}-{}.ps1", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        // Never through a file already there.
        let path = dir.join(name);
        let mut f = File::create_new(&path)?;
        let file = Self(path);
        // PowerShell takes its exit code from the last statement, which is
        // now the one that runs this: it can't tell that something in here failed.
        write!(f, "{script}\nif (-not $?) {{ exit 1 }}")?;
        Ok(file)
    }

    /// Runs it as if it were the command itself: same scope and exit code.
    fn command(&self) -> String {
        format!(". ([ScriptBlock]::Create([IO.File]::ReadAllText('{}')))", self.0.to_string_lossy().replace('\'', "''"))
    }
}

impl Drop for ScriptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// What to start for `cmd`, and the file to keep until it has ended if the
/// command is too long for the line: base64 of UTF-16 makes it 2.7 times as
/// long, so about 12,000 characters fill it.
fn launch(cmd: &str, dir: &Path) -> Result<(String, Option<ScriptFile>), String> {
    let script = format!("{PRELUDE}{cmd}");
    let line = command_line(&script);
    if line.encode_utf16().count() < LINE_MAX {
        return Ok((line, None));
    }
    let file = ScriptFile::new(&script, dir).map_err(|e| format!("Could not write the command to a file, as its length needs: {e}"))?;
    Ok((command_line(&file.command()), Some(file)))
}

/// Windows PowerShell writes a redirected stderr as CLIXML when the command
/// came with `-EncodedCommand` (`-OutputFormat Text` doesn't change that): a
/// `#< CLIXML` line, then `<Objs>` with one `<S S="Error">` per line of error
/// text. This turns it back into the text a console shows. Progress records
/// are dropped; a native program's own stderr, written around the block, is
/// kept as it is.
fn plain_stderr(s: &str) -> String {
    const HEADER: &str = "#< CLIXML";
    let Some(h) = s.find(HEADER) else { return s.to_string() };
    let mut out = s[..h].to_string();
    let mut rest = s[h + HEADER.len()..].trim_start_matches(['\r', '\n']);
    while let Some(i) = rest.find("<Objs ") {
        out.push_str(&rest[..i]);
        let end = rest[i..].find("</Objs>").map_or(rest.len(), |e| i + e + "</Objs>".len());
        let mut objs = &rest[i..end];
        while let Some(a) = objs.find("<S S=\"") {
            objs = &objs[a + 6..];
            let (Some(q), Some(c)) = (objs.find("\">"), objs.find("</S>")) else { break };
            if q > c {
                break;
            }
            let (stream, text) = (&objs[..q], unescape_clixml(&objs[q + 2..c]));
            objs = &objs[c + 4..];
            match stream {
                "Error" => out.push_str(&text),
                s if s.eq_ignore_ascii_case("progress") => {}
                s => {
                    out.push_str(&format!("{}: {text}", s.to_uppercase()));
                    if !text.ends_with('\n') {
                        out.push('\n');
                    }
                }
            }
        }
        rest = rest[end..].trim_start_matches(['\r', '\n']);
    }
    out.push_str(rest);
    out
}

/// CLIXML text: XML entities, then `_xHHHH_` for each UTF-16 unit the
/// serializer escaped (line breaks, control characters, `_x` itself).
fn unescape_clixml(s: &str) -> String {
    let s = s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&");
    let b = s.as_bytes();
    let mut units: Vec<u16> = Vec::with_capacity(s.len());
    let mut i = 0;
    let mut start = 0;
    while i + 7 <= b.len() {
        if b[i] == b'_' && b[i + 1] == b'x' && b[i + 6] == b'_' && b[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit) {
            units.extend(s[start..i].encode_utf16());
            units.push(u16::from_str_radix(&s[i + 2..i + 6], 16).unwrap_or(0xFFFD));
            i += 7;
            start = i;
        } else {
            i += 1;
        }
    }
    units.extend(s[start..].encode_utf16());
    String::from_utf16_lossy(&units)
}

/// Whether a program still runs in `job`, whose shell has ended. The console
/// Windows gave the shell (`conhost.exe`) can take a moment longer: not one.
fn left_in(job: HANDLE) -> bool {
    // The struct has room for one process: here with more behind it.
    const MOST: usize = 256;
    #[repr(C)]
    struct List {
        head: JOBOBJECT_BASIC_PROCESS_ID_LIST,
        more: [usize; MOST - 1],
    }
    // SAFETY: all of it is numbers, for which 0 is fine.
    let mut list: List = unsafe { std::mem::zeroed() };
    // SAFETY: `job` is open, and `list` has the size it says. With more
    // processes than fit, those that do are there all the same.
    let _ = unsafe { QueryInformationJobObject(Some(job), JobObjectBasicProcessIdList, (&raw mut list).cast(), size_of_val(&list) as u32, None) };
    let n = (list.head.NumberOfProcessIdsInList as usize).min(MOST);
    list.head.ProcessIdList.iter().chain(&list.more).take(n).any(|pid| {
        // SAFETY: the handle is closed, and the buffer has the size it says.
        unsafe {
            // Gone by now, or not ours to look at: an administrator's.
            let h = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, *pid as u32) {
                Ok(h) => h,
                Err(e) => return e.code() == ERROR_ACCESS_DENIED.to_hresult(),
            };
            let (mut name, mut len) = ([0u16; 1024], 1024);
            let named = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut len);
            let _ = CloseHandle(h);
            named.is_ok() && !String::from_utf16_lossy(&name[..len as usize]).to_lowercase().ends_with(r"\conhost.exe")
        }
    })
}

/// End all that is in `job`. A process that was told to end can still run for
/// a moment, and what it is held to mustn't go before it does.
fn end(job: HANDLE) {
    // SAFETY: `job` is open, and the struct is the one the class has.
    unsafe {
        let _ = TerminateJobObject(job, 1);
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let mut now = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            let asked = QueryInformationJobObject(Some(job), JobObjectBasicAccountingInformation, (&raw mut now).cast(), size_of_val(&now) as u32, None);
            if asked.is_err() || now.ActiveProcesses == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// What a limited command's processes can't do to your desktop, whichever
/// they are on.
const APART: JOB_OBJECT_UILIMIT = JOB_OBJECT_UILIMIT(
    JOB_OBJECT_UILIMIT_HANDLES.0
        | JOB_OBJECT_UILIMIT_READCLIPBOARD.0
        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD.0
        | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS.0
        | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS.0
        | JOB_OBJECT_UILIMIT_GLOBALATOMS.0
        | JOB_OBJECT_UILIMIT_DESKTOP.0
        | JOB_OBJECT_UILIMIT_EXITWINDOWS.0,
);

/// Run a PowerShell command in `workdir`, held to `plan`, until it ends, the
/// timeout passes or `halt` holds. Without a plan it is held to nothing. The
/// first one in a folder with a lot in it starts late (`grants`): that isn't
/// part of its time. Err: it didn't run.
pub fn run(plan: Option<&Plan>, cmd: &str, workdir: &Path, timeout: Duration, halt: &dyn Fn() -> bool) -> Result<Output, String> {
    let workdir = &plain_path(workdir);
    let temp = plan.and_then(|p| p.env.iter().find(|(k, _)| k.eq_ignore_ascii_case("TEMP"))).map_or_else(std::env::temp_dir, |(_, v)| v.into());
    let (line, _script) = launch(cmd, &temp)?;
    // Until the end: it goes after the job, whichever way this returns.
    let held = match plan.map(|p| sandbox::hold(p, halt)).transpose()? {
        Some(None) => return Ok(Output { code: None, halted: true, stopped: false, stdout: Text::default(), stderr: Text::default() }),
        held => held.flatten(),
    };
    let limited: Option<&Limited> = held.as_ref().and_then(|h| h.limited.as_ref());
    // One job for the whole tree: a timeout ends every process it started.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()).map_err(|e| format!("job: {e}"))? };
    let (out_r, out_w) = pipe()?;
    let (err_r, err_w) = pipe()?;
    let inherit = [out_w, err_w];
    // One attribute: exactly which handles the child inherits.
    let mut size = 0usize;
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut attr_buf = vec![0u8; size];
    let attrs = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);
    let started = unsafe {
        InitializeProcThreadAttributeList(Some(attrs), 1, None, &mut size).map_err(|e| format!("attributes: {e}"))?;
        UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(inherit.as_ptr() as *const c_void), size_of_val(&inherit), None, None)
            .map_err(|e| format!("handle attribute: {e}"))?;
        let mut si = STARTUPINFOEXW::default();
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdOutput = out_w;
        si.StartupInfo.hStdError = err_w;
        si.lpAttributeList = attrs;
        let mut line = wide(&line);
        let line = Some(PWSTR(line.as_mut_ptr()));
        let dir = wide(&workdir.to_string_lossy());
        let dir = PCWSTR(dir.as_ptr());
        let mut desktop = limited.map(|l| l.desktop.name.clone());
        if let Some(name) = &mut desktop {
            si.StartupInfo.lpDesktop = PWSTR(name.as_mut_ptr());
        }
        let env = held.as_ref().map(|h| h.env.as_ptr().cast::<c_void>());
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW | CREATE_SUSPENDED;
        let mut pi = PROCESS_INFORMATION::default();
        let r = match limited {
            Some(l) => CreateProcessAsUserW(Some(HANDLE(l.token.as_raw_handle())), None, line, None, None, true, flags, env, dir, &si.StartupInfo, &mut pi),
            None => CreateProcessW(None, line, None, None, true, flags, env, dir, &si.StartupInfo, &mut pi),
        };
        DeleteProcThreadAttributeList(attrs);
        // The child has its own copies now; closing ours lets the pipes end with it.
        let _ = CloseHandle(out_w);
        let _ = CloseHandle(err_w);
        r.map(|()| pi).map_err(|e| {
            let _ = CloseHandle(out_r);
            let _ = CloseHandle(err_r);
            format!("Could not start Windows PowerShell: {e}")
        })?
    };
    let (to, te) = (drain(out_r), drain(err_r));
    let mut halted = false;
    let (code, stopped) = unsafe {
        let mut lim = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &lim as *const _ as *const c_void, size_of_val(&lim) as u32);
        let apart = JOBOBJECT_BASIC_UI_RESTRICTIONS { UIRestrictionsClass: APART };
        let kept_apart = if limited.is_some() { SetInformationJobObject(job, JobObjectBasicUIRestrictions, (&raw const apart).cast(), size_of_val(&apart) as u32) } else { Ok(()) };
        // Outside the job nothing could stop it: it hasn't run yet, so don't let it.
        if let Err(e) = kept_apart.and_then(|()| AssignProcessToJobObject(job, started.hProcess)) {
            let _ = TerminateProcess(started.hProcess, 1);
            for h in [started.hThread, started.hProcess, job] {
                let _ = CloseHandle(h);
            }
            return Err(format!("Could not put the command in a job: {e}"));
        }
        ResumeThread(started.hThread);
        // Waited in slices, so a halt stops it as soon as a timeout would.
        const SLICE: Duration = Duration::from_millis(50);
        let deadline = Instant::now() + timeout;
        let code = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if WaitForSingleObject(started.hProcess, left.min(SLICE).as_millis() as u32) != WAIT_TIMEOUT {
                let mut c = 0u32;
                let _ = GetExitCodeProcess(started.hProcess, &mut c);
                break Some(c as i32);
            }
            halted = halt();
            if halted || left <= SLICE {
                let _ = TerminateJobObject(job, 1);
                break None;
            }
        };
        // With anything the command left running.
        let stopped = code.is_none() || left_in(job);
        end(job);
        let _ = CloseHandle(job);
        let _ = CloseHandle(started.hThread);
        let _ = CloseHandle(started.hProcess);
        (code, stopped)
    };
    Ok(Output { code, halted, stopped, stdout: to.join().unwrap_or_default().map(settle_lines), stderr: plain(te.join().unwrap_or_default()).map(settle_lines) })
}

/// For `cube setup`: Windows PowerShell starts and writes in a work dir, and
/// in the sandbox only there.
pub fn check(limited: bool) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("cube-shell-check-{}-{limited}", std::process::id()));
    std::fs::create_dir_all(dir.join("work")).map_err(|e| e.to_string())?;
    let r = sandbox::canonical(&dir).map_err(|e| e.to_string()).and_then(|dir| {
        let work = dir.join("work");
        let temp = |k: &std::ffi::OsString| ["TEMP", "TMP"].iter().any(|t| k.eq_ignore_ascii_case(t));
        let env = std::env::vars_os().filter(|(k, _)| !temp(k)).chain([("TEMP".into(), work.clone().into())]).collect();
        let mut plan = Plan { rest: sandbox::Rest::Public, net: sandbox::Net::On, env, ..Plan::default() };
        plan.points.insert(work.clone(), sandbox::Point::Real { at: work.clone(), write: true });
        plan.held.insert(work.clone());
        // By whole paths: PowerShell doesn't start in a folder it can't see the way to.
        let at = |name: &str| dir.join(name).display().to_string().replace('\'', "''");
        let cmd = format!("Set-Content '{0}' ok; Get-Content '{0}'; Set-Content '{1}' no -ErrorAction SilentlyContinue; exit 0", at("work\\probe.txt"), at("outside.txt"));
        run(limited.then_some(&plan), &cmd, &work, Duration::from_secs(30), &|| false)
    });
    let outside = dir.join("outside.txt").exists();
    let _ = std::fs::remove_dir_all(&dir);
    let o = r?;
    if o.code != Some(0) || o.stdout.head.trim() != "ok" {
        let why = o.stderr.head.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        return Err(format!("Windows PowerShell failed (exit {:?}): {why}", o.code));
    }
    if limited && outside { Err("A limited command changed a file outside its folder.".into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs PowerShell for real: the work dir, a write outside it, and stderr.
    #[test]
    fn runs_in_the_work_dir_and_writes_anywhere() {
        let dir = std::env::temp_dir().join(format!("cube-shell-test-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("cube-shell-outside-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let cmd = format!("Set-Content f.txt hi; Get-Content f.txt; (Get-Location).Path; cmd /c cd; Set-Content -LiteralPath '{}' there; Write-Error 'boom'", outside.display());
        let o = run(None, &cmd, &dir, Duration::from_secs(60), &|| false).unwrap();
        let wrote = std::fs::read_to_string(&outside);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(&outside);
        let real = plain_path(&dir).display().to_string();
        assert_eq!(o.code, Some(1), "{o:?}");
        let lines: Vec<&str> = o.stdout.head.lines().collect();
        assert_eq!(lines, ["hi", real.as_str(), real.as_str()], "PowerShell and native programs start in the work dir: {o:?}");
        assert_eq!(wrote.unwrap().trim_start_matches('\u{feff}').trim(), "there", "writes outside the work dir land: {o:?}");
        assert!(o.stderr.head.contains("boom") && !o.stderr.head.contains("CLIXML"), "{:?}", o.stderr);
    }

    /// A halt ends the command and everything it started, as a timeout does.
    #[test]
    fn a_halt_stops_the_command() {
        let dir = std::env::temp_dir().join(format!("cube-shell-halt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = Instant::now();
        let o = run(None, "Start-Sleep 60; 'after'", &dir, Duration::from_secs(90), &|| start.elapsed() > Duration::from_secs(3)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(o.code.is_none() && o.halted && !o.stdout.head.contains("after"), "{o:?}");
    }

    /// A command too long for a command line runs from a file, with the same
    /// output, folder and exit code, and the file doesn't stay.
    #[test]
    fn a_long_command_runs_from_a_file() {
        let dir = std::env::temp_dir().join(format!("cube-shell-long-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // As PowerShell names it: TEMP can have a short name in it (`RUNNER~1`).
        let dir = sandbox::canonical(&dir).unwrap();
        let sh = |cmd: &str| run(None, cmd, &dir, Duration::from_secs(60), &|| false).unwrap();
        let text = "caf\u{e9} \u{2713} ".repeat(5_000);
        let (line, file) = launch(&format!("'{text}'"), &std::env::temp_dir()).unwrap();
        let path = file.as_ref().unwrap().0.clone();
        assert!(line.len() < 1_000 && path.exists());
        drop(file);
        assert!(!path.exists());
        assert!(launch("'short'", &std::env::temp_dir()).unwrap().1.is_none());

        let end = |tail: &str| format!("$t = '{text}'\n{tail}");
        let o = sh(&end("$t.Length; (Get-Location).Path; $t.Substring(0, 6)"));
        let lines: Vec<&str> = o.stdout.head.lines().collect();
        assert_eq!((o.code, &lines[..]), (Some(0), &["35000", dir.display().to_string().as_str(), "caf\u{e9} \u{2713}"][..]), "{o:?}");
        assert_eq!(sh(&end("exit 3")).code, Some(3));
        let o = sh(&end("Get-Item nowhere"));
        assert!(o.code == Some(1) && o.stderr.head.contains("nowhere"), "{o:?}");
        let o = sh(&end("if ("));
        assert!(o.code == Some(1) && !o.stderr.head.is_empty(), "a parse error: {o:?}");
        let start = Instant::now();
        let o = run(None, &end("Start-Sleep 60"), &dir, Duration::from_secs(90), &|| start.elapsed() > Duration::from_secs(3)).unwrap();
        assert!(o.halted && o.code.is_none(), "{o:?}");
        // The longest command that still fits a line runs, as does the next one.
        let sized = |n: usize| format!("'ok' #{}", "x".repeat(n));
        let first = (10_000..13_000).find(|n| launch(&sized(*n), &std::env::temp_dir()).unwrap().1.is_some()).unwrap();
        for n in [first - 1, first] {
            let o = sh(&sized(n));
            assert!(o.code == Some(0) && o.stdout.head.trim() == "ok", "{n}: {o:?}");
        }
        let mine = format!("cube-command-{}-", std::process::id());
        let left = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&mine)).count();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(left, 0, "no script stays behind");
    }

    /// Text files are UTF-8, also what a command writes: nothing is garbled,
    /// and an edit keeps the rest of the file as it was.
    #[test]
    fn text_files_are_utf_8() {
        let dir = std::env::temp_dir().join(format!("cube-shell-utf8-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let text = "caf\u{e9} \u{2713}\nz\n";
        let bom = |s: &str| format!("\u{feff}{s}");
        for f in ["read", "edit", "append", "exact"] {
            std::fs::write(dir.join(f), text).unwrap();
        }
        let cmd = "(Get-Content -Raw read).Trim(); gc read | Select-Object -First 1
(Get-Content -Raw edit).Replace('z', '\u{17e}') | Set-Content -NoNewline edit
Add-Content append '\u{2713}'
$p = Join-Path (Get-Location) exact; [IO.File]::WriteAllText($p, [IO.File]::ReadAllText($p).Replace('z', '\u{17e}'))
'\u{2713}' > redirected
(Get-Content env:CUBE_NOT_SET -ErrorAction SilentlyContinue); (Get-Content env:SystemRoot).Length -gt 0; (Get-Content -Encoding Byte read).Count";
        let o = run(None, cmd, &dir, Duration::from_secs(60), &|| false).unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let files = ["edit", "append", "exact", "redirected"].map(read);
        let _ = std::fs::remove_dir_all(&dir);
        let lines: Vec<&str> = o.stdout.head.lines().collect();
        assert_eq!(lines, ["caf\u{e9} \u{2713}", "z", "caf\u{e9} \u{2713}", "True", "12"], "{o:?}");
        let edited = "caf\u{e9} \u{2713}\n\u{17e}\n";
        assert_eq!(files, [bom(edited), format!("{text}\u{2713}\r\n"), edited.into(), bom("\u{2713}\r\n")]);
    }
}
