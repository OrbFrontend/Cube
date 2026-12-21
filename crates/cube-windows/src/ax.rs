//! The accessibility tree through UI Automation, mapped onto macOS AX names
//! (roles, subroles, actions) as cube-linux maps AT-SPI, so cube-cli reads
//! one vocabulary. Tier 1: patterns (Invoke, Toggle, SelectionItem,
//! ExpandCollapse, RangeValue, LegacyIAccessible) act on an element without
//! the pointer.
//!
//! Shape of a snapshot: UI Automation has no application element, so the
//! root is a synthetic `AXApplication` node whose children are the app's
//! windows, front to back (as `screen::windows` lists them). Paths are dotted
//! child indices from that root ("0.3.1": the front window's fourth child's
//! second child), over the control view, and resolve by walking the same
//! children again. A window that moved in the z-order between a snapshot and
//! a press changes the first index; the agent snapshots every turn.
//!
//! Every read goes through a cache request (one cross-process call per node:
//! the node's properties and its children's), with UI Automation's own
//! transaction timeout set from `WalkOptions::timeout` so a hung app costs a
//! bounded wait.
//!
//! Menus: classic Win32 menus (and Electron's, which are native) are read
//! whole from the window's HMENU, shortcuts included, without opening them,
//! and pressed with WM_COMMAND, which reaches a background window like
//! AT-SPI does on Linux. Menus that exist only in UI Automation (WinUI,
//! custom title bars) show their commands only while open: `menu_items`
//! lists what is exposed, and `press_menu_active` opens the path's menus one
//! by one.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub use cube_frame::Rect;
pub use cube_frame::ax::{ClickTargets, Control, ControlState, Controls, Node, Snapshot, TEXT_INPUT_ROLES, WalkOptions};
use cube_frame::ax::{PRESS_ROLES, Want, climb};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UILegacyIAccessiblePattern, UIRangeValuePattern, UISelectionItemPattern, UITogglePattern,
};
use uiautomation::types::{ControlType, ExpandCollapseState, Handle, Point, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use uiautomation::core::UICacheRequest;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUITEMINFOW, MFS_DISABLED, MFT_SEPARATOR, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
    MIIM_STRING, MIIM_SUBMENU, PostMessageW, SW_SHOWNORMAL, WM_COMMAND,
};
use windows::core::{Interface, PCWSTR, PWSTR};

use crate::{screen, win};

/// The platform contract's element handle: a live UI Automation element.
pub type Element = UIElement;

const CANNOT_COMPLETE: i32 = -25204;

#[derive(Debug)]
pub enum Error {
    NotTrusted,
    /// `code` uses macOS AXError numbers, so callers treat every platform
    /// alike (-25204 CannotComplete: the app didn't answer in time).
    Ax { op: &'static str, code: i32 },
    Input(String),
    NoSuchPath(String),
    NoApp(i32),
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
            Error::NotTrusted => write!(f, "UI Automation is unavailable (COM could not start it in this process)"),
            Error::Ax { op, code } => write!(f, "{op} failed: {}", ax_error_name(*code)),
            Error::Input(e) => f.write_str(e),
            Error::NoSuchPath(p) => write!(f, "no element at path {p} (UI changed? snapshot again)"),
            Error::NoApp(pid) => write!(f, "pid {pid} has no window to read (or it is a protected system prompt)"),
        }
    }
}
impl std::error::Error for Error {}

fn ax_error_name(code: i32) -> &'static str {
    match code {
        -25200 => "Failure",
        -25202 => "InvalidUIElement (the element is gone)",
        CANNOT_COMPLETE => "CannotComplete (no answer in time)",
        -25206 => "ActionUnsupported",
        -25212 => "NoValue",
        _ => "Unknown",
    }
}

const UIA_E_ELEMENTNOTAVAILABLE: u32 = 0x8004_0201;
const UIA_E_NOTSUPPORTED: u32 = 0x8004_0204;
const UIA_E_TIMEOUT: u32 = 0x8013_1505;
const E_NOINTERFACE: u32 = 0x8000_4002;

fn code_of(e: &uiautomation::Error) -> i32 {
    match e.result().map(|h| h.0 as u32) {
        Some(UIA_E_TIMEOUT) => CANNOT_COMPLETE,
        Some(UIA_E_ELEMENTNOTAVAILABLE) => -25202,
        Some(UIA_E_NOTSUPPORTED | E_NOINTERFACE) => -25206,
        _ if e.code() == uiautomation::errors::ERR_TIMEOUT => CANNOT_COMPLETE,
        _ => -25200,
    }
}

fn fail(op: &'static str) -> impl Fn(uiautomation::Error) -> Error {
    move |e| Error::Ax { op, code: code_of(&e) }
}

// ---- the UI Automation client, one per thread ----------------------------------

/// One client per thread: `UIAutomation::new` joins the thread to COM's
/// multithreaded apartment; a thread already in a single-threaded one (a UI
/// thread) keeps it and gets a client without re-initializing COM.
#[derive(Clone)]
struct Uia {
    auto: UIAutomation,
    walker: UITreeWalker,
    /// The element's properties and its children's (control view).
    kids: UICacheRequest,
    /// The element's properties only.
    one: UICacheRequest,
}

thread_local! {
    static UIA: OnceCell<Option<Uia>> = const { OnceCell::new() };
}

/// Properties every node read needs; all served from the cache.
const PROPS: [UIProperty; 25] = [
    UIProperty::Name,
    UIProperty::ControlType,
    UIProperty::BoundingRectangle,
    UIProperty::IsEnabled,
    UIProperty::AutomationId,
    UIProperty::ClassName,
    UIProperty::FrameworkId,
    UIProperty::IsOffscreen,
    UIProperty::IsPassword,
    UIProperty::HelpText,
    UIProperty::ProcessId,
    UIProperty::AcceleratorKey,
    UIProperty::HasKeyboardFocus,
    UIProperty::ValueValue,
    UIProperty::ValueIsReadOnly,
    UIProperty::IsValuePatternAvailable,
    UIProperty::IsInvokePatternAvailable,
    UIProperty::IsTogglePatternAvailable,
    UIProperty::IsSelectionItemPatternAvailable,
    UIProperty::IsExpandCollapsePatternAvailable,
    UIProperty::ToggleToggleState,
    UIProperty::SelectionItemIsSelected,
    UIProperty::ExpandCollapseExpandCollapseState,
    UIProperty::IsRangeValuePatternAvailable,
    UIProperty::IsLegacyIAccessiblePatternAvailable,
];

