//! Accessibility tree over AT-SPI (the Linux counterpart of AXUIElement):
//! snapshot, element addressing, actions.
//!
//! Elements are addressed like on macOS, by child-index path from the
//! application ("1.0.4"). Roles and actions are reported in macOS's AX
//! vocabulary (`AXButton`, `AXPress`, …) so the agent and its prompts work
//! unchanged; the original AT-SPI names don't leak out.
//!
//! Wayland specifics (lab note 12):
//! - AT-SPI must be switched on (`org.a11y.Status.IsEnabled`); `enable` does it.
//! - Positions come back relative to the window: they are offset by where
//!   the app's window coordinates start (`Win::origin`: the client area,
//!   KWin's frame or the shadowed buffer, per toolkit) to give global
//!   coordinates. In screen mode (generic route) that origin is unknown, so
//!   elements have no on-screen frame there; actions still work.
//! - Chromium/Electron need `--force-renderer-accessibility` (or a11y on before
//!   they start) to expose web content.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use zbus::{Connection, OwnedObjectPath, OwnedVariant};

use crate::desk::{UNKNOWN_PID, Win};
use crate::{bus, desk, screen};

const CANNOT_COMPLETE: i32 = -25204;

#[derive(Debug)]
pub enum Error {
    NotTrusted,
    /// `code` uses macOS AXError numbers, so callers can treat both alike
    /// (-25204 CannotComplete: the app didn't answer in time).
    Ax { op: &'static str, code: i32 },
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
            Error::NotTrusted => write!(f, "accessibility (AT-SPI) is off: run `cube setup`, or turn on org.a11y.Status IsEnabled"),
            Error::Ax { op, code } => write!(f, "{op} failed: {}", ax_error_name(*code)),
            Error::NoSuchPath(p) => write!(f, "no element at path {p} (UI changed? snapshot again)"),
            Error::NoApp(UNKNOWN_PID) => write!(f, "the app in front isn't on the accessibility bus (no AT-SPI support, or it started before accessibility was on)"),
            Error::NoApp(pid) => write!(f, "pid {pid} isn't on the accessibility bus (not a Qt/GTK/Chromium app, or it started before accessibility was on)"),
        }
    }
}
impl std::error::Error for Error {}

pub fn ax_error_name(code: i32) -> &'static str {
    match code {
        -25200 => "Failure",
        CANNOT_COMPLETE => "CannotComplete (no answer in time)",
        -25206 => "ActionUnsupported",
        -25212 => "NoValue",
        _ => "Unknown",
    }
}

fn fail(op: &'static str) -> impl Fn(String) -> Error {
    move |e: String| Error::Ax { op, code: if e.contains("Timeout") || e.contains("timed out") { CANNOT_COMPLETE } else { -25200 } }
}

pub use cube_frame::Rect;
pub use cube_frame::ax::{ClickTargets, Control, ControlState, Controls, INTERACTIVE_ACTIONS, INTERACTIVE_ROLES, Node, PRESS_ROLES, Snapshot, TEXT_INPUT_ROLES, WalkOptions};
use cube_frame::ax::{Want, climb};

// ---- the accessibility bus --------------------------------------------------

const ACC: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const VALUE: &str = "org.a11y.atspi.Value";
const NULL_PATH: &str = "/org/a11y/atspi/null";
const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
/// AtspiCoordType WINDOW: what Wayland toolkits report anyway.
const COORD_WINDOW: u32 = 1;

static A11Y: OnceLock<Result<Connection, String>> = OnceLock::new();

fn a11y() -> Result<&'static Connection, Error> {
    // AT-SPI is off by default on KDE and the switch lasts one login session.
    // It plays the part of macOS's Accessibility permission, which the user
    // grants once for good; here Cube switches it on when it first needs it,
    // and says so. Checked once per process.
    static ON: OnceLock<bool> = OnceLock::new();
    let on = *ON.get_or_init(|| {
        if is_trusted() {
            return true;
        }
        let ok = enable();
        eprintln!("{}", if ok { "switched accessibility (AT-SPI) on for this session" } else { "accessibility (AT-SPI) is off and could not be switched on" });
        ok
    });
    if !on {
        return Err(Error::NotTrusted);
    }
    A11Y.get_or_init(|| {
        let session = bus::session()?;
        let addr: String = bus::call(session, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", &())?;
        zbus::block_on(zbus::connection::Builder::address(addr.as_str()).method_timeout(Duration::from_millis(1500)).build()).map_err(|e| format!("accessibility bus: {e}"))
    })
    .as_ref()
    .map_err(|e| {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("{e}"));
        Error::Ax { op: "connect to the accessibility bus", code: -25200 }
    })
}

/// Is AT-SPI on for this session?
pub fn is_trusted() -> bool {
    bus::session()
        .and_then(|c| bus::get_prop::<bool>(c, "org.a11y.Bus", "/org/a11y/bus", "org.a11y.Status", "IsEnabled"))
        .unwrap_or(false)
}

/// Switch AT-SPI on for the session (apps already running pick it up live;
/// Chromium/Electron only at their next start). True if it is on now.
pub fn enable() -> bool {
    if is_trusted() {
        return true;
    }
    let Ok(c) = bus::session() else { return false };
    let v = zbus::Variant::from(true);
    let _: Result<(), String> = bus::call(c, "org.a11y.Bus", "/org/a11y/bus", "org.freedesktop.DBus.Properties", "Set", &("org.a11y.Status", "IsEnabled", v));
    std::thread::sleep(Duration::from_millis(300));
    is_trusted()
}

/// An accessible object: the bus name of its app plus an object path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Element {
    bus: String,
    path: String,
}

impl Element {
    /// The registry's root: its children are the applications.
    fn desktop() -> Self {
        Element { bus: "org.a11y.atspi.Registry".into(), path: ROOT_PATH.into() }
    }

    fn from_ref((bus, path): (String, OwnedObjectPath)) -> Option<Self> {
        (path.as_str() != NULL_PATH && !bus.is_empty()).then(|| Element { bus, path: path.to_string() })
    }

    fn call<B, R>(&self, iface: &str, method: &str, body: &B) -> Result<R, String>
    where
        B: serde::Serialize + zbus::DynamicType,
        R: serde::de::DeserializeOwned + zbus::Type,
    {
        let conn = a11y().map_err(|e| e.to_string())?;
        bus::call(conn, &self.bus, &self.path, iface, method, body)
    }

    fn prop<R>(&self, iface: &str, name: &str) -> Result<R, String>
    where
        R: TryFrom<OwnedVariant>,
        <R as TryFrom<OwnedVariant>>::Error: std::fmt::Display,
    {
        let conn = a11y().map_err(|e| e.to_string())?;
        bus::get_prop(conn, &self.bus, &self.path, iface, name)
    }

    fn children(&self) -> Vec<Element> {
        self.call::<_, Vec<(String, OwnedObjectPath)>>(ACC, "GetChildren", &()).unwrap_or_default().into_iter().filter_map(Element::from_ref).collect()
    }

    fn parent(&self) -> Option<Element> {
        let v: OwnedVariant = self.call("org.freedesktop.DBus.Properties", "Get", &(ACC, "Parent")).ok()?;
        <(String, OwnedObjectPath)>::try_from(v).ok().and_then(Element::from_ref)
    }

    fn role_name(&self) -> String {
        self.call::<_, String>(ACC, "GetRoleName", &()).unwrap_or_default()
    }

    fn parent_role(&self) -> String {
        self.parent().map(|p| p.role_name()).unwrap_or_default()
    }

    fn states(&self) -> u64 {
        self.call::<_, Vec<u32>>(ACC, "GetState", &()).map(|s| s.first().copied().unwrap_or(0) as u64 | (s.get(1).copied().unwrap_or(0) as u64) << 32).unwrap_or(0)
    }

    /// Action names, one call per action. Never `GetActions`: Firefox hands
    /// atk-bridge each action's name, description and key binding in one shared
    /// static buffer, so GetActions appends a dangling pointer, libdbus finds
    /// invalid UTF-8 and aborts Firefox (lab 16). A reply with one string is safe.
    fn actions(&self) -> Vec<String> {
        let n: i32 = self.prop(ACTION, "NActions").unwrap_or(0);
        (0..n.clamp(0, 16)).map(|i| self.call::<_, String>(ACTION, "GetName", &(i,)).unwrap_or_default()).collect()
    }
}

