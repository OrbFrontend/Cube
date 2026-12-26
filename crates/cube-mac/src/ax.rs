//! Accessibility (AX) tree: snapshot, element addressing, actions.
//!
//! Elements are addressed by their child-index path from the application
//! element, e.g. `"1.0.4"` means app → child 1 → child 0 → child 4. Paths are
//! cheap to re-resolve across CLI invocations, but they go stale when the UI
//! changes: callers must snapshot again after acting.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize,
};

const CANNOT_COMPLETE: i32 = -25204;

#[derive(Debug)]
pub enum Error {
    NotTrusted,
    Ax { op: &'static str, code: i32 },
    NoSuchPath(String),
}

impl Error {
    /// The app didn't answer in time: the action may still land.
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Ax { code: CANNOT_COMPLETE, .. })
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotTrusted => write!(
                f,
                "this process (or the terminal that launched it) lacks Accessibility permission"
            ),
            Error::Ax { op, code } => write!(f, "{op} failed: AXError {code} ({})", ax_error_name(*code)),
            Error::NoSuchPath(p) => write!(f, "no element at path {p} (UI changed? snapshot again)"),
        }
    }
}
impl std::error::Error for Error {}

fn ax_error_name(code: i32) -> &'static str {
    match code {
        0 => "Success",
        -25200 => "Failure",
        -25201 => "IllegalArgument",
        -25202 => "InvalidUIElement",
        -25203 => "InvalidUIElementObserver",
        CANNOT_COMPLETE => "CannotComplete",
        -25205 => "AttributeUnsupported",
        -25206 => "ActionUnsupported",
        -25207 => "NotificationUnsupported",
        -25208 => "NotImplemented",
        -25209 => "NotificationAlreadyRegistered",
        -25210 => "NotificationNotRegistered",
        -25211 => "APIDisabled",
        -25212 => "NoValue",
        -25213 => "ParameterizedAttributeUnsupported",
        -25214 => "NotEnoughPrecision",
        _ => "Unknown",
    }
}

pub use cube_frame::Rect;
/// The platform contract's element handle.
pub type Element = CFRetained<AXUIElement>;
pub use cube_frame::ax::{ClickTargets, Control, ControlState, Controls, Focused, Node, Snapshot, TEXT_INPUT_ROLES, WalkOptions};
use cube_frame::ax::{Want, climb, is_chrome};
use cube_frame::{WindowInfo, wait_until};

// ---- small CF helpers -------------------------------------------------------

unsafe extern "C" {
    fn CFArrayGetCount(a: &CFArray) -> isize;
    fn CFArrayGetValueAtIndex(a: &CFArray, i: isize) -> *const c_void;
}
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    /// Private but long-stable (yabai, Hammerspoon): a window element's CGWindowID.
    fn _AXUIElementGetWindow(el: &AXUIElement, id: *mut u32) -> AXError;
}

fn cfstr(s: &str) -> CFRetained<CFString> {
    CFString::from_str(s)
}

/// Borrowed items of an untyped CFArray, each retained.
fn array_items(a: &CFArray) -> Vec<CFRetained<CFType>> {
    let n = unsafe { CFArrayGetCount(a) };
    (0..n)
        .filter_map(|i| {
            let p = unsafe { CFArrayGetValueAtIndex(a, i) } as *mut CFType;
            NonNull::new(p).map(|p| unsafe { CFRetained::retain(p) })
        })
        .collect()
}

fn as_string(v: &CFType) -> Option<String> {
    v.downcast_ref::<CFString>().map(|s| s.to_string())
}

fn value_to_display(v: &CFType) -> Option<String> {
    if let Some(b) = v.downcast_ref::<CFBoolean>() {
        return Some(b.as_bool().to_string());
    }
    if let Some(n) = v.downcast_ref::<CFNumber>() {
        let f = n.as_f64()?;
        return Some(if f.fract() == 0.0 { format!("{}", f as i64) } else { format!("{f}") });
    }
    as_string(v)
}

fn ax_value<T: Default>(v: &CFType, ty: AXValueType) -> Option<T> {
    let v = v.downcast_ref::<AXValue>()?;
    let mut out = T::default();
    let ok = unsafe { v.value(ty, NonNull::from(&mut out).cast()) };
    ok.then_some(out)
}

/// A frame from AXPosition and AXSize values.
fn frame(pos: &CFType, size: &CFType) -> Option<Rect> {
    let p: CGPoint = ax_value(pos, AXValueType::CGPoint)?;
    let s: CGSize = ax_value(size, AXValueType::CGSize)?;
    Some(Rect { x: p.x, y: p.y, w: s.width, h: s.height })
}

