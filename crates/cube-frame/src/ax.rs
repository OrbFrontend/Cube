//! The accessibility tree as every platform reports it: roles, actions and
//! subroles use macOS AX names (AXButton, AXPress, …), so cube-cli reads one
//! vocabulary. cube-linux maps AT-SPI onto it, cube-windows UI Automation.

use std::time::Duration;

use serde::Serialize;

use crate::Rect;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Node {
    pub path: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Global coordinates; None when the element isn't showing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Rect>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ControlState>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub struct WalkOptions {
    pub max_depth: usize,
    pub max_nodes: usize,
    /// Descend into the menu bar (large and mostly closed menus).
    pub include_menus: bool,
    /// Per-call timeout so a hung app cannot hang us.
    pub timeout: Duration,
}

impl WalkOptions {
    /// One look's walk: a tight budget.
    pub const LOOK: Self = Self { max_depth: 40, max_nodes: 2500, include_menus: false, timeout: Duration::from_millis(250) };
}

impl Default for WalkOptions {
    fn default() -> Self {
        Self { max_depth: 60, max_nodes: 5000, include_menus: false, timeout: Duration::from_secs(1) }
    }
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub pid: i32,
    pub nodes_visited: usize,
    pub truncated: bool,
    pub elapsed_ms: u128,
    pub root: Node,
}

/// One known state worth showing alongside the control's name. Mixed
/// toggles and missing properties have no state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlState {
    On,
    Off,
    Selected,
    Expanded,
    Collapsed,
}

impl ControlState {
    pub fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Selected => "selected",
            Self::Expanded => "expanded",
            Self::Collapsed => "collapsed",
        }
    }
}

/// A labelled control of one window, for offering to the model next to the
/// OCR text (icon buttons, empty text fields: things OCR can't see).
#[derive(Debug, Clone)]
pub struct Control {
    /// Short role, e.g. "button", "textfield", "checkbox".
    pub role: String,
    pub label: String,
    pub state: Option<ControlState>,
    /// Nearest named container, for display only.
    pub parent: Option<String>,
    /// Global points.
    pub frame: Rect,
    /// Inside a toolbar, tab strip or menu bar (app UI, not content).
    pub chrome: bool,
}

/// What one look's walk gives: the controls to offer, and where the app's
/// toolbars, tab strips and menu bars are (global points).
#[derive(Debug, Clone, Default)]
pub struct Controls {
    pub list: Vec<Control>,
    /// The frames of every node in such a subtree, the subtree's own included
    /// (a child may reach past its parent). None when the walk failed or was
    /// cut short and may have missed some: then nothing is known to be content.
    pub chrome: Option<Vec<Rect>>,
}

/// The element that has the keyboard, as read at one moment.
#[derive(Debug, Clone)]
pub struct Focused {
    /// Equal for the same element of an app; pages recreate theirs.
    pub id: u64,
    pub node: Node,
}

impl Focused {
    pub fn new(handle: impl std::hash::Hash, node: Node) -> Self {
        use std::hash::BuildHasher;
        Self { id: std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default().hash_one(handle), node }
    }

    /// Whether `now` is plainly another field than this one was: another
    /// element in another place. Not one that covers the old one (a
    /// spreadsheet edits a cell in a box on top of it), nor the same control
    /// recreated elsewhere, nor an entry of a list (suggestions take the focus
    /// while you type in their field). Without both places, it can't tell.
    pub fn left_for(&self, now: &Focused) -> bool {
        let (Some(a), Some(b)) = (self.node.frame, now.node.frame) else { return false };
        let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
        let name = |n: &Node| n.title.clone().or_else(|| n.description.clone());
        let recreated = self.node.role == now.node.role && name(&self.node).is_some() && name(&self.node) == name(&now.node);
        let entry = |n: &Node| matches!(n.role.as_str(), "AXRow" | "AXCell" | "AXMenuItem" | "AXStaticText" | "AXList" | "AXMenu");
        self.id != now.id && apart && !recreated && !entry(&self.node) && !entry(&now.node)
    }
}

/// The controls and pressable or typable elements one hit test finds at a
/// point, for a click: `E` is the platform's element handle.
pub struct ClickTargets<E> {
    /// The hit test found an element of the app at the point.
    pub landed: bool,
    pub press: Option<(E, Node)>,
    pub field: Option<(E, Node)>,
}

