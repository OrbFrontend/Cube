//! The shell tool's sandbox: Windows PowerShell inside an AppContainer.
//! The container has no network unless allowed (the internetClient and
//! private-network capabilities), and may write only where Cube grants it:
//! the work dir, which also holds its temp dir. Reads are narrower than on
//! macOS and Linux: system and program folders, not the user's files.
//! A job object holds the whole process tree, so a timeout (or Cube quitting)
//! ends every process the command started. Lab note 20.
//!
//! Hand-written on Win32 (CreateAppContainerProfile, STARTUPINFOEX with
//! SECURITY_CAPABILITIES): works on Windows 8 and later. Microsoft's
//! mxc-sdk wraps the newer Windows 11 process containers but needs Windows
//! 11 24H2 with the 2026 updates and pulls in tokio, TLS and a C build.

use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, SetHandleInformation, WAIT_TIMEOUT};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
    TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
};
use windows::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, FreeSid, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
    SUB_CONTAINERS_AND_OBJECTS_INHERIT,
};
use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use crate::win::wide;

const PROFILE: &str = "Cube.Shell";
/// internetClient, internetClientServer, privateNetworkClientServer.
const NET_CAPABILITIES: [&str; 3] = ["S-1-15-3-1", "S-1-15-3-2", "S-1-15-3-3"];
const SE_GROUP_ENABLED: u32 = 0x4;

#[derive(Debug)]
pub struct Output {
    /// None: stopped, at the timeout or by `halt`.
    pub code: Option<i32>,
    /// `halt` stopped it.
    pub halted: bool,
    pub stdout: String,
    pub stderr: String,
}

/// The container's SID (created on first use; it persists, per user).
fn container_sid() -> Result<PSID, String> {
    let name = wide(PROFILE);
    let display = wide("Cube shell commands");
    unsafe {
        match CreateAppContainerProfile(PCWSTR(name.as_ptr()), PCWSTR(display.as_ptr()), PCWSTR(display.as_ptr()), None) {
            Ok(sid) => Ok(sid),
            Err(e) if e.code() == ERROR_ALREADY_EXISTS.to_hresult() => {
                DeriveAppContainerSidFromAppContainerName(PCWSTR(name.as_ptr())).map_err(|e| format!("AppContainer: {e}"))
            }
            Err(e) => Err(format!("AppContainer profile: {e}")),
        }
    }
}