fn make_uia() -> Option<Uia> {
    let auto = UIAutomation::new().or_else(|_| UIAutomation::new_direct()).ok()?;
    // TreeScope_Element | TreeScope_Children (the wrapper has no such variant).
    let request = |scope: i32| -> Option<UICacheRequest> {
        let r = auto.create_cache_request().ok()?;
        for p in PROPS.iter().chain(&[UIProperty::LegacyIAccessibleDefaultAction]) {
            r.add_property(*p).ok()?;
        }
        r.set_tree_filter(auto.get_control_view_condition().ok()?).ok()?;
        let raw: &IUIAutomationCacheRequest = r.as_ref();
        unsafe { raw.SetTreeScope(windows::Win32::UI::Accessibility::TreeScope(scope)) }.ok()?;
        Some(r)
    };
    let kids = request(TreeScope::Element as i32 | TreeScope::Children as i32)?;
    let one = request(TreeScope::Element as i32)?;
    let walker = auto.get_control_view_walker().ok()?;
    set_timeouts(&auto, Duration::from_secs(2));
    Some(Uia { auto, walker, kids, one })
}

fn uia() -> Result<Uia, Error> {
    UIA.with(|c| c.get_or_init(make_uia).clone()).ok_or(Error::NotTrusted)
}

/// UI Automation's own bound on a call into a hung app (defaults: 2 s to
/// connect, 20 s per transaction).
fn set_timeouts(auto: &UIAutomation, t: Duration) {
    let raw: &IUIAutomation = auto.as_ref();
    if let Ok(a2) = raw.cast::<IUIAutomation2>() {
        let ms = t.as_millis().clamp(100, 20_000) as u32;
        unsafe {
            let _ = a2.SetConnectionTimeout(ms.min(2000));
            let _ = a2.SetTransactionTimeout(ms);
        }
    }
}

// ---- reading an element ----------------------------------------------------------

/// What a node read needs, from the cache.
#[derive(Debug, Default, Clone)]
struct Info {
    ct: Option<ControlType>,
    name: String,
    class: String,
    framework: String,
    aid: String,
    help: String,
    rect: Option<Rect>,
    enabled: bool,
    offscreen: bool,
    password: bool,
    pid: i32,
    value: Option<String>,
    state: Option<ControlState>,
    value_ro: bool,
    value_pat: bool,
    invoke: bool,
    toggle: bool,
    select: bool,
    expand: bool,
    range: bool,
    legacy_action: String,
}

fn cached<T>(el: &UIElement, p: UIProperty) -> Option<T>
where
    Variant: TryInto<T>,
{
    el.get_cached_property_value(p).ok().and_then(|v| v.try_into().ok())
}

fn flag(el: &UIElement, p: UIProperty) -> bool {
    cached::<bool>(el, p).unwrap_or(false)
}

fn read(el: &UIElement) -> Info {
    let rect = el.get_cached_bounding_rectangle().ok().and_then(|r| {
        let (w, h) = (r.get_width(), r.get_height());
        (w > 0 && h > 0).then(|| Rect { x: r.get_left() as f64, y: r.get_top() as f64, w: w as f64, h: h as f64 })
    });
    let value_pat = flag(el, UIProperty::IsValuePatternAvailable);
    let toggle = flag(el, UIProperty::IsTogglePatternAvailable);
    let select = flag(el, UIProperty::IsSelectionItemPatternAvailable);
    let expand = flag(el, UIProperty::IsExpandCollapsePatternAvailable);
    // UIA can supply default values for unsupported properties. Only
    // interpret each value when the provider offers that pattern.
    let state = if toggle {
        match cached::<i32>(el, UIProperty::ToggleToggleState) {
            Some(0) => Some(ControlState::Off),
            Some(1) => Some(ControlState::On),
            _ => None, // Indeterminate or missing
        }
    } else if select && flag(el, UIProperty::SelectionItemIsSelected) {
        Some(ControlState::Selected)
    } else if expand {
        match cached::<i32>(el, UIProperty::ExpandCollapseExpandCollapseState) {
            Some(0) => Some(ControlState::Collapsed),
            Some(1 | 2) => Some(ControlState::Expanded),
            _ => None, // LeafNode or missing
        }
    } else {
        None
    };
    Info {
        ct: el.get_cached_control_type().ok(),
        name: el.get_cached_name().unwrap_or_default(),
        class: el.get_cached_classname().unwrap_or_default(),
        framework: el.get_cached_framework_id().unwrap_or_default(),
        aid: el.get_cached_automation_id().unwrap_or_default(),
        help: el.get_cached_help_text().unwrap_or_default(),
        rect,
        enabled: el.is_cached_enabled().unwrap_or(true),
        offscreen: el.is_cached_offscreen().unwrap_or(false),
        password: el.is_cached_password().unwrap_or(false),
        pid: el.get_cached_process_id().unwrap_or(0),
        value: if value_pat { cached::<String>(el, UIProperty::ValueValue) } else { None },
        value_ro: flag(el, UIProperty::ValueIsReadOnly),
        value_pat,
        invoke: flag(el, UIProperty::IsInvokePatternAvailable),
        state,
        toggle,
        select,
        expand,
        range: flag(el, UIProperty::IsRangeValuePatternAvailable),
        legacy_action: cached::<String>(el, UIProperty::LegacyIAccessibleDefaultAction).unwrap_or_default(),
    }
}

/// Chromium and Firefox web content (not their browser UI).
fn is_web(i: &Info) -> bool {
    i.ct == Some(ControlType::Document) && (i.class.contains("Chrome_RenderWidgetHostHWND") || matches!(i.framework.as_str(), "Chrome" | "Gecko"))
}

/// macOS (role, subrole) for a UI Automation element. `parent` is the
/// parent's control type where known (menu items in a menu bar).
fn ax_role(i: &Info, parent: Option<ControlType>) -> (String, Option<String>) {
    use ControlType as C;
    let lower = |s: &str| s.to_lowercase();
    let search = || lower(&i.name).contains("search") || lower(&i.aid).contains("search");
    let editable = i.value_pat && !i.value_ro;
    let r = match i.ct {
        Some(C::Button | C::CheckBox) if i.class == "ToggleSwitch" => return ("AXCheckBox".into(), Some("AXSwitch".into())),
        Some(C::Button) => "AXButton",
        Some(C::CheckBox) => "AXCheckBox",
        Some(C::RadioButton) => "AXRadioButton",
        // As AT-SPI page tabs and AppKit tabs: radio buttons in a tab group.
        Some(C::TabItem) => return ("AXRadioButton".into(), Some("AXTabButton".into())),
        Some(C::Tab) => "AXTabGroup",
        Some(C::Hyperlink) => "AXLink",
        Some(C::MenuItem) if parent == Some(C::MenuBar) => "AXMenuBarItem",
        Some(C::MenuItem) => "AXMenuItem",
        Some(C::Menu) => "AXMenu",
        Some(C::MenuBar) => "AXMenuBar",
        Some(C::Edit) if i.password => "AXSecureTextField",
        Some(C::Edit) if search() => return ("AXTextField".into(), Some("AXSearchField".into())),
        Some(C::Edit) => "AXTextField",
        Some(C::Document) if is_web(i) => "AXWebArea",
        // Win32 multi-line edits (Notepad's text) are documents.
        Some(C::Document) => "AXTextArea",
        Some(C::ComboBox) if editable => "AXComboBox",
        Some(C::ComboBox) => "AXPopUpButton",
        Some(C::SplitButton) => "AXMenuButton",
        Some(C::Slider) => "AXSlider",
        Some(C::Spinner) => "AXIncrementor",
        Some(C::ListItem | C::TreeItem | C::DataItem) => "AXRow",
        Some(C::List) => "AXList",
        Some(C::Tree) => "AXOutline",
        Some(C::Table | C::DataGrid) => "AXTable",
        Some(C::HeaderItem) => "AXCell",
        Some(C::Text) => "AXStaticText",
        Some(C::Image) => "AXImage",
        Some(C::ToolBar) => "AXToolbar",
        Some(C::ScrollBar) => "AXScrollBar",
        Some(C::ProgressBar) => "AXProgressIndicator",
        Some(C::Separator) => "AXSplitter",
        Some(C::ToolTip) => "AXHelpTag",
        Some(C::Window) if i.class == "#32770" => return ("AXWindow".into(), Some("AXDialog".into())),
        Some(C::Window) => "AXWindow",
        Some(C::TitleBar) => return ("AXGroup".into(), Some("AXTitleBar".into())),
        _ => "AXGroup",
    };
    (r.to_string(), None)
}