fn is_ax_error_value(v: &CFType) -> bool {
    v.downcast_ref::<AXValue>().is_some_and(|v| unsafe { v.r#type() } == AXValueType::AXError)
}

fn truncate(mut s: String, max: usize) -> String {
    if s.chars().count() > max {
        s = s.chars().take(max).collect::<String>() + "…";
    }
    s
}

/// AXError to Result.
fn check(err: AXError, op: &'static str) -> Result<(), Error> {
    if err == AXError::Success { Ok(()) } else { Err(Error::Ax { op, code: err.0 }) }
}

/// The AXUIElements in a CFArray value (other items skipped).
fn elements(v: &CFType) -> Vec<CFRetained<AXUIElement>> {
    let Some(arr) = v.downcast_ref::<CFArray>() else { return vec![] };
    array_items(arr).into_iter().filter_map(|c| c.downcast::<AXUIElement>().ok()).map(bounded).collect()
}

// ---- messaging timeouts -----------------------------------------------------

thread_local! {
    /// The messaging timeout for elements read on this thread, in seconds
    /// (0: the system's, 6 s).
    static LIMIT: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// While alive, `app` and every element read from it on this thread wait at
/// most `secs` for an answer. A timeout belongs to one element: one read from
/// a bounded parent waits the system's 6 s, so before this a hung app stalled
/// a walk at its first child, node after node (opensky fddc913 sets one on
/// every element).
struct Limit(f32);

fn limit(app: &AXUIElement, secs: f32) -> Limit {
    unsafe { app.set_messaging_timeout(secs) };
    Limit(LIMIT.replace(secs))
}

impl Drop for Limit {
    fn drop(&mut self) {
        LIMIT.set(self.0);
    }
}

/// `el`, bounded like the element it was read from (a local call, no IPC).
fn bounded(el: CFRetained<AXUIElement>) -> CFRetained<AXUIElement> {
    let secs = LIMIT.get();
    if secs > 0.0 {
        unsafe { el.set_messaging_timeout(secs) };
    }
    el
}

// ---- element access ---------------------------------------------------------

pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

fn app_element(pid: i32) -> CFRetained<AXUIElement> {
    unsafe { AXUIElement::new_application(pid) }
}

fn copy_attr(el: &AXUIElement, name: &str) -> Result<CFRetained<CFType>, Error> {
    let mut out: *const CFType = std::ptr::null();
    check(unsafe { el.copy_attribute_value(&cfstr(name), NonNull::from(&mut out)) }, "copy_attribute_value")?;
    NonNull::new(out as *mut CFType)
        .map(|p| unsafe { CFRetained::from_raw(p) })
        .ok_or(Error::Ax { op: "copy_attribute_value", code: -25212 })
}

fn children(el: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    copy_attr(el, "AXChildren").map(|v| elements(&v)).unwrap_or_default()
}

fn attr_bool(el: &AXUIElement, name: &str) -> Option<bool> {
    copy_attr(el, name).ok().and_then(|v| v.downcast::<CFBoolean>().ok()).map(|b| b.as_bool())
}

fn parent(el: &AXUIElement) -> Option<CFRetained<AXUIElement>> {
    copy_attr(el, "AXParent").ok()?.downcast::<AXUIElement>().ok().map(bounded)
}

/// The deepest element of `app` at global point (x, y).
fn element_at(app: &AXUIElement, x: f64, y: f64) -> Option<CFRetained<AXUIElement>> {
    let mut out: *const AXUIElement = std::ptr::null();
    check(unsafe { app.copy_element_at_position(x as f32, y as f32, NonNull::from(&mut out)) }, "element_at").ok()?;
    Some(bounded(unsafe { CFRetained::from_raw(NonNull::new(out as *mut AXUIElement)?) }))
}

fn action_names(el: &AXUIElement) -> Vec<String> {
    let mut out: *const CFArray = std::ptr::null();
    let err = unsafe { el.copy_action_names(NonNull::from(&mut out)) };
    if err != AXError::Success {
        return vec![];
    }
    let Some(p) = NonNull::new(out as *mut CFArray) else { return vec![] };
    let arr = unsafe { CFRetained::from_raw(p) };
    array_items(&arr)
        .iter()
        .filter_map(|v| as_string(v))
        .map(|a| match a.strip_prefix("Name:") {
            // Custom actions arrive as "Name:<label>\nTarget:0x..\nSelector:..".
            Some(rest) => format!("Custom:{}", rest.lines().next().unwrap_or("")),
            None => a,
        })
        .collect()
}

/// The active app's pid. The system-wide AXFocusedApplication sometimes
/// fails with CannotComplete (-25204); NSWorkspace answers then.
pub fn frontmost_pid() -> Result<i32, Error> {
    frontmost_pid_ax().or_else(|e| frontmost_pid_workspace().ok_or(e))
}

fn frontmost_pid_workspace() -> Option<i32> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSDate, NSRunLoop};
    // frontmostApplication is updated by notifications on this thread's run
    // loop; let them in first so polling sees fresh values.
    NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.002));
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some(app.processIdentifier())
}

