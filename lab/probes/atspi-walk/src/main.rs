//! Lab 39: where Cube's AT-SPI walk spends its time, and what would cut it.
//! Walks an app's showing tree the way `cube_linux::ax::snapshot` does (the
//! same calls per node, off-screen subtrees skipped, menu bars not entered),
//! timing each kind of call; then the same walk with N threads taking nodes
//! from one queue (calls in flight together on one connection); then the
//! AT-SPI cache's GetItems.
//! Then Cube's walk with its off-screen lookahead (lab 28), the same calls
//! sequentially and in rounds: each node's independent calls sent together
//! (role, state, interfaces, properties; then extents, action count, text or
//! value; then action names, text), siblings read together.
//! Usage: atspi-walk PID [REPEATS]
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

const ACC: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const ACTION: &str = "org.a11y.atspi.Action";
const TEXT: &str = "org.a11y.atspi.Text";
const VALUE: &str = "org.a11y.atspi.Value";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const ST_SHOWING: u64 = 1 << 25;
const ST_VISIBLE: u64 = 1 << 30;
const TEXTISH: [&str; 6] = ["entry", "text", "combo box", "spin button", "editbar", "search box"];

type Times = BTreeMap<&'static str, (u32, Duration)>;

fn call<B, R>(c: &Connection, t: &mut Times, what: &'static str, bus: &str, path: &str, iface: &str, method: &str, body: &B) -> Option<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    let s = Instant::now();
    let r = c.call_method(Some(bus), path, Some(iface), method, body).ok().and_then(|m| m.body().deserialize::<R>().ok());
    let e = t.entry(what).or_default();
    e.0 += 1;
    e.1 += s.elapsed();
    r
}

/// Cube's per-node reads; returns the children to walk (none when not showing).
fn node(c: &Connection, t: &mut Times, bus: &str, path: &str, depth: usize) -> Vec<(String, String)> {
    let role: String = call(c, t, "GetRoleName", bus, path, ACC, "GetRoleName", &()).unwrap_or_default();
    let st: Vec<u32> = call(c, t, "GetState", bus, path, ACC, "GetState", &()).unwrap_or_default();
    let states = st.first().copied().unwrap_or(0) as u64 | (st.get(1).copied().unwrap_or(0) as u64) << 32;
    let ifaces: Vec<String> = call(c, t, "GetInterfaces", bus, path, ACC, "GetInterfaces", &()).unwrap_or_default();
    let _: Option<HashMap<String, OwnedValue>> = call(c, t, "GetAll", bus, path, PROPS, "GetAll", &(ACC,));
    let has = |i: &str| ifaces.iter().any(|x| x == i);
    if has(COMPONENT) {
        let _: Option<(i32, i32, i32, i32)> = call(c, t, "GetExtents", bus, path, COMPONENT, "GetExtents", &(1u32,));
    }
    if has(ACTION) {
        let n: i32 = call::<_, OwnedValue>(c, t, "NActions", bus, path, PROPS, "Get", &(ACTION, "NActions")).and_then(|v| i32::try_from(v).ok()).unwrap_or(0);
        for i in 0..n.clamp(0, 16) {
            let _: Option<String> = call(c, t, "Action.GetName", bus, path, ACTION, "GetName", &(i,));
        }
    }
    if has(TEXT) && TEXTISH.contains(&role.as_str()) {
        let n: i32 = call::<_, OwnedValue>(c, t, "CharacterCount", bus, path, PROPS, "Get", &(TEXT, "CharacterCount")).and_then(|v| i32::try_from(v).ok()).unwrap_or(0);
        if n > 0 {
            let _: Option<String> = call(c, t, "GetText", bus, path, TEXT, "GetText", &(0i32, n.min(160)));
        }
    } else if has(VALUE) {
        let _: Option<OwnedValue> = call(c, t, "CurrentValue", bus, path, PROPS, "Get", &(VALUE, "CurrentValue"));
    }
    if depth >= 40 || role == "menu bar" || (depth >= 1 && states & ST_SHOWING == 0) {
        return vec![];
    }
    let kids: Vec<(String, OwnedObjectPath)> = call(c, t, "GetChildren", bus, path, ACC, "GetChildren", &()).unwrap_or_default();
    kids.into_iter().map(|(b, p)| (b, p.to_string())).collect()
}

