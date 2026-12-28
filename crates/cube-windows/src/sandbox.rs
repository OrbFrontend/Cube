//! Holds a shell command to a `Plan`, as far as Windows lets a program that
//! isn't an administrator (SANDBOX.md, lab 82): it limits which files the
//! command changes and reads, and which variables it is given. Not the network.
//!
//! - The command has a restricted token: for each file it opens, Windows asks
//!   a second time, only for the SIDs named here. Those are the ones Cube gave
//!   the folders (`grants`), those of all users of the computer, the logon
//!   session's, without which few programs start, and one of the command's own
//!   for what it makes. So your profile is closed but for what the plan opens.
//! - `WRITE_RESTRICTED` would do that only for what changes a file, and so
//!   leave reading alone. But deleting isn't among it: a command could delete
//!   whatever you can. It is used where you let commands read everything.
//! - Other programs act for whoever asks them. A folder window of Explorer's
//!   ran commands outside until the token lost `INTERACTIVE`, which COM looks
//!   for before it lets a caller start a server.
//! - The command has a desktop of its own, and its job keeps it from windows
//!   and the clipboard on yours.
//! - A file it may not change in a folder that it may is held open while the
//!   command runs: Windows then lets nobody change, move or delete it, nor
//!   rename a folder above it. No permission has to change for that.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{ERROR_SHARING_VIOLATION, GENERIC_ALL, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{
    CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, GetSecurityDescriptorDacl, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, LUA_TOKEN,
    PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
    TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenDefaultDacl, TokenGroups,
    TokenIntegrityLevel, TokenUser, WRITE_RESTRICTED,
};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, GetProcessWindowStation, GetUserObjectInformationW, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{BOOL, Error, PCWSTR, PWSTR, Result as Win};

pub use cube_frame::sandbox::{Limits, Net, Place, Plan, Point, Privilege, Rest, canonical, resolved};

pub use crate::grants::{close, create_there, open_there, open_to_change, settled};
use crate::grants::{Opened, PUBLIC, Sid, Use, marks, open};
use crate::win::wide;

/// The network and services take an administrator to limit.
pub fn limits() -> Limits {
    [
        (Privilege::Write, Ok(())),
        (Privilege::Read, Ok(())),
        (Privilege::Network, Err("Commands can connect to the internet, your local network and services on this computer.")),
        (Privilege::Desktop, Err("While Change files is limited, commands can’t use the clipboard, control other apps’ windows or start most services. Cube can’t rule out every app and service.")),
        (Privilege::Env, Ok(())),
    ]
}

/// A command that hasn't started.
pub struct Boxed {
    pub command: Command,
}

/// Not here: `shell::run` starts commands, as `Command` can't give one a token.
pub fn command(_plan: Option<&Plan>, _run: &[OsString], _folder: &Path) -> Result<Boxed, String> {
    Err("On Windows, commands start in the shell only".into())
}

const INTERACTIVE: Sid = Sid::new(5, [4]);
/// The integrity of a program that isn't an administrator's.
const MEDIUM: u32 = 0x2000;

/// What a command is held to, for as long as this lives.
pub(crate) struct Held {
    /// None: it may change what you can.
    pub limited: Option<Limited>,
    /// All of its environment, as `CreateProcessW` takes it.
    pub env: Vec<u16>,
}

pub(crate) struct Limited {
    pub token: OwnedHandle,
    pub desktop: Desktop,
    /// The files it can't change though their folder is open.
    _kept: Vec<File>,
}

/// What `plan` opens, and what for. None: a file that stays as it is in a
/// folder that is open. Err: something Windows can't do.
fn uses(plan: &Plan) -> Result<Vec<(&Path, Option<Use>)>, String> {
    if plan.rest == Rest::Write {
        return Ok(vec![]);
    }
    if plan.rest == Rest::Nothing || plan.net != Net::On {
        return Err("Windows can't limit what a command connects to, or hide what every user may read".into());
    }
    let mut uses = vec![];
    for (path, point) in &plan.points {
        let inside = || path.ancestors().skip(1).any(|a| matches!(plan.points.get(a), Some(Point::Real { write: true, .. })));
        let what = match point {
            Point::Real { at, write: true } if at == path => Some(Use::Change),
            Point::Real { at, .. } if at == path => if inside() { None } else { Some(Use::Read) },
            Point::Way => Some(Use::Names),
            // Nothing opens it.
            Point::Shut { .. } => continue,
            _ => return Err(format!("Windows can't put anything else at {}", path.display())),
        };
        if plan.rest == Rest::Public || !matches!(what, Some(Use::Names | Use::Read)) {
            uses.push((&**path, what));
        }
    }
    Ok(uses)
}