impl<E> Default for ClickTargets<E> {
    fn default() -> Self {
        Self { landed: false, press: None, field: None }
    }
}

/// Roles that tier 1 may press on behalf of a coordinate click. Generic
/// containers (AXGroup, AXWebArea, AXImage…) are excluded on purpose: Chromium
/// gives them AXPress too, and pressing one would act on its centre, not the
/// point the model chose.
pub const PRESS_ROLES: [&str; 9] = [
    "AXButton", "AXMenuItem", "AXMenuBarItem", "AXCheckBox", "AXRadioButton", "AXLink", "AXPopUpButton",
    "AXMenuButton", "AXDisclosureTriangle",
];

/// At most `max` characters of `s`, and "…" when there are more.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max { s.chars().take(max).collect::<String>() + "…" } else { s.to_string() }
}

/// A slider's value, without a needless ".0".
pub fn number(v: f64) -> String {
    if v.fract() == 0.0 { format!("{}", v as i64) } else { format!("{v}") }
}

/// Whether the subtree under such a node is application *chrome* (tabs,
/// toolbars, title bar), as opposed to the content the user is working with.
pub fn is_chrome(role: &str, subrole: Option<&str>) -> bool {
    matches!(role, "AXToolbar" | "AXTabGroup" | "AXMenuBar") || matches!(subrole, Some("AXTabButton" | "AXTitleBar"))
}

/// A shortcut's modifiers in macOS's AXMenuItemCmdModifiers bits, with Ctrl as
/// the primary modifier: 1 shift, 2 alt, 4 the logo key, 8 no Ctrl.
pub fn shortcut_bits(mods: &[&str]) -> i64 {
    let has = |names: &[&str]| i64::from(mods.iter().any(|m| names.contains(m)));
    has(&["shift"]) | has(&["alt", "mod1"]) << 1 | has(&["meta", "super", "mod4", "win", "windows"]) << 2
        | (1 - has(&["ctrl", "control", "primary", "strg"])) << 3
}

/// Does a menu item's shortcut (its key, and `shortcut_bits`) equal the primary
/// modifier with `key` (lowercase) and these extra ones?
pub fn is_shortcut(cmd_char: Option<&str>, cmd_mods: i64, key: &str, shift: bool, option: bool, control: bool) -> bool {
    cmd_char.is_some_and(|c| c.to_lowercase() == key) && cmd_mods & 15 == i64::from(shift) | i64::from(option) << 1 | i64::from(control) << 2
}

/// "Edit > Find…" as its parts, without case, spacing, "…" and mnemonics.
pub fn menu_path(s: &str) -> Vec<String> {
    s.split('>').map(|p| p.trim().trim_end_matches('…').trim_end_matches("...").replace('&', "").to_lowercase()).collect()
}

/// Find a menu command by "Menu > Item" path (`menu_path`), or by its last
/// part alone when that is unique.
pub fn find_menu<'a, T>(items: &'a [T], path: impl Fn(&T) -> &str, want: &str) -> Option<&'a T> {
    let w = menu_path(want);
    items.iter().find(|i| menu_path(path(i)) == w).or_else(|| {
        let mut last = items.iter().filter(|i| menu_path(path(i)).last() == w.last());
        last.next().filter(|_| last.next().is_none())
    })
}

/// What a hit test climbs from the element at a point for.
#[derive(Clone, Copy)]
pub struct Want {
    pub press: bool,
    pub field: bool,
}

impl Want {
    pub const PRESS: Want = Want { press: true, field: false };
    pub const FIELD: Want = Want { press: false, field: true };
    pub const BOTH: Want = Want { press: true, field: true };
}