/// Let the container read and write `dir` and everything below it.
fn grant(dir: &Path, sid: PSID) -> Result<(), String> {
    let path = wide(&dir.to_string_lossy());
    unsafe {
        let mut old: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        let e = GetNamedSecurityInfoW(PCWSTR(path.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(&mut old), None, &mut sd);
        if e.is_err() {
            return Err(format!("reading {}'s permissions: {e:?}", dir.display()));
        }
        let ea = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS.0,
            grfAccessMode: SET_ACCESS,
            grfInheritance: SUB_CONTAINERS_AND_OBJECTS_INHERIT,
            Trustee: TRUSTEE_W { TrusteeForm: TRUSTEE_IS_SID, TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP, ptstrName: PWSTR(sid.0 as *mut u16), ..Default::default() },
        };
        let mut new: *mut ACL = std::ptr::null_mut();
        let e = SetEntriesInAclW(Some(&[ea]), Some(old), &mut new);
        let r = if e.is_err() {
            Err(format!("building permissions: {e:?}"))
        } else {
            let e = SetNamedSecurityInfoW(PCWSTR(path.as_ptr()), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, None, None, Some(new), None);
            if e.is_err() { Err(format!("granting the sandbox {}: {e:?}", dir.display())) } else { Ok(()) }
        };
        if !new.is_null() {
            let _ = LocalFree(Some(HLOCAL(new as *mut c_void)));
        }
        if !sd.0.is_null() {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        r
    }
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

fn drain(h: HANDLE) -> std::thread::JoinHandle<String> {
    let mut f = unsafe { File::from_raw_handle(h.0) };
    std::thread::spawn(move || {
        let mut b = vec![];
        let _ = f.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    })
}

/// The environment block for the child: ours, with TEMP and TMP in the work dir.
fn environment(temp: &Path) -> Vec<u16> {
    let mut block = vec![];
    for (k, v) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if k.eq_ignore_ascii_case("TEMP") || k.eq_ignore_ascii_case("TMP") {
            continue;
        }
        block.extend(format!("{k}={}", v.to_string_lossy()).encode_utf16().chain([0]));
    }
    for k in ["TEMP", "TMP"] {
        block.extend(format!("{k}={}", temp.display()).encode_utf16().chain([0]));
    }
    block.push(0);
    block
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

/// The command line: UTF-8 output (pipes would get the OEM code page), no
/// profile, no prompts, scripts allowed (they're approved one by one).
/// PowerShell's location starts at `C:\` in the container, not at the
/// process's current directory (the work dir), and `Set-Location` there is
/// denied: PowerShell 5.1 lists every folder above it to fix the path's case,
/// and the container can't list the user's folders. A drive rooted at the
/// work dir has nothing above it, so the script starts in `Work:`. Native
/// programs and absolute paths see the real directory.
fn command_line(cmd: &str) -> String {
    let script = format!(
        "$OutputEncoding = [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n$ProgressPreference = 'SilentlyContinue'\n$null = New-PSDrive -Name {WORK_DRIVE} -PSProvider FileSystem -Root ([Environment]::CurrentDirectory)\nSet-Location {WORK_DRIVE}:\n{cmd}"
    );
    format!("\"{}\" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}", powershell().display(), encoded(&script))
}

/// The PowerShell drive the work dir is mounted as; commands start there.
pub const WORK_DRIVE: &str = "Work";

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

/// Run a PowerShell command in the container, in `workdir`, until it ends,
/// the timeout passes or `halt` holds.
pub fn run(cmd: &str, workdir: &Path, allow_net: bool, timeout: Duration, halt: &dyn Fn() -> bool) -> Result<Output, String> {
    let sid = container_sid()?;
    let r = run_in(sid, &command_line(cmd), workdir, allow_net, timeout, halt);
    unsafe { FreeSid(sid) };
    r
}

/// `C:\dir` for `\\?\C:\dir`, the verbatim form `canonicalize` gives: as a
/// current directory, cmd falls back to the Windows folder and PowerShell
/// can't mount it.
pub fn plain_path(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => p.to_path_buf(),
    }
}

fn run_in(sid: PSID, cmdline: &str, workdir: &Path, allow_net: bool, timeout: Duration, halt: &dyn Fn() -> bool) -> Result<Output, String> {
    let workdir = &plain_path(workdir);
    let temp = workdir.join(".tmp");
    std::fs::create_dir_all(&temp).map_err(|e| format!("temp dir: {e}"))?;
    grant(workdir, sid)?;
    // Capabilities: the network ones when allowed.
    let mut caps: Vec<SID_AND_ATTRIBUTES> = vec![];
    if allow_net {
        for s in NET_CAPABILITIES {
            let w = wide(s);
            let mut p = PSID::default();
            if unsafe { ConvertStringSidToSidW(PCWSTR(w.as_ptr()), &mut p) }.is_ok() {
                caps.push(SID_AND_ATTRIBUTES { Sid: p, Attributes: SE_GROUP_ENABLED });
            }
        }
    }
    let sc = SECURITY_CAPABILITIES {
        AppContainerSid: sid,
        Capabilities: if caps.is_empty() { std::ptr::null_mut() } else { caps.as_mut_ptr() },
        CapabilityCount: caps.len() as u32,
        Reserved: 0,
    };
    let r = (|| {
        let (out_r, out_w) = pipe()?;
        let (err_r, err_w) = pipe()?;
        let inherit = [out_w, err_w];
        // Two attributes: the container, and exactly which handles it inherits.
        let mut size = 0usize;
        let _ = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut size) };
        let mut attr_buf = vec![0u8; size];
        let attrs = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);
        let started = unsafe {
            InitializeProcThreadAttributeList(Some(attrs), 2, None, &mut size).map_err(|e| format!("attributes: {e}"))?;
            UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize, Some(&sc as *const _ as *const c_void), size_of::<SECURITY_CAPABILITIES>(), None, None)
                .map_err(|e| format!("container attribute: {e}"))?;
            UpdateProcThreadAttribute(attrs, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(inherit.as_ptr() as *const c_void), size_of_val(&inherit), None, None)
                .map_err(|e| format!("handle attribute: {e}"))?;
            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdOutput = out_w;
            si.StartupInfo.hStdError = err_w;
            si.lpAttributeList = attrs;
            let mut line = wide(cmdline);
            let env = environment(&temp);
            let dir = wide(&workdir.to_string_lossy());
            let mut pi = PROCESS_INFORMATION::default();
            let r = CreateProcessW(
                None,
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
                Some(env.as_ptr() as *const c_void),
                PCWSTR(dir.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            );
            DeleteProcThreadAttributeList(attrs);
            // The child has its own copies now; closing ours lets the pipes end with it.
            let _ = CloseHandle(out_w);
            let _ = CloseHandle(err_w);
            r.map(|()| pi).map_err(|e| {
                let _ = CloseHandle(out_r);
                let _ = CloseHandle(err_r);
                format!("Could not start the sandboxed shell: {e}")
            })?
        };
        let (to, te) = (drain(out_r), drain(err_r));
        let mut halted = false;
        let code = unsafe {
            // One job for the whole tree: a timeout ends every process it started.
            let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| format!("job: {e}"))?;
            let mut lim = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            lim.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &lim as *const _ as *const c_void, size_of_val(&lim) as u32);
            let _ = AssignProcessToJobObject(job, started.hProcess);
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
            // Closing the job ends anything the command left running.
            let _ = CloseHandle(job);
            let _ = CloseHandle(started.hThread);
            let _ = CloseHandle(started.hProcess);
            code
        };
        Ok(Output { code, halted, stdout: to.join().unwrap_or_default(), stderr: plain_stderr(&te.join().unwrap_or_default()) })
    })();
    for c in &caps {
        let _ = unsafe { LocalFree(Some(HLOCAL(c.Sid.0))) };
    }
    r
}