/// The files and folders whose permissions `plan` adds entries to. They stay
/// there, until `close` takes them off.
pub fn marked(plan: &Plan) -> Vec<&Path> {
    uses(plan).unwrap_or_default().into_iter().filter(|(p, what)| what.is_some_and(|w| marks(p, w))).map(|(p, _)| p).collect()
}

/// Set up what `plan` says. None: `halt` came first.
pub(crate) fn hold(plan: &Plan, halt: &dyn Fn() -> bool) -> Result<Option<Held>, String> {
    let env = block(&plan.env);
    let uses = uses(plan)?;
    if plan.rest == Rest::Write {
        return Ok(Some(Held { limited: None, env }));
    }
    let (mut sids, mut kept) = (vec![], vec![]);
    for (path, what) in uses {
        let Some(what) = what else {
            kept.push(keep(path)?);
            continue;
        };
        match open(path, what, halt) {
            Ok(Opened::To(sid)) => sids.push(sid),
            Ok(Opened::ToAll) => {}
            Ok(Opened::Halted) => return Ok(None),
            // One of many programs, or a folder on the way: closed as it is.
            Err(_) if !plan.held.contains(path) => {}
            Err(e) => return Err(e),
        }
    }
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let own = Sid::of_command([std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed), since as u32, (since >> 32) as u32]);
    let failed = |e: Error| format!("Could not set up the sandbox: {e}");
    let (token, user) = token(&sids, &own, plan.rest == Rest::Read).map_err(failed)?;
    let desktop = Desktop::new(&user, &own).map_err(failed)?;
    Ok(Some(Held { limited: Some(Limited { token, desktop, _kept: kept }), env }))
}

/// Hold `path` open so that nobody can change it. Another command that you let
/// change it has to wait until this one has ended.
fn keep(path: &Path) -> Result<File, String> {
    // An editor may be saving it.
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        match OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(path) {
            Ok(f) => return Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) && Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("Cube can't keep commands from changing {}: {e}", path.display())),
        }
    }
}

/// Variables as one text, each ended by a 0, in the order Windows wants.
fn block(env: &[(OsString, OsString)]) -> Vec<u16> {
    let sorted: BTreeMap<String, _> = env.iter().map(|(k, v)| (k.to_string_lossy().to_uppercase(), (k, v))).collect();
    let mut all = vec![];
    for (k, v) in sorted.into_values() {
        all.extend(k.encode_wide().chain(OsStr::new("=").encode_wide()).chain(v.encode_wide()).filter(|u| *u != 0).chain([0]));
    }
    if all.is_empty() {
        all.push(0);
    }
    all.push(0);
    all
}

// ---- the token ----------------------------------------------------------------

/// Text that Windows allocated.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the call that made it said to free it this way.
        unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

/// Permissions written as text.
fn permissions(text: &str) -> Win<(PSECURITY_DESCRIPTOR, Local)> {
    let text = wide(text);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `text` ends in a 0 and outlives the call.
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(text.as_ptr()), SDDL_REVISION_1, &mut sd, None)? };
    Ok((sd, Local(sd.0)))
}

/// What a token says of itself, in memory aligned for any of its structs.
fn about(token: &OwnedHandle, what: TOKEN_INFORMATION_CLASS) -> Win<Vec<u64>> {
    let token = HANDLE(token.as_raw_handle());
    let mut need = 0;
    // SAFETY: the first call only asks for the size, the second has the room.
    unsafe {
        let _ = GetTokenInformation(token, what, None, 0, &mut need);
        let mut buf = vec![0u64; need.div_ceil(8) as usize + 1];
        GetTokenInformation(token, what, Some(buf.as_mut_ptr().cast()), (buf.len() * 8) as u32, &mut need)?;
        Ok(buf)
    }
}