fn sequential(c: &Connection, bus: &str) -> (usize, Duration, Times) {
    let mut t = Times::new();
    let s = Instant::now();
    let mut stack = vec![(bus.to_string(), "/org/a11y/atspi/accessible/root".to_string(), 0usize)];
    let mut n = 0;
    while let Some((b, p, d)) = stack.pop() {
        n += 1;
        for (kb, kp) in node(c, &mut t, &b, &p, d).into_iter().rev() {
            stack.push((kb, kp, d + 1));
        }
    }
    (n, s.elapsed(), t)
}

/// `workers` threads share one queue and one connection.
fn parallel(c: &Connection, bus: &str, workers: usize) -> (usize, Duration) {
    struct Q {
        work: VecDeque<(String, String, usize)>,
        busy: usize,
        done: usize,
    }
    let q = Arc::new((Mutex::new(Q { work: VecDeque::from([(bus.to_string(), "/org/a11y/atspi/accessible/root".to_string(), 0)]), busy: 0, done: 0 }), Condvar::new()));
    let s = Instant::now();
    std::thread::scope(|sc| {
        for _ in 0..workers {
            let q = q.clone();
            sc.spawn(move || {
                let mut t = Times::new();
                loop {
                    let item = {
                        let (m, cv) = &*q;
                        let mut g = m.lock().unwrap();
                        loop {
                            if let Some(i) = g.work.pop_front() {
                                g.busy += 1;
                                break Some(i);
                            }
                            if g.busy == 0 {
                                break None;
                            }
                            g = cv.wait(g).unwrap();
                        }
                    };
                    let Some((b, p, d)) = item else {
                        q.1.notify_all();
                        return;
                    };
                    let kids = node(c, &mut t, &b, &p, d);
                    let (m, cv) = &*q;
                    let mut g = m.lock().unwrap();
                    g.work.extend(kids.into_iter().map(|(kb, kp)| (kb, kp, d + 1)));
                    g.busy -= 1;
                    g.done += 1;
                    cv.notify_all();
                }
            });
        }
    });
    let done = q.0.lock().unwrap().done;
    (done, s.elapsed())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let pid: u32 = args[1].parse().unwrap();
    let repeats: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let session = Connection::session().unwrap();
    let addr: String = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).unwrap().body().deserialize().unwrap();
    let c = zbus::blocking::connection::Builder::address(addr.as_str()).unwrap().build().unwrap();
    let apps: Vec<(String, OwnedObjectPath)> = c.call_method(Some("org.a11y.atspi.Registry"), "/org/a11y/atspi/accessible/root", Some(ACC), "GetChildren", &()).unwrap().body().deserialize().unwrap();
    let bus = apps
        .iter()
        .map(|(b, _)| b.clone())
        .find(|b| {
            c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(b.as_str(),))
                .ok()
                .and_then(|m| m.body().deserialize::<u32>().ok())
                == Some(pid)
        })
        .expect("app not on the a11y bus");
    println!("app bus {bus}");
    cube_walk(&c, &bus, repeats);
    for r in 0..repeats {
        let (n, el, t) = sequential(&c, &bus);
        let calls: u32 = t.values().map(|v| v.0).sum();
        println!("sequential: {n} nodes, {calls} calls, {} ms ({:.3} ms a call)", el.as_millis(), el.as_secs_f64() * 1000.0 / calls as f64);
        if r == 0 {
            for (k, (cnt, d)) in &t {
                println!("  {k:16} {cnt:5} calls {:6.1} ms  {:.3} ms each", d.as_secs_f64() * 1000.0, d.as_secs_f64() * 1000.0 / *cnt as f64);
            }
        }
    }
    for w in [1, 2, 4, 8, 16] {
        let mut best = Duration::MAX;
        let mut n = 0;
        for _ in 0..repeats {
            let (k, el) = parallel(&c, &bus, w);
            n = k;
            best = best.min(el);
        }
        println!("{w:2} workers: {n} nodes, best {} ms", best.as_millis());
    }
    let s = Instant::now();
    match c.call_method(Some(bus.as_str()), "/org/a11y/atspi/cache", Some("org.a11y.atspi.Cache"), "GetItems", &()) {
        Ok(m) => {
            let size = m.body().len();
            println!("Cache.GetItems: {} ms, {size} bytes, signature {:?}", s.elapsed().as_millis(), m.body().signature());
        }
        Err(e) => println!("Cache.GetItems: {e}"),
    }
}