/// macOS action names for the patterns an element supports. A press is the
/// first of Invoke, Toggle, Select, ExpandCollapse, or the legacy default
/// action of a press-like control.
fn ax_actions(i: &Info, role: &str) -> Vec<String> {
    let mut out = vec![];
    let press_like = PRESS_ROLES.contains(&role) || role == "AXRow";
    if i.invoke || i.toggle || i.select || i.expand || (press_like && !i.legacy_action.is_empty()) {
        out.push("AXPress".to_string());
    }
    if i.select {
        out.push("AXPick".to_string());
    }
    if i.expand {
        out.push("AXShowMenu".to_string());
    }
    if i.range && !i.value_ro {
        out.push("AXIncrement".to_string());
        out.push("AXDecrement".to_string());
    }
    out
}

fn to_node(i: &Info, path: String, parent: Option<ControlType>) -> Node {
    let (role, subrole) = ax_role(i, parent);
    let actions = ax_actions(i, &role);
    let nonempty = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    Node {
        path,
        role,
        subrole,
        title: nonempty(&i.name),
        description: nonempty(&i.help),
        value: if i.password { None } else { i.value.as_deref().and_then(nonempty).map(|v| v.chars().take(200).collect()) },
        identifier: nonempty(&i.aid),
        frame: i.rect.filter(|_| !i.offscreen),
        enabled: Some(i.enabled),
        state: i.state,
        actions,
        children: vec![],
    }
}

// ---- the app's windows -------------------------------------------------------------

/// `pid`'s app windows, front to back, as UI Automation elements with their
/// children cached (the snapshot root's children).
fn windows_of(u: &Uia, pid: i32) -> Result<Vec<(HWND, UIElement)>, Error> {
    if screen::is_protected(pid) {
        return Err(Error::NoApp(pid)); // consent/credential prompts are off limits
    }
    let hs: Vec<HWND> = win::windows_of(pid).collect();
    if hs.is_empty() {
        return Err(Error::NoApp(pid));
    }
    Ok(hs.into_iter().filter_map(|h| u.auto.element_from_handle_build_cache(Handle::from(h), &u.kids).ok().map(|e| (h, e))).collect())
}

fn kids(u: &Uia, el: &UIElement) -> Vec<UIElement> {
    el.build_updated_cache(&u.kids).ok().and_then(|e| e.get_cached_children().ok()).unwrap_or_default()
}

pub fn is_trusted() -> bool {
    uia().is_ok()
}

// ---- snapshot -----------------------------------------------------------------------

pub fn snapshot(pid: i32, opts: &WalkOptions) -> Result<Snapshot, Error> {
    let start = Instant::now();
    let u = uia()?;
    set_timeouts(&u.auto, opts.timeout);
    let snap = walk_app(&u, pid, opts, start);
    set_timeouts(&u.auto, Duration::from_secs(2));
    snap
}

fn walk_app(u: &Uia, pid: i32, opts: &WalkOptions, start: Instant) -> Result<Snapshot, Error> {
    let wins = windows_of(u, pid)?;
    struct Walk<'a> {
        u: &'a Uia,
        opts: &'a WalkOptions,
        start: Instant,
        visited: usize,
        truncated: bool,
        /// Off-screen but with a box: maybe a scrolled container whose
        /// content overflows into view (a scrolled page's wrapper in Chromium).
        /// With the off-screen levels from the last on-screen ancestor.
        later: std::collections::VecDeque<(UIElement, String, usize, Option<ControlType>, bool, usize)>,
    }
    /// Look this many levels into an off-screen box for children in view:
    /// content overflows its own box. Deeper off-screen subtrees (a long
    /// page's scrolled-away rows) would only eat the budget (lab 28).
    const OFFSCREEN_LOOKAHEAD: usize = 1;
    #[allow(clippy::too_many_arguments)]
    fn walk(w: &mut Walk, el: &UIElement, children: Vec<UIElement>, path: String, depth: usize, parent: Option<ControlType>, in_menus: bool, gap: usize) -> Node {
        w.visited += 1;
        let info = read(el);
        let mut node = to_node(&info, path, parent);
        let is_menu_bar = info.ct == Some(ControlType::MenuBar);
        let in_menus = in_menus || is_menu_bar;
        // Off-screen subtrees with no box (closed tabs, collapsed panes) are
        // skipped, except menus when asked for; ones with a box wait until
        // the on-screen tree is done.
        let hidden = info.offscreen && !(in_menus && w.opts.include_menus);
        if depth >= w.opts.max_depth || (is_menu_bar && !w.opts.include_menus) {
            return node;
        }
        if hidden {
            if info.rect.is_some() && gap < OFFSCREEN_LOOKAHEAD {
                w.later.push_back((el.clone(), node.path.clone(), depth, info.ct, in_menus, gap + 1));
            }
            return node;
        }
        node.children = walk_children(w, children, &node.path, depth, info.ct, in_menus, 0);
        node
    }
    fn walk_children(w: &mut Walk, children: Vec<UIElement>, path: &str, depth: usize, ct: Option<ControlType>, in_menus: bool, gap: usize) -> Vec<Node> {
        let mut out = vec![];
        if w.start.elapsed() > w.opts.timeout * 8 {
            w.truncated = true;
            return out;
        }
        for (i, k) in children.iter().enumerate() {
            if w.visited >= w.opts.max_nodes {
                w.truncated = true;
                break;
            }
            let grand = kids(w.u, k);
            out.push(walk(w, k, grand, format!("{path}.{i}"), depth + 1, ct, in_menus, gap));
        }
        out
    }
    let mut w = Walk { u, opts, start, visited: 1, truncated: false, later: Default::default() };
    let mut root = Node {
        path: String::new(),
        role: "AXApplication".into(),
        subrole: None,
        title: app_name(pid),
        description: None,
        value: None,
        identifier: None,
        frame: None,
        enabled: Some(true),
        state: None,
        actions: vec![],
        children: vec![],
    };
    for (i, (h, el)) in wins.iter().enumerate() {
        if w.visited >= opts.max_nodes {
            w.truncated = true;
            break;
        }
        let children = el.get_cached_children().unwrap_or_default();
        let mut node = walk(&mut w, el, children, i.to_string(), 1, None, false, 0);
        // The window's visible frame, as screen::windows reports it (UI
        // Automation's includes the invisible resize borders).
        node.frame = win::frame_of(*h).or(node.frame);
        root.children.push(node);
    }
    while let Some((el, path, depth, ct, in_menus, gap)) = w.later.pop_front() {
        if w.visited >= opts.max_nodes || w.start.elapsed() > opts.timeout * 8 {
            w.truncated = true;
            break;
        }
        let children = kids(u, &el);
        let found = walk_children(&mut w, children, &path, depth, ct, in_menus, gap);
        if let Some(n) = root.find_path_mut(&path) {
            n.children = found;
        }
    }
    Ok(Snapshot { pid, nodes_visited: w.visited, truncated: w.truncated, elapsed_ms: start.elapsed().as_millis(), root })
}