fn frontmost_pid_ax() -> Result<i32, Error> {
    let sys = unsafe { AXUIElement::new_system_wide() };
    let app = copy_attr(&sys, "AXFocusedApplication")?;
    let app = app.downcast::<AXUIElement>().map_err(|_| Error::Ax { op: "AXFocusedApplication", code: -25200 })?;
    let mut pid: i32 = 0;
    check(unsafe { app.pid(NonNull::from(&mut pid)) }, "AXUIElementGetPid")?;
    Ok(pid)
}

/// The app whose element is at global point (x, y), across all apps and
/// window layers (menus, panels): the app a click there reaches.
pub fn app_at(x: f64, y: f64) -> Option<i32> {
    // No messaging timeout here: on the system-wide element it would
    // change the timeout for every element of this process.
    let sys = unsafe { AXUIElement::new_system_wide() };
    let el = element_at(&sys, x, y)?;
    let mut pid: i32 = 0;
    check(unsafe { el.pid(NonNull::from(&mut pid)) }, "AXUIElementGetPid").ok()?;
    (pid > 0).then_some(pid)
}

/// Chromium and Electron build their AX tree lazily: setting
/// `AXManualAccessibility` (Electron) / `AXEnhancedUserInterface` (Chromium)
/// asks them to expose it. Returns which of the two the app accepted.
pub fn wake_web_accessibility(pid: i32) -> (bool, bool) {
    let app = app_element(pid);
    let t = CFBoolean::new(true);
    let set = |name: &str| unsafe { app.set_attribute_value(&cfstr(name), t) } == AXError::Success;
    (set("AXManualAccessibility"), set("AXEnhancedUserInterface"))
}

const ATTRS: [&str; 13] = [
    "AXRole", "AXSubrole", "AXTitle", "AXDescription", "AXValue", "AXIdentifier", "AXPosition", "AXSize",
    "AXEnabled", "AXChildren", "AXSelected", "AXExpanded", "AXDisclosing",
];

fn attr_names(names: &[&str]) -> CFRetained<CFArray<CFString>> {
    CFArray::from_retained_objects(&names.iter().map(|s| cfstr(s)).collect::<Vec<_>>())
}

fn read_attrs(el: &AXUIElement, names: &CFArray<CFString>) -> Option<Vec<CFRetained<CFType>>> {
    let mut out: *const CFArray = std::ptr::null();
    let err = unsafe {
        el.copy_multiple_attribute_values(
            names.as_opaque(),
            objc2_application_services::AXCopyMultipleAttributeOptions(0),
            NonNull::from(&mut out),
        )
    };
    check(err, "copy_multiple_attribute_values").ok()?;
    let arr = unsafe { CFRetained::from_raw(NonNull::new(out as *mut CFArray)?) };
    Some(array_items(&arr))
}

fn read_node(el: &AXUIElement, path: String) -> (Node, Vec<CFRetained<AXUIElement>>) {
    thread_local! {
        static NAMES: CFRetained<CFArray<CFString>> = attr_names(&ATTRS);
    }
    let vals = NAMES.with(|names| read_attrs(el, names)).unwrap_or_default();
    let get = |i: usize| vals.get(i).map(|v| &**v).filter(|v| !is_ax_error_value(v));
    let s = |i: usize| get(i).and_then(value_to_display).filter(|s| !s.is_empty()).map(|s| truncate(s, 120));

    let kids = get(9).map(elements).unwrap_or_default();

    let role = s(0).unwrap_or_else(|| "?".into());
    let subrole = s(1);
    let boolean = |i| get(i)?.downcast_ref::<CFBoolean>().map(|b| b.as_bool());
    let tab = role == "AXTab" || subrole.as_deref() == Some("AXTabButton");
    let state = if (tab || role == "AXRow") && boolean(10) == Some(true) {
        Some(ControlState::Selected)
    } else if matches!(role.as_str(), "AXCheckBox" | "AXSwitch" | "AXRadioButton") || subrole.as_deref() == Some("AXSwitch") {
        match get(4).and_then(|v| v.downcast_ref::<CFNumber>()).and_then(|n| n.as_f64()) {
            Some(1.0) if tab => Some(ControlState::Selected),
            Some(1.0) => Some(ControlState::On),
            Some(0.0) if !tab => Some(ControlState::Off),
            _ => None,
        }
    } else {
        boolean(11).or_else(|| boolean(12)).map(|b| if b { ControlState::Expanded } else { ControlState::Collapsed })
    };
    let node = Node {
        path,
        role,
        subrole,
        state,
        title: s(2),
        description: s(3),
        value: s(4),
        identifier: s(5),
        frame: get(6).zip(get(7)).and_then(|(p, s)| frame(p, s)),
        enabled: boolean(8),
        actions: action_names(el),
        children: vec![],
    };
    (node, kids)
}

