//! `cube hear` and `cube speak`: the voice on its own, from the command line.

use cube_core::config::Config;
use cube_voice::{audio, speak, whisper};

/// `cube hear [FILE.wav]`: what Whisper makes of a recording, or of what you say now.
pub fn hear_cmd(file: Option<&str>) -> Result<(), String> {
    let dir = whisper::models_dir()?;
    if !whisper::downloaded(&dir) {
        eprintln!("Downloading Whisper (250 MB, once) to {}", dir.display());
    }
    whisper::WEIGHTS.fetch(&dir)?;
    let mut model = whisper::Whisper::load(&dir)?;
    let samples = match file {
        Some(f) => {
            let (pcm, rate) = audio::wav(&std::fs::read(f).map_err(|e| format!("{f}: {e}"))?).map_err(|e| format!("{f}: {e}"))?;
            let pcm: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
            audio::resample(&pcm, rate, whisper::SAMPLE_RATE as u32)
        }
        None => {
            eprintln!("Listening: speak, then pause.");
            let (samples, ended) = audio::record(&|| false, audio::LONGEST, &mut |_| {})?;
            if ended == audio::Ended::NothingSaid {
                return Err("Heard nothing".into());
            }
            samples
        }
    };
    let language = Config::load().voice_language.trim().to_string();
    let t = std::time::Instant::now();
    let language = Some(language.as_str()).filter(|l| !l.is_empty());
    let heard = whisper::in_parts(&samples, language, &mut vec![], |part, language| model.transcribe(part, language, &whisper::Cancel::default()))?;
    if heard.text.is_empty() {
        eprintln!("Heard nothing");
    } else {
        println!("{}", heard.text);
    }
    eprintln!("{} ms{}", t.elapsed().as_millis(), if heard.complete { "" } else { " · cut off: longer than Whisper's budget" });
    Ok(())
}

/// `cube speak TEXT...`: say it with the voice in Settings.
pub fn speak_cmd(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("missing TEXT".into());
    }
    speak::speak(text, &cube_host::voice::speech(&Config::load()), &|| false)
}
