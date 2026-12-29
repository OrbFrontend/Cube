//! `cube ambient --app`, as an app starts it: the real program, in folders of
//! its own and with no model chosen, so no engine runs.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(home: &Path) -> Child {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cube"));
    c.args(["ambient", "--app"]).env_clear().env("HOME", home).env("XDG_CONFIG_HOME", home.join("config")).env("XDG_RUNTIME_DIR", home.join("run"));
    c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap()
}

/// Wait for `done`, at most ten seconds.
fn soon<T>(what: &str, mut done: impl FnMut() -> Option<T>) -> T {
    let since = Instant::now();
    loop {
        if let Some(t) = done() {
            return t;
        }
        assert!(since.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn lives_and_ends_with_its_app() {
    let home = Home(std::env::temp_dir().join(format!("cube-app-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(home.0.join("run")).unwrap();
    let mut cube = start(&home.0);
    let path = home.0.join("run/cube/cube.sock");
    let mut app = soon("it opens the socket", || UnixStream::connect(&path).ok());
    app.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut lines = BufReader::new(app.try_clone().unwrap()).lines();
    let mut next = |kind: &str| lines.find_map(|l| Some(serde_json::from_str::<Value>(&l.unwrap()).unwrap()).filter(|v| v["type"] == kind)).unwrap();
    // It stays, though no model is chosen, and says so.
    while next("status")["state"] != "unavailable" {}
    let mut send = |v: Value| app.write_all(format!("{v}\n").as_bytes()).unwrap();
    send(json!({"type": "settings"}));
    let first = next("settings");
    assert!(first["missing"].is_string() && first["in_use"]["model"] == "", "{first}");
    send(json!({"type": "settings", "settings": {"speech_key": "sk-secret", "notify": false}}));
    let set = next("settings");
    assert!(set["speech_key"] == true && set["settings"]["notify"] == false && !set.to_string().contains("secret"), "{set}");
    let saved: Value = serde_json::from_slice(&std::fs::read(home.0.join("config/cube/config.json")).unwrap()).unwrap();
    assert!(saved["speech_key"] == "sk-secret" && saved["notify"] == false);

    // A second one would have nobody to talk to.
    let second = start(&home.0).wait_with_output().unwrap();
    assert!(!second.status.success() && String::from_utf8_lossy(&second.stderr).contains("Another Cube has the app socket"), "{second:?}");

    // The app is gone, its end of stderr too.
    drop((cube.stdin.take(), cube.stderr.take()));
    let ended = soon("it ends with the app", || cube.try_wait().unwrap());
    assert!(ended.success() && !path.exists(), "{ended:?}");
}