fn parse_path(path: &str) -> Option<Vec<usize>> {
    if path.is_empty() {
        return Some(vec![]);
    }
    path.split('.').map(|p| p.parse().ok()).collect()
}

/// The element at a dotted child-index path (or "#AutomationId"), and its
/// parent's control type.
fn resolve(pid: i32, path: &str) -> Result<(UIElement, Option<ControlType>), Error> {
    if let Some(id) = path.strip_prefix('#') {
        let snap = snapshot(pid, &WalkOptions::default())?;
        let found = snap.root.find(|n| n.identifier.as_deref() == Some(id)).map(|n| n.path.clone());
        return resolve(pid, &found.ok_or_else(|| Error::NoSuchPath(path.into()))?);
    }
    let parts = parse_path(path).ok_or_else(|| Error::NoSuchPath(path.into()))?;
    let (first, rest) = parts.split_first().ok_or_else(|| Error::NoSuchPath("the application itself has no UI Automation element".into()))?;
    let u = uia()?;
    let (_, mut el) = windows_of(&u, pid)?.into_iter().nth(*first).ok_or_else(|| Error::NoSuchPath(path.into()))?;
    let mut parent = None;
    for &i in rest {
        let ct = el.get_cached_control_type().ok();
        let next = kids(&u, &el).into_iter().nth(i).ok_or_else(|| Error::NoSuchPath(path.into()))?;
        parent = ct;
        el = next;
    }
    Ok((el, parent))
}

pub fn describe(pid: i32, path: &str) -> Result<Node, Error> {
    let (el, parent) = resolve(pid, path)?;
    Ok(to_node(&read(&el), path.to_string(), parent))
}

// ---- actions ------------------------------------------------------------------------

fn press(el: &UIElement) -> Result<(), Error> {
    let f = fail("perform_action");
    if let Ok(p) = el.get_pattern::<UIInvokePattern>() {
        return p.invoke().map_err(f);
    }
    if let Ok(p) = el.get_pattern::<UITogglePattern>() {
        return p.toggle().map_err(f);
    }
    if let Ok(p) = el.get_pattern::<UISelectionItemPattern>() {
        return p.select().map_err(f);
    }
    if let Ok(p) = el.get_pattern::<UIExpandCollapsePattern>() {
        return expand_toggle(&p).map_err(f);
    }
    if let Ok(p) = el.get_pattern::<UILegacyIAccessiblePattern>()
        && p.get_default_action().is_ok_and(|a| !a.is_empty())
    {
        return p.do_default_action().map_err(f);
    }
    Err(Error::Ax { op: "perform_action", code: -25206 })
}

fn expand_toggle(p: &UIExpandCollapsePattern) -> uiautomation::Result<()> {
    match p.get_state()? {
        ExpandCollapseState::Expanded | ExpandCollapseState::PartiallyExpanded => p.collapse(),
        _ => p.expand(),
    }
}

fn step(el: &UIElement, up: bool) -> Result<(), Error> {
    let f = fail("perform_action");
    let p = el.get_pattern::<UIRangeValuePattern>().map_err(|_| Error::Ax { op: "perform_action", code: -25206 })?;
    let v = p.get_value().map_err(&f)?;
    let s = p.get_small_change().ok().filter(|s| *s > 0.0).unwrap_or(1.0);
    let (lo, hi) = (p.get_minimum().unwrap_or(f64::MIN), p.get_maximum().unwrap_or(f64::MAX));
    p.set_value((if up { v + s } else { v - s }).clamp(lo, hi)).map_err(f)
}

fn do_action(el: &UIElement, action: &str) -> Result<(), Error> {
    let unsupported = Error::Ax { op: "perform_action", code: -25206 };
    match action {
        "AXPress" | "AXConfirm" | "AXOpen" => press(el),
        "AXPick" => match el.get_pattern::<UISelectionItemPattern>() {
            Ok(p) => p.select().map_err(fail("perform_action")),
            Err(_) => press(el),
        },
        "AXShowMenu" => match el.get_pattern::<UIExpandCollapsePattern>() {
            Ok(p) => p.expand().map_err(fail("perform_action")),
            Err(_) => el.show_context_menu().map_err(|_| unsupported),
        },
        "AXIncrement" => step(el, true),
        "AXDecrement" => step(el, false),
        "AXRaise" | "AXFocus" => el.set_focus().map_err(fail("perform_action")),
        _ => Err(unsupported),
    }
}

pub fn perform(pid: i32, path: &str, action: &str) -> Result<(), Error> {
    do_action(&resolve(pid, path)?.0, action)
}

// ---- focus --------------------------------------------------------------------------

/// A password field has keyboard focus (in any app but Cube).
pub(crate) fn focused_is_password() -> bool {
    let Ok(u) = uia() else { return false };
    u.auto.get_focused_element_build_cache(&u.one).is_ok_and(|el| {
        el.is_cached_password().unwrap_or(false) && el.get_cached_process_id().ok() != Some(std::process::id() as i32)
    })
}

// ---- hit testing --------------------------------------------------------------------

/// The deepest element at global point (x, y), if it belongs to `pid`. UI
/// Automation hit-tests what is on top, so a point where another app's
/// window covers `pid`'s finds nothing (macOS can hit-test a covered app).
fn element_at(u: &Uia, pid: i32, x: f64, y: f64) -> Option<UIElement> {
    if screen::is_protected(pid) {
        return None;
    }
    let el = u.auto.element_from_point_build_cache(Point::new(x as i32, y as i32), &u.one).ok()?;
    (el.get_cached_process_id().ok()? == pid || win::root_at(x, y).is_some_and(|h| win::window_pid(h) == pid)).then_some(el)
}

fn parent_of(u: &Uia, el: &UIElement) -> Option<UIElement> {
    u.walker.get_parent_build_cache(el, &u.one).ok()
}

