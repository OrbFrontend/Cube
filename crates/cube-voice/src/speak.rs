//! Saying Cube's replies aloud: the system voice, or an OpenAI-compatible
//! speech endpoint (`POST {url}/audio/speech`), which OpenAI and local servers
//! such as Kokoro-FastAPI serve.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// How replies are spoken.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Speech {
    /// An OpenAI-compatible API base ("https://api.openai.com/v1",
    /// "http://localhost:8880/v1"). Empty: the system voice.
    pub url: String,
    pub key: String,
    pub model: String,
    pub voice: String,
}

/// Say the words of `text`, which may be Markdown, and return once they're
/// said, or soon after `stop` says so.
pub fn speak(text: &str, how: &Speech, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let text = &*crate::spoken::words(text);
    if text.is_empty() {
        return Ok(());
    }
    if how.url.trim().is_empty() {
        system(text, stop)
    } else {
        let (samples, rate) = fetch(text, how)?;
        if stop() {
            return Ok(());
        }
        crate::audio::play(&samples, rate, stop)
    }
}

/// The endpoint's WAV for `text`, as mono samples and their rate.
fn fetch(text: &str, how: &Speech) -> Result<(Vec<i16>, u32), String> {
    let url = format!("{}/audio/speech", how.url.trim().trim_end_matches('/'));
    let body = serde_json::json!({"model": how.model, "voice": how.voice, "input": text, "response_format": "wav"});
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).http_status_as_error(false).build().into();
    let mut req = agent.post(&url);
    if !how.key.trim().is_empty() {
        req = req.header("Authorization", &format!("Bearer {}", how.key.trim()));
    }
    let mut resp = req.send_json(&body).map_err(|e| format!("speech endpoint {url}: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| format!("speech endpoint {url}: {e}"))?;
    if status != 200 {
        let said: String = String::from_utf8_lossy(&bytes).chars().take(300).collect();
        return Err(format!("speech endpoint {url} answered {status}: {said}"));
    }
    crate::audio::wav(&bytes).map_err(|e| format!("speech endpoint {url}: {e}"))
}

/// The system voice: `say` on macOS, speech-dispatcher or eSpeak on Linux,
/// System.Speech on Windows. The text goes on stdin or after `--`, never where
/// it could be read as an option or a script.
fn system(text: &str, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let (mut child, piped) = voice(text)?;
    if piped && let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    loop {
        if stop() {
            let _ = child.kill();
            let _ = child.wait();
            hush();
            return Ok(());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return if status.success() { Ok(()) } else { Err(format!("the system voice failed ({status})")) };
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// The system voice's process, and whether it reads the text from stdin.
#[cfg(target_os = "macos")]
fn voice(_text: &str) -> Result<(Child, bool), String> {
    let child = Command::new("/usr/bin/say").args(["-f", "-"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("say: {e}"))?;
    Ok((child, true))
}

#[cfg(target_os = "linux")]
fn voice(text: &str) -> Result<(Child, bool), String> {
    let quiet = |c: &mut Command| {
        c.stdout(Stdio::null()).stderr(Stdio::null());
    };
    let mut spd = Command::new("spd-say");
    spd.args(["--wait", "--", text]).stdin(Stdio::null());
    quiet(&mut spd);
    match spd.spawn() {
        Ok(c) => return Ok((c, false)),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("spd-say: {e}")),
        Err(_) => {}
    }
    for name in ["espeak-ng", "espeak"] {
        let mut cmd = Command::new(name);
        cmd.arg("--stdin").stdin(Stdio::piped());
        quiet(&mut cmd);
        match cmd.spawn() {
            Ok(c) => return Ok((c, true)),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{name}: {e}")),
            Err(_) => {}
        }
    }
    Err("No system voice found: install speech-dispatcher (spd-say) or espeak-ng, or set a speech endpoint".into())
}

#[cfg(windows)]
fn voice(_text: &str) -> Result<(Child, bool), String> {
    const SCRIPT: &str = "[Console]::InputEncoding = [Text.Encoding]::UTF8; Add-Type -AssemblyName System.Speech; \
        (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak([Console]::In.ReadToEnd())";
    let child = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("powershell: {e}"))?;
    Ok((child, true))
}

/// Stop what the voice is saying when killing its process isn't enough:
/// speech-dispatcher speaks from its own server.
fn hush() {
    #[cfg(target_os = "linux")]
    let _ = Command::new("spd-say").arg("--cancel").stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_say_says_nothing() {
        assert_eq!(speak("  ", &Speech::default(), &|| false), Ok(()));
    }
}