// AtspiStateType bits.
const ST_ACTIVE: u64 = 1 << 1;
const ST_CHECKED: u64 = 1 << 4;
const ST_COLLAPSED: u64 = 1 << 5;
const ST_EDITABLE: u64 = 1 << 7;
const ST_ENABLED: u64 = 1 << 8;
const ST_EXPANDABLE: u64 = 1 << 9;
const ST_EXPANDED: u64 = 1 << 10;
const ST_FOCUSED: u64 = 1 << 12;
const ST_MULTI_LINE: u64 = 1 << 17;
const ST_SELECTED: u64 = 1 << 23;
const ST_SENSITIVE: u64 = 1 << 24;
const ST_SHOWING: u64 = 1 << 25;
const ST_VISIBLE: u64 = 1 << 30;
const ST_INDETERMINATE: u64 = 1 << 32;
const ST_CHECKABLE: u64 = 1 << 41;

fn control_state(states: u64) -> Option<ControlState> {
    if states & ST_INDETERMINATE != 0 {
        None
    } else if states & ST_CHECKED != 0 {
        Some(ControlState::On)
    } else if states & ST_CHECKABLE != 0 {
        Some(ControlState::Off)
    } else if states & ST_SELECTED != 0 {
        Some(ControlState::Selected)
    } else if states & ST_EXPANDED != 0 {
        Some(ControlState::Expanded)
    } else if states & (ST_EXPANDABLE | ST_COLLAPSED) != 0 {
        Some(ControlState::Collapsed)
    } else {
        None
    }
}

/// Apps (bus names) whose toolkit doesn't implement Properties.GetAll.
static NO_GET_ALL: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());

/// Everything Cube reads about one element.
struct Info {
    role: String,
    states: u64,
    ifaces: Vec<String>,
    name: String,
    description: String,
    id: String,
    extents: Option<(f64, f64, f64, f64)>,
    actions: Vec<String>,
    /// Text content (entries) or current value (sliders), when asked for.
    value: Option<String>,
}

impl Info {
    fn has(&self, iface: &str) -> bool {
        self.ifaces.iter().any(|i| i == iface)
    }
}

fn read_info(el: &Element) -> Result<Info, String> {
    let c = a11y().map_err(|e| e.to_string())?;
    zbus::block_on(read(c, el, false))
}

const PROPS: &str = "org.freedesktop.DBus.Properties";

async fn acall<B, R>(c: &zbus::Connection, el: &Element, iface: &str, method: &str, body: &B) -> Result<R, String>
where
    B: serde::Serialize + zbus::DynamicType,
    R: serde::de::DeserializeOwned + zbus::Type,
{
    let msg = c.call_method(Some(el.bus.as_str()), el.path.as_str(), Some(iface), method, body).await.map_err(|e| format!("{iface}.{method}: {e}"))?;
    msg.body().deserialize::<R>().map_err(|e| format!("{iface}.{method} reply: {e}"))
}

async fn aprop<R>(c: &zbus::Connection, el: &Element, iface: &str, name: &str) -> Result<R, String>
where
    R: TryFrom<OwnedVariant>,
    <R as TryFrom<OwnedVariant>>::Error: std::fmt::Display,
{
    let v: OwnedVariant = acall(c, el, PROPS, "Get", &(iface, name)).await?;
    R::try_from(v).map_err(|e| format!("{iface}.{name}: {e}"))
}

/// Read one element. A call waits on a round trip to the app, so the calls
/// go out in three rounds, each round's calls at once: what the element is
/// (role, state, interfaces, names), what that makes worth asking (extents,
/// action count, text length or value), then the action names and text.
/// The same calls as one at a time, and the same reads (lab 39).
/// `with_value`: also the text of entries and the value of sliders.
async fn read(c: &zbus::Connection, el: &Element, with_value: bool) -> Result<Info, String> {
    use futures_lite::future::zip;
    let get_all = !NO_GET_ALL.lock().unwrap().contains(&el.bus);
    // One GetAll where the toolkit supports it; Qt only answers Get.
    let names = async {
        if get_all {
            let all: Result<HashMap<String, OwnedVariant>, String> = acall(c, el, PROPS, "GetAll", &(ACC,)).await;
            let s = |p: &HashMap<String, OwnedVariant>, k: &str| p.get(k).and_then(|v| String::try_from(v.clone()).ok()).unwrap_or_default();
            all.ok().map(|p| (s(&p, "Name"), s(&p, "Description"), s(&p, "AccessibleId")))
        } else {
            Some(names_one_by_one(c, el).await)
        }
    };
    let ((role, states), (ifaces, names)) = zip(
        zip(acall::<_, String>(c, el, ACC, "GetRoleName", &()), acall::<_, Vec<u32>>(c, el, ACC, "GetState", &())),
        zip(acall::<_, Vec<String>>(c, el, ACC, "GetInterfaces", &()), names),
    )
    .await;
    let role = role?;
    let states = states.map(|s| s.first().copied().unwrap_or(0) as u64 | (s.get(1).copied().unwrap_or(0) as u64) << 32).unwrap_or(0);
    let ifaces = ifaces.unwrap_or_default();
    let (name, description, id) = match names {
        Some(n) => n,
        None => {
            NO_GET_ALL.lock().unwrap().insert(el.bus.clone());
            names_one_by_one(c, el).await
        }
    };
    let mut info = Info { role, states, ifaces, name, description, id, extents: None, actions: vec![], value: None };

    // Never read passwords.
    let with_value = with_value && info.role != "password text";
    let textish = info.has(TEXT) && TEXTISH.contains(&info.role.as_str());
    let extents = async {
        if info.has(COMPONENT) {
            acall::<_, (i32, i32, i32, i32)>(c, el, COMPONENT, "GetExtents", &(COORD_WINDOW,)).await.ok().map(|(x, y, w, h)| (x as f64, y as f64, w as f64, h as f64))
        } else {
            None
        }
    };
    let count = async { if info.has(ACTION) { aprop::<i32>(c, el, ACTION, "NActions").await.unwrap_or(0) } else { 0 } };
    let chars = async { if with_value && textish { aprop::<i32>(c, el, TEXT, "CharacterCount").await.unwrap_or(0) } else { 0 } };
    let value = async {
        if with_value && !textish && info.has(VALUE) {
            aprop::<f64>(c, el, VALUE, "CurrentValue").await.ok().map(|v| if v.fract() == 0.0 { format!("{}", v as i64) } else { format!("{v}") })
        } else {
            None
        }
    };
    let ((extents, count), (chars, value)) = zip(zip(extents, count), zip(chars, value)).await;

    // Action names one call each. Never `GetActions`: Firefox hands atk-bridge
    // each action's name, description and key binding in one shared static
    // buffer, so GetActions appends a dangling pointer, libdbus finds invalid
    // UTF-8 and aborts Firefox (lab 16). A reply with one string is safe.
    let actions = join_all((0..count.clamp(0, 16)).map(|i| async move { acall::<_, String>(c, el, ACTION, "GetName", &(i,)).await.unwrap_or_default() }).collect());
    let text = async { if chars > 0 { acall::<_, String>(c, el, TEXT, "GetText", &(0i32, chars.min(160))).await.ok().filter(|t| !t.is_empty()) } else { None } };
    let (actions, text) = zip(actions, text).await;
    info.extents = extents;
    info.actions = actions;
    info.value = text.or(value);
    Ok(info)
}

/// Name, description and id with a `Get` each (toolkits without GetAll).
async fn names_one_by_one(c: &zbus::Connection, el: &Element) -> (String, String, String) {
    use futures_lite::future::zip;
    let get = |k: &'static str| async move { aprop::<String>(c, el, ACC, k).await.unwrap_or_default() };
    let (name, (description, id)) = zip(get("Name"), zip(get("Description"), get("AccessibleId"))).await;
    (name, description, id)
}

/// Await futures together, their outputs in order.
async fn join_all<F: std::future::Future>(fs: Vec<F>) -> Vec<F::Output> {
    let mut fs: Vec<_> = fs.into_iter().map(Box::pin).collect();
    let mut out: Vec<Option<F::Output>> = fs.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (f, o) in fs.iter_mut().zip(out.iter_mut()) {
            if o.is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => *o = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    })
    .await;
    out.into_iter().flatten().collect()
}

