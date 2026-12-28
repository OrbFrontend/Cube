//! Opens folders to shell commands that are limited (`sandbox`, lab 82). Such a
//! command reads or changes a file only if the file's permissions name a SID
//! that is in the command's token. Cube makes one up for each folder and each
//! `Use` of it, from its disk and its number there, and adds an entry with it.
//!
//! - No account has that SID, and only commands that may use this folder get
//!   it. So the entries can stay after Cube has quit: they give nothing to
//!   anyone else. `close` takes them off.
//! - Windows passes them on to new files. Those already there get them from
//!   Cube, once for each run of it. Later runs find them there, and that is
//!   quick. A file moved in meanwhile is left out: a command has to ask for it.
//! - What doesn't take its permissions from its folder is left as it is, as
//!   Windows does itself: ssh refuses a key that one more SID can read.
//! - A command may be running in the folder, and could put a link in the place
//!   of what was just looked at. So each file is opened in its folder's handle,
//!   by name, and links are never followed.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::fmt::{self, Display, Formatter};
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use cube_frame::sandbox::{Place, Plan, Point, Rest, plain};
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_IF, FILE_OPEN_NO_RECALL, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NTCREATEFILE_CREATE_DISPOSITION, NTCREATEFILE_CREATE_OPTIONS, NtCreateFile,
};
use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE, UNICODE_STRING};
use windows::Win32::Security::{DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, PSECURITY_DESCRIPTOR, PSID, SetKernelObjectSecurity};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_FULL_DIR_INFO, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_INFO, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo, FileIdInfo, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, READ_CONTROL, SYNCHRONIZE, VOLUME_NAME_DOS, WRITE_DAC,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;

/// Marks the SIDs Cube makes up: "Cube".
const MARK: u32 = 0x4375_6265;

/// Marks a disk that keeps permissions.
const FILE_PERSISTENT_ACLS: u32 = 8;

/// What a folder is open for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    /// To see what is in it by name. PowerShell's `cd` looks at each folder on
    /// the way like that, and fails where it can't.
    Names = 1,
    Read,
    Change,
}

const READ: u32 = FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0;
/// All but its permissions. An open folder itself a command can't delete or
/// rename: in another place, what is closed in it would be open.
const CHANGE: u32 = READ | FILE_GENERIC_WRITE.0 | DELETE.0;
const CHANGE_TOP: u32 = CHANGE & !DELETE.0;

/// Whose entries count for every limited command: everyone's, the users' of
/// this computer, and those for limited programs, which your part of the
/// registry has.
pub(crate) const PUBLIC: [Sid; 3] = [Sid::new(1, [0]), Sid::new(5, [32, 545]), Sid::new(5, [12])];

// Flags of an entry: files in the folder get it, folders do, the folder itself
// doesn't have it, and it comes from the folder above.
const TO_FILES: u8 = 1;
const TO_FOLDERS: u8 = 2;
const NOT_HERE: u8 = 8;
const FROM_ABOVE: u8 = 16;

// Bits of a descriptor's control word.
const PRESENT: u16 = 0x4;
const INHERIT_REQUEST: u16 = 0x100;
const INHERITED: u16 = 0x400;
const PROTECTED: u16 = 0x1000;
const RELATIVE: u16 = 0x8000;

/// Threads that walk through a folder. With more it takes longer (lab 82).
const THREADS: usize = 4;

/// A SID, as Windows has it in memory.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Sid {
    revision: u8,
    count: u8,
    authority: [u8; 6],
    parts: [u32; 8],
}

impl Sid {
    pub const fn new<const N: usize>(authority: u8, named: [u32; N]) -> Self {
        let mut parts = [0; 8];
        let mut i = 0;
        while i < N {
            parts[i] = named[i];
            i += 1;
        }
        Self { revision: 1, count: N as u8, authority: [0, 0, 0, 0, 0, authority], parts }
    }

    /// One of a single command's own, which no file has.
    pub fn of_command(id: [u32; 4]) -> Self {
        Self::new(4, [MARK, id[0], id[1], id[2], id[3]])
    }

    fn of_file(id: &FILE_ID_INFO, what: Use) -> Self {
        let disk = id.VolumeSerialNumber;
        let n = |i: usize| u32::from_le_bytes(id.FileId.Identifier[4 * i..4 * i + 4].try_into().expect("four bytes"));
        Self::new(4, [MARK, what as u32, disk as u32, (disk >> 32) as u32, n(0), n(1), n(2), n(3)])
    }

    /// For Windows to read, as long as `self` stays where it is.
    pub fn psid(&self) -> PSID {
        PSID(self as *const Self as *mut c_void)
    }

