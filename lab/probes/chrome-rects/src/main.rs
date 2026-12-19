//! Lab 38: can the control walk Cube already does for each look tell
//! toolbars from content, instead of one hit test per OCR text?
//! For a pid's front window, ask today's `ChromeMap::at` about a grid of
//! points, then the same with the shortcut: a point outside every toolbar,
//! tab strip and menu bar the walk found is content without asking.
//! Usage: chrome-rects PID [STEP_PX] [click]
//! With `click`: does one climb for a click (`ax::click_targets`) answer as
//! `pressable_at` and `text_input_at` do, one after the other?
use std::time::{Duration, Instant};

use cube_linux::ax::{self, Node, WalkOptions};
use cube_linux::screen;

fn is_chrome(n: &Node) -> bool {
    ["AXToolbar", "AXTabGroup", "AXMenuBar"].contains(&n.role.as_str()) || n.subrole.as_deref() == Some("AXTabButton")
}

fn chrome_frames(n: &Node, out: &mut Vec<Option<ax::Rect>>) {
    if is_chrome(n) {
        out.push(n.frame);
    }
    n.children.iter().for_each(|c| chrome_frames(c, out));
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pid: i32 = args[1].parse().unwrap();
    let step: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let win = screen::front_window(pid).expect("no window");
    let b = win.bounds;
    if args.get(3).map(String::as_str) == Some("click") {
        return clicks(pid, b, step);
    }
    let opts = WalkOptions { max_depth: 40, max_nodes: 2500, include_menus: false, timeout: Duration::from_millis(250) };
    let t = Instant::now();
    let snap = ax::snapshot(pid, &opts).expect("walk");
    let walk_ms = t.elapsed().as_millis();
    let mut frames = vec![];
    chrome_frames(&snap.root, &mut frames);
    let frameless = frames.iter().filter(|f| f.is_none()).count();
    let rects: Vec<ax::Rect> = frames.into_iter().flatten().collect();
    println!("window {:?} {:?}", win.title, b);
    println!("walk {walk_ms} ms, {} nodes, truncated {}, chrome nodes {} ({} without a frame)", snap.nodes_visited, snap.truncated, rects.len() + frameless, frameless);
    for r in &rects {
        println!("  chrome {:.0},{:.0} {:.0}x{:.0}", r.x, r.y, r.w, r.h);
    }
    let mut pts = vec![];
    let mut y = b.y + step / 2.0;
    while y < b.y + b.h {
        let mut x = b.x + step / 2.0;
        while x < b.x + b.w {
            pts.push((x, y));
            x += step;
        }
        y += step;
    }
    // Today: every point is asked.
    let mut map = ax::ChromeMap::new(pid);
    let t = Instant::now();
    let old: Vec<bool> = pts.iter().map(|&(x, y)| map.at(x, y) == Some(true)).collect();
    let old_ms = t.elapsed().as_millis();
    // Shortcut: only points inside a chrome rect are asked.
    let mut map = ax::ChromeMap::new(pid);
    let t = Instant::now();
    let mut asked = 0;
    let new: Vec<bool> = pts
        .iter()
        .map(|&(x, y)| {
            if !rects.iter().any(|r| r.contains(x, y)) {
                return false;
            }
            asked += 1;
            map.at(x, y) == Some(true)
        })
        .collect();
    let new_ms = t.elapsed().as_millis();
    let chrome = old.iter().filter(|c| **c).count();
    let differ: Vec<_> = pts.iter().zip(old.iter().zip(&new)).filter(|(_, (a, b))| a != b).map(|(p, (a, _))| (p, *a)).collect();
    println!("{} points: chrome by hit test {chrome}; today {old_ms} ms, shortcut {new_ms} ms asking {asked}; differ {}", pts.len(), differ.len());
    for (p, was) in differ.iter().take(20) {
        println!("  ({:.0},{:.0}) hit test said {}", p.0, p.1, if *was { "chrome" } else { "content" });
    }
}

fn clicks(pid: i32, b: ax::Rect, step: f64) {
    let (mut n, mut differ, mut presses, mut fields) = (0, 0, 0, 0);
    let (mut one, mut two) = (Duration::ZERO, Duration::ZERO);
    let label = |h: &Option<(ax::Element, Node)>| h.as_ref().map(|(_, n)| (n.role.clone(), n.label().map(str::to_string), n.frame.map(|f| (f.x as i64, f.y as i64))));
    let mut y = b.y + step / 2.0;
    while y < b.y + b.h {
        let mut x = b.x + step / 2.0;
        while x < b.x + b.w {
            let t = Instant::now();
            let both = ax::click_targets(pid, x, y);
            one += t.elapsed();
            let t = Instant::now();
            let (p, f) = (ax::pressable_at(pid, x, y), ax::text_input_at(pid, x, y));
            two += t.elapsed();
            n += 1;
            presses += usize::from(p.is_some());
            fields += usize::from(f.is_some());
            if label(&both.press) != label(&p) || label(&both.field) != label(&f) {
                differ += 1;
                println!("  ({x:.0},{y:.0}) one climb {:?} {:?}; two {:?} {:?}", label(&both.press), label(&both.field), label(&p), label(&f));
            }
            x += step;
        }
        y += step;
    }
    println!("{n} points: {presses} pressable, {fields} text inputs; one climb {} ms, two {} ms; differ {differ}", one.as_millis(), two.as_millis());
}