const TEXTISH: [&str; 6] = ["entry", "text", "combo box", "spin button", "editbar", "search box"];

/// The macOS AX role for an AT-SPI role, plus a subrole where macOS has one.
fn ax_role(role: &str, states: u64, parent: &str) -> (String, Option<String>) {
    let editable = states & ST_EDITABLE != 0;
    let r = match role {
        "push button" | "button" | "toggle button" | "push button menu" => "AXButton",
        "check box" => "AXCheckBox",
        "radio button" => "AXRadioButton",
        "page tab" => return ("AXRadioButton".into(), Some("AXTabButton".into())),
        "link" => "AXLink",
        "menu item" | "check menu item" | "radio menu item" | "tearoff menu item" => {
            if parent == "menu bar" { "AXMenuBarItem" } else { "AXMenuItem" }
        }
        "menu" | "popup menu" => "AXMenu",
        "menu bar" => "AXMenuBar",
        "password text" => "AXSecureTextField",
        "entry" | "spin button" | "search box" if states & ST_MULTI_LINE != 0 => "AXTextArea",
        "entry" | "spin button" => "AXTextField",
        "search box" => return ("AXTextField".into(), Some("AXSearchField".into())),
        "text" | "editbar" if editable && states & ST_MULTI_LINE != 0 => "AXTextArea",
        "text" | "editbar" if editable => "AXTextField",
        "combo box" if editable => "AXComboBox",
        "combo box" => "AXPopUpButton",
        "slider" => "AXSlider",
        "list item" | "table row" | "tree item" => "AXRow",
        "table cell" | "table column header" | "table row header" | "column header" | "row header" => "AXCell",
        "frame" | "window" => "AXWindow",
        "dialog" | "alert" | "file chooser" | "color chooser" | "font chooser" => return ("AXWindow".into(), Some("AXDialog".into())),
        "document web" | "document frame" | "document email" => "AXWebArea",
        "label" | "static" | "text" | "paragraph" | "caption" | "description value" => "AXStaticText",
        "heading" => "AXHeading",
        "image" | "icon" | "image map" => "AXImage",
        "tool bar" => "AXToolbar",
        "page tab list" => "AXTabGroup",
        "scroll bar" => "AXScrollBar",
        "list" | "list box" => "AXList",
        "table" | "tree table" => "AXTable",
        "tree" => "AXOutline",
        "application" => "AXApplication",
        "progress bar" | "level bar" => "AXProgressIndicator",
        "separator" => "AXSplitter",
        "panel" | "filler" | "section" | "grouping" | "form" | "landmark" | "scroll pane" | "split pane" | "viewport" | "internal frame"
        | "layered pane" | "root pane" | "glass pane" | "option pane" | "desktop frame" | "block quote" | "article" | "status bar" | "info bar"
        | "notification" | "redundant object" | "unknown" | "" => "AXGroup",
        other => {
            let camel: String = other.split(' ').map(|w| {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }).collect();
            return (format!("AX{camel}"), None);
        }
    };
    (r.to_string(), None)
}

/// AT-SPI roles whose default action is a press.
const PRESS_LIKE: [&str; 14] = [
    "push button", "button", "toggle button", "check box", "radio button", "link", "menu item", "check menu item",
    "radio menu item", "page tab", "combo box", "list item", "tree item", "push button menu",
];

/// macOS action name for an AT-SPI action name.
fn ax_action(raw: &str, role: &str) -> String {
    match raw.to_lowercase().as_str() {
        "press" | "click" | "activate" | "jump" | "toggle" | "open" | "check" | "uncheck" => "AXPress".into(),
        "dodefault" | "default" if PRESS_LIKE.contains(&role) => "AXPress".into(),
        "showmenu" | "showcontextmenu" | "show menu" => "AXShowMenu".into(),
        "increase" | "increment" => "AXIncrement".into(),
        "decrease" | "decrement" => "AXDecrement".into(),
        _ => format!("Custom:{raw}"),
    }
}

fn to_node(info: &Info, path: String, origin: Option<(f64, f64)>, parent_role: &str) -> Node {
    let (role, subrole) = ax_role(&info.role, info.states, parent_role);
    let showing = info.states & ST_SHOWING != 0;
    let frame = match (origin, info.extents) {
        (Some((ox, oy)), Some((x, y, w, h))) if showing && w > 0.0 && h > 0.0 => Some(Rect { x: ox + x, y: oy + y, w, h }),
        _ => None,
    };
    let enabled = info.states & (ST_ENABLED | ST_SENSITIVE) != 0;
    let nonempty = |s: &str| Some(truncate(s.trim(), 120)).filter(|s| !s.is_empty());
    let mut actions: Vec<String> = info.actions.iter().map(|n| ax_action(n, &info.role)).collect();
    actions.dedup();
    Node {
        path,
        role,
        subrole,
        title: nonempty(&info.name),
        description: nonempty(&info.description),
        value: info.value.as_deref().map(|v| truncate(v.trim(), 120)),
        identifier: nonempty(&info.id),
        frame,
        enabled: Some(enabled),
        state: control_state(info.states),
        actions,
        children: vec![],
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max { s.chars().take(max).collect::<String>() + "…" } else { s.to_string() }
}

// ---- apps and windows -------------------------------------------------------

static PIDS: Mutex<Option<HashMap<String, i32>>> = Mutex::new(None);

fn pid_of_bus(conn: &Connection, name: &str) -> Option<i32> {
    if let Some(p) = PIDS.lock().unwrap().as_ref().and_then(|m| m.get(name)) {
        return Some(*p);
    }
    let pid: u32 = bus::call(conn, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(name,)).ok()?;
    PIDS.lock().unwrap().get_or_insert_with(HashMap::new).insert(name.to_string(), pid as i32);
    Some(pid as i32)
}

/// A top-level accessible window (frame, dialog, …) of some app.
#[derive(Debug, Clone)]
pub(crate) struct TopFrame {
    pub pid: i32,
    /// The app's accessible name (often its program name).
    pub app: String,
    pub title: String,
    pub active: bool,
    el: Element,
}

impl TopFrame {
    /// A stable key for the window: its app's bus name and object path.
    pub fn key(&self) -> String {
        format!("atspi:{}{}", self.el.bus, self.el.path)
    }
}

const TOP_ROLES: [&str; 6] = ["frame", "dialog", "window", "alert", "file chooser", "color chooser"];

/// Every app's showing top-level windows, in the accessibility tree's order.
fn scan_top_frames() -> Vec<TopFrame> {
    let Ok(conn) = a11y() else { return vec![] };
    let mut out = vec![];
    for app in Element::desktop().children() {
        let Some(pid) = pid_of_bus(conn, &app.bus) else { continue };
        if pid as u32 == std::process::id() {
            continue;
        }
        let name: String = app.prop(ACC, "Name").unwrap_or_default();
        for top in app.children().into_iter().take(50) {
            let states = top.states();
            if states & (ST_SHOWING | ST_ACTIVE) == 0 || !TOP_ROLES.contains(&top.role_name().as_str()) {
                continue;
            }
            let title: String = top.prop(ACC, "Name").unwrap_or_default();
            out.push(TopFrame { pid, app: name.clone(), title, active: states & ST_ACTIVE != 0, el: top });
        }
    }
    out
}

static TOPS: Mutex<Option<(Instant, Vec<TopFrame>)>> = Mutex::new(None);

/// Top-level windows for the generic desktop route, the active one marked.
/// Cheap in the steady state: while the window that was active still is, only
/// it is asked (one call); a full scan of every app runs when focus moved, and
/// at most once a second while no accessible window is active.
pub(crate) fn top_frames() -> Vec<TopFrame> {
    enable();
    let mut g = TOPS.lock().unwrap();
    if let Some((t, list)) = g.as_ref() {
        let fresh = t.elapsed() < Duration::from_secs(5);
        match list.iter().find(|f| f.active) {
            Some(a) if fresh && a.el.states() & ST_ACTIVE != 0 => return list.clone(),
            None if t.elapsed() < Duration::from_secs(1) => return list.clone(),
            _ => {}
        }
    }
    let list = scan_top_frames();
    *g = Some((Instant::now(), list.clone()));
    list
}

/// The accessible application of `pid`.
fn app_of(pid: i32) -> Result<Element, Error> {
    if screen::is_protected(pid) {
        return Err(Error::NoApp(pid)); // consent/password prompts are off limits
    }
    let conn = a11y()?;
    let mut candidates = Element::desktop().children().into_iter().filter(|a| pid_of_bus(conn, &a.bus) == Some(pid)).collect::<Vec<_>>();
    // A process can have more than one connection; the one with windows wins.
    candidates.sort_by_key(|a| std::cmp::Reverse(a.prop::<i32>(ACC, "ChildCount").unwrap_or(0)));
    candidates.into_iter().next().ok_or(Error::NoApp(pid))
}

/// The global point of a top-level accessible's (frame/dialog) window
/// coordinate (0, 0), from the one of `pid`'s windows it is (only where the
/// route knows positions).
fn origin_of(pid: i32, info: &Info) -> Option<(f64, f64)> {
    origin_in(&screen::desk().ok()?.windows, pid, info)
}

/// `origin_of` against a window list read earlier.
fn origin_in(windows: &[Win], pid: i32, info: &Info) -> Option<(f64, f64)> {
    window_in(windows, pid, info).map(|w| w.origin(info.extents))
}

/// Which of `pid`'s windows a top-level accessible is.
fn window_in<'a>(windows: &'a [Win], pid: i32, info: &Info) -> Option<&'a Win> {
    let mine: Vec<&Win> = windows.iter().filter(|w| w.pid == pid && w.exact).collect();
    if mine.is_empty() || info.states & ST_SHOWING == 0 {
        return None;
    }
    let name = info.name.trim();
    let by = |pred: &dyn Fn(&Win) -> bool| mine.iter().find(|w| pred(w)).copied();
    let fits = |w: f64, h: f64, (_, _, ew, eh): (f64, f64, f64, f64)| (w - ew).abs() < 2.0 && (h - eh).abs() < 2.0;
    by(&|w| !name.is_empty() && w.caption == name)
        .or_else(|| by(&|w| !name.is_empty() && w.caption.starts_with(name)))
        .or_else(|| if info.states & ST_ACTIVE != 0 { by(&|w| w.active) } else { None })
        .or_else(|| info.extents.and_then(|e| by(&|w| fits(w.w, w.h, e) || w.boxes.iter().any(|&[_, _, bw, bh]| fits(bw, bh, e)))))
        .or_else(|| (mine.len() == 1).then(|| mine[0]))
}