    fn bytes(&self) -> Vec<u8> {
        let mut b = vec![self.revision, self.count];
        b.extend(self.authority);
        self.parts[..self.count as usize].iter().for_each(|p| b.extend(p.to_le_bytes()));
        b
    }
}

impl Display for Sid {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        write!(f, "S-1-{}", self.authority[5])?;
        self.parts[..self.count as usize].iter().try_for_each(|p| write!(f, "-{p}"))
    }
}

// ---- entries ------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Change {
    Add(Use, Sid),
    /// Take all of Cube's off.
    Drop,
}

/// An entry that allows `sid` what is in `mask`.
fn entry(flags: u8, mask: u32, sid: &Sid) -> Vec<u8> {
    let sid = sid.bytes();
    let mut e = vec![0, flags];
    e.extend((8 + sid.len() as u16).to_le_bytes());
    e.extend(mask.to_le_bytes());
    e.extend(sid);
    e
}

/// The entries `sid` has in an open folder's own permissions, or a file's
/// (`top`), and in those of what is in the folder.
fn entries(what: Use, sid: &Sid, top: bool, dir: bool) -> Vec<Vec<u8>> {
    let below = if what == Use::Change { CHANGE } else { READ };
    match (top, dir) {
        (_, _) if what == Use::Names => if top { vec![entry(0, READ, sid)] } else { vec![] },
        (true, true) => vec![entry(0, below & !DELETE.0, sid), entry(TO_FILES | TO_FOLDERS | NOT_HERE, below, sid)],
        (true, false) => vec![entry(0, below, sid)],
        (false, true) => vec![entry(TO_FILES | TO_FOLDERS | FROM_ABOVE, below, sid)],
        (false, false) => vec![entry(FROM_ABOVE, below, sid)],
    }
}

/// Whether each of `wanted` is among `all`. New files get theirs without the
/// mark that it is from above if their folder's list lacks one, too.
fn among(all: &[&[u8]], wanted: &[Vec<u8>]) -> bool {
    wanted.iter().all(|w| all.iter().any(|e| same(e, w)))
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a[0] == b[0] && (a[1] ^ b[1]) & !FROM_ABOVE == 0 && a[2..] == b[2..]
}

/// Whether an entry is one of Cube's, whichever folder it is for.
fn ours(entry: &[u8]) -> bool {
    entry.len() == 8 + 8 + 4 * 8 && entry[0] == 0 && entry[8..16] == [1, 8, 0, 0, 0, 0, 0, 4] && entry[16..20] == MARK.to_le_bytes()
}

/// Whether the entries for `sids` alone allow all of `wanted`, as Windows goes
/// through them.
fn allowed(sd: &[u8], sids: &[Sid], wanted: u32) -> Result<bool> {
    let Some((_, all)) = list(sd)? else { return Ok(true) };
    let sids: Vec<Vec<u8>> = sids.iter().map(Sid::bytes).collect();
    let mut left = wanted;
    for e in all.iter().filter(|e| e.len() > 8 && e[1] & NOT_HERE == 0 && sids.iter().any(|s| e[8..].starts_with(s))) {
        let mask = u32::from_le_bytes(e[4..8].try_into().expect("four bytes"));
        // Those that stand for several.
        let any = |bit: u32, all: u32| if mask & bit != 0 { all } else { 0 };
        let mask = mask | any(1 << 28, u32::MAX) | any(1 << 31, FILE_GENERIC_READ.0) | any(1 << 30, FILE_GENERIC_WRITE.0) | any(1 << 29, FILE_GENERIC_EXECUTE.0);
        match e[0] {
            0 => left &= !mask,
            1 if left & mask != 0 => return Ok(false),
            _ => {}
        }
    }
    Ok(left == 0)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// A list of permissions: its revision and the entries.
type List<'a> = (u8, Vec<&'a [u8]>);

/// The list in a descriptor. None: it has none, and everyone may do everything.
fn list(sd: &[u8]) -> Result<Option<List<'_>>> {
    let bad = || Error::new(ErrorKind::InvalidData, "its permissions can't be read");
    let at = u32::from_le_bytes(sd.get(16..20).ok_or_else(bad)?.try_into().expect("four bytes")) as usize;
    if control(sd) & PRESENT == 0 || at == 0 {
        return Ok(None);
    }
    let acl = sd.get(at..).ok_or_else(bad)?;
    let mut found = vec![];
    let mut next = 8;
    for _ in 0..u16_at(acl, 4).ok_or_else(bad)? {
        let len = u16_at(acl, next + 2).ok_or_else(bad)? as usize;
        found.push(acl.get(next..next + len.max(4)).ok_or_else(bad)?);
        next += len.max(4);
    }
    Ok(Some((acl[0], found)))
}