// ---- Cube's walk, sequential and in rounds --------------------------------------

#[derive(Debug, PartialEq)]
struct Read {
    role: String,
    states: u64,
    name: String,
    extents: Option<(i32, i32, i32, i32)>,
    actions: Vec<String>,
    value: Option<String>,
}

async fn acall<B, R>(c: &zbus::Connection, bus: &str, path: &str, iface: &str, method: &str, body: &B) -> Option<R>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
    R: serde::de::DeserializeOwned + zbus::zvariant::Type,
{
    c.call_method(Some(bus), path, Some(iface), method, body).await.ok().and_then(|m| m.body().deserialize::<R>().ok())
}

async fn aprop(c: &zbus::Connection, bus: &str, path: &str, iface: &str, name: &str) -> Option<OwnedValue> {
    acall(c, bus, path, PROPS, "Get", &(iface, name)).await
}

/// One node's reads. `together`: each round's calls in flight at once.
async fn read(c: &zbus::Connection, bus: &str, path: &str, together: bool) -> Read {
    use futures_lite::future::zip;
    let (role, st, ifaces, all): (Option<String>, Option<Vec<u32>>, Option<Vec<String>>, Option<HashMap<String, OwnedValue>>) = if together {
        let ((a, b), (d, e)) = zip(
            zip(acall(c, bus, path, ACC, "GetRoleName", &()), acall(c, bus, path, ACC, "GetState", &())),
            zip(acall(c, bus, path, ACC, "GetInterfaces", &()), acall(c, bus, path, PROPS, "GetAll", &(ACC,))),
        )
        .await;
        (a, b, d, e)
    } else {
        (
            acall(c, bus, path, ACC, "GetRoleName", &()).await,
            acall(c, bus, path, ACC, "GetState", &()).await,
            acall(c, bus, path, ACC, "GetInterfaces", &()).await,
            acall(c, bus, path, PROPS, "GetAll", &(ACC,)).await,
        )
    };
    let role = role.unwrap_or_default();
    let st = st.unwrap_or_default();
    let states = st.first().copied().unwrap_or(0) as u64 | (st.get(1).copied().unwrap_or(0) as u64) << 32;
    let ifaces = ifaces.unwrap_or_default();
    let name = all.and_then(|p| p.get("Name").and_then(|v| String::try_from(v.clone()).ok())).unwrap_or_default();
    let has = |i: &str| ifaces.iter().any(|x| x == i);
    let ext = async { if has(COMPONENT) { acall::<_, (i32, i32, i32, i32)>(c, bus, path, COMPONENT, "GetExtents", &(1u32,)).await } else { None } };
    let nact = async { if has(ACTION) { aprop(c, bus, path, ACTION, "NActions").await.and_then(|v| i32::try_from(v).ok()).unwrap_or(0) } else { 0 } };
    let textish = has(TEXT) && TEXTISH.contains(&role.as_str());
    let count = async {
        if textish {
            aprop(c, bus, path, TEXT, "CharacterCount").await.and_then(|v| i32::try_from(v).ok()).unwrap_or(0)
        } else {
            0
        }
    };
    let value = async { if !textish && has(VALUE) { aprop(c, bus, path, VALUE, "CurrentValue").await.and_then(|v| f64::try_from(v).ok()).map(|v| v.to_string()) } else { None } };
    let (extents, n, chars, value) = if together {
        let ((a, b), (d, e)) = zip(zip(ext, nact), zip(count, value)).await;
        (a, b, d, e)
    } else {
        (ext.await, nact.await, count.await, value.await)
    };
    let names = (0..n.clamp(0, 16)).map(|i| async move { acall::<_, String>(c, bus, path, ACTION, "GetName", &(i,)).await.unwrap_or_default() });
    let text = async { if chars > 0 { acall::<_, String>(c, bus, path, TEXT, "GetText", &(0i32, chars.min(160))).await } else { None } };
    let (actions, text) = if together {
        zip(join_all(names.collect()), text).await
    } else {
        let mut v = vec![];
        for f in names {
            v.push(f.await);
        }
        (v, text.await)
    };
    Read { role, states, name, extents, actions, value: text.or(value) }
}