// ---- snapshot -----------------------------------------------------------------

pub fn snapshot(pid: i32, opts: &WalkOptions) -> Result<Snapshot, Error> {
    let start = Instant::now();
    let app = app_of(pid)?;
    let c = a11y()?;
    screen::invalidate();
    // Window origins, asked for before the walk: the walk runs inside
    // `zbus::block_on`, where a blocking call to the desktop would panic.
    let windows = screen::desk().map(|d| d.windows).unwrap_or_default();
    let walk = Walk { c, pid, opts, windows, start, visited: Cell::new(0), truncated: Cell::new(false), jobs: Default::default(), busy: Cell::new(0), nodes: Default::default(), later: Default::default() };
    walk.jobs.borrow_mut().push(Job::Read(Item { el: app, path: String::new(), depth: 0, origin: None, parent_role: String::new(), in_menus: false, gap: 0, parent: None, retried: false }));
    zbus::block_on(async {
        loop {
            walk.run().await;
            // Off-screen boxes come last, with what the budget has left.
            let boxes: Vec<(usize, Later)> = walk.later.borrow_mut().drain(..).rev().collect();
            if boxes.is_empty() {
                break;
            }
            walk.jobs.borrow_mut().extend(boxes.into_iter().map(|(id, at)| Job::Open { id, at, retried: false }));
        }
    });
    let root = walk.tree().unwrap_or_else(|| unread(String::new()));
    Ok(Snapshot { pid, nodes_visited: walk.visited.get(), truncated: walk.truncated.get(), elapsed_ms: start.elapsed().as_millis(), root })
}

/// Elements read at once. Each read waits on round trips to the app, not on
/// its work, so a few at once keep it busy: 8 gave Firefox's 591-node walk in
/// 105 ms against 480 one at a time; more gained a few ms (lab 39).
const READ_AT_ONCE: usize = 8;

/// One snapshot's walk: its limits, how far it got, and the nodes read so far.
/// `READ_AT_ONCE` workers take jobs from one stack: an element's children go
/// on top, so the walk goes depth first, close to tree order.
struct Walk<'a> {
    c: &'a zbus::Connection,
    pid: i32,
    opts: &'a WalkOptions,
    /// The desktop's windows, read before the walk.
    windows: Vec<Win>,
    start: Instant,
    visited: Cell<usize>,
    truncated: Cell<bool>,
    jobs: RefCell<Vec<Job>>,
    /// Workers in the middle of a job.
    busy: Cell<usize>,
    nodes: RefCell<Vec<Read>>,
    /// Visible but not showing: a box off-screen whose content may still
    /// overflow into view (a scrolled page's wrapper in Chromium).
    later: RefCell<Vec<(usize, Later)>>,
}

/// A node read, with its children's (child index, id).
type Read = (Node, Vec<(usize, usize)>);

enum Job {
    Read(Item),
    /// List the children of node `id`: an off-screen box's after the
    /// on-screen tree, or a list that failed, once more at the end.
    Open { id: usize, at: Later, retried: bool },
}

/// An element to read, and where its node goes.
struct Item {
    el: Element,
    path: String,
    depth: usize,
    origin: Option<(f64, f64)>,
    parent_role: String,
    in_menus: bool,
    /// Off-screen levels just above this one.
    gap: usize,
    /// The parent's node id and this element's child index.
    parent: Option<(usize, usize)>,
    retried: bool,
}

/// A subtree whose walk waits until the on-screen tree is done.
struct Later {
    el: Element,
    under: Under,
}

/// What an element's children inherit from it.
struct Under {
    path: String,
    depth: usize,
    origin: Option<(f64, f64)>,
    role: String,
    in_menus: bool,
    /// Off-screen levels from the last showing ancestor, this one included.
    gap: usize,
}

/// Look this many levels into an off-screen box for children in view:
/// content overflows its own box. Deeper off-screen subtrees (a long
/// page's scrolled-away rows) would only eat the budget (lab 28).
const OFFSCREEN_LOOKAHEAD: usize = 1;

/// Have the walk's futures polled again soon: the workers are polled
/// together, and one waiting for jobs is only asked again then.
async fn nudge() {
    std::future::poll_fn(|cx| {
        cx.waker().wake_by_ref();
        std::task::Poll::Ready(())
    })
    .await;
}

/// An element that couldn't be read.
fn unread(path: String) -> Node {
    Node { path, role: "?".into(), subrole: None, title: None, description: None, value: None, identifier: None, frame: None, enabled: None, state: None, actions: vec![], children: vec![] }
}