pub fn snapshot(pid: i32, opts: &WalkOptions) -> Result<Snapshot, Error> {
    if !is_trusted() {
        return Err(Error::NotTrusted);
    }
    let start = Instant::now();
    let app = app_element(pid);
    let _limit = limit(&app, opts.timeout.as_secs_f32());
    // A slow app answering just under the timeout, node after node.
    let deadline = start + opts.timeout * 8;
    let mut visited = 0usize;
    let mut truncated = false;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        el: &AXUIElement,
        path: String,
        depth: usize,
        opts: &WalkOptions,
        deadline: Instant,
        visited: &mut usize,
        truncated: &mut bool,
        above: &mut Vec<CFRetained<AXUIElement>>,
    ) -> Node {
        *visited += 1;
        let (mut node, kids) = read_node(el, path);
        let skip_menu = !opts.include_menus && node.role == "AXMenuBar";
        if depth >= opts.max_depth || skip_menu {
            *truncated |= !kids.is_empty() && !skip_menu;
            return node;
        }
        above.push(objc2_core_foundation::Type::retain(el));
        for (i, k) in kids.iter().enumerate() {
            if *visited >= opts.max_nodes || Instant::now() > deadline {
                *truncated = true;
                break;
            }
            // Some apps list an element as its own descendant (every app
            // does while the screen is locked): skip it, don't loop.
            if above.iter().any(|a| CFType::eq(a, k)) {
                continue;
            }
            let p = if node.path.is_empty() { i.to_string() } else { format!("{}.{i}", node.path) };
            node.children.push(walk(k, p, depth + 1, opts, deadline, visited, truncated, above));
        }
        above.pop();
        node
    }

    let root = walk(&app, String::new(), 0, opts, deadline, &mut visited, &mut truncated, &mut vec![]);
    if root.role == "?" && root.children.is_empty() {
        // Probe once with a single call to report a useful error code.
        copy_attr(&app, "AXRole")?;
    }
    Ok(Snapshot { pid, nodes_visited: visited, truncated, elapsed_ms: start.elapsed().as_millis(), root })
}

/// Re-find an element. `path` is either a dotted child-index path, or
/// `#identifier` (AXIdentifier, stable across UI changes when the app sets it).
fn resolve(pid: i32, path: &str) -> Result<CFRetained<AXUIElement>, Error> {
    if let Some(id) = path.strip_prefix('#') {
        let snap = snapshot(pid, &WalkOptions::default())?;
        let found = snap.root.find(|n| n.identifier.as_deref() == Some(id)).map(|n| n.path.clone());
        return resolve(pid, &found.ok_or_else(|| Error::NoSuchPath(path.into()))?);
    }
    let mut el = app_element(pid);
    if path.is_empty() {
        return Ok(el);
    }
    for part in path.split('.') {
        let i: usize = part.parse().map_err(|_| Error::NoSuchPath(path.into()))?;
        el = children(&el).into_iter().nth(i).ok_or_else(|| Error::NoSuchPath(path.into()))?;
    }
    Ok(el)
}

pub fn describe(pid: i32, path: &str) -> Result<Node, Error> {
    let el = resolve(pid, path)?;
    Ok(read_node(&el, path.to_string()).0)
}

/// Perform an AX action (default `AXPress`). The real cursor does not move.
pub fn perform(pid: i32, path: &str, action: &str) -> Result<(), Error> {
    if !is_trusted() {
        return Err(Error::NotTrusted);
    }
    check(unsafe { resolve(pid, path)?.perform_action(&cfstr(action)) }, "perform_action")
}