/// Climb from the element hit at global point (x, y) through `up` to its
/// first few ancestors (a label inside a button), stopping at the window or
/// a web area, for a pressable control and a text input. Each is the first
/// one found, if enabled. `read` reads an element; `up` gives its parent.
pub fn climb<E: Clone>(
    hit: Option<E>,
    (x, y): (f64, f64),
    want: Want,
    mut read: impl FnMut(&E) -> Option<Node>,
    mut up: impl FnMut(&E) -> Option<E>,
) -> ClickTargets<E> {
    let mut out = ClickTargets { landed: hit.is_some(), ..Default::default() };
    let Some(mut el) = hit else { return out };
    let (mut press, mut field) = (want.press, want.field);
    for _ in 0..4 {
        let Some(node) = read(&el) else { break };
        let enabled = node.enabled != Some(false);
        if press && PRESS_ROLES.contains(&node.role.as_str()) && node.actions.iter().any(|a| a == "AXPress") && node.frame.is_some_and(|f| f.contains(x, y)) {
            press = false;
            out.press = enabled.then(|| (el.clone(), node.clone()));
        } else if field && node.is_text_input() {
            field = false;
            out.field = enabled.then(|| (el.clone(), node.clone()));
        }
        if !press && !field || matches!(node.role.as_str(), "AXWindow" | "AXWebArea" | "AXApplication") {
            break;
        }
        match up(&el) {
            Some(p) => el = p,
            None => break,
        }
    }
    out
}

/// Actions that make an element worth offering to the model. `AXShowMenu` is
/// deliberately absent: Chromium/Electron attach it (and `AXScrollToVisible`)
/// to every node, static text included.
pub const INTERACTIVE_ACTIONS: [&str; 5] = ["AXPress", "AXConfirm", "AXPick", "AXIncrement", "AXOpen"];
/// Roles that are interactive even without one of those actions.
pub const INTERACTIVE_ROLES: [&str; 12] = [
    "AXTextField", "AXTextArea", "AXComboBox", "AXSearchField", "AXSecureTextField", "AXPopUpButton",
    "AXMenuButton", "AXCheckBox", "AXRadioButton", "AXSlider", "AXRow", "AXTab",
];
/// Roles a typed text can go into.
pub const TEXT_INPUT_ROLES: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

impl Node {
    pub fn is_interactive(&self) -> bool {
        self.actions.iter().any(|a| INTERACTIVE_ACTIONS.contains(&a.as_str()))
            || INTERACTIVE_ROLES.contains(&self.role.as_str())
            || self.subrole.as_deref() == Some("AXSearchField")
    }
    /// A field typed text can go into.
    pub fn is_text_input(&self) -> bool {
        TEXT_INPUT_ROLES.contains(&self.role.as_str()) || self.subrole.as_deref() == Some("AXSearchField")
    }
    /// Whether a click on this checkbox, switch, radio button or tab worked,
    /// by its state after it. None: another control, or a state isn't known.
    /// A button that is on or off (a web page's own switch, on Linux) only
    /// counts when it flipped: pages may leave its state as it was.
    pub fn clicked(&self, now: Option<ControlState>) -> Option<bool> {
        use ControlState::{Off, On, Selected};
        match (self.role.as_str(), self.state, now?) {
            ("AXCheckBox" | "AXSwitch", Some(was @ (On | Off)), now @ (On | Off)) => Some(now != was),
            ("AXButton", Some(was @ (On | Off)), now @ (On | Off)) if now != was => Some(true),
            ("AXRadioButton" | "AXTab", _, now @ (On | Off | Selected)) => Some(now != Off),
            _ => None,
        }
    }
    pub fn is_visible(&self) -> bool {
        self.frame.is_some_and(|f| f.w >= 1.0 && f.h >= 1.0)
    }
    pub fn label(&self) -> Option<&str> {
        self.title.as_deref().or(self.description.as_deref()).or(self.value.as_deref())
    }
    /// Depth-first list of visible, interactive nodes.
    pub fn interactive(&self) -> Vec<&Node> {
        fn go<'a>(n: &'a Node, out: &mut Vec<&'a Node>) {
            if n.is_interactive() && n.is_visible() {
                out.push(n);
            }
            n.children.iter().for_each(|c| go(c, out));
        }
        let mut out = vec![];
        go(self, &mut out);
        out
    }
    /// The node at `path` in this subtree (a child's path extends its parent's).
    pub fn find_path_mut(&mut self, path: &str) -> Option<&mut Node> {
        if self.path == path {
            return Some(self);
        }
        let child = self.children.iter_mut().find(|c| path == c.path || path.strip_prefix(c.path.as_str()).is_some_and(|r| r.starts_with('.')))?;
        child.find_path_mut(path)
    }
    pub fn find(&self, pred: impl Fn(&Node) -> bool + Copy) -> Option<&Node> {
        if pred(self) {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(pred))
    }
}