impl Walk<'_> {
    fn out_of_time(&self) -> bool {
        self.start.elapsed() > self.opts.timeout * 8
    }

    /// Out of nodes or time: marks the walk cut short.
    fn over_budget(&self) -> bool {
        let over = self.visited.get() >= self.opts.max_nodes || self.out_of_time();
        if over {
            self.truncated.set(true);
        }
        over
    }

    /// Until no job is left and no worker busy.
    async fn run(&self) {
        join_all((0..READ_AT_ONCE).map(|_| self.worker()).collect()).await;
    }

    async fn worker(&self) {
        loop {
            let job = self.jobs.borrow_mut().pop();
            match job {
                Some(job) => {
                    self.busy.set(self.busy.get() + 1);
                    match job {
                        Job::Read(item) => self.read_one(item).await,
                        Job::Open { id, at, retried } => self.open(id, at, retried).await,
                    }
                    self.busy.set(self.busy.get() - 1);
                    if self.busy.get() == 0 {
                        nudge().await; // waiting workers can stop, or take new jobs
                    }
                }
                None if self.busy.get() == 0 => return,
                // Others are still reading and may add jobs. The workers are
                // polled together, so this one is asked again when any of
                // them hears back.
                None => {
                    let mut asked = false;
                    std::future::poll_fn(|_| if std::mem::replace(&mut asked, true) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }).await;
                }
            }
        }
    }

    fn add(&self, node: Node, parent: Option<(usize, usize)>) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        nodes.push((node, vec![]));
        if let Some((p, i)) = parent {
            nodes[p].1.push((i, id));
        }
        id
    }

    /// Queue the children of node `id` for reading, child 0 on top.
    async fn push_children(&self, kids: Vec<Element>, id: usize, u: &Under) {
        if kids.is_empty() {
            return;
        }
        self.jobs.borrow_mut().extend(kids.into_iter().enumerate().rev().map(|(i, el)| {
            let path = if u.path.is_empty() { i.to_string() } else { format!("{}.{i}", u.path) };
            Job::Read(Item { el, path, depth: u.depth + 1, origin: u.origin, parent_role: u.role.clone(), in_menus: u.in_menus, gap: u.gap, parent: Some((id, i)), retried: false })
        }));
        nudge().await; // workers waiting for jobs
    }

    /// Read node `id`'s children; a failed list is tried once more at the end.
    /// Out of nodes is checked as each child is read.
    async fn open(&self, id: usize, at: Later, retried: bool) {
        if self.out_of_time() {
            self.truncated.set(true);
            return;
        }
        match acall::<_, Vec<(String, OwnedObjectPath)>>(self.c, &at.el, ACC, "GetChildren", &()).await {
            Ok(kids) => self.push_children(kids.into_iter().filter_map(Element::from_ref).collect(), id, &at.under).await,
            Err(_) if !retried => self.jobs.borrow_mut().insert(0, Job::Open { id, at, retried: true }),
            Err(_) => {}
        }
    }

    async fn read_one(&self, it: Item) {
        if it.depth > 0 && self.over_budget() {
            return;
        }
        self.visited.set(self.visited.get() + 1);
        let Ok(info) = read(self.c, &it.el, true).await else {
            // Once more, after the rest: an app that stalls past the call
            // timeout fails every read in flight at once, and answers again
            // when it's back.
            if it.depth > 0 && !it.retried {
                self.visited.set(self.visited.get() - 1);
                self.jobs.borrow_mut().insert(0, Job::Read(Item { retried: true, ..it }));
                return;
            }
            self.add(unread(it.path), it.parent);
            return;
        };
        let opts = self.opts;
        let depth = it.depth;
        // Top-level windows fix the origin for everything inside them.
        let origin = if depth == 1 { origin_in(&self.windows, self.pid, &info) } else { it.origin };
        let node = to_node(&info, it.path, origin, &it.parent_role);
        let path = node.path.clone();
        let id = self.add(node, it.parent);
        let is_menu_bar = info.role == "menu bar";
        let in_menus = it.in_menus || is_menu_bar;
        let skip_menu = is_menu_bar && !opts.include_menus;
        // Not showing: hidden (closed tabs, collapsed panes) unless still
        // visible, which only means its own box is off-screen. Closed menus
        // are never "showing"; they are walked when asked for.
        let hidden = depth >= 1 && info.states & ST_SHOWING == 0 && !(in_menus && opts.include_menus);
        if depth >= opts.max_depth || skip_menu {
            return;
        }
        if hidden {
            if info.states & ST_VISIBLE != 0 && it.gap < OFFSCREEN_LOOKAHEAD {
                self.later.borrow_mut().push((id, Later { el: it.el, under: Under { path, depth, origin, role: info.role, in_menus, gap: it.gap + 1 } }));
            }
            return;
        }
        self.open(id, Later { el: it.el, under: Under { path, depth, origin, role: info.role, in_menus, gap: 0 } }, false).await;
    }

    /// The nodes read, as a tree (children by child index).
    fn tree(&self) -> Option<Node> {
        let mut nodes: Vec<Option<Read>> = self.nodes.take().into_iter().map(Some).collect();
        fn build(nodes: &mut [Option<Read>], id: usize) -> Node {
            let (mut node, mut kids) = nodes[id].take().expect("each node has one parent");
            kids.sort_unstable();
            node.children = kids.into_iter().map(|(_, k)| build(nodes, k)).collect();
            node
        }
        (!nodes.is_empty()).then(|| build(&mut nodes, 0))
    }
}

/// Resolve a dotted child-index path (or "#AccessibleId").
pub fn resolve(pid: i32, path: &str) -> Result<Element, Error> {
    if let Some(id) = path.strip_prefix('#') {
        let snap = snapshot(pid, &WalkOptions::default())?;
        let found = snap.root.find(|n| n.identifier.as_deref() == Some(id)).map(|n| n.path.clone());
        return resolve(pid, &found.ok_or_else(|| Error::NoSuchPath(path.into()))?);
    }
    let mut el = app_of(pid)?;
    if path.is_empty() {
        return Ok(el);
    }
    for part in path.split('.') {
        let i: usize = part.parse().map_err(|_| Error::NoSuchPath(path.into()))?;
        el = el.children().into_iter().nth(i).ok_or_else(|| Error::NoSuchPath(path.into()))?;
    }
    Ok(el)
}

/// The global origin for an element: its top-level ancestor's window.
fn origin_for(pid: i32, el: &Element) -> Option<(f64, f64)> {
    let mut cur = el.clone();
    for _ in 0..64 {
        let parent = cur.parent()?;
        if parent.path == ROOT_PATH {
            return origin_of(pid, &read_info(&cur).ok()?);
        }
        cur = parent;
    }
    None
}

fn read_node(pid: i32, el: &Element, path: &str) -> Result<Node, Error> {
    let c = a11y()?;
    let info = zbus::block_on(read(c, el, true)).map_err(fail("read element"))?;
    Ok(to_node(&info, path.to_string(), origin_for(pid, el), &el.parent_role()))
}

pub fn describe(pid: i32, path: &str) -> Result<Node, Error> {
    let el = resolve(pid, path)?;
    read_node(pid, &el, path)
}

/// Index of the AT-SPI action that maps to `action` (or is named `action`).
fn action_index(el: &Element, action: &str) -> Option<i32> {
    let role = el.role_name();
    el.actions().iter().position(|n| n == action || ax_action(n, &role) == action).map(|i| i as i32)
}

fn do_action(el: &Element, action: &str) -> Result<(), Error> {
    let i = action_index(el, action).ok_or(Error::Ax { op: "perform_action", code: -25206 })?;
    match el.call::<_, bool>(ACTION, "DoAction", &(i,)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::Ax { op: "perform_action", code: -25200 }),
        Err(e) => Err(fail("perform_action")(e)),
    }
}

pub fn perform(pid: i32, path: &str, action: &str) -> Result<(), Error> {
    do_action(&resolve(pid, path)?, action)
}

// ---- focus ------------------------------------------------------------------

static FOCUS: Mutex<Option<Element>> = Mutex::new(None);
static FOCUS_WATCH: OnceLock<bool> = OnceLock::new();

