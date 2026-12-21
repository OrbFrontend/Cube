//! Lab 55 replay: the built checks on capture.mjs frames, to compare with
//! analyse.py. Frames as raw RGBA (`<name>.rgba`, 1440x900), converted with
//! PIL. Runs as a test module of agent.rs through a temporary hook (remove
//! after use):
//!   #[cfg(test)] #[path = "../../../lab/probes/live/replay.rs"] mod live_replay;
//! CUBE_LIVE=<runs dir> cargo test -p cube-core live_replay -- --nocapture
use super::*;

fn load(dir: &std::path::Path, name: &str) -> Frame {
    let px = std::fs::read(dir.join(format!("{name}.rgba"))).unwrap();
    Frame::new(1440, 900, px, ax::Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 })
}

#[test]
fn live_replay() {
    let Ok(root) = std::env::var("CUBE_LIVE") else { return };
    let mut runs: Vec<_> = std::fs::read_dir(&root).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    runs.sort();
    println!("run | step 1 today → built | step 2 today → built | stale today → built");
    for dir in runs {
        let meta: Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
        let [l0, s, p, p2, n, n2] = ["L0", "S", "P", "P2", "N", "N2"].map(|k| load(&dir, k));
        let at = |k: &str| Aim::new(&json!({"action": "click", "x": meta[k][0], "y": meta[k][1]}), &[], &s);
        let step1 = if meta["step"] == "click" {
            let aim = at("a");
            let today = screen::diff_near(&s, &p, aim.at()) > 0.02;
            let built = today && screen::Moving::between((&l0, &s), (&p, &p2)).is_none_or(|m| aim.moved_except(&s, &p2, false, &m));
            format!("{} → {}", skip(today), skip(built))
        } else {
            "key".into()
        };
        let aim = at("b");
        let today = aim.guessed_redrawn("click", &s, &n, None);
        let built = today && screen::Moving::between((&l0, &s), (&n, &n2)).is_none_or(|m| aim.guessed_redrawn("click", &s, &n2, Some(&m)));
        // Always-on's stale-plan check, not zoomed: plan_change's share.
        let moving = screen::Moving::between((&s, &p), (&p, &p2));
        let stale = (screen::changed_share(&s, &p, None), screen::changed_share(&s, &p2, moving.as_ref()));
        println!("{} | {step1} | {} → {} | {:.0}% → {:.0}%", dir.file_name().unwrap().to_string_lossy(), skip(today), skip(built), stale.0 * 100.0, stale.1 * 100.0);
    }
}

fn skip(b: bool) -> &'static str {
    if b { "refuse" } else { "allow" }
}