/// What a click at global point (x, y) in `pid` finds: the hit element or
/// one of its near ancestors that can be pressed or typed into
/// (`cube_frame::ax::climb`).
fn targets_at(pid: i32, x: f64, y: f64, want: Want) -> ClickTargets<CFRetained<AXUIElement>> {
    let app = app_element(pid);
    let _limit = limit(&app, 0.25);
    let read = |el: &CFRetained<AXUIElement>| Some(read_node(el, "hit".into()).0);
    climb(element_at(&app, x, y), (x, y), want, read, |el| parent(el))
}

/// One hit test for a click: the pressable control and the text input there.
pub fn click_targets(pid: i32, x: f64, y: f64) -> ClickTargets<CFRetained<AXUIElement>> {
    targets_at(pid, x, y, Want::BOTH)
}

/// Tier 1 for coordinate clicks: if a pressable control sits under the global
/// point (x, y) in `pid`, return it (walking up a few parents from the hit,
/// e.g. from a label inside a button).
pub fn pressable_at(pid: i32, x: f64, y: f64) -> Option<(CFRetained<AXUIElement>, Node)> {
    targets_at(pid, x, y, Want::PRESS).press
}

pub fn press_element(el: &AXUIElement) -> Result<(), Error> {
    // Found with a short hit-test timeout. A press that opens a dialog may
    // not answer at all (CannotComplete), so wait a little, not 6 s.
    unsafe { el.set_messaging_timeout(1.5) };
    check(unsafe { el.perform_action(&cfstr("AXPress")) }, "perform_action")
}

/// Make `pid` the active app (AXFrontmost) without touching the cursor.
pub fn set_frontmost(pid: i32, front: bool) -> Result<(), Error> {
    check(unsafe { app_element(pid).set_attribute_value(&cfstr("AXFrontmost"), CFBoolean::new(front)) }, "set AXFrontmost")
}

/// Run `f` and give keyboard focus back to whichever app had it before
/// (tier 3 clicks activate the target app as a side effect).
pub fn keep_focus<T>(f: impl FnOnce() -> T) -> T {
    let prev = frontmost_pid().ok();
    let out = f();
    if let Some(p) = prev
        && frontmost_pid().ok() != Some(p)
    {
        std::thread::sleep(Duration::from_millis(40));
        let _ = set_frontmost(p, true);
    }
    out
}

/// The CGWindowID of an AXWindow element.
fn window_number(el: &AXUIElement) -> Option<u32> {
    let mut id = 0u32;
    (unsafe { _AXUIElementGetWindow(el, &mut id) } == AXError::Success && id != 0).then_some(id)
}

/// AXRaise `win` (by window number, else by frame) and make it its app's
/// main window, so the app's next activation surfaces it rather than
/// another of its windows. Raises it above other apps' windows without
/// activating the app.
pub fn raise_window(win: &WindowInfo) -> Result<(), Error> {
    let app = app_element(win.pid);
    let wins: Vec<_> = children(&app).into_iter().filter(|w| attr_string(w, "AXRole").as_deref() == Some("AXWindow")).collect();
    let by_frame = || wins.iter().find(|w| read_node(w, String::new()).0.frame.is_some_and(|f| f.approx_eq(&win.bounds, 2.0)));
    let Some(w) = wins.iter().find(|w| window_number(w) == Some(win.id)).or_else(by_frame) else {
        return Err(Error::NoSuchPath("window with matching number or frame".into()));
    };
    let _ = unsafe { w.set_attribute_value(&cfstr("AXMain"), CFBoolean::new(true)) };
    check(unsafe { w.perform_action(&cfstr("AXRaise")) }, "AXRaise")
}

/// Whether a click in `win` reaches the app. macOS keeps the first click in
/// an ordinary window without the keyboard focus to itself: it only brings
/// the window forward (opensky e3f2401). True when nothing says.
pub fn takes_click(win: &WindowInfo) -> bool {
    let app = app_element(win.pid);
    let _limit = limit(&app, 0.5);
    let Some(w) = children(&app).into_iter().find(|w| window_number(w) == Some(win.id)) else { return true };
    // Palettes and other small helpers take the first click as it is.
    if !matches!(attr_string(&w, "AXSubrole").as_deref(), Some("AXStandardWindow" | "AXDialog")) {
        return true;
    }
    if frontmost_pid().is_ok_and(|p| p != win.pid) {
        return false;
    }
    let focused = copy_attr(&app, "AXFocusedWindow").ok().and_then(|w| w.downcast::<AXUIElement>().ok());
    focused.and_then(|f| window_number(&f)).is_none_or(|id| id == win.id)
}

/// Whether `raise_window` works on this desktop (not on every Linux one).
pub fn raises_windows() -> bool {
    true
}