fn control(sd: &[u8]) -> u16 {
    u16_at(sd, 2).unwrap_or(0)
}

/// The descriptor `sd` with `change` made to its list, for `entries` of this
/// kind. None: there is nothing to change.
fn changed(sd: &[u8], change: Change, top: bool, dir: bool) -> Result<Option<Vec<u8>>> {
    let Some((revision, mut all)) = list(sd)? else { return Ok(None) };
    let before = all.len();
    let wanted = if let Change::Add(what, sid) = &change { entries(*what, sid, top, dir) } else { vec![] };
    match change {
        Change::Drop => all.retain(|e| !ours(e)),
        Change::Add(..) => {
            // After the folder's own, before those from above: the order Windows keeps.
            let at = all.iter().position(|e| e[1] & FROM_ABOVE != 0).unwrap_or(all.len());
            let missing: Vec<&[u8]> = wanted.iter().map(Vec::as_slice).filter(|w| !all.iter().any(|e| same(e, w))).collect();
            all.splice(at..at, missing);
        }
    }
    if all.len() == before {
        return Ok(None);
    }
    let size = 8 + all.iter().map(|e| e.len()).sum::<usize>();
    let size = u16::try_from(size).map_err(|_| Error::other("its list of permissions is full"))?;
    let old = control(sd);
    let mut kept = RELATIVE | PRESENT | old & PROTECTED;
    if old & INHERITED != 0 {
        // Windows takes the one only with the other.
        kept |= INHERITED | INHERIT_REQUEST;
    }
    let mut new = vec![1, 0];
    new.extend(kept.to_le_bytes());
    // No owner, group or audit list: those stay.
    new.extend([0; 12]);
    new.extend(20u32.to_le_bytes());
    new.extend([revision, 0]);
    new.extend(size.to_le_bytes());
    new.extend((all.len() as u16).to_le_bytes());
    new.extend([0, 0]);
    all.iter().for_each(|e| new.extend(*e));
    Ok(Some(new))
}

// ---- handles ------------------------------------------------------------------

fn raw(h: &impl AsRawHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// The descriptor of what `h` has open, with its list of permissions.
fn descriptor(h: &impl AsRawHandle) -> Result<Vec<u8>> {
    // Aligned well enough: Windows' allocator gives 16 bytes at least.
    let mut buf = vec![0u8; 1024];
    loop {
        let mut need = 0;
        // SAFETY: the buffer has the room it says.
        let got = unsafe { GetKernelObjectSecurity(raw(h), DACL_SECURITY_INFORMATION.0, Some(PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast())), buf.len() as u32, &mut need) };
        match got {
            Ok(()) => return Ok(buf),
            Err(_) if need as usize > buf.len() => buf.resize(need as usize, 0),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Make `change` to what `h` has open. False: it takes no permissions from its
/// folder, and was left as it is.
fn apply(h: &impl AsRawHandle, change: Change, top: bool, dir: bool) -> Result<bool> {
    let sd = descriptor(h)?;
    if !top && control(&sd) & PROTECTED != 0 {
        return Ok(false);
    }
    if let Some(new) = changed(&sd, change, top, dir)? {
        // SAFETY: a whole descriptor, made above, that the call only reads.
        unsafe { SetKernelObjectSecurity(raw(h), DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR(new.as_ptr() as *mut c_void))? };
    }
    Ok(true)
}

/// Open `path` itself, which has no links in it, if it is still there.
fn itself(path: &Path, access: FILE_ACCESS_RIGHTS) -> Result<File> {
    let f = OpenOptions::new().access_mode(access.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0).open(path)?;
    if at(&f)? != path || f.metadata()?.is_symlink() {
        return Err(Error::other("it was replaced meanwhile"));
    }
    Ok(f)
}

/// Open the file at `path`, which has no links in it, to read it: if that is
/// the one that opens.
pub fn open_there(path: &Path) -> Result<File> {
    let f = File::open(path)?;
    if at(&f)? == path { Ok(f) } else { Err(Error::new(ErrorKind::PermissionDenied, "it was replaced while it was opened")) }
}

/// The same, to change it as well.
pub fn open_to_change(path: &Path) -> Result<File> {
    let f = OpenOptions::new().read(true).write(true).open(path)?;
    if at(&f)? == path { Ok(f) } else { Err(Error::new(ErrorKind::PermissionDenied, "it was replaced while it was opened")) }
}

/// Make the file at `path`, which has no links in it, and the folders on the
/// way that aren't there: each in the handle of the one before it.
pub fn create_there(path: &Path) -> Result<File> {
    let up = path.ancestors().skip(1).find(|d| d.symlink_metadata().is_ok()).ok_or(ErrorKind::NotFound)?;
    let mut names: Vec<Vec<u16>> = path.strip_prefix(up).map_err(Error::other)?.iter().map(|n| n.encode_wide().collect()).collect();
    let name = names.pop().ok_or(ErrorKind::InvalidInput)?;
    let mut dir = OwnedHandle::from(itself(up, FILE_LIST_DIRECTORY)?);
    for n in names {
        // Its attributes tell whether it is a link.
        dir = named(&dir, &n, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES, FILE_OPEN_IF, FILE_DIRECTORY_FILE)?;
        if File::from(dir.try_clone()?).metadata()?.is_symlink() {
            return Err(Error::new(ErrorKind::PermissionDenied, "a folder on the way is a link"));
        }
    }
    named(&dir, &name, FILE_GENERIC_READ | FILE_GENERIC_WRITE, FILE_CREATE, FILE_NON_DIRECTORY_FILE).map(File::from)
}

/// Where what `f` has open is.
fn at(f: &File) -> Result<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let len = loop {
        // SAFETY: the call writes no more than the slice it gets.
        match unsafe { GetFinalPathNameByHandleW(raw(f), &mut buf, VOLUME_NAME_DOS) } as usize {
            0 => return Err(Error::last_os_error()),
            n if n <= buf.len() => break n,
            n => buf.resize(n, 0),
        }
    };
    Ok(plain(&PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]))))
}