/// For `cube setup`: the container can be made and PowerShell runs in it.
pub fn check() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("cube-sandbox-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let r = run("Set-Content probe.txt ok; Get-Content probe.txt", &dir, false, Duration::from_secs(30), &|| false);
    let _ = std::fs::remove_dir_all(&dir);
    let o = r?;
    if o.code == Some(0) && o.stdout.trim() == "ok" {
        return Ok(());
    }
    let why = o.stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    Err(format!("PowerShell in the sandbox failed (exit {:?}): {why}", o.code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clixml_stderr_reads_as_text() {
        let raw = "#< CLIXML\r\nnative-err \r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN><MS><S N=\"Activity\">Preparing modules</S></MS></Obj><S S=\"Error\">Get-Item : Cannot find path 'C:\\nope'._x000D__x000A_</S><S S=\"Error\">x_y &amp; &lt;z&gt; _x005F_x41_ \u{e9}_x000D__x000A_</S><S S=\"warning\">warned</S></Objs>";
        assert_eq!(plain_stderr(raw), "native-err \r\nGet-Item : Cannot find path 'C:\\nope'.\r\nx_y & <z> _x41_ \u{e9}\r\nWARNING: warned\n");
        assert_eq!(plain_stderr("plain text\n"), "plain text\n");
    }

    /// Runs PowerShell for real: the container, the work dir and stderr.
    #[test]
    fn runs_in_the_work_dir() {
        let dir = std::env::temp_dir().join(format!("cube-sandbox-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let o = run("Set-Content f.txt hi; Get-Content f.txt; cmd /c cd; Get-ChildItem $env:USERPROFILE -ErrorAction SilentlyContinue | Select-Object -First 1; Write-Error 'boom'", &dir, false, Duration::from_secs(60), &|| false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let real = dir.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        assert_eq!(o.code, Some(1), "{o:?}");
        let lines: Vec<&str> = o.stdout.lines().collect();
        assert_eq!(lines, ["hi", real.as_str()], "writes land in the work dir, native programs start there, home is unreadable: {o:?}");
        assert!(o.stderr.contains("boom") && !o.stderr.contains("CLIXML"), "{}", o.stderr);
    }

    /// A halt ends the command and everything it started, as a timeout does.
    #[test]
    fn a_halt_stops_the_command() {
        let dir = std::env::temp_dir().join(format!("cube-sandbox-halt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = Instant::now();
        let o = run("Start-Sleep 60; 'after'", &dir, false, Duration::from_secs(90), &|| start.elapsed() > Duration::from_secs(3)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert!(o.code.is_none() && o.halted && !o.stdout.contains("after"), "{o:?}");
    }

    #[test]
    fn encoded_command_is_utf16le_base64() {
        // [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("dir"))
        assert_eq!(encoded("dir"), "ZABpAHIA");
        assert_eq!(encoded("a"), "YQA=");
        assert!(command_line("echo hi").contains("-EncodedCommand "));
    }
}