/// What a click at global point (x, y) finds: the hit element or one of its
/// near ancestors that can be pressed or typed into (`cube_frame::ax::climb`).
fn targets_at(pid: i32, x: f64, y: f64, want: Want) -> ClickTargets<Element> {
    let Ok(u) = uia() else { return ClickTargets::default() };
    let read = |el: &UIElement| {
        let info = read(el);
        // Menu items in a menu bar are menu bar items.
        let pct = if info.ct == Some(ControlType::MenuItem) { parent_of(&u, el).and_then(|p| p.get_cached_control_type().ok()) } else { None };
        Some(to_node(&info, "hit".into(), pct))
    };
    climb(element_at(&u, pid, x, y), (x, y), want, read, |el| parent_of(&u, el))
}

/// One hit test for a click: the pressable control and the text input there.
pub fn click_targets(pid: i32, x: f64, y: f64) -> ClickTargets<Element> {
    targets_at(pid, x, y, Want::BOTH)
}

/// The pressable control under global point (x, y), if any.
pub fn pressable_at(pid: i32, x: f64, y: f64) -> Option<(Element, Node)> {
    targets_at(pid, x, y, Want::PRESS).press
}

pub fn press_element(el: &Element) -> Result<(), Error> {
    do_action(el, "AXPress")
}

/// The text input under global point (x, y), if any.
pub fn text_input_at(pid: i32, x: f64, y: f64) -> Option<(Element, Node)> {
    targets_at(pid, x, y, Want::FIELD).field
}

/// Give `el` keyboard focus; true if it has it now.
pub fn focus_element(el: &Element) -> bool {
    el.set_focus().is_ok() && {
        std::thread::sleep(Duration::from_millis(30));
        is_focused(el)
    }
}

pub fn is_focused(el: &Element) -> bool {
    el.has_keyboard_focus().unwrap_or(false)
}

/// The app whose window a click at global point (x, y) reaches. Not UI
/// Automation's answer: in a web view (Tauri apps) that is the web view's own
/// process, not the app.
pub fn app_at(x: f64, y: f64) -> Option<i32> {
    win::root_at(x, y).map(win::window_pid).filter(|p| *p > 0)
}

// ---- chrome vs content --------------------------------------------------------------

const CHROME_ROLES: [&str; 3] = ["AXToolbar", "AXTabGroup", "AXMenuBar"];

fn is_chrome(role: &str, sub: Option<&str>) -> bool {
    CHROME_ROLES.contains(&role) || matches!(sub, Some("AXTabButton" | "AXTitleBar"))
}

/// Is a point app chrome (toolbar, tab strip, menu bar, title bar) or
/// content? Classifications are remembered per element for one observation.
pub struct ChromeMap {
    pid: i32,
    /// The app's windows, front to back, and where each has elements.
    windows: Vec<(Rect, Vec<Rect>)>,
    known: HashMap<String, bool>,
}

impl ChromeMap {
    pub fn new(pid: i32) -> Self {
        if screen::is_protected(pid) {
            return Self { pid, windows: vec![], known: HashMap::new() };
        }
        let u = uia().ok();
        let part = |frame: Rect, i: Info| match (i.ct, i.rect) {
            // The window's icon, its system menu, lies left of the title bar.
            (Some(ControlType::TitleBar), Some(r)) => Rect { x: frame.x, w: frame.w, ..r },
            // An element without a rectangle may have some inside that do.
            (_, r) => r.unwrap_or(frame),
        };
        let parts = |h: HWND, frame: Rect| match u.as_ref().map(|u| u.auto.element_from_handle_build_cache(Handle::from(h), &u.kids)) {
            Some(Ok(el)) => el.get_cached_children().unwrap_or_default().iter().map(|c| part(frame, read(c))).collect(),
            _ => vec![frame],
        };
        let windows = win::windows_of(pid).filter_map(|h| win::frame_of(h).map(|r| (r, parts(h, r)))).collect();
        Self { pid, windows, known: HashMap::new() }
    }

    pub fn at(&mut self, x: f64, y: f64) -> Option<bool> {
        let (_, parts) = self.windows.iter().find(|(w, _)| w.contains(x, y))?;
        // Nothing but the window itself: content, without asking the app. A
        // game draws everything itself and answers once a frame, so a hit test
        // there takes 200 ms, for every text on screen (lab note 37).
        if !parts.iter().any(|p| p.contains(x, y)) {
            return Some(false);
        }
        let u = uia().ok()?;
        let el = element_at(&u, self.pid, x, y)?;
        self.classify(&u, el, 24)
    }

    fn classify(&mut self, u: &Uia, el: UIElement, remaining: usize) -> Option<bool> {
        if remaining == 0 {
            return None;
        }
        let info = read(&el);
        let key = format!("{:?}|{:?}|{}|{}|{}", info.ct, info.rect.map(|r| (r.x, r.y, r.w, r.h)), info.name, info.class, info.aid);
        if let Some(&known) = self.known.get(&key) {
            return Some(known);
        }
        let (role, sub) = ax_role(&info, None);
        // Web content and the window itself end the climb as content.
        let chrome = is_chrome(&role, sub.as_deref())
            || (!matches!(role.as_str(), "AXWebArea" | "AXWindow") && self.classify(u, parent_of(u, &el)?, remaining - 1)?);
        self.known.insert(key, chrome);
        Some(chrome)
    }
}

/// Visible, enabled, labelled controls inside `bounds` (global), in tree
/// order, at most `max`. Text inputs are kept even without a label.
pub fn controls_in(pid: i32, bounds: Rect, max: usize) -> Controls {
    let opts = WalkOptions { max_depth: 40, max_nodes: 2500, include_menus: false, timeout: Duration::from_millis(250) };
    let Ok(snap) = snapshot(pid, &opts) else { return Controls::default() };
    snap.for_look(bounds, max, |n| is_chrome(&n.role, n.subrole.as_deref()))
}

// ---- menus --------------------------------------------------------------------------

enum How {
    /// A Win32 menu command: WM_COMMAND with this id to the window.
    Command { hwnd: isize, id: u32 },
    /// A UI Automation menu item.
    Uia(UIElement),
}

pub struct MenuItem {
    /// "File > Export > PDF…"
    pub path: String,
    pub enabled: bool,
    /// The shortcut's key, lowercase ("s"), if it has one.
    pub cmd_char: Option<String>,
    /// Modifiers in macOS's AXMenuItemCmdModifiers bits, with Ctrl as the
    /// primary modifier (as on Linux): 1 shift, 2 alt, 4 Windows key, 8 no Ctrl.
    pub cmd_mods: i64,
    how: How,
}

/// Parse an accelerator: Win32 menu text after the tab ("Ctrl+Shift+S"), or
/// UI Automation's AcceleratorKey.
fn parse_binding(b: &str) -> Option<(String, i64)> {
    let lower = b.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    let (last, rest) = parts.split_last()?;
    // "Ctrl++" splits into ["ctrl", "", ""]
    let key = if last.is_empty() { "+".to_string() } else { last.to_string() };
    let mods: Vec<&str> = rest.iter().copied().filter(|p| !p.is_empty()).collect();
    let has = |names: &[&str]| mods.iter().any(|m| names.contains(m));
    let mut bits = 0;
    if has(&["shift"]) {
        bits |= 1;
    }
    if has(&["alt"]) {
        bits |= 2;
    }
    if has(&["win", "windows", "meta"]) {
        bits |= 4;
    }
    if !has(&["ctrl", "control", "strg"]) {
        bits |= 8;
    }
    let key = match key.as_str() {
        "del" => "delete".to_string(),
        "ins" => "insert".to_string(),
        "esc" => "escape".to_string(),
        _ => key,
    };
    Some((key, bits))
}