/// Open the entry `name` of the folder `dir`: the link, if it is one.
fn child(dir: &OwnedHandle, name: &[u16], access: FILE_ACCESS_RIGHTS) -> Result<OwnedHandle> {
    named(dir, name, access, FILE_OPEN, FILE_OPEN_FOR_BACKUP_INTENT | FILE_OPEN_NO_RECALL)
}

/// The same, or make it, as `how` says.
fn named(dir: &OwnedHandle, name: &[u16], access: FILE_ACCESS_RIGHTS, how: NTCREATEFILE_CREATE_DISPOSITION, options: NTCREATEFILE_CREATE_OPTIONS) -> Result<OwnedHandle> {
    let bytes = size_of_val(name) as u16;
    let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: windows::core::PWSTR(name.as_ptr() as *mut u16) };
    let what = OBJECT_ATTRIBUTES { Length: size_of::<OBJECT_ATTRIBUTES>() as u32, RootDirectory: raw(dir), ObjectName: &name, ..Default::default() };
    let mut h = HANDLE::default();
    let mut io = IO_STATUS_BLOCK::default();
    let options = options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    // SAFETY: all it points to outlives the call, and the handle is ours alone.
    unsafe {
        NtCreateFile(&mut h, access | SYNCHRONIZE, &what, &mut io, None, FILE_FLAGS_AND_ATTRIBUTES(0), FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, how, options, None, 0).ok()?;
        Ok(OwnedHandle::from_raw_handle(h.0))
    }
}

/// Go through the entries of the folder `dir`: each name, and whether it is a
/// folder. Links are left out. `each` says whether to go on.
fn names(dir: &OwnedHandle, buf: &mut [u64], each: &mut dyn FnMut(&[u16], bool) -> bool) -> Result<()> {
    /// Set in the tags of what leads elsewhere, but not of a file whose
    /// contents are in the cloud or compressed.
    const LEADS_ELSEWHERE: u32 = 0x2000_0000;
    const NAME: usize = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);
    loop {
        // SAFETY: the buffer has the room it says, aligned for the records.
        if let Err(e) = unsafe { GetFileInformationByHandleEx(raw(dir), FileFullDirectoryInfo, buf.as_mut_ptr().cast(), size_of_val(buf) as u32) } {
            return if e.code() == ERROR_NO_MORE_FILES.to_hresult() { Ok(()) } else { Err(e.into()) };
        }
        let mut at = buf.as_ptr().cast::<u8>();
        loop {
            // SAFETY: Windows filled the buffer with records, each followed by
            // its name, and `NextEntryOffset` leads from one to the next.
            let (e, name) = unsafe {
                let e = at.cast::<FILE_FULL_DIR_INFO>().read();
                (e, std::slice::from_raw_parts(at.add(NAME).cast::<u16>(), e.FileNameLength as usize / 2))
            };
            let is = |a: FILE_FLAGS_AND_ATTRIBUTES| e.FileAttributes & a.0 != 0;
            // For a link this field has its tag.
            let link = is(FILE_ATTRIBUTE_REPARSE_POINT) && e.EaSize & LEADS_ELSEWHERE != 0;
            let dots = name == [b'.' as u16] || name == [b'.' as u16; 2];
            if !link && !dots && !each(name, is(FILE_ATTRIBUTE_DIRECTORY)) {
                return Ok(());
            }
            if e.NextEntryOffset == 0 {
                break;
            }
            // SAFETY: as above.
            at = unsafe { at.add(e.NextEntryOffset as usize) };
        }
    }
}