/// Await all, in order, polling them together.
async fn join_all<F: std::future::Future>(fs: Vec<F>) -> Vec<F::Output> {
    let mut fs: Vec<_> = fs.into_iter().map(Box::pin).collect();
    // Poll all until each is ready, keeping order.
    let mut out: Vec<Option<F::Output>> = (0..fs.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (i, f) in fs.iter_mut().enumerate() {
            if out[i].is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => out[i] = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    })
    .await;
    out.into_iter().map(|o| o.unwrap()).collect()
}

struct Tree {
    read: Read,
    kids: Vec<Tree>,
}

/// Cube's walk: off-screen nodes still visible get one level looked into.
fn walk<'a>(c: &'a zbus::Connection, cap: &'a async_lock::Semaphore, bus: &'a str, path: String, depth: usize, gap: usize, together: bool, siblings: bool) -> std::pin::Pin<Box<dyn std::future::Future<Output = Tree> + 'a>> {
    Box::pin(async move {
        let permit = cap.acquire().await;
        let r = read(c, bus, &path, together).await;
        let hidden = depth >= 1 && r.states & ST_SHOWING == 0;
        if depth >= 40 || r.role == "menu bar" || hidden && !(r.states & ST_VISIBLE != 0 && gap < 1) {
            return Tree { read: r, kids: vec![] };
        }
        let gap = if hidden { gap + 1 } else { 0 };
        let kids: Vec<(String, OwnedObjectPath)> = acall(c, bus, &path, ACC, "GetChildren", &()).await.unwrap_or_default();
        drop(permit);
        let futs: Vec<_> = kids.into_iter().map(|(_, p)| walk(c, cap, bus, p.to_string(), depth + 1, gap, together, siblings)).collect();
        let kids = if siblings {
            join_all(futs).await
        } else {
            let mut v = vec![];
            for f in futs {
                v.push(f.await);
            }
            v
        };
        Tree { read: r, kids }
    })
}

fn count(t: &Tree) -> usize {
    1 + t.kids.iter().map(count).sum::<usize>()
}

fn same(a: &Tree, b: &Tree) -> bool {
    diff(a, b, "").is_none()
}

/// The first node whose reads or child count differ, by child-index path.
fn diff(a: &Tree, b: &Tree, at: &str) -> Option<String> {
    if a.read != b.read {
        return Some(format!("{at}: {:?} vs {:?}", a.read, b.read));
    }
    if a.kids.len() != b.kids.len() {
        return Some(format!("{at}: {} vs {} children ({})", a.kids.len(), b.kids.len(), a.read.role));
    }
    a.kids.iter().zip(&b.kids).enumerate().find_map(|(i, (x, y))| diff(x, y, &format!("{at}.{i}")))
}

pub fn cube_walk(c: &Connection, bus: &str, repeats: usize) {
    let ac = c.inner();
    let root = "/org/a11y/atspi/accessible/root".to_string();
    let mut base = None;
    let runs = [("sequential", false, false, 1), ("rounds", true, false, 1), ("rounds + siblings, 4 nodes at once", true, true, 4), ("rounds + siblings, 8", true, true, 8), ("rounds + siblings, 16", true, true, 16), ("rounds + siblings, 32", true, true, 32), ("rounds + siblings, 64", true, true, 64), ("rounds + siblings, no cap", true, true, 100_000)];
    for (label, together, siblings, cap) in runs {
        let cap = async_lock::Semaphore::new(cap);
        let mut best = Duration::MAX;
        let mut tree = None;
        for _ in 0..repeats {
            let s = Instant::now();
            let t = zbus::block_on(walk(ac, &cap, bus, root.clone(), 0, 0, together, siblings));
            best = best.min(s.elapsed());
            tree = Some(t);
        }
        let t = tree.unwrap();
        let agrees = base.as_ref().map(|b| same(b, &t));
        println!("cube walk, {label}: {} nodes, best {} ms{}", count(&t), best.as_millis(), agrees.map(|a| format!(", same reads as sequential: {a}")).unwrap_or_default());
        if let Some(d) = base.as_ref().and_then(|b| diff(b, &t, "")) {
            println!("  first difference {d}");
        }
        if base.is_none() {
            base = Some(t);
        }
    }
}