/// "&Save\tCtrl+S" → ("Save", Some("Ctrl+S")); "&&" is a literal ampersand.
fn split_menu_text(raw: &str) -> (String, Option<String>) {
    let (label, accel) = match raw.split_once('\t') {
        Some((l, a)) => (l, Some(a.trim().to_string()).filter(|a| !a.is_empty())),
        None => (raw, None),
    };
    let mut out = String::new();
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    (out.trim().to_string(), accel)
}

/// A command at `crumbs > title`, with its accelerator text if it has one.
fn leaf(crumbs: &[String], title: String, enabled: bool, accel: Option<&str>, how: How) -> MenuItem {
    let (cmd_char, cmd_mods) = match accel.and_then(parse_binding) {
        Some((k, m)) => (Some(k), m),
        None => (None, 8),
    };
    MenuItem { path: [crumbs, &[title]].concat().join(" > "), enabled, cmd_char, cmd_mods, how }
}

/// The whole Win32 menu of a window, without opening it.
fn hmenu_items(h: HWND) -> Vec<MenuItem> {
    let menu = unsafe { GetMenu(h) };
    if menu.is_invalid() {
        return vec![];
    }
    fn go(h: HWND, menu: HMENU, crumbs: &mut Vec<String>, depth: usize, out: &mut Vec<MenuItem>) {
        let n = unsafe { GetMenuItemCount(Some(menu)) };
        for i in 0..n.max(0) as u32 {
            let mut buf = [0u16; 260];
            let mut mi = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING | MIIM_ID | MIIM_SUBMENU | MIIM_STATE | MIIM_FTYPE,
                dwTypeData: PWSTR(buf.as_mut_ptr()),
                cch: buf.len() as u32 - 1,
                ..Default::default()
            };
            if unsafe { GetMenuItemInfoW(menu, i, true, &mut mi) }.is_err() || mi.fType.0 & MFT_SEPARATOR.0 != 0 {
                continue;
            }
            let raw = String::from_utf16_lossy(&buf[..(mi.cch as usize).min(buf.len())]);
            let (label, accel) = split_menu_text(&raw);
            if label.is_empty() {
                continue; // owner-drawn or bitmap items carry no text
            }
            if !mi.hSubMenu.is_invalid() {
                if depth < 6 {
                    crumbs.push(label);
                    go(h, mi.hSubMenu, crumbs, depth + 1, out);
                    crumbs.pop();
                }
                continue;
            }
            let enabled = mi.fState.0 & MFS_DISABLED.0 == 0;
            out.push(leaf(crumbs, label, enabled, accel.as_deref(), How::Command { hwnd: h.0 as isize, id: mi.wID }));
        }
    }
    let mut out = vec![];
    go(h, menu, &mut vec![], 0, &mut out);
    out
}

/// The window's application menu bar in UI Automation (not the title bar's
/// system menu), found within a few levels.
fn uia_menu_bar(u: &Uia, el: &UIElement) -> Option<UIElement> {
    let mut level = vec![el.clone()];
    for _ in 0..4 {
        let mut next = vec![];
        for e in &level {
            for k in kids(u, e) {
                if k.get_cached_control_type().ok() == Some(ControlType::MenuBar) {
                    if k.get_cached_automation_id().is_ok_and(|a| a == "SystemMenuBar") {
                        continue;
                    }
                    return Some(k);
                }
                next.push(k);
            }
        }
        if next.len() > 400 {
            return None;
        }
        level = next;
    }
    None
}