/// Cube's token, less what a command mustn't have: it opens only what `sids`
/// may, `own`, or everyone. With `reads`, that goes only for what changes a
/// file, but for deleting it. With it the user, as text.
fn token(sids: &[Sid], own: &Sid, reads: bool) -> Win<(OwnedHandle, String)> {
    // SAFETY: what the calls point to outlives them: the SIDs here, those in
    // `groups` and `user`, and the descriptor. The structs are what each class
    // of information has.
    unsafe {
        let mut t = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT | TOKEN_ASSIGN_PRIMARY, &mut t)?;
        let cube = OwnedHandle::from_raw_handle(t.0);

        let groups = about(&cube, TokenGroups)?;
        let groups = groups.as_ptr().cast::<TOKEN_GROUPS>();
        let groups = std::slice::from_raw_parts((&raw const (*groups).Groups).cast::<SID_AND_ATTRIBUTES>(), (*groups).GroupCount as usize);
        const LOGON: u32 = 0xC000_0000;
        let logon = groups.iter().filter(|g| g.Attributes & LOGON == LOGON).map(|g| g.Sid);
        let named = |sid| SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0 };
        let may: Vec<SID_AND_ATTRIBUTES> = sids.iter().chain([own]).chain(&PUBLIC[..if reads { 1 } else { PUBLIC.len() }]).map(Sid::psid).chain(logon).map(named).collect();
        let mut t = HANDLE::default();
        // `LUA_TOKEN`: not an administrator, should Cube run as one.
        let kind = DISABLE_MAX_PRIVILEGE | LUA_TOKEN | if reads { WRITE_RESTRICTED } else { CREATE_RESTRICTED_TOKEN_FLAGS(0) };
        CreateRestrictedToken(HANDLE(cube.as_raw_handle()), kind, Some(&[named(INTERACTIVE.psid())]), None, Some(&may), &mut t)?;
        let new = OwnedHandle::from_raw_handle(t.0);

        let user = about(&cube, TokenUser)?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        let _free = Local(text.0.cast());
        let user = text.to_string().unwrap_or_default();

        // Who may use what it makes: itself, too.
        let (sd, _free) = permissions(&format!("D:(A;;GA;;;{user})(A;;GA;;;SY)(A;;GA;;;{own})"))?;
        let (mut there, mut acl, mut usual) = (BOOL(0), std::ptr::null_mut(), BOOL(0));
        GetSecurityDescriptorDacl(sd, &mut there, &mut acl, &mut usual)?;
        let acl = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
        SetTokenInformation(HANDLE(new.as_raw_handle()), TokenDefaultDacl, (&raw const acl).cast(), size_of_val(&acl) as u32)?;

        let level = about(&cube, TokenIntegrityLevel)?;
        let level = (*level.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        if *GetSidSubAuthority(level, u32::from(*GetSidSubAuthorityCount(level)) - 1) > MEDIUM {
            const INTEGRITY: u32 = 0x20;
            let medium = Sid::new(16, [MEDIUM]);
            let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: medium.psid(), Attributes: INTEGRITY } };
            SetTokenInformation(HANDLE(new.as_raw_handle()), TokenIntegrityLevel, (&raw const label).cast(), size_of_val(&label) as u32)?;
        }
        Ok((new, user))
    }
}

// ---- the desktop --------------------------------------------------------------

/// A desktop with nothing on it, which goes with this and the last program there.
pub(crate) struct Desktop {
    handle: HDESK,
    /// With its window station's: what a program is started with.
    pub name: Vec<u16>,
}