/// Frame (global points) of the app's main window, falling back to its focused window.
pub fn main_window_frame(pid: i32) -> Option<Rect> {
    let app = app_element(pid);
    let _limit = limit(&app, 0.5);
    // The watch loop needs only geometry. Avoid fetching the window's
    // children, labels and action list on every poll.
    let names = attr_names(&["AXPosition", "AXSize"]);
    for attr in ["AXMainWindow", "AXFocusedWindow"] {
        if let Ok(w) = copy_attr(&app, attr)
            && let Ok(w) = w.downcast::<AXUIElement>().map(bounded)
            && let Some(vals) = read_attrs(&w, &names)
            && let [pos, size] = vals.as_slice()
            && let Some(f) = frame(pos, size)
        {
            return Some(f);
        }
    }
    None
}

/// Per-observation hit testing. Many text marks share a toolbar or a web
/// area. Keep decisions for those ancestors only until this frame is done.
pub struct ChromeMap {
    app: CFRetained<AXUIElement>,
    names: CFRetained<CFArray<CFString>>,
    known: HashMap<CFRetained<AXUIElement>, bool>,
}

impl ChromeMap {
    pub fn new(pid: i32) -> Self {
        let app = app_element(pid);
        Self { app, names: attr_names(&["AXRole", "AXSubrole", "AXParent"]), known: HashMap::new() }
    }

    pub fn at(&mut self, x: f64, y: f64) -> Option<bool> {
        let _limit = limit(&self.app, 0.1);
        let el = element_at(&self.app, x, y)?;
        self.classify(el, 24)
    }

    fn classify(&mut self, el: CFRetained<AXUIElement>, remaining: usize) -> Option<bool> {
        if remaining == 0 {
            return None;
        }
        if let Some(&known) = self.known.get(&el) {
            return Some(known);
        }
        // One cross-process call per new ancestor instead of three.
        let vals = read_attrs(&el, &self.names)?;
        let role = vals.first().and_then(|v| as_string(v)).unwrap_or_default();
        let subrole = vals.get(1).and_then(|v| as_string(v));
        let chrome = match role.as_str() {
            "AXWebArea" => false,
            r if is_chrome(r, subrole.as_deref()) => true,
            "AXWindow" | "AXApplication" => false,
            _ => self.classify(vals.get(2)?.clone().downcast::<AXUIElement>().ok().map(bounded)?, remaining - 1)?,
        };
        self.known.insert(el, chrome);
        Some(chrome)
    }
}

/// Visible, interactive controls of `pid`'s window at `bounds` (global
/// points), in tree order, at most `max`. Text inputs are kept even without
/// a label; other controls need one. Budget: one walk with short timeouts.
pub fn controls_in(pid: i32, bounds: Rect, max: usize) -> Controls {
    snapshot(pid, &WalkOptions::LOOK).map_or_else(|_| Controls::default(), |s| s.for_look(bounds, max))
}

/// Tier 1 for clicks into text: the text input under the global point (x, y)
/// in `pid`, if any (walking up a few parents from the hit).
pub fn text_input_at(pid: i32, x: f64, y: f64) -> Option<(CFRetained<AXUIElement>, Node)> {
    targets_at(pid, x, y, Want::FIELD).field
}

/// Give an element keyboard focus (AXFocused), without the cursor. True if
/// the app reports it focused afterwards.
pub fn focus_element(el: &AXUIElement) -> bool {
    // Found with a short hit-test timeout: a slow field may take longer.
    unsafe { el.set_messaging_timeout(1.5) };
    let err = unsafe { el.set_attribute_value(&cfstr("AXFocused"), CFBoolean::new(true)) };
    err == AXError::Success && is_focused(el)
}

/// A leaf command in an app's menu bar.
pub struct MenuItem {
    /// "Edit > Select All"
    pub path: String,
    pub enabled: bool,
    /// Key equivalent as AppKit reports it: the character (uppercase for
    /// letters) and AX modifier bits (1 shift, 2 option, 4 control, 8 no command).
    pub cmd_char: Option<String>,
    pub cmd_mods: i64,
    el: CFRetained<AXUIElement>,
}

fn attr_string(el: &AXUIElement, name: &str) -> Option<String> {
    copy_attr(el, name).ok().and_then(|v| as_string(&v)).filter(|s| !s.is_empty())
}
fn attr_i64(el: &AXUIElement, name: &str) -> Option<i64> {
    copy_attr(el, name).ok().and_then(|v| v.downcast::<CFNumber>().ok()).and_then(|n| n.as_i64())
}