// ---- the walk -----------------------------------------------------------------

/// Folders still to go through, and how many threads are in one.
type Queue = (Vec<OwnedHandle>, usize);

struct Walk {
    queue: Mutex<Queue>,
    more: Condvar,
    stop: AtomicBool,
    change: Change,
}

impl Walk {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn next(&self) -> Option<OwnedHandle> {
        let mut q = self.queue();
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return None;
            }
            if let Some(dir) = q.0.pop() {
                q.1 += 1;
                return Some(dir);
            }
            if q.1 == 0 {
                return None;
            }
            q = self.more.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn work(&self) {
        let mut buf = vec![0u64; 8192];
        while let Some(dir) = self.next() {
            let mut found = vec![];
            // What can't be opened stays closed to commands as well.
            let _ = names(&dir, &mut buf, &mut |name, folder| {
                found.extend(self.visit(&dir, name, folder));
                !self.stop.load(Ordering::Relaxed)
            });
            let mut q = self.queue();
            q.0.append(&mut found);
            q.1 -= 1;
            self.more.notify_all();
        }
    }

    /// Change one entry of `dir`. The folder it is, if there is more in it to do.
    fn visit(&self, dir: &OwnedHandle, name: &[u16], folder: bool) -> Option<OwnedHandle> {
        let list = if folder { FILE_LIST_DIRECTORY } else { FILE_ACCESS_RIGHTS(0) };
        match child(dir, name, READ_CONTROL | WRITE_DAC | list) {
            Ok(h) => (apply(&h, self.change, false, folder).unwrap_or(true) && folder).then_some(h),
            // Someone else's folder can have files of yours in it.
            Err(_) if folder => child(dir, name, READ_CONTROL | list).ok().filter(|h| descriptor(h).is_ok_and(|sd| control(&sd) & PROTECTED == 0)),
            Err(_) => None,
        }
    }
}