/// Menu items UI Automation exposes now: leaves of what is open.
fn uia_items(u: &Uia, bar: &UIElement) -> Vec<MenuItem> {
    fn go(u: &Uia, el: &UIElement, crumbs: &mut Vec<String>, depth: usize, out: &mut Vec<MenuItem>) {
        for c in kids(u, el) {
            let info = read(&c);
            match info.ct {
                Some(ControlType::Menu) if depth < 6 => go(u, &c, crumbs, depth + 1, out),
                Some(ControlType::MenuItem) => {
                    let title = info.name.trim().to_string();
                    if title.is_empty() {
                        continue;
                    }
                    let sub = kids(u, &c);
                    if !sub.is_empty() && depth < 6 {
                        crumbs.push(title);
                        go(u, &c, crumbs, depth + 1, out);
                        crumbs.pop();
                    } else if sub.is_empty() && !info.expand {
                        let accel = c.get_cached_accelerator_key().ok();
                        out.push(leaf(crumbs, title, info.enabled, accel.as_deref(), How::Uia(c)));
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = vec![];
    go(u, bar, &mut vec![], 0, &mut out);
    out
}

/// The menu commands of `pid`'s front window: the Win32 menu when it has
/// one, else what UI Automation exposes.
pub fn menu_items(pid: i32) -> Vec<MenuItem> {
    if screen::is_protected(pid) {
        return vec![];
    }
    let Some(h) = win::front_of(pid) else { return vec![] };
    let items = hmenu_items(h);
    if !items.is_empty() {
        return items;
    }
    let Ok(u) = uia() else { return vec![] };
    let Ok(el) = u.auto.element_from_handle_build_cache(Handle::from(h), &u.kids) else { return vec![] };
    uia_menu_bar(&u, &el).map(|bar| uia_items(&u, &bar)).unwrap_or_default()
}

impl MenuItem {
    pub fn press(&self) -> Result<(), Error> {
        match &self.how {
            How::Command { hwnd, id } => {
                let h = HWND(*hwnd as *mut _);
                if !crate::input::keys_read(h).map_err(Error::Input)? {
                    return Err(Error::Ax { op: "menu command (the app is still busy with earlier keys)", code: CANNOT_COMPLETE });
                }
                unsafe { PostMessageW(Some(h), WM_COMMAND, WPARAM(*id as usize), LPARAM(0)) }.map_err(|_| Error::Ax { op: "menu command", code: -25202 })
            }
            How::Uia(el) => do_action(el, "AXPress"),
        }
    }
    /// A posted WM_COMMAND and UI Automation patterns reach a background
    /// window, so no focus is borrowed.
    pub fn press_active(&self, _pid: i32) -> Result<(), String> {
        self.press().map_err(|e| e.to_string())
    }
    /// Does this command's shortcut equal Ctrl+`key` with these extra
    /// modifiers (`option` = Alt, `control` = the Windows key)?
    pub fn has_shortcut(&self, key: &str, shift: bool, option: bool, control: bool) -> bool {
        let Some(c) = self.cmd_char.as_deref() else { return false };
        let m = self.cmd_mods;
        m & 8 == 0 && c == key && (m & 1 != 0) == shift && (m & 2 != 0) == option && (m & 4 != 0) == control
    }
}

fn norm_path(s: &str) -> Vec<String> {
    s.split('>').map(|p| p.trim().trim_end_matches('…').trim_end_matches("...").replace('&', "").to_lowercase()).collect()
}

/// Find a menu command by "Menu > Item" path (case-insensitive, trailing
/// "…" ignored), or by its last part alone when that is unique.
pub fn find_menu<'a>(items: &'a [MenuItem], want: &str) -> Option<&'a MenuItem> {
    let w = norm_path(want);
    if let Some(i) = items.iter().find(|i| norm_path(&i.path) == w) {
        return Some(i);
    }
    let last: Vec<&MenuItem> = items.iter().filter(|i| norm_path(&i.path).last() == w.last()).collect();
    (last.len() == 1).then(|| last[0])
}

/// Press a menu command. Win32 menus are pressed without opening; a UI
/// Automation menu path is opened one level at a time. Returns (path, ms
/// spent opening menus).
pub fn press_menu_active(pid: i32, path: &str) -> Result<(String, u128), String> {
    let items = menu_items(pid);
    if let Some(item) = find_menu(&items, path) {
        item.press().map_err(|e| e.to_string())?;
        return Ok((item.path.clone(), 0));
    }
    let start = Instant::now();
    open_uia_path(pid, path).map(|p| (p, start.elapsed().as_millis()))
}

/// Expand each menu on the way to the command, then press it. Submenus show
/// up under the item, or as a popup menu of the app elsewhere in the tree.
fn open_uia_path(pid: i32, path: &str) -> Result<String, String> {
    let want = norm_path(path);
    let h = win::front_of(pid).ok_or("the app has no window")?;
    let u = uia().map_err(|e| e.to_string())?;
    let el = u.auto.element_from_handle_build_cache(Handle::from(h), &u.kids).map_err(|e| e.to_string())?;
    let bar = uia_menu_bar(&u, &el).ok_or_else(|| format!("no menu command {path:?}"))?;
    let named = |list: Vec<UIElement>, part: &str| list.into_iter().find(|c| norm_path(&read(c).name).first().is_some_and(|n| n == part));
    let mut scope = kids(&u, &bar);
    let mut done = vec![];
    let mut opened: Vec<UIElement> = vec![];
    let close = |opened: &[UIElement]| {
        for o in opened.iter().rev() {
            if let Ok(p) = o.get_pattern::<UIExpandCollapsePattern>() {
                let _ = p.collapse();
            }
        }
    };
    for (k, part) in want.iter().enumerate() {
        let Some(item) = named(std::mem::take(&mut scope), part) else {
            close(&opened);
            return Err(format!("no menu command {path:?} (stopped at {part:?})"));
        };
        done.push(read(&item).name.trim().to_string());
        if k + 1 == want.len() {
            return press(&item).map(|_| done.join(" > ")).map_err(|e| {
                close(&opened);
                e.to_string()
            });
        }
        let p = item.get_pattern::<UIExpandCollapsePattern>().map_err(|_| format!("{part:?} is not a menu"))?;
        p.expand().map_err(|e| e.to_string())?;
        opened.push(item.clone());
        std::thread::sleep(Duration::from_millis(200));
        // Children under the item (Win32 popups), else a popup menu window of the app.
        let mut next: Vec<UIElement> = kids(&u, &item).into_iter().flat_map(|c| if read(&c).ct == Some(ControlType::Menu) { kids(&u, &c) } else { vec![c] }).collect();
        if next.is_empty()
            && let Ok(root) = u.auto.get_root_element()
        {
            for top in kids(&u, &root) {
                let i = read(&top);
                if i.pid == pid && i.ct == Some(ControlType::Menu) {
                    next.extend(kids(&u, &top));
                }
            }
        }
        scope = next;
    }
    close(&opened);
    Err(format!("no menu command {path:?}"))
}

// ---- apps and window focus --------------------------------------------------------------

/// The pid of the window in front.
pub fn frontmost_pid() -> Result<i32, Error> {
    win::foreground().map(win::window_pid).filter(|p| *p > 0).ok_or(Error::Ax { op: "active window", code: -25212 })
}

/// Chromium on Windows builds its accessibility tree when a UI Automation
/// client asks for it (the first snapshot), with no flag to set.
pub fn wake_web_accessibility(_pid: i32) -> (bool, bool) {
    (false, false)
}

pub fn activate(pid: i32) -> bool {
    win::front_of(pid).is_some_and(|h| win::activate(h).unwrap_or(false))
}

pub fn set_frontmost(pid: i32, front: bool) -> Result<(), Error> {
    if !front || activate(pid) { Ok(()) } else { Err(Error::Ax { op: "activate window", code: -25200 }) }
}

/// Run `f`, then give focus back to the window that had it before.
pub fn keep_focus<T>(f: impl FnOnce() -> T) -> T {
    let prev = win::app_foreground();
    let out = f();
    let current = win::app_foreground();
    if let Some(p) = prev
        && current != Some(p)
        && win::is_window(p)
    {
        let _ = win::activate(p);
        win::wait_foreground(current, |h| h == p);
    }
    out
}

/// Raise (activate) `win`: its own handle while it is still `pid`'s, else
/// the window of `pid` with its frame.
pub fn raise_window(w: &cube_frame::WindowInfo) -> Result<(), Error> {
    let own = Some(win::hwnd(w.id)).filter(|&h| win::is_window(h) && win::window_pid(h) == w.pid);
    let h = own.or_else(|| win::windows_of(w.pid).find(|&h| win::frame_of(h).is_some_and(|f| f.approx_eq(&w.bounds, 2.0))));
    match h {
        Some(h) if win::activate(h).map_err(Error::Input)? => Ok(()),
        Some(_) => Err(Error::Ax { op: "activate window", code: -25200 }),
        None => Err(Error::NoSuchPath("window with matching frame".into())),
    }
}

/// The frame of `pid`'s front-most window.
pub fn main_window_frame(pid: i32) -> Option<Rect> {
    win::front_of(pid).and_then(win::frame_of)
}

/// Bring `pid`'s window to the front and wait until it is.
pub fn bring_to_front(pid: i32) -> bool {
    if frontmost_pid().ok() == Some(pid) {
        return true;
    }
    activate(pid);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1500) {
        if frontmost_pid().ok() == Some(pid) {
            std::thread::sleep(Duration::from_millis(100));
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A running app with a window, by display name or executable name
/// (case-insensitive, ".exe" optional).
pub fn pid_for_app(name: &str) -> Option<i32> {
    let want = name.trim().to_lowercase();
    let want = want.strip_suffix(".exe").unwrap_or(&want).to_string();
    screen::windows().into_iter().map(|w| w.pid).find(|&p| {
        app_name(p).is_some_and(|n| n.to_lowercase() == want) || win::exe_stem(p).is_some_and(|s| s.to_lowercase() == want)
    })
}

/// The name people know the app by (its FileDescription, else the executable).
pub fn app_name(pid: i32) -> Option<String> {
    win::app_name(pid)
}

/// Launch an app by name: what the Run dialog finds (PATH and App Paths:
/// "notepad", "chrome", "msedge"), else a Start menu shortcut of that name.
pub fn open_app(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("no app name".into());
    }
    let mut tries = vec![name.to_string()];
    if !name.to_lowercase().ends_with(".exe") && !name.contains(' ') {
        tries.push(format!("{name}.exe"));
    }
    if let Some(lnk) = start_menu_shortcut(name) {
        tries.push(lnk);
    }
    for t in &tries {
        if shell_open(t) {
            return Ok(());
        }
    }
    Err(format!("no app named {name:?} (not on PATH, in App Paths, or in the Start menu)"))
}

fn shell_open(target: &str) -> bool {
    let verb = win::wide("open");
    let file = win::wide(target);
    let r = unsafe { ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(file.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    // Values above 32 mean success.
    r.0 as usize > 32
}

/// A .lnk in the user's or everyone's Start menu whose name is `name`.
fn start_menu_shortcut(name: &str) -> Option<String> {
    let want = name.to_lowercase();
    let roots = [std::env::var_os("APPDATA"), std::env::var_os("ProgramData")];
    for root in roots.into_iter().flatten() {
        let dir = std::path::PathBuf::from(root).join("Microsoft\\Windows\\Start Menu\\Programs");
        let mut stack = vec![(dir, 0)];
        while let Some((d, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && depth < 4 {
                    stack.push((p, depth + 1));
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) && p.file_stem().is_some_and(|s| s.to_string_lossy().to_lowercase() == want) {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(ct: ControlType) -> Info {
        Info { ct: Some(ct), enabled: true, ..Default::default() }
    }

    #[test]
    fn roles() {
        assert_eq!(ax_role(&info(ControlType::Button), None).0, "AXButton");
        assert_eq!(ax_role(&info(ControlType::MenuItem), Some(ControlType::MenuBar)).0, "AXMenuBarItem");
        assert_eq!(ax_role(&info(ControlType::MenuItem), Some(ControlType::Menu)).0, "AXMenuItem");
        assert_eq!(ax_role(&info(ControlType::TabItem), None), ("AXRadioButton".into(), Some("AXTabButton".into())));
        let pw = Info { password: true, ..info(ControlType::Edit) };
        assert_eq!(ax_role(&pw, None).0, "AXSecureTextField");
        let search = Info { name: "Search mail".into(), ..info(ControlType::Edit) };
        assert_eq!(ax_role(&search, None).1.as_deref(), Some("AXSearchField"));
        let web = Info { class: "Chrome_RenderWidgetHostHWND".into(), ..info(ControlType::Document) };
        assert_eq!(ax_role(&web, None).0, "AXWebArea");
        assert_eq!(ax_role(&info(ControlType::Document), None).0, "AXTextArea");
        let combo = Info { value_pat: true, ..info(ControlType::ComboBox) };
        assert_eq!(ax_role(&combo, None).0, "AXComboBox");
        assert_eq!(ax_role(&info(ControlType::ComboBox), None).0, "AXPopUpButton");
        assert_eq!(ax_role(&info(ControlType::Pane), None).0, "AXGroup");
        assert_eq!(ax_role(&Info::default(), None).0, "AXGroup");
    }

    #[test]
    fn actions() {
        let b = Info { invoke: true, ..info(ControlType::Button) };
        assert_eq!(ax_actions(&b, "AXButton"), ["AXPress"]);
        let tab = Info { select: true, ..info(ControlType::TabItem) };
        assert_eq!(ax_actions(&tab, "AXRadioButton"), ["AXPress", "AXPick"]);
        let slider = Info { range: true, ..info(ControlType::Slider) };
        assert_eq!(ax_actions(&slider, "AXSlider"), ["AXIncrement", "AXDecrement"]);
        let legacy = Info { legacy_action: "Press".into(), ..info(ControlType::Button) };
        assert_eq!(ax_actions(&legacy, "AXButton"), ["AXPress"]);
        assert!(ax_actions(&Info { legacy_action: "Press".into(), ..info(ControlType::Pane) }, "AXGroup").is_empty());
    }

    #[test]
    fn bindings() {
        assert_eq!(parse_binding("Ctrl+S"), Some(("s".into(), 0)));
        assert_eq!(parse_binding("Ctrl+Shift+N"), Some(("n".into(), 1)));
        assert_eq!(parse_binding("Ctrl+Alt+Del"), Some(("delete".into(), 2)));
        assert_eq!(parse_binding("F5"), Some(("f5".into(), 8)));
        assert_eq!(parse_binding("Ctrl++"), Some(("+".into(), 0)));
        assert_eq!(parse_binding(""), None);
    }

    #[test]
    fn menu_text() {
        assert_eq!(split_menu_text("&Save\tCtrl+S"), ("Save".into(), Some("Ctrl+S".into())));
        assert_eq!(split_menu_text("Save &As..."), ("Save As...".into(), None));
        assert_eq!(split_menu_text("Fish && &Chips"), ("Fish & Chips".into(), None));
    }

    #[test]
    fn paths() {
        assert_eq!(parse_path(""), Some(vec![]));
        assert_eq!(parse_path("0.3.1"), Some(vec![0, 3, 1]));
        assert_eq!(parse_path("0.x"), None);
        assert_eq!(norm_path("File > Save As…"), ["file", "save as"]);
    }

    /// A menu command sent right after typing lands after the text, however
    /// much of it the app still has to read.
    #[test]
    #[ignore = "opens a Notepad and types into it"]
    fn a_menu_command_waits_for_typed_text() {
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, SendMessageW, WM_GETTEXT};
        let mut notepad = std::process::Command::new(r"C:\Windows\System32\notepad.exe").spawn().unwrap();
        let pid = notepad.id() as i32;
        std::thread::sleep(Duration::from_secs(1));
        let result = std::panic::catch_unwind(|| {
            let edit = unsafe { FindWindowExW(win::front_of(pid), None, windows::core::w!("Edit"), None) }.unwrap();
            let mut typed = String::new();
            for n in [1, 36, 600, 36, 1] {
                typed += &"x".repeat(n);
                crate::input::type_text(pid, &typed[typed.len() - n..]).unwrap();
                let start = Instant::now();
                find_menu(&menu_items(pid), "Edit > Time/Date").unwrap().press().unwrap();
                eprintln!("{n} characters: pressed after {} ms", start.elapsed().as_millis());
                std::thread::sleep(Duration::from_millis(200));
                let mut buf = vec![0u16; 4096];
                let len = unsafe { SendMessageW(edit, WM_GETTEXT, Some(WPARAM(buf.len())), Some(LPARAM(buf.as_mut_ptr() as isize))) }.0;
                let now = String::from_utf16_lossy(&buf[..len as usize]);
                let date = now.strip_prefix(&typed).unwrap_or_else(|| panic!("the date is inside the text: {now}"));
                assert!(date.contains(':') && !date.contains('x'), "{date:?}");
                typed = now;
            }
        });
        notepad.kill().unwrap();
        notepad.wait().unwrap();
        result.unwrap();
    }
}
