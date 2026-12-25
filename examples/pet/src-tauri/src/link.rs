//! The connection to Cube: a Unix socket, or a named pipe on Windows. Cube
//! may start after the pet, or restart; it is tried again until it answers.

use std::io;
use std::time::Duration;

use serde_json::{Value, json};
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::{Pet, window};

const FIRST_WAIT: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// Where Cube listens (its `examples/README.md`).
#[cfg(windows)]
async fn connect() -> io::Result<impl AsyncRead + AsyncWrite> {
    let user = std::env::var("USERNAME").unwrap_or_default();
    tokio::net::windows::named_pipe::ClientOptions::new().open(format!(r"\\.\pipe\cube-{user}"))
}

#[cfg(unix)]
async fn connect() -> io::Result<impl AsyncRead + AsyncWrite> {
    use std::path::PathBuf;
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = var("HOME").unwrap_or_default();
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Cube")
    } else {
        var("XDG_RUNTIME_DIR").or_else(|| var("XDG_CONFIG_HOME")).unwrap_or_else(|| home.join(".config")).join("cube")
    };
    tokio::net::UnixStream::connect(dir.join("cube.sock")).await
}

/// What this pet says of itself, from `character/`. It shows replies,
/// questions and approvals, so Cube sends no notification for them. With a
/// persona, Cube talks as that character while the pet is connected.
fn hello(about: &str, persona: &str) -> Result<Value, String> {
    let about: Value = serde_json::from_str(about).map_err(|e| format!("character.json: {e}"))?;
    let (name, persona) = (about["name"].as_str().unwrap_or_default().trim(), persona.trim());
    if name.is_empty() && !persona.is_empty() {
        return Err("character.json: a persona needs a \"name\"".into());
    }
    let mut hello = json!({"type": "hello", "name": if name.is_empty() { "Pet" } else { name }, "shows": ["reply", "question", "approval"], "speaks": about["speaks"] == true});
    if !persona.is_empty() {
        hello["character"] = json!({"name": name, "persona": persona, "expressions": about["expressions"]});
    }
    Ok(hello)
}

const ABOUT: &str = include_str!("../../character/character.json");
const PERSONA: &str = include_str!("../../character/persona.md");

pub async fn run(app: AppHandle, mut queued: UnboundedReceiver<Value>) {
    let mut wait = FIRST_WAIT;
    let mut shown = false;
    loop {
        let cube = connect().await;
        // After the first try: when Cube is running, it already knows this
        // process as a connected app when the window appears.
        if !std::mem::replace(&mut shown, true) {
            window::show(&app);
        }
        if let Ok(cube) = cube {
            wait = FIRST_WAIT;
            let ended = talk(&app, cube, &mut queued).await;
            let why = ended.err();
            let give_up = why.is_some();
            Pet::change(&app, |f| f.offline(why));
            if give_up {
                return;
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// One connection, until Cube goes. Err: there is no point in trying again.
async fn talk(app: &AppHandle, cube: impl AsyncRead + AsyncWrite, queued: &mut UnboundedReceiver<Value>) -> Result<(), String> {
    let (read, mut write) = tokio::io::split(cube);
    let mut lines = BufReader::new(read).lines();
    // A click meant for the last connection isn't for this one.
    while queued.try_recv().is_ok() {}
    let mut next = Some(hello(ABOUT, PERSONA)?);
    loop {
        if let Some(message) = next.take()
            && write.write_all(format!("{message}\n").as_bytes()).await.is_err()
        {
            return Ok(());
        }
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { return Ok(()) };
                let Ok(event) = serde_json::from_str::<Value>(&line) else { continue };
                let mut taken = Ok(());
                Pet::change(app, |f| taken = f.take(&event));
                taken?;
            }
            message = queued.recv() => next = message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run after editing `character/`: Cube would turn the pet away otherwise.
    #[test]
    fn this_pets_character_can_be_sent() {
        hello(ABOUT, PERSONA).unwrap();
    }

    #[test]
    fn a_persona_makes_a_character() {
        let about = r#"{"name": "Rex", "expressions": ["glad"], "speaks": true}"#;
        let v = hello(about, "\nA dog.\n").unwrap();
        assert_eq!((&v["name"], &v["speaks"]), (&json!("Rex"), &json!(true)));
        assert_eq!(v["character"], json!({"name": "Rex", "persona": "A dog.", "expressions": ["glad"]}));
        assert!(hello(about, " ").unwrap().get("character").is_none(), "without a persona Cube talks as itself");
        assert!(hello("{}", "A dog.").is_err(), "nobody to be");
        assert!(hello("{", "").is_err());
    }
}