/// Make `change` to all that is in the folder `top`. False: `halt` came first.
fn walk(top: File, change: Change, halt: &dyn Fn() -> bool) -> bool {
    let walk = Walk { queue: Mutex::new((vec![top.into()], 0)), more: Condvar::new(), stop: AtomicBool::new(false), change };
    std::thread::scope(|s| {
        let threads: Vec<_> = (0..THREADS).map(|_| s.spawn(|| walk.work())).collect();
        while !threads.iter().all(|t| t.is_finished()) {
            if halt() {
                walk.stop.store(true, Ordering::Relaxed);
                // Not between a thread's look at `stop` and its wait.
                drop(walk.queue());
                walk.more.notify_all();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    !walk.stop.into_inner()
}

// ---- what `sandbox` uses --------------------------------------------------------

/// What `open` came to.
pub(crate) enum Opened {
    /// Commands with this SID can use it.
    To(Sid),
    /// Any command can: its disk has no permissions, or they say so.
    ToAll,
    Halted,
}

/// The folders this Cube has gone through.
static DONE: Mutex<BTreeSet<Sid>> = Mutex::new(BTreeSet::new());

fn sid_of(f: &File, what: Use) -> Result<Sid> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the struct the class asks for, and its size.
    unsafe { GetFileInformationByHandleEx(raw(f), FileIdInfo, (&raw mut id).cast(), size_of::<FILE_ID_INFO>() as u32)? };
    Ok(Sid::of_file(&id, what))
}

/// Whether everyone may read what `h` has open: any command may, then.
fn is_public(h: &impl AsRawHandle) -> bool {
    descriptor(h).and_then(|sd| allowed(&sd, &PUBLIC, READ)).unwrap_or(false)
}

/// Whether `open` leaves entries on `top`, as far as it can be told.
pub(crate) fn marks(top: &Path, what: Use) -> bool {
    what != Use::Names || !itself(top, READ_CONTROL).is_ok_and(|f| is_public(&f))
}

/// Whether the file or folder `top`, which `h` has open, is open for `what`.
fn is_open(h: &impl AsRawHandle, what: Use, sid: &Sid, dir: bool) -> Result<bool> {
    Ok(list(&descriptor(h)?)?.is_none_or(|(_, all)| among(&all, &entries(what, sid, true, dir))))
}

/// Open the file or folder `top`, with all in it, for `what` to the commands
/// that get the SID this returns. The first time takes long if there is a lot
/// in it.
pub(crate) fn open(top: &Path, what: Use, halt: &dyn Fn() -> bool) -> std::result::Result<Opened, String> {
    let failed = |e: Error| {
        let why = if e.kind() == ErrorKind::PermissionDenied { "you may not change its permissions".into() } else { e.to_string() };
        format!("Cube can't open {} to commands: {why}", top.display())
    };
    if top.to_string_lossy().starts_with(r"\\") {
        return Err(failed(Error::other("it is on a network drive")));
    }
    let f = itself(top, READ_CONTROL | FILE_LIST_DIRECTORY).map_err(failed)?;
    let mut kind = 0;
    // SAFETY: the call writes to the one number it gets.
    unsafe { GetVolumeInformationByHandleW(raw(&f), None, None, None, Some(&mut kind), None) }.map_err(|e| failed(e.into()))?;
    if kind & FILE_PERSISTENT_ACLS == 0 || what == Use::Names && is_public(&f) {
        return Ok(Opened::ToAll);
    }
    let sid = sid_of(&f, what).map_err(failed)?;
    let dir = f.metadata().map_err(failed)?.is_dir();
    // One at a time: a second command waits here for the first to finish.
    let mut done = loop {
        match DONE.try_lock() {
            Ok(done) => break done,
            Err(std::sync::TryLockError::Poisoned(e)) => break e.into_inner(),
            Err(_) if halt() => return Ok(Opened::Halted),
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if done.contains(&sid) && is_open(&f, what, &sid, dir).map_err(failed)? {
        return Ok(Opened::To(sid));
    }
    // Itself first: what is made meanwhile gets it from there.
    let it = itself(top, READ_CONTROL | WRITE_DAC).map_err(failed)?;
    if sid_of(&it, what).map_err(failed)? != sid {
        return Err(failed(Error::other("it was replaced meanwhile")));
    }
    apply(&it, Change::Add(what, sid), true, dir).map_err(failed)?;
    if dir && what != Use::Names && !walk(f, Change::Add(what, sid), halt) {
        return Ok(Opened::Halted);
    }
    done.insert(sid);
    Ok(Opened::To(sid))
}

/// What `plan` says is at `path`, as far as the permissions there bear it out.
/// Where no point names it they decide alone. In an open folder a file can
/// have been moved in, or have permissions of its own.
pub fn settled(plan: &Plan, path: &Path, place: Place) -> Place {
    if matches!(plan.rest, Rest::Nothing | Rest::Write) {
        return place;
    }
    let (at, write) = match &place {
        Place::Open { at, write } => (at, write),
        // More than its names, if everyone may read it.
        Place::Own if itself(path, READ_CONTROL).is_ok_and(|f| is_public(&f)) => return Place::Open { at: path.into(), write: false },
        _ => return place,
    };
    let look = || -> Result<Place> {
        let sd = descriptor(&itself(at, READ_CONTROL)?)?;
        let mut sids = PUBLIC.to_vec();
        if let Some((top, Point::Real { .. })) = plan.point(path) {
            let what = if *write { Use::Change } else { Use::Read };
            let top = itself(top, READ_CONTROL)?;
            let sid = sid_of(&top, what)?;
            if !is_open(&top, what, &sid, top.metadata()?.is_dir())? {
                // Before the first command there.
                return Ok(place.clone());
            }
            sids.push(sid);
        }
        Ok(if *write && allowed(&sd, &sids, CHANGE_TOP)? {
            place.clone()
        } else if plan.rest == Rest::Read || allowed(&sd, &sids, FILE_GENERIC_READ.0)? {
            Place::Open { at: at.clone(), write: false }
        } else {
            Place::Shut
        })
    };
    match look() {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Place::Shut,
        // It isn't there yet, for one.
        Err(_) => place.clone(),
        Ok(p) => p,
    }
}

/// Take the entries Cube made off `top` and what has them from there. Err: it
/// can't be done, or `halt` came first.
pub fn close(top: &Path, halt: &dyn Fn() -> bool) -> std::result::Result<(), String> {
    let failed = |e: Error| format!("Could not restore the permissions of {}: {e}", top.display());
    let f = itself(top, READ_CONTROL | FILE_LIST_DIRECTORY).map_err(failed)?;
    let sd = descriptor(&f).map_err(failed)?;
    let there: Vec<u8> = list(&sd).map_err(failed)?.into_iter().flat_map(|(_, all)| all).filter(|e| ours(e)).map(|e| e[1]).collect();
    // What is in it first: if this is stopped, it is still known for one to do.
    if there.iter().any(|flags| flags & TO_FILES != 0) && !walk(f, Change::Drop, halt) {
        return Err(failed(Error::other("stopped before the end")));
    }
    if there.is_empty() {
        return Ok(());
    }
    let it = itself(top, READ_CONTROL | WRITE_DAC).map_err(failed)?;
    apply(&it, Change::Drop, true, true).map(drop).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cube_frame::sandbox::{Net, canonical};
    use std::process::Command;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cube-grants-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        canonical(&dir).unwrap()
    }

    fn write(at: PathBuf) -> PathBuf {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, "x").unwrap();
        at
    }

    fn tool(program: &str, args: &[&str]) {
        let out = Command::new(program).args(args).output().unwrap();
        assert!(out.status.success(), "{program} {args:?}: {out:?}");
    }

    /// The list on `p`, as it is, and whether the folder's permissions reach it.
    fn on(p: &Path) -> (Vec<Vec<u8>>, u16) {
        let sd = descriptor(&itself(p, READ_CONTROL).unwrap()).unwrap();
        let all = list(&sd).unwrap().unwrap().1.iter().map(|e| e.to_vec()).collect();
        (all, control(&sd) & (PROTECTED | INHERITED))
    }

    /// Whether `sid` can change `p`, in a folder that is open for that.
    fn passed_on(p: &Path, sid: &Sid) -> bool {
        let all = on(p).0;
        among(&all.iter().map(Vec::as_slice).collect::<Vec<_>>(), &entries(Use::Change, sid, false, p.is_dir()))
    }

    fn opened(top: &Path) -> Sid {
        opened_for(top, Use::Change)
    }

    fn opened_for(top: &Path, what: Use) -> Sid {
        match open(top, what, &|| false).unwrap() {
            Opened::To(sid) => sid,
            _ => panic!("{} has no permissions", top.display()),
        }
    }

    /// Whether a command that may change `top` can change `p` in it.
    fn reached(top: &Path, p: &Path) -> bool {
        let points = [(top.to_path_buf(), Point::Real { at: top.into(), write: true })].into();
        let plan = Plan { points, rest: Rest::Public, net: Net::On, ..Plan::default() };
        settled(&plan, p, plan.at(p)) == Place::Open { at: p.into(), write: true }
    }

    #[test]
    fn sids_are_as_windows_writes_them() {
        assert_eq!(Sid::new(1, [0]).to_string(), "S-1-1-0");
        assert_eq!(Sid::new(5, [4]).bytes(), [1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0]);
        let id = FILE_ID_INFO { VolumeSerialNumber: 1 | 2 << 32, FileId: windows::Win32::Storage::FileSystem::FILE_ID_128 { Identifier: [3, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, 6, 0, 0, 0] } };
        let sid = Sid::of_file(&id, Use::Read);
        assert_eq!(sid.to_string(), format!("S-1-4-{MARK}-2-1-2-3-4-5-6"));
        assert!(ours(&entry(0, CHANGE, &sid)) && !ours(&entry(0, CHANGE, &Sid::of_command([1, 2, 3, 4]))) && !ours(&entry(0, CHANGE, &Sid::new(5, [21, 1, 2, 3, 4, 5, 6, 7]))));
    }

    /// All in the folder is open, new files too, as if Windows had done it, and
    /// nothing that a link leads to. Closed again, it is as it was.
    #[test]
    fn a_folder_opens_and_closes() {
        let dir = folder("open");
        let (top, other) = (dir.join("top"), dir.join("other"));
        let files = [write(top.join("a.txt")), write(top.join("sub/deep/b.txt")), top.join("sub"), top.join("sub/deep")];
        let away = [write(other.join("c.txt")), other.clone(), dir.clone()];
        tool("cmd", &["/d", "/c", "mklink", "/J", top.join("link").to_str().unwrap(), other.to_str().unwrap()]);
        // One whose permissions are its own, as ssh wants of a key.
        let key = write(top.join("keys/key"));
        tool("icacls", &[key.to_str().unwrap(), "/inheritance:d"]);
        let all: Vec<&PathBuf> = files.iter().chain(&away).chain([&top, &key]).collect();
        let before: Vec<_> = all.iter().map(|p| on(p)).collect();

        let sid = opened(&top);
        for p in &files {
            assert!(passed_on(p, &sid), "{}", p.display());
            assert!(reached(&top, p));
        }
        let new = [write(top.join("sub/new/d.txt")), top.join("sub/new")];
        for p in &new {
            assert!(passed_on(p, &sid), "what Windows gives a new file is what Cube gives an old one: {}", p.display());
        }
        assert!(on(&key) == before[before.len() - 1] && !reached(&top, &key));
        for (p, was) in away.iter().zip(&before[files.len()..]) {
            assert!(on(p) == *was, "{} isn't in it", p.display());
        }
        // Another Cube's walk finds them all there.
        let was: Vec<_> = files.iter().chain(&new).map(|p| on(p)).collect();
        assert!(walk(itself(&top, FILE_LIST_DIRECTORY).unwrap(), Change::Add(Use::Change, sid), &|| false));
        assert!(files.iter().chain(&new).zip(&was).all(|(p, was)| on(p) == *was));

        close(&top, &|| false).unwrap();
        for (p, was) in all.iter().zip(&before) {
            assert!(on(p) == *was, "{} is as it was", p.display());
        }
        assert!(new.iter().all(|p| on(p).0.iter().all(|e| !ours(e))));
        assert_eq!(opened(&top), sid, "and opens again, though it was done before");
        assert!(reached(&top, &files[1]));
        let _ = std::fs::remove_dir(top.join("link"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Those need a grant of their own: what was moved in, and what keeps its
    /// permissions to itself. Those stay its own.
    #[test]
    fn what_was_left_out_can_be_opened_by_itself() {
        let dir = folder("left");
        let top = dir.join("top");
        std::fs::create_dir(&top).unwrap();
        let sid = opened(&top);
        let moved = write(dir.join("elsewhere/f"));
        std::fs::rename(dir.join("elsewhere"), top.join("moved")).unwrap();
        let moved = top.join("moved").join(moved.file_name().unwrap());
        assert!(!reached(&top, &moved) && !reached(&top, &top.join("moved")));
        let own = opened(&top.join("moved"));
        assert!(own != sid && passed_on(&moved, &own));

        let key = write(top.join("key"));
        tool("icacls", &[key.to_str().unwrap(), "/inheritance:d"]);
        let sid = opened(&key);
        let (all, kept) = on(&key);
        assert!(all.contains(&entries(Use::Change, &sid, true, false)[0]) && kept & PROTECTED != 0, "{kept:x}");
        // Closing the folder takes off what is in it, too, but not there.
        close(&key, &|| false).unwrap();
        assert!(on(&key).0.iter().all(|e| *e != entries(Use::Change, &sid, true, false)[0]));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// One command's folder to read is another's to change: neither gets more
    /// than its own, and names alone lead no further.
    #[test]
    fn each_use_has_a_sid_of_its_own() {
        let dir = folder("uses");
        let f = write(dir.join("sub/f"));
        let look = |p: &Path, sid: Sid| {
            let sd = descriptor(&itself(p, READ_CONTROL).unwrap()).unwrap();
            [FILE_GENERIC_READ.0, FILE_GENERIC_WRITE.0, DELETE.0].map(|wanted| allowed(&sd, &[sid], wanted).unwrap())
        };
        let [names, read, change] = [Use::Names, Use::Read, Use::Change].map(|u| opened_for(&dir, u));
        assert_eq!([look(&dir, names), look(&dir, read), look(&dir, change)], [[true, false, false], [true, false, false], [true, true, false]]);
        assert_eq!([look(&f, names), look(&f, read), look(&f, change)], [[false; 3], [true, false, false], [true; 3]]);
        assert!(allowed(&descriptor(&itself(Path::new(r"C:\Windows"), READ_CONTROL).unwrap()).unwrap(), &PUBLIC, FILE_GENERIC_READ.0).unwrap());
        assert!(!allowed(&descriptor(&itself(&dir, READ_CONTROL).unwrap()).unwrap(), &PUBLIC, FILE_GENERIC_READ.0).unwrap(), "your profile is yours");
        close(&dir, &|| false).unwrap();
        assert_eq!(look(&f, change), [false; 3]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_walk_stops_when_told_and_is_done_again() {
        let dir = folder("halt");
        for i in 0..300 {
            write(dir.join(format!("{}/{i}", i % 20)));
        }
        assert!(matches!(open(&dir, Use::Change, &|| true).unwrap(), Opened::Halted));
        let sid = opened(&dir);
        let last = dir.join("19/299");
        assert!(passed_on(&last, &sid));
        let _ = std::fs::remove_dir_all(&dir);
        let gone = open(&dir, Use::Change, &|| false).err().unwrap();
        assert!(gone.contains("can't open") && open(Path::new(r"\\server\share\x"), Use::Change, &|| false).err().unwrap().contains("network drive"), "{gone}");
    }

    /// A folder swapped for a link isn't opened in its place.
    #[test]
    fn a_link_in_the_place_of_a_folder_is_refused() {
        let dir = folder("link");
        let secret = write(dir.join("secret/s"));
        tool("cmd", &["/d", "/c", "mklink", "/J", dir.join("work").to_str().unwrap(), dir.join("secret").to_str().unwrap()]);
        for p in ["work", "work/s"] {
            assert!(open(&dir.join(p), Use::Read, &|| false).err().unwrap().contains("replaced"), "{p}");
        }
        assert!(on(&secret).0.iter().all(|e| !ours(e)));
        let _ = std::fs::remove_dir(dir.join("work"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