impl Snapshot {
    /// The controls inside `bounds` (`controls_in`) and where the app's
    /// toolbars, tab strips and menu bars are (`Controls::chrome`).
    pub fn for_look(&self, bounds: Rect, max: usize) -> Controls {
        let list = self.controls_in(bounds, max);
        if self.truncated {
            return Controls { list, chrome: None };
        }
        fn go(n: &Node, inside: bool, out: &mut Vec<Rect>) {
            let inside = inside || is_chrome(&n.role, n.subrole.as_deref());
            if inside && let Some(f) = n.frame {
                out.push(f);
            }
            n.children.iter().for_each(|c| go(c, inside, out));
        }
        let mut chrome = vec![];
        go(&self.root, false, &mut chrome);
        Controls { list, chrome: Some(chrome) }
    }

    /// Carry the nearest title down the captured tree. Looking up parents
    /// through the OS would cost a round trip per level per control.
    pub fn controls_in(&self, bounds: Rect, max: usize) -> Vec<Control> {
        let root = self.root.children.iter().find(|n| n.role == "AXWindow" && n.frame.is_some_and(|f| f.approx_eq(&bounds, 2.0))).unwrap_or(&self.root);
        let mut out = vec![];
        fn go(n: &Node, chrome: bool, parent: Option<(&str, usize)>, bounds: Rect, max: usize, out: &mut Vec<Control>) {
            if out.len() >= max {
                return;
            }
            let chrome = chrome || is_chrome(&n.role, n.subrole.as_deref());
            let inside = |f: &Rect| f.w >= 3.0 && f.h >= 3.0 && bounds.contains(f.x + f.w / 2.0, f.y + f.h / 2.0);
            if (n.state.is_some() || n.is_interactive() && n.role != "AXRow") && n.enabled != Some(false)
                && let Some(frame) = n.frame.filter(inside)
            {
                let input = n.is_text_input();
                // A field's contents and a toggle's numeric value aren't names.
                let toggle = matches!(n.state, Some(ControlState::On | ControlState::Off));
                let label = if input || toggle { n.title.as_deref().or(n.description.as_deref()) } else { n.label() };
                let label: String = label.unwrap_or("").trim().chars().take(60).collect();
                if !label.is_empty() || n.role != "AXRow" && (input || toggle) {
                    let role = n.subrole.as_deref().filter(|s| *s == "AXSearchField" || *s == "AXSwitch").unwrap_or(&n.role);
                    let parent = parent.map(|(s, _)| s.chars().take(60).collect());
                    out.push(Control { role: role.trim_start_matches("AX").to_lowercase(), label, state: n.state, parent, frame, chrome });
                }
            }
            let title = match n.role.as_str() {
                "AXWindow" | "AXDialog" | "AXSheet" | "AXGroup" | "AXToolbar" | "AXRow" | "AXList" | "AXTabGroup" =>
                    n.title.iter().chain(&n.description).map(|s| s.trim()).find(|s| !s.is_empty()),
                _ => None,
            };
            let parent = match (title, parent) {
                (Some(s), _) => Some((s, 6)),
                (_, Some((s, left))) if left > 1 => Some((s, left - 1)),
                _ => None,
            };
            for child in &n.children {
                go(child, chrome, parent, bounds, max, out);
            }
        }
        go(root, false, None, bounds, max, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(role: &str, frame: Option<Rect>, children: Vec<Node>) -> Node {
        Node { role: role.into(), frame, children, ..Node::default() }
    }

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_click_flips_a_toggle_and_picks_a_radio_button() {
        use ControlState::{Expanded, Off, On, Selected};
        let was = |role, state| Node { state, ..n(role, None, vec![]) };
        for (role, before, after, want) in [
            ("AXCheckBox", Some(Off), Some(On), Some(true)),
            ("AXCheckBox", Some(On), Some(On), Some(false)),
            ("AXSwitch", Some(On), Some(Off), Some(true)),
            // Mixed, or gone.
            ("AXCheckBox", None, Some(On), None),
            ("AXCheckBox", Some(On), None, None),
            ("AXRadioButton", Some(Off), Some(On), Some(true)),
            ("AXRadioButton", Some(Selected), Some(Selected), Some(true)),
            ("AXRadioButton", Some(Off), Some(Off), Some(false)),
            ("AXTab", None, None, None),
            ("AXTab", None, Some(Expanded), None),
            ("AXButton", Some(Off), Some(Off), None),
            ("AXButton", Some(Off), Some(On), Some(true)),
            ("AXButton", None, Some(On), None),
        ] {
            assert_eq!(was(role, before).clicked(after), want, "{role} {before:?} {after:?}");
        }
    }

    #[test]
    fn another_field_is_another_element_elsewhere() {
        let at = |id: u64, role: &str, name: Option<&str>, x: f64| {
            let node = Node { title: name.map(String::from), ..n(role, Some(r(x, 0.0, 100.0, 20.0)), vec![]) };
            Focused::new(id, node)
        };
        let user = at(1, "AXTextField", Some("User"), 0.0);
        assert!(user.left_for(&at(2, "AXSecureTextField", Some("Password"), 200.0)));
        assert!(user.left_for(&at(2, "AXButton", Some("OK"), 200.0)));
        assert!(at(1, "AXTextField", None, 0.0).left_for(&at(2, "AXTextField", None, 200.0)), "one-time code boxes");
        // The same one, moved; recreated in place or elsewhere; a box on top.
        assert!(!user.left_for(&at(1, "AXTextField", Some("User"), 200.0)));
        assert!(!user.left_for(&at(2, "AXTextField", Some("User"), 200.0)));
        assert!(!user.left_for(&at(2, "AXTextArea", None, 50.0)));
        assert!(!user.left_for(&at(2, "AXRow", Some("Suggestion"), 200.0)));
        // Without a place it can't tell.
        let nowhere = Focused::new(2, n("AXTextField", None, vec![]));
        assert!(!user.left_for(&nowhere) && !nowhere.left_for(&user));
    }

    #[test]
    fn menus_match_by_path_or_unique_last_part_and_by_shortcut() {
        let items = ["File > Save As…", "File > Export > PDF", "Edit > Export > PDF", "Edit > Find && Replace"];
        let find = |want| find_menu(&items, |i| i, want).copied();
        assert_eq!(find("file>save as"), Some(items[0]));
        assert_eq!(find("Save As..."), Some(items[0]));
        assert_eq!((find("PDF"), find("Edit > Export > PDF")), (None, Some(items[2])));
        assert_eq!((shortcut_bits(&["ctrl", "shift"]), shortcut_bits(&["alt", "win"])), (1, 14));
        assert!(is_shortcut(Some("S"), 1, "s", true, false, false) && !is_shortcut(Some("S"), 1, "s", false, false, false));
        assert!(!is_shortcut(Some("s"), 8, "s", false, false, false), "no primary modifier");
    }

    #[test]
    fn chrome_areas_cover_whole_subtrees() {
        let toolbar = n("AXToolbar", None, vec![n("AXButton", Some(r(0.0, 0.0, 30.0, 20.0)), vec![]), n("AXGroup", Some(r(900.0, 0.0, 200.0, 20.0)), vec![])]);
        let page = n("AXWebArea", Some(r(0.0, 20.0, 1000.0, 980.0)), vec![n("AXButton", Some(r(10.0, 30.0, 50.0, 20.0)), vec![])]);
        let window = n("AXWindow", Some(r(0.0, 0.0, 1000.0, 1000.0)), vec![toolbar, page]);
        let mut snap = Snapshot { pid: 1, nodes_visited: 5, truncated: false, elapsed_ms: 0, root: n("AXApplication", None, vec![window]) };
        // The toolbar has no frame of its own; a child reaching past the window still counts.
        let areas = snap.for_look(r(0.0, 0.0, 1000.0, 1000.0), 10).chrome.unwrap();
        assert_eq!(areas, [r(0.0, 0.0, 30.0, 20.0), r(900.0, 0.0, 200.0, 20.0)]);
        snap.truncated = true;
        assert!(snap.for_look(r(0.0, 0.0, 1000.0, 1000.0), 10).chrome.is_none(), "a cut walk knows nothing to be content");
    }

    #[test]
    fn one_climb_finds_a_button_and_a_field() {
        // label → button → text field → group → window, as parent indices.
        let mut button = n("AXButton", Some(r(0.0, 0.0, 10.0, 10.0)), vec![]);
        button.actions = vec!["AXPress".into()];
        let mut far = button.clone();
        far.frame = Some(r(50.0, 50.0, 10.0, 10.0));
        let mut off = n("AXTextField", None, vec![]);
        off.enabled = Some(false);
        let chain = |nodes: Vec<Node>, want| {
            let up = |&i: &usize| (i + 1 < nodes.len()).then_some(i + 1);
            climb(Some(0usize), (5.0, 5.0), want, |&i| Some(nodes[i].clone()), up)
        };
        let both = chain(vec![n("AXStaticText", None, vec![]), button.clone(), n("AXTextField", None, vec![]), n("AXWindow", None, vec![])], Want::BOTH);
        assert!(both.landed);
        assert_eq!(both.press.map(|p| p.0), Some(1));
        assert_eq!(both.field.map(|p| p.0), Some(2));
        // As the single questions: the first match only, no climbing past the window.
        let press = chain(vec![button.clone(), n("AXTextField", None, vec![])], Want::PRESS);
        assert!(press.press.is_some() && press.field.is_none());
        let stop = chain(vec![n("AXWindow", None, vec![]), n("AXTextField", None, vec![])], Want::FIELD);
        assert!(stop.landed && stop.field.is_none());
        // A disabled match is the answer (none), not a reason to climb on;
        // a button whose box misses the point isn't one.
        let disabled = chain(vec![off, n("AXTextField", None, vec![])], Want::FIELD);
        assert!(disabled.field.is_none());
        assert!(chain(vec![far], Want::PRESS).press.is_none());
        let missed: ClickTargets<usize> = climb(None, (0.0, 0.0), Want::BOTH, |_| None, |_| None);
        assert!(!missed.landed);
    }

    #[test]
    fn only_toggles_and_inputs_can_be_unlabelled_controls() {
        let bounds = r(0., 0., 100., 100.);
        let mut row = n("AXRow", Some(bounds), vec![]);
        row.title = Some("Inbox".into());
        let mut selected = row.clone();
        selected.state = Some(ControlState::Selected);
        let unnamed = |role, state| Node { state: Some(state), ..n(role, Some(bounds), vec![]) };
        let root = n("AXWindow", Some(bounds), vec![
            row, selected,
            unnamed("AXRow", ControlState::Selected),
            unnamed("AXRow", ControlState::On),
            unnamed("AXGroup", ControlState::Expanded),
            unnamed("AXCell", ControlState::Collapsed),
            unnamed("AXTab", ControlState::Selected),
            unnamed("AXSwitch", ControlState::Off),
            unnamed("AXTextField", ControlState::Expanded),
        ]);
        let snap = Snapshot { root, pid: 1, nodes_visited: 10, truncated: false, elapsed_ms: 0 };
        let controls = snap.controls_in(bounds, 10);
        assert_eq!(controls.iter().map(|c| c.role.as_str()).collect::<Vec<_>>(), ["row", "switch", "textfield"]);
        assert_eq!(controls[0].label, "Inbox");
        assert_eq!(controls[0].state, Some(ControlState::Selected));
    }

    #[test]
    fn nearest_container_within_six_levels() {
        let bounds = r(0.0, 0.0, 100.0, 100.0);
        let node = |role: &str, title: &str, children| Node { title: Some(title.into()), ..n(role, Some(bounds), children) };
        let field = node("AXTextField", "", vec![]);
        let mut deep = field.clone();
        for _ in 0..6 {
            deep = node("AXGroup", "", vec![deep]);
        }
        let row = node("AXRow", "Project", vec![field.clone(), deep]);
        let root = node("AXWindow", "Settings", vec![row, field]);
        let snap = Snapshot { root, pid: 1, nodes_visited: 11, truncated: false, elapsed_ms: 0 };
        let controls = snap.controls_in(bounds, 10);
        assert_eq!(controls[0].parent.as_deref(), Some("Project"));
        assert_eq!(controls[1].parent, None);
        assert_eq!(controls[2].parent.as_deref(), Some("Settings"));
        assert!(controls.iter().all(|c| c.label.is_empty()));
    }
}