/// Follow keyboard focus through AT-SPI focus events (a thread of its own).
fn watch_focus() -> bool {
    *FOCUS_WATCH.get_or_init(|| {
        let Ok(conn) = a11y() else { return false };
        let registry = Element { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/registry".into() };
        // Apps only emit events someone registered for (at-spi2-core ≥ 2.50 takes 3 arguments).
        let ev = "object:state-changed:focused";
        if registry.call::<_, ()>("org.a11y.atspi.Registry", "RegisterEvent", &(ev, Vec::<String>::new(), "")).is_err() {
            let _ = registry.call::<_, ()>("org.a11y.atspi.Registry", "RegisterEvent", &(ev,));
        }
        let Ok(iter) = bus::signals(conn, bus::signal_rule("org.a11y.atspi.Event.Object", "StateChanged"), 64) else { return false };
        std::thread::spawn(move || {
            for msg in iter {
                let Ok(msg) = msg else { continue };
                let h = msg.header();
                let (Some(sender), Some(path)) = (h.sender(), h.path()) else { continue };
                let body = msg.body();
                let Ok((kind, gained)) = body.deserialize::<(String, i32, i32, OwnedVariant)>().map(|(k, d1, _, _)| (k, d1)).or_else(|_| {
                    body.deserialize::<(String, i32, i32, OwnedVariant, HashMap<String, OwnedVariant>)>().map(|(k, d1, _, _, _)| (k, d1))
                }) else {
                    continue;
                };
                if kind == "focused" && gained == 1 {
                    *FOCUS.lock().unwrap() = Some(Element { bus: sender.to_string(), path: path.to_string() });
                }
            }
        });
        true
    })
}

/// The element with keyboard focus, if it belongs to `pid` and still has focus.
fn focused_element(pid: i32) -> Option<Element> {
    if screen::is_protected(pid) {
        return None;
    }
    watch_focus();
    let el = FOCUS.lock().unwrap().clone()?;
    let conn = a11y().ok()?;
    (pid_of_bus(conn, &el.bus) == Some(pid) && el.states() & ST_FOCUSED != 0).then_some(el)
}

/// A password field of the app in front has keyboard focus.
pub fn focused_is_password() -> bool {
    if !is_trusted() {
        return false;
    }
    let Some(front) = screen::desk().ok().and_then(|d| d.active_pid) else { return false };
    focused_element(front).is_some_and(|el| el.role_name() == "password text")
}

/// Insert `text` at the caret of `pid`'s focused editable field, without key
/// events (so an input method can't change it). False if that isn't possible
/// (no such field, a password field, or text with newlines, which need Return).
pub fn insert_into_focused(pid: i32, text: &str) -> bool {
    if text.contains('\n') || !is_trusted() {
        return false;
    }
    let Some(el) = focused_element(pid) else { return false };
    let Ok(info) = read_info(&el) else { return false };
    if !info.has(EDITABLE) || info.states & ST_EDITABLE == 0 || info.role == "password text" {
        return false;
    }
    // Typing replaces selected text, but InsertText ignores the selection: with
    // a focused address bar's URL all selected, the typed address was appended to
    // it. Delete the selection first and insert where it started.
    let mut caret: Option<i32> = None;
    let sels: i32 = el.call(TEXT, "GetNSelections", &()).unwrap_or(0);
    for i in (0..sels).rev() {
        let Ok((a, b)) = el.call::<_, (i32, i32)>(TEXT, "GetSelection", &(i,)) else { continue };
        let (a, b) = (a.min(b), a.max(b));
        if a < b {
            if !el.call::<_, bool>(EDITABLE, "DeleteText", &(a, b)).unwrap_or(false) {
                return false;
            }
            caret = Some(a);
        }
    }
    let before: i32 = el.prop(TEXT, "CharacterCount").unwrap_or(-1);
    let caret: i32 = caret.or_else(|| el.prop(TEXT, "CaretOffset").ok()).unwrap_or(before.max(0));
    let n = text.chars().count() as i32;
    if !el.call::<_, bool>(EDITABLE, "InsertText", &(caret, text, n)).unwrap_or(false) {
        return false;
    }
    // The field said yes. Answering false now makes the caller type the text
    // again as keys, so only do that when the field plainly didn't change.
    // Don't demand `before + n`: Firefox updates the accessible text a moment
    // after the edit, and a web editor's placeholder or wrapper (a chat
    // app's composer) moves the count by other than `n`. Both typed every message twice.
    let t = Instant::now();
    loop {
        let after: i32 = el.prop(TEXT, "CharacterCount").unwrap_or(-1);
        if n == 0 || before < 0 || after < 0 || after != before {
            return true;
        }
        if el.call::<_, String>(TEXT, "GetText", &(0i32, -1i32)).is_ok_and(|t| t.contains(text)) {
            return true;
        }
        if t.elapsed() > Duration::from_millis(1000) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- hit testing --------------------------------------------------------------

/// The deepest accessible at global point (x, y) in `pid`'s window there, and that window's origin.
fn element_at(pid: i32, x: f64, y: f64) -> Option<(Element, (f64, f64))> {
    let d = screen::desk().ok()?;
    // Like macOS's per-app hit test: the app's own front-most window at the
    // point, even if another app's window covers it.
    let win = d.windows.iter().filter(|w| w.pid == pid && w.exact).find(|w| w.contains(x, y))?;
    let app = app_of(pid).ok()?;
    let (top, origin) = app.children().into_iter().find_map(|t| {
        let info = read_info(&t).ok()?;
        (window_in(&d.windows, pid, &info)?.key == win.key).then(|| (t, win.origin(info.extents)))
    })?;
    Some((hit_test(top, x - origin.0, y - origin.1), origin))
}

fn hit_test(mut el: Element, x: f64, y: f64) -> Element {
    let (lx, ly) = (x as i32, y as i32);
    for _ in 0..40 {
        let hit: Option<Element> = el
            .call::<_, (String, OwnedObjectPath)>(COMPONENT, "GetAccessibleAtPoint", &(lx, ly, COORD_WINDOW))
            .ok()
            .and_then(Element::from_ref);
        match hit {
            Some(h) if h != el => el = h,
            _ => break,
        }
    }
    el
}

/// What a click at global point (x, y) finds: the hit element or one of its
/// near ancestors that can be pressed or typed into (`cube_frame::ax::climb`).
fn targets_at(pid: i32, x: f64, y: f64, want: Want) -> ClickTargets<Element> {
    let hit = element_at(pid, x, y);
    let origin = hit.as_ref().map(|(_, o)| *o);
    let read = |el: &Element| Some(to_node(&read_info(el).ok()?, "hit".into(), origin, &el.parent_role()));
    climb(hit.map(|(el, _)| el), (x, y), want, read, |el| el.parent())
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

const CHROME_ROLES: [&str; 3] = ["AXToolbar", "AXTabGroup", "AXMenuBar"];

/// Resolve the application's windows and common ancestors once per
/// observation. Actual clicks still use fresh, independent hit tests.
pub struct ChromeMap {
    windows: Vec<Win>,
    tops: Vec<(String, (f64, f64), Element)>,
    known: HashMap<Element, bool>,
}

impl ChromeMap {
    pub fn new(pid: i32) -> Self {
        let windows: Vec<_> = screen::desk().map(|d| {
            d.windows.into_iter().filter(|w| w.pid == pid && w.exact).collect()
        }).unwrap_or_default();
        let mut tops = vec![];
        if !windows.is_empty() && let Ok(app) = app_of(pid) {
            for top in app.children() {
                if let Some(info) = read_info(&top).ok()
                    && let Some(w) = window_in(&windows, pid, &info)
                {
                    tops.push((w.key.clone(), w.origin(info.extents), top));
                }
            }
        }
        Self { windows, tops, known: HashMap::new() }
    }

    pub fn at(&mut self, x: f64, y: f64) -> Option<bool> {
        let win = self.windows.iter().find(|w| w.contains(x, y))?;
        let (_, origin, top) = self.tops.iter().find(|(key, _, _)| *key == win.key)?;
        let el = hit_test(top.clone(), x - origin.0, y - origin.1);
        self.classify(el, 24)
    }

    fn classify(&mut self, el: Element, remaining: usize) -> Option<bool> {
        if remaining == 0 {
            return None;
        }
        if let Some(&known) = self.known.get(&el) {
            return Some(known);
        }
        let (role, sub) = ax_role(&el.role_name(), 0, "");
        let chrome = match role.as_str() {
            "AXWebArea" | "AXWindow" | "AXApplication" => false,
            r if CHROME_ROLES.contains(&r) || sub.as_deref() == Some("AXTabButton") => true,
            _ => self.classify(el.parent()?, remaining - 1)?,
        };
        self.known.insert(el, chrome);
        Some(chrome)
    }
}

/// Visible, enabled, labelled controls inside `bounds` (global), in tree
/// order, at most `max`. Text inputs are kept even without a label.
pub fn controls_in(pid: i32, bounds: Rect, max: usize) -> Controls {
    let opts = WalkOptions { max_depth: 40, max_nodes: 2500, include_menus: false, timeout: Duration::from_millis(250) };
    let Ok(snap) = snapshot(pid, &opts) else { return Controls::default() };
    snap.for_look(bounds, max, |n| CHROME_ROLES.contains(&n.role.as_str()) || n.subrole.as_deref() == Some("AXTabButton"))
}

/// The text input under global point (x, y), if any.
pub fn text_input_at(pid: i32, x: f64, y: f64) -> Option<(Element, Node)> {
    targets_at(pid, x, y, Want::FIELD).field
}

/// Give `el` keyboard focus; true if it has it now.
pub fn focus_element(el: &Element) -> bool {
    el.call::<_, bool>(COMPONENT, "GrabFocus", &()).unwrap_or(false) && {
        std::thread::sleep(Duration::from_millis(30));
        is_focused(el)
    }
}

pub fn is_focused(el: &Element) -> bool {
    el.states() & ST_FOCUSED != 0
}

// ---- menus --------------------------------------------------------------------

/// A menu bar command, ready to press.
pub struct MenuItem {
    /// "File > Export > PDF…"
    pub path: String,
    pub enabled: bool,
    /// The shortcut's key, lowercase ("s"), if it has one.
    pub cmd_char: Option<String>,
    /// Modifiers in macOS's AXMenuItemCmdModifiers bits, with Ctrl as the
    /// primary modifier: 1 shift, 2 alt, 4 super, 8 no Ctrl.
    pub cmd_mods: i64,
    el: Element,
}

/// Parse a toolkit key binding: Qt "Ctrl+Shift+S", GTK "<Control><Shift>s".
fn parse_binding(b: &str) -> Option<(String, i64)> {
    let b = b.trim();
    if b.is_empty() {
        return None;
    }
    let lower = b.to_lowercase();
    let (mods, key): (Vec<String>, String) = if lower.starts_with('<') {
        let key = lower.rsplit('>').next().unwrap_or("").to_string();
        (lower.split('>').filter_map(|p| p.strip_prefix('<').map(str::to_string)).collect(), key)
    } else {
        let parts: Vec<&str> = lower.split('+').collect();
        let (last, rest) = parts.split_last()?;
        // "Ctrl++" splits into ["ctrl", "", ""]
        let key = if last.is_empty() { "+".to_string() } else { last.to_string() };
        (rest.iter().filter(|p| !p.is_empty()).map(|p| p.to_string()).collect(), key)
    };
    let has = |names: &[&str]| mods.iter().any(|m| names.contains(&m.as_str()));
    let mut bits = 0;
    if has(&["shift"]) {
        bits |= 1;
    }
    if has(&["alt", "mod1"]) {
        bits |= 2;
    }
    if has(&["meta", "super", "mod4"]) {
        bits |= 4;
    }
    if !has(&["ctrl", "control", "primary"]) {
        bits |= 8;
    }
    (!key.is_empty()).then_some((key, bits))
}

pub fn menu_items(pid: i32) -> Vec<MenuItem> {
    let Ok(app) = app_of(pid) else { return vec![] };
    // The active top-level's menu bar (else the first one found).
    let tops = app.children();
    let active = tops.iter().find(|t| t.states() & ST_ACTIVE != 0).cloned();
    let order: Vec<Element> = active.into_iter().chain(tops).collect();
    fn find_bar(el: &Element, depth: usize) -> Option<Element> {
        if depth > 6 {
            return None;
        }
        el.children().into_iter().find_map(|c| if c.role_name() == "menu bar" { Some(c) } else { find_bar(&c, depth + 1) })
    }
    let Some(bar) = order.iter().find_map(|t| find_bar(t, 0)) else { return vec![] };
    let mut out = vec![];
    fn go(el: &Element, crumbs: &mut Vec<String>, depth: usize, out: &mut Vec<MenuItem>) {
        for c in el.children() {
            let Ok(info) = read_info(&c) else { continue };
            match info.role.as_str() {
                "menu" | "popup menu" if depth < 6 => go(&c, crumbs, depth + 1, out),
                "menu item" | "check menu item" | "radio menu item" | "menu" => {
                    let title = info.name.trim().to_string();
                    if title.is_empty() {
                        continue;
                    }
                    let has_submenu = c.children().iter().any(|k| matches!(k.role_name().as_str(), "menu" | "popup menu"));
                    if has_submenu && depth < 6 {
                        crumbs.push(title);
                        go(&c, crumbs, depth + 1, out);
                        crumbs.pop();
                    } else if !has_submenu {
                        let binding = (!info.actions.is_empty())
                            .then(|| c.call::<_, String>(ACTION, "GetKeyBinding", &(0i32,)).ok())
                            .flatten()
                            .and_then(|k| parse_binding(&k));
                        out.push(MenuItem {
                            path: [crumbs.as_slice(), &[title]].concat().join(" > "),
                            enabled: info.states & (ST_ENABLED | ST_SENSITIVE) != 0,
                            cmd_char: binding.as_ref().map(|(k, _)| k.clone()),
                            cmd_mods: binding.map(|(_, m)| m).unwrap_or(8),
                            el: c,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    go(&bar, &mut vec![], 0, &mut out);
    out
}

impl MenuItem {
    pub fn press(&self) -> Result<(), Error> {
        do_action(&self.el, "AXPress")
    }
    /// AT-SPI can press the resolved item without switching focus.
    pub fn press_active(&self, _pid: i32) -> Result<(), String> {
        self.press().map_err(|e| e.to_string())
    }
    /// Does this command's shortcut equal Ctrl+`key` with these extra
    /// modifiers (`option` = Alt, `control` = Super)?
    pub fn has_shortcut(&self, key: &str, shift: bool, option: bool, control: bool) -> bool {
        let Some(c) = self.cmd_char.as_deref() else { return false };
        let m = self.cmd_mods;
        m & 8 == 0 && c == key && (m & 1 != 0) == shift && (m & 2 != 0) == option && (m & 4 != 0) == control
    }
}

/// Find a menu command by "Menu > Item" path (case-insensitive, trailing
/// "…" ignored), or by its last part alone when that is unique.
pub fn find_menu<'a>(items: &'a [MenuItem], want: &str) -> Option<&'a MenuItem> {
    let norm = |s: &str| s.split('>').map(|p| p.trim().trim_end_matches('…').trim_end_matches("...").replace('&', "").to_lowercase()).collect::<Vec<_>>();
    let w = norm(want);
    if let Some(i) = items.iter().find(|i| norm(&i.path) == w) {
        return Some(i);
    }
    let last: Vec<&MenuItem> = items.iter().filter(|i| norm(&i.path).last() == w.last()).collect();
    (last.len() == 1).then(|| last[0])
}

/// Press a menu command. AT-SPI actions reach Qt/GTK menus in the background,
/// so (unlike macOS) no focus borrowing is needed. Returns (path, 0).
pub fn press_menu_active(pid: i32, path: &str) -> Result<(String, u128), String> {
    let items = menu_items(pid);
    let item = find_menu(&items, path).ok_or_else(|| format!("no menu command {path:?}"))?;
    item.press().map_err(|e| e.to_string())?;
    Ok((item.path.clone(), 0))
}

// ---- app and window focus (through the desktop route) -------------------------

/// The pid of the active window.
pub fn frontmost_pid() -> Result<i32, Error> {
    screen::desk().ok().and_then(|d| d.active_pid).ok_or(Error::Ax { op: "active window", code: -25212 })
}

/// Chromium/Electron expose web content only when started with accessibility
/// on (or `--force-renderer-accessibility`); there's nothing to wake later.
pub fn wake_web_accessibility(_pid: i32) -> (bool, bool) {
    (false, false)
}

pub fn activate(pid: i32) -> bool {
    desk::activate(pid, None)
}

pub fn set_frontmost(pid: i32, front: bool) -> Result<(), Error> {
    if !front || activate(pid) { Ok(()) } else { Err(Error::Ax { op: "activate window", code: -25200 }) }
}

fn wait_frontmost(pid: i32, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        screen::invalidate();
        if frontmost_pid().ok() == Some(pid) {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Run `f`, then give focus back to whoever had it before.
pub fn keep_focus<T>(f: impl FnOnce() -> T) -> T {
    let prev = frontmost_pid().ok();
    let out = f();
    screen::invalidate();
    if let Some(p) = prev
        && frontmost_pid().ok() != Some(p)
    {
        std::thread::sleep(Duration::from_millis(40));
        activate(p);
    }
    out
}

/// Raise (activate) `win`, found by its pid and client area.
pub fn raise_window(win: &cube_frame::WindowInfo) -> Result<(), Error> {
    if desk::activate(win.pid, Some(win.bounds)) { Ok(()) } else { Err(Error::NoSuchPath("window with matching frame".into())) }
}

/// The client area of `pid`'s active (else front-most) window.
pub fn main_window_frame(pid: i32) -> Option<Rect> {
    let d = screen::desk().ok()?;
    let mine = d.windows.iter().filter(|w| w.pid == pid);
    let w = mine.clone().find(|w| w.active).or_else(|| mine.clone().next())?;
    Some(w.rect())
}

/// Bring `pid`'s window to the front and wait until it is.
pub fn bring_to_front(pid: i32) -> bool {
    if frontmost_pid().ok() == Some(pid) {
        return true;
    }
    activate(pid);
    let ok = wait_frontmost(pid, Duration::from_millis(1500));
    if ok {
        std::thread::sleep(Duration::from_millis(300));
    }
    ok
}

static NAMES: Mutex<Option<HashMap<i32, String>>> = Mutex::new(None);

/// The app whose window is on top at global point (x, y); None when the
/// route can't tell (screen mode on generic Wayland).
pub fn app_at(x: f64, y: f64) -> Option<i32> {
    crate::screen::topmost_at(x, y).map(|w| w.pid).filter(|p| *p != crate::desk::UNKNOWN_PID)
}

/// A running app with a window, by display name, window class or process
/// name (case-insensitive).
pub fn pid_for_app(name: &str) -> Option<i32> {
    let want = name.to_lowercase();
    screen::windows().into_iter().map(|w| w.pid).find(|p| {
        app_name(*p).is_some_and(|n| n.to_lowercase() == want)
            || std::fs::read_to_string(format!("/proc/{p}/comm")).is_ok_and(|c| c.trim().to_lowercase() == want)
    })
}

/// The app's display name: its desktop file's Name, else its window class, else the process name.
pub fn app_name(pid: i32) -> Option<String> {
    if pid == UNKNOWN_PID {
        return Some("the app in front".into());
    }
    if let Some(n) = NAMES.lock().unwrap().as_ref().and_then(|m| m.get(&pid)) {
        return Some(n.clone());
    }
    let d = screen::desk().ok();
    let w = d.as_ref().and_then(|d| d.windows.iter().find(|w| w.pid == pid));
    let name = w
        .and_then(|w| desktop_name(&w.desktop).or_else(|| desktop_name(&w.class)))
        .or_else(|| w.map(|w| w.class.clone()).filter(|c| !c.is_empty()))
        .or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|s| s.trim().to_string()))?;
    NAMES.lock().unwrap().get_or_insert_with(HashMap::new).insert(pid, name.clone());
    Some(name)
}

/// Where desktop files are: the user's, Snap's, Flatpak's, then `$XDG_DATA_DIRS`.
fn app_dirs(home: std::path::PathBuf) -> Vec<std::path::PathBuf> {
    let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![home.join(".local/share/applications"), "/var/lib/snapd/desktop/applications".into(), "/var/lib/flatpak/exports/share/applications".into()];
    dirs.extend(data_dirs.split(':').map(|d| std::path::PathBuf::from(d).join("applications")));
    dirs
}

/// `Name=` from a desktop file by id, in the usual application directories.
fn desktop_name(id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from)?;
    let file = format!("{}.desktop", id.trim_end_matches(".desktop"));
    for d in app_dirs(home) {
        if let Ok(text) = std::fs::read_to_string(d.join(&file)) {
            let mut in_entry = false;
            for l in text.lines() {
                let l = l.trim();
                if l.starts_with('[') {
                    in_entry = l == "[Desktop Entry]";
                } else if in_entry && let Some(n) = l.strip_prefix("Name=") {
                    return Some(n.trim().to_string());
                }
            }
        }
    }
    None
}

/// Find an installed app by its display name (or desktop id) and launch it.
pub fn open_app(name: &str) -> Result<(), String> {
    let want = name.trim().to_lowercase();
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let id = app_dirs(home)
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|rd| rd.flatten())
        .find_map(|e| {
            let file = e.file_name().to_string_lossy().to_string();
            let id = file.strip_suffix(".desktop")?;
            let by_id = id.to_lowercase() == want || id.to_lowercase().rsplit('.').next() == Some(want.as_str());
            (by_id || desktop_name(id).is_some_and(|n| n.to_lowercase() == want)).then(|| id.to_string())
        })
        .ok_or_else(|| format!("no installed app named {name:?}"))?;
    let ok = std::process::Command::new("gtk-launch")
        .arg(&id)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if ok { Ok(()) } else { Err(format!("couldn't launch {id}")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_toggles_and_unavailable_states_are_unknown() {
        assert_eq!(control_state(ST_CHECKABLE | ST_CHECKED), Some(ControlState::On));
        assert_eq!(control_state(ST_CHECKABLE), Some(ControlState::Off));
        assert_eq!(control_state(ST_CHECKABLE | ST_INDETERMINATE), None);
        assert_eq!(control_state(ST_EXPANDABLE), Some(ControlState::Collapsed));
        assert_eq!(control_state(ST_EXPANDABLE | ST_EXPANDED), Some(ControlState::Expanded));
        assert_eq!(control_state(ST_SELECTED), Some(ControlState::Selected));
        assert_eq!(control_state(0), None);
    }

    #[test]
    fn roles_map_to_ax() {
        assert_eq!(ax_role("button", 0, "").0, "AXButton");
        assert_eq!(ax_role("menu item", 0, "menu bar").0, "AXMenuBarItem");
        assert_eq!(ax_role("menu item", 0, "popup menu").0, "AXMenuItem");
        assert_eq!(ax_role("page tab", 0, ""), ("AXRadioButton".into(), Some("AXTabButton".into())));
        assert_eq!(ax_role("text", ST_EDITABLE, "").0, "AXTextField");
        assert_eq!(ax_role("text", ST_EDITABLE | ST_MULTI_LINE, "").0, "AXTextArea");
        assert_eq!(ax_role("text", 0, "").0, "AXStaticText", "read-only text is static");
        assert_eq!(ax_role("combo box", 0, "").0, "AXPopUpButton");
        assert_eq!(ax_role("document web", 0, "").0, "AXWebArea");
        assert_eq!(ax_role("frame", 0, "").0, "AXWindow");
        assert_eq!(ax_role("color chooser", 0, ""), ("AXWindow".into(), Some("AXDialog".into())));
        assert_eq!(ax_role("rating widget", 0, "").0, "AXRatingWidget");
    }

    #[test]
    fn actions_map_to_ax() {
        assert_eq!(ax_action("Press", "button"), "AXPress");
        assert_eq!(ax_action("doDefault", "push button"), "AXPress");
        assert_eq!(ax_action("doDefault", "panel"), "Custom:doDefault", "Chromium puts doDefault on everything");
        assert_eq!(ax_action("SetFocus", "button"), "Custom:SetFocus");
        assert_eq!(ax_action("showContextMenu", "panel"), "AXShowMenu");
    }

    #[test]
    fn bindings_parse() {
        assert_eq!(parse_binding("Ctrl+Q"), Some(("q".into(), 0)));
        assert_eq!(parse_binding("Ctrl+Shift+S"), Some(("s".into(), 1)));
        assert_eq!(parse_binding("<Control><Shift>s"), Some(("s".into(), 1)));
        assert_eq!(parse_binding("<Primary>z"), Some(("z".into(), 0)));
        assert_eq!(parse_binding("F5"), Some(("f5".into(), 8)), "no Ctrl");
        assert_eq!(parse_binding("Ctrl++"), Some(("+".into(), 0)));
        assert_eq!(parse_binding(""), None);
    }

    #[test]
    fn menu_shortcuts_match() {
        let el = Element { bus: String::new(), path: String::new() };
        let item = MenuItem { path: "File > Save As…".into(), enabled: true, cmd_char: Some("s".into()), cmd_mods: 1, el };
        assert!(item.has_shortcut("s", true, false, false));
        assert!(!item.has_shortcut("s", false, false, false));
        let items = vec![item];
        assert!(find_menu(&items, "file > save as").is_some());
        assert!(find_menu(&items, "Save As...").is_some());
    }
}
