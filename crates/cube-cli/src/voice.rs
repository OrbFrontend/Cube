//! `cube hear` and `cube speak`: the voice on its own, from the command line.

use cube_core::config::Config;
use cube_voice::{audio, speak, tinyasr};

/// `cube hear [FILE.wav]`: what TinyASR makes of a recording, or of what you say now.
pub fn hear_cmd(file: Option<&str>) -> Result<(), String> {
    let language = Config::load().voice_language;
    let dir = tinyasr::models_dir()?;
    if !tinyasr::downloaded(&dir, &language) {
        eprintln!("Downloading TinyASR (about 40 MB, once) to {}", dir.display());
        tinyasr::expected(&language).weights.fetch(&dir)?;
    }
    tinyasr::SHARED.fetch(&dir)?;
    let mut model = tinyasr::TinyAsr::load(&dir)?;
    model.prepare(&language);
    let samples = match file {
        Some(f) => {
            let (pcm, rate) = audio::wav(&std::fs::read(f).map_err(|e| format!("{f}: {e}"))?).map_err(|e| format!("{f}: {e}"))?;
            let pcm: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
            audio::resample(&pcm, rate, tinyasr::SAMPLE_RATE as u32)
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
    let mut t = std::time::Instant::now();
    let mut heard = model.transcribe(&samples, &language, &tinyasr::Cancel::default());
    if let Err(tinyasr::NotRead::Needs(pack)) = heard {
        eprintln!("Downloading TinyASR's language pack {} (about 35 MB, once) to {}", pack.name, dir.display());
        pack.weights.fetch(&dir)?;
        t = std::time::Instant::now();
        heard = model.transcribe(&samples, &language, &tinyasr::Cancel::default());
    }
    let heard = heard.map_err(|e| e.to_string())?;
    if heard.text.is_empty() {
        eprintln!("Heard nothing");
    } else {
        println!("{}", heard.text);
    }
    eprintln!("{} ms", t.elapsed().as_millis());
    Ok(())
}

/// `cube speak TEXT...`: say it with the voice in Settings.
pub fn speak_cmd(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("missing TEXT".into());
    }
    speak::speak(text, &cube_host::voice::speech(&Config::load()), &|| false)
}