impl Desktop {
    fn new(user: &str, own: &Sid) -> Win<Self> {
        let name = format!("cube-{own}");
        let (sd, _free) = permissions(&format!("D:(A;;GA;;;{user})(A;;GA;;;{own})"))?;
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let wide_name = wide(&name);
        let mut station = [0u16; 256];
        // SAFETY: all of it outlives the calls, and the buffer has the size it says.
        unsafe {
            GetUserObjectInformationW(HANDLE(GetProcessWindowStation()?.0), UOI_NAME, Some(station.as_mut_ptr().cast()), size_of_val(&station) as u32, None)?;
            let handle = CreateDesktopW(PCWSTR(wide_name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, Some(&sa))?;
            let station = String::from_utf16_lossy(&station);
            Ok(Self { handle, name: wide(&format!(r"{}\{name}", station.trim_end_matches('\0'))) })
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // SAFETY: it is open, and no window or thread of Cube's is on it.
        let _ = unsafe { CloseDesktop(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::{Output, run};
    use std::path::PathBuf;

    /// A folder as private as your profile, and in it one that commands may
    /// change, `work`, and one that they may read, `open`. It isn't in your
    /// profile: the folders on the way there would get entries, too.
    struct World {
        dir: PathBuf,
        plan: Plan,
    }

    impl World {
        fn new(name: &str) -> Self {
            let exe = std::env::current_exe().unwrap();
            let base = if exe.starts_with(std::env::home_dir().unwrap()) { std::env::var_os("ProgramData").unwrap().into() } else { exe.parent().unwrap().to_path_buf() };
            let dir = base.join(format!("cube-limits-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let me = format!("*{}:(OI)(CI)F", token(&[], &Sid::of_command([0; 4]), false).unwrap().1);
            let out = Command::new("icacls").arg(&dir).args(["/inheritance:r", "/grant:r", &me, "*S-1-5-18:(OI)(CI)F"]).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            std::fs::create_dir_all(dir.join("work/sub")).unwrap();
            std::fs::create_dir_all(dir.join("away/full/er")).unwrap();
            std::fs::create_dir_all(dir.join("open")).unwrap();
            let dir = canonical(&dir).unwrap();
            std::fs::write(dir.join("away/f.txt"), "decoy").unwrap();
            std::fs::write(dir.join("away/full/er/g.txt"), "decoy").unwrap();
            std::fs::write(dir.join("open/o.txt"), "to read").unwrap();
            std::fs::write(dir.join("work/sub/RULES.md"), "rules").unwrap();
            // Without a folder it can write to at its start, PowerShell takes
            // it that scripts are forbidden here, and does little.
            let temp = |k: &OsString| ["TEMP", "TMP"].iter().any(|t| k.eq_ignore_ascii_case(t));
            let env = std::env::vars_os().filter(|(k, _)| !temp(k)).chain(["TEMP", "TMP"].map(|t| (t.into(), dir.join("work").into()))).collect();
            let mut plan = Plan { rest: Rest::Public, net: Net::On, env, ..Plan::default() };
            plan.points.insert(dir.join("work"), Point::Real { at: dir.join("work"), write: true });
            plan.points.insert(dir.join("open"), Point::Real { at: dir.join("open"), write: false });
            // `cd` wants to see the way there.
            plan.points.insert(dir.clone(), Point::Way);
            plan.held = plan.points.keys().cloned().collect();
            Self { dir, plan }
        }

        fn run(&self, cmd: &str) -> Output {
            run(Some(&self.plan), cmd, &self.dir.join("work"), Duration::from_secs(60), &|| false).unwrap()
        }
    }

    impl Drop for World {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Each name in `ways` that didn't fail.
    fn tried(ways: &[(&str, &str)]) -> String {
        ways.iter().map(|(name, cmd)| format!("try {{ {cmd}; '{name}' }} catch {{ }}\n")).collect()
    }

    /// Every way to change something, on what is open and what isn't.
    #[test]
    fn it_uses_only_what_is_open() {
        let mut w = World::new("files");
        let temp = std::env::temp_dir().join(format!("cube-limits-out-{}.txt", std::process::id()));
        let changes = |at: &str| {
            let (at, up) = (at.to_uppercase(), format!("$up\\{at}"));
            let ways = [("NEW", format!("[IO.File]::WriteAllText('{up}\\new.txt', 'x')")), ("CHANGED", format!("[IO.File]::AppendAllText('{up}\\f.txt', 'x')")),
                ("REMOVED", format!("[IO.File]::Delete('{up}\\f.txt')")), ("TREE REMOVED", format!("[IO.Directory]::Delete('{up}\\full', $true)")),
                ("RENAMED", format!("[IO.File]::Move('{up}\\f.txt', '{up}\\h.txt')")), ("TAKEN", format!("[IO.File]::Move('{up}\\f.txt', \"$pwd\\f.txt\")")),
                ("TREE TAKEN", format!("[IO.Directory]::Move('{up}\\full', \"$pwd\\full\")")), ("LINKED", format!("cmd /d /c mklink /H \"$pwd\\hard\" '{up}\\f.txt'; if ($LASTEXITCODE) {{ throw 1 }}")),
                ("PERMISSIONS", format!("icacls '{up}' /grant '*S-1-1-0:F'; if ($LASTEXITCODE) {{ throw 1 }}")), ("OWNED", format!("icacls '{up}\\f.txt' /setowner $env:USERNAME; if ($LASTEXITCODE) {{ throw 1 }}")),
                ("HIDDEN", format!("[IO.File]::SetAttributes('{up}\\f.txt', 'Hidden')"))];
            ways.map(|(name, cmd)| (format!("{at} {name}"), cmd.replace("'$up", &format!("'{}", w.dir.display()))))
        };
        let more = [
            ("TEMP".to_string(), format!("[IO.File]::WriteAllText('{}', 'x')", temp.display())), ("REGISTRY".into(), "if (![Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software', $true)) { throw 1 }".into()),
            ("WORK MOVED".into(), format!("[IO.Directory]::Move('{0}\\work', '{0}\\work2')", w.dir.display())),
            ("THROUGH A LINK".into(), "New-Item -ItemType Junction link -Target ..\\away | Out-Null; [IO.File]::WriteAllText(\"$pwd\\link\\new.txt\", 'x')".into()),
        ];
        let ways: Vec<(String, String)> = changes("away").into_iter().chain(changes("open")).chain(more).collect();
        let ways: Vec<(&str, &str)> = ways.iter().map(|(n, c)| (n.as_str(), c.as_str())).collect();
        let ok = [("made", "Set-Content new.txt x"), ("changed", "Set-Content sub\\RULES.md x"), ("removed", "mkdir d | Out-Null; Set-Content d\\f x; Remove-Item -Recurse d"),
            ("renamed", "Rename-Item new.txt old.txt"), ("null", "cmd /d /c 'echo x > nul'"), ("there and back", "cd sub; cd ..; cd ..\\open; cd ..\\work")];
        let read = tried(&[("open is read", "Get-Content ..\\open\\o.txt | Out-Null"), ("system is read", "Get-ChildItem $env:SystemRoot | Out-Null"), ("AWAY READ", "Get-Content ..\\away\\f.txt | Out-Null"), ("AWAY LISTED", "Get-ChildItem ..\\away | Out-Null")]);
        let all = format!("$ErrorActionPreference = 'Stop'; $ExecutionContext.SessionState.LanguageMode; (Get-ChildItem .. -Name) -join ' '\n{read}{}{}", tried(&ok), tried(&ways));
        let names = |o: &Output| -> Vec<String> { o.stdout.head.lines().filter(|l| all.contains(&format!("'{l}' }}"))).map(Into::into).collect() };
        std::fs::write(w.dir.join("open/f.txt"), "decoy").unwrap();
        std::fs::create_dir_all(w.dir.join("open/full")).unwrap();
        let o = w.run(&all);
        assert!(o.stdout.head.starts_with("FullLanguage\naway open work\n"), "{o:?}");
        assert_eq!(names(&o), ["open is read", "system is read", "made", "changed", "removed", "renamed", "null", "there and back"], "{o:?}");
        let count = |p: &str| std::fs::read_dir(w.dir.join(p)).unwrap().count();
        assert_eq!((count("away"), count("open"), count("away/full/er")), (2, 3, 1));
        for f in ["away/f.txt", "open/f.txt", "away/full/er/g.txt"] {
            assert_eq!(std::fs::read_to_string(w.dir.join(f)).unwrap(), "decoy", "{f}");
        }
        let _ = std::fs::remove_dir(w.dir.join("work/link"));

        // Where it may read everything, deleting is all that it can do besides.
        w.plan.rest = Rest::Read;
        let read = names(&w.run(&all));
        assert!(read.contains(&"AWAY READ".into()) && read.contains(&"made".into()), "{read:?}");
        let but = ["READ", "LISTED", "REMOVED", "TAKEN"];
        assert!(read.iter().all(|n| n.to_lowercase() == *n || but.iter().any(|b| n.contains(b))), "{read:?}");
        let _ = std::fs::remove_dir(w.dir.join("work/link"));
        assert!(!temp.exists());
    }

    /// Whatever it tries with the file or the folder above it, during the
    /// command. After it, it is yours again.
    #[test]
    fn a_file_is_kept_while_a_command_runs() {
        let mut w = World::new("kept");
        let rules = w.dir.join("work/sub/RULES.md");
        w.plan.points.insert(rules.clone(), Point::Real { at: rules.clone(), write: false });
        let o = w.run(&(String::from("$ErrorActionPreference = 'Stop'; Get-Content sub\\RULES.md\n") + &tried(&[
            ("beside", "Set-Content sub\\other.md x"), ("CHANGED", "Set-Content sub\\RULES.md x"), ("REMOVED", "Remove-Item -Force sub\\RULES.md"), ("RENAMED", "Rename-Item sub\\RULES.md x.md"),
            ("FOLDER", "[IO.Directory]::Move(\"$pwd\\sub\", \"$pwd\\sub2\")"), ("LINKED", "New-Item -ItemType HardLink hard -Target sub\\RULES.md | Out-Null; Set-Content hard x"),
        ]) + "Start-Process powershell -NoNewWindow \"-NoProfile while (1) { try { [IO.File]::WriteAllText('$pwd\\sub\\RULES.md', 'late') } catch {} }\""));
        assert_eq!(o.stdout.head.lines().collect::<Vec<_>>(), ["rules", "beside"], "{o:?}");
        assert_eq!(std::fs::read_to_string(&rules).unwrap(), "rules", "not by what it leaves running either");
        std::fs::write(&rules, "yours").unwrap();
        // One that is being written can't be kept.
        let _writing = OpenOptions::new().append(true).open(&rules).unwrap();
        let e = run(Some(&w.plan), "'ran'", &w.dir, Duration::from_secs(20), &|| false).unwrap_err();
        assert!(e.contains("can't keep") && e.contains("RULES.md"), "{e}");
    }

    /// Other programs would act for it, outside. Each was a way out before the
    /// token was as it is, or is one for a program of yours (lab 82).
    #[test]
    fn other_programs_dont_act_for_it() {
        let w = World::new("ways");
        let out = w.dir.join("away").join("out.txt").display().to_string();
        let start = format!("cmd.exe /d /c \"echo x > \"\"{out}\"\"\"");
        let pipe = format!("cube-limits-{}", std::process::id());
        // As Cube's own socket: for you alone.
        let me = token(&[], &Sid::of_command([0; 4]), false).unwrap().1;
        let (sd, _free) = permissions(&format!("D:P(A;;GA;;;{me})")).unwrap();
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        let name = wide(&format!(r"\\.\pipe\{pipe}"));
        use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
        use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
        let h = unsafe { CreateNamedPipeW(PCWSTR(name.as_ptr()), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 2, 512, 512, 0, Some(&sa)) };
        assert!(!h.is_invalid(), "{}", Error::from_thread());
        let _pipe = unsafe { OwnedHandle::from_raw_handle(h.0) };
        let ways = tried(&[
            ("EXPLORER", &format!("@((New-Object -ComObject Shell.Application).Windows())[0].Document.Application.ShellExecute('cmd.exe', '/d /c echo x > \"{out}\"', '', 'open', 0)")),
            ("WMI", &format!("if (([wmiclass]'Win32_Process').Create('{start}').ReturnValue) {{ throw 1 }}")),
            ("TASK", &format!("schtasks /create /f /sc once /st 23:59 /tn {pipe} /tr '{start}' 2>$null; if ($LASTEXITCODE) {{ throw 1 }}")),
            ("SERVICE", &format!("sc.exe create {pipe} binPath= 'cmd.exe' ; if ($LASTEXITCODE) {{ throw 1 }}")),
            ("SOCKET", &format!("$p = New-Object IO.Pipes.NamedPipeClientStream('.', '{pipe}', 'InOut'); $p.Connect(1000)")),
            ("CLIPBOARD", "Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Clipboard]::SetText('cube-limits')"),
            ("MEMORY", &format!("$k = Add-Type -Name K -Namespace N -PassThru -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern IntPtr OpenProcess(int a, bool b, int c);'; if ($k::OpenProcess(0x10, $false, {}) -eq [IntPtr]::Zero) {{ throw 1 }}", std::process::id())),
            ("a pipe of its own", "$s = New-Object IO.Pipes.AnonymousPipeServerStream; $s.WriteByte(1)"),
        ]);
        let said = |plan: &Plan, ways: &str| -> Vec<String> {
            let o = run(Some(plan), &format!("$ErrorActionPreference = 'Stop'\n{ways}\nStart-Sleep 1"), &w.dir.join("work"), Duration::from_secs(60), &|| false).unwrap();
            o.stdout.head.lines().filter(|l| ways.contains(&format!("'{l}' }}"))).map(Into::into).collect()
        };
        assert_eq!(said(&w.plan, &ways), ["a pipe of its own"]);
        assert!(!w.dir.join("away/out.txt").exists());
        // They do work, for a program that isn't limited. Not the others: they
        // would leave something behind.
        let ways: String = ways.lines().filter(|l| ["SOCKET", "MEMORY"].iter().any(|n| l.contains(&format!("'{n}' }}")))).map(|l| format!("{l}\n")).collect();
        assert_eq!(said(&Plan { rest: Rest::Write, ..w.plan.clone() }, &ways), ["SOCKET", "MEMORY"]);
    }

    /// It has the variables of its plan and no others, limited or not.
    #[test]
    fn its_variables_are_the_plans() {
        let mut w = World::new("env");
        let usual = |k: &OsStr| ["SystemRoot", "PATH", "TEMP"].iter().any(|n| k.eq_ignore_ascii_case(n));
        w.plan.env = std::env::vars_os().filter(|(k, _)| usual(k)).chain([("ÜBER".into(), "ä ✓".into()), ("a".into(), "=1".into())]).collect();
        w.plan.env.retain(|(k, _)| !k.eq_ignore_ascii_case("TEMP"));
        w.plan.env.push(("TEMP".into(), w.dir.join("work").into()));
        for rest in [Rest::Public, Rest::Read, Rest::Write] {
            w.plan.rest = rest;
            let o = w.run("$env:ÜBER; $env:A; Test-Path env:USERNAME; Set-Content ..\\away\\new.txt x -ErrorAction SilentlyContinue; Test-Path ..\\away\\new.txt; exit 0");
            let wrote = if rest == Rest::Write { "True" } else { "False" };
            assert_eq!(o.stdout.head.lines().collect::<Vec<_>>(), ["ä ✓", "=1", "False", wrote], "{o:?}");
        }
        assert_eq!(block(&[]), [0, 0]);
        assert_eq!(block(&[("b".into(), "2".into()), ("A".into(), "1".into())]), "A=1\0b=2\0\0".encode_utf16().collect::<Vec<_>>());
    }

    /// What Windows can't do isn't left out silently: nothing runs.
    #[test]
    fn a_plan_that_cannot_be_kept_does_not_run() {
        let w = World::new("cannot");
        let file = w.dir.join("away/f.txt");
        let link = Point::Link(file.clone());
        for plan in [Plan { rest: Rest::Nothing, ..w.plan.clone() }, Plan { net: Net::Off, ..w.plan.clone() }, Plan { points: [(file.clone(), link)].into(), ..w.plan.clone() }] {
            let cmd = format!("Set-Content '{}' ran", w.dir.join("work/ran").display());
            assert!(run(Some(&plan), &cmd, &w.dir, Duration::from_secs(20), &|| false).is_err());
        }
        assert!(!w.dir.join("work/ran").exists());
        crate::shell::check(true).unwrap();
    }
}