/// Every leaf command of `pid`'s menu bar (closed menus included: AXPress
/// works on them without opening anything), skipping the Apple menu.
pub fn menu_items(pid: i32) -> Vec<MenuItem> {
    let app = app_element(pid);
    let _limit = limit(&app, 0.5);
    let Some(bar) = copy_attr(&app, "AXMenuBar").ok().and_then(|v| v.downcast::<AXUIElement>().ok()).map(bounded) else { return vec![] };
    let mut out = vec![];
    fn go(kids: Vec<CFRetained<AXUIElement>>, crumbs: &mut Vec<String>, depth: usize, out: &mut Vec<MenuItem>) {
        if depth > 6 {
            return;
        }
        for c in kids {
            let role = attr_string(&c, "AXRole").unwrap_or_default();
            match role.as_str() {
                "AXMenu" => go(children(&c), crumbs, depth + 1, out),
                "AXMenuBarItem" | "AXMenuItem" => {
                    let Some(title) = attr_string(&c, "AXTitle") else { continue };
                    let kids = children(&c);
                    if !kids.is_empty() {
                        crumbs.push(title);
                        go(kids, crumbs, depth + 1, out);
                        crumbs.pop();
                    } else if role == "AXMenuItem" {
                        out.push(MenuItem {
                            path: [crumbs.as_slice(), &[title]].concat().join(" > "),
                            enabled: attr_bool(&c, "AXEnabled").unwrap_or(true),
                            cmd_char: attr_string(&c, "AXMenuItemCmdChar"),
                            // Unread (timed out): "no command", so it never matches a
                            // shortcut. 0 would make Cmd+Shift+S match Cmd+S.
                            cmd_mods: attr_i64(&c, "AXMenuItemCmdModifiers").unwrap_or(8),
                            el: c,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    // The first menu bar item is the Apple menu (system-wide items).
    for top in children(&bar).into_iter().skip(1) {
        let Some(title) = attr_string(&top, "AXTitle") else { continue };
        if title != "Apple" {
            go(children(&top), &mut vec![title], 1, &mut out);
        }
    }
    out
}

impl MenuItem {
    pub fn press(&self) -> Result<(), Error> {
        press_element(&self.el)
    }
    /// Does this item's key equivalent equal the combo (`key` lowercase,
    /// `shift`/`option`/`control` flags; command is implied)?
    pub fn has_shortcut(&self, key: &str, shift: bool, option: bool, control: bool) -> bool {
        cube_frame::ax::is_shortcut(self.cmd_char.as_deref(), self.cmd_mods, key, shift, option, control)
    }
}

/// Find a menu command by path ("Edit > Select All"), case- and
/// spacing-insensitive; a unique match on the last part alone also works.
pub fn find_menu<'a>(items: &'a [MenuItem], want: &str) -> Option<&'a MenuItem> {
    cube_frame::ax::find_menu(items, |i| &i.path, want)
}

/// Activate `pid` the way AppleScript `activate` does: an Apple Event asks
/// the app to activate itself. A background process can't activate other
/// apps directly (cooperative activation since macOS 14): AXFrontmost and
/// NSRunningApplication either are refused or leave the app without a key
/// window, so its menu commands go nowhere. True if the event was sent.
pub fn activate(pid: i32) -> bool {
    use objc2_app_kit::NSRunningApplication;
    let Some(id) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid).and_then(|a| a.bundleIdentifier()) else {
        return false;
    };
    let id = id.to_string();
    if id.contains('"') || id.contains('\\') {
        return false;
    }
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &format!("tell application id \"{id}\" to activate")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Ask `pid` to come to the front (`activate`, else AXFrontmost) and wait
/// up to `timeout` until it is the frontmost app; true if it is.
fn request_front(pid: i32, timeout: Duration) -> bool {
    if !activate(pid) {
        let _ = set_frontmost(pid, true);
    }
    wait_until(timeout, Duration::from_millis(20), || frontmost_pid().ok() == Some(pid))
}

/// Run `f` with `pid` made the active app (focus only, never the cursor),
/// then give focus back to the app that had it. Activation is asynchronous:
/// this waits until `pid` is really frontmost with a focused window before
/// `f`, and re-asserts the previous app until it is back in front.
fn with_focus<T>(pid: i32, f: impl FnOnce() -> T) -> T {
    let prev = frontmost_pid().ok();
    if prev == Some(pid) {
        return f();
    }
    if request_front(pid, Duration::from_millis(800)) {
        let app = app_element(pid);
        wait_until(Duration::from_millis(400), Duration::from_millis(20), || copy_attr(&app, "AXFocusedWindow").is_ok());
        std::thread::sleep(Duration::from_millis(60));
    }
    let out = f();
    std::thread::sleep(Duration::from_millis(150)); // let the app handle it while active
    let Some(p) = prev else { return out };
    for _ in 0..12 {
        if request_front(p, Duration::from_millis(150)) {
            // A late activation of `pid` can still land; check once more.
            std::thread::sleep(Duration::from_millis(80));
            if frontmost_pid().ok() == Some(p) {
                break;
            }
        }
    }
    out
}

/// Press the menu command at `path` with the app made active for the press.
/// AppKit routes a menu command to the key window's first responder only
/// once the app is fully active, which lags the frontmost switch by up to
/// ~0.8 s (TextEdit, macOS 27): pressed earlier, the command does nothing.
/// Readiness signal: the app re-validates its menus when active, so wait
/// until this item reports enabled (at most 1.2 s, then press anyway).
/// Returns the pressed item's full path and how long readiness took.
pub fn press_menu_active(pid: i32, path: &str) -> Result<(String, u128), String> {
    with_focus(pid, || {
        let items = menu_items(pid);
        let item = find_menu(&items, path).ok_or_else(|| format!("no menu command {path:?}"))?;
        item.press_when_ready()
    })
}

impl MenuItem {
    /// Reuse the just-resolved item when already active. A focus switch may
    /// rebuild the menu, so resolve it again after activation in that case.
    pub fn press_active(&self, pid: i32) -> Result<(), String> {
        if frontmost_pid().ok() == Some(pid) {
            self.press_when_ready().map(|_| ())
        } else {
            press_menu_active(pid, &self.path).map(|_| ())
        }
    }

    fn press_when_ready(&self) -> Result<(String, u128), String> {
        let t = Instant::now();
        // AXEnabled read now: the walk's copy goes stale while the app is inactive.
        wait_until(Duration::from_millis(1200), Duration::from_millis(40), || attr_bool(&self.el, "AXEnabled") == Some(true));
        let waited = t.elapsed().as_millis();
        match self.press() {
            // The command was sent; a slow one (a dialog opening) doesn't
            // answer in time. The look after it tells, and it isn't retried.
            Err(e) if !e.is_timeout() => return Err(e.to_string()),
            _ => {}
        }
        Ok((self.path.clone(), waited))
    }
}

/// Make `pid` the active app and wait until it is ready for input: frontmost,
/// plus the ~0.8 s AppKit needs before it routes menu commands. True if it
/// is frontmost afterwards.
pub fn bring_to_front(pid: i32) -> bool {
    if frontmost_pid().ok() == Some(pid) {
        return true;
    }
    let ok = request_front(pid, Duration::from_millis(1500));
    if ok {
        std::thread::sleep(Duration::from_millis(800));
    }
    ok
}

/// A running app by display name or bundle id (case-insensitive).
pub fn pid_for_app(name: &str) -> Option<i32> {
    use objc2_app_kit::NSWorkspace;
    let want = name.to_lowercase();
    let is = |s: Option<objc2::rc::Retained<objc2_foundation::NSString>>| s.is_some_and(|s| s.to_string().to_lowercase() == want);
    NSWorkspace::sharedWorkspace().runningApplications().iter().find(|a| is(a.localizedName()) || is(a.bundleIdentifier())).map(|a| a.processIdentifier())
}

/// The app's display name, e.g. "Google Chrome".
pub fn app_name(pid: i32) -> Option<String> {
    use objc2_app_kit::NSRunningApplication;
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid).and_then(|a| a.localizedName()).map(|n| n.to_string())
}

/// Does the element have keyboard focus right now?
pub fn is_focused(el: &AXUIElement) -> bool {
    attr_bool(el, "AXFocused") == Some(true)
}

/// The element of `pid` that has the keyboard; None when the app doesn't say.
pub fn focused(pid: i32) -> Option<Focused> {
    let app = app_element(pid);
    let _limit = limit(&app, 0.25);
    let el = bounded(copy_attr(&app, "AXFocusedUIElement").ok()?.downcast::<AXUIElement>().ok()?);
    let node = read_node(&el, "focus".into()).0;
    Some(Focused::new(&el, node))
}

/// The control's state now; None when unknown, or the control is gone.
pub fn state_of(el: &AXUIElement) -> Option<ControlState> {
    read_node(el, String::new()).0.state
}

/// Launch an app by name, or switch to it (`open -a`).
pub fn open_app(name: &str) -> Result<(), String> {
    match std::process::Command::new("/usr/bin/open").args(["-a", name]).status() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err(format!("no app named {name:?}")),
        Err(e) => Err(e.to_string()),
    }
}
