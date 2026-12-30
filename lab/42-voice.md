# 42: Voice

Date: 2026-12-20. Code: `crates/cube-voice` (`whisper.rs`, `audio.rs`, `speak.rs`), `crates/cube-host/src/voice.rs`, `crates/cube-onnx`. Protocol additions: `examples/README.md`.

## Why
Talking to Cube should not need typing in its terminal, and its replies can be heard while you look at something else. Speech-to-text only makes text: it reaches the engine as `say`, or as the reply to an open question. The engine knows nothing of voice.

## How it works
- **Whisper on ONNX Runtime**, a port of Orb's recognizer (`backend/inference/local_models/whisper`): whisper-small int8 from `onnx-community/whisper-small`, pinned by revision and SHA-256 (250 MB, downloaded on first use to Cube's data folder, or `CUBE_WHISPER_MODELS`). The same log-mel (Slaney, 400-point FFT, hop 160, 30 s, log10, clamp to max − 8), greedy decoding through the merged decoder with its key/value cache, no-speech cutoff 0.6, language detection unless `voice_language` is set, suppress and begin-suppress tokens, 16 tokens a second + 16. Ported by codex (gpt-6.3-astra) against Orb's own outputs.
- **`cube-onnx`** now holds ONNX Runtime loading and pinned downloads, shared by OCR and Whisper. It uses sha2, not aws-lc, so the workspace cross-checks for Linux again.
- **The microphone**: cpal on macOS and Windows; on Linux PulseAudio's `parec` (PipeWire serves it too), else ALSA's `arecord`, so building needs no ALSA headers. Recording ends 1.2 s after speech stops (speech: a 20 ms frame above three times the room's noise, measured over the first 200 ms, and above 0.01 RMS), after 8 s with nothing said, at 30 s, or when you press Ctrl+T again. A microphone giving only zeros for 1.5 s is reported (macOS gives zeros when the terminal isn't allowed the microphone). Audio is resampled to 16 kHz with a windowed sinc.
- **Speech**: with Speak replies on, each `tell` (Cube's messages and its questions) is said aloud, except over the microphone; Ctrl+T or `listen` hushes it first. The system voice is `say` (macOS), `spd-say`, else `espeak-ng` (Linux), System.Speech through PowerShell (Windows). Text goes on stdin or after `--`, never where it could be read as an option or script. With `speech_url` set, an OpenAI-compatible `POST …/audio/speech` (`speech_key`, `speech_model`, `speech_voice`) returns WAV, which is played through the same audio layer.
- **Frontends**: Ctrl+T in the TUI (home screen or a question), with a LISTENING / TRANSCRIBING / SPEAKING badge; socket `listen` and `hush`, and `voice` in `status`. `cube hear [FILE.wav]` and `cube speak TEXT` check each half alone.

## Tests
| Test | Result |
|---|---|
| Log-mel of Orb's clip against Orb's features (80 × 3000) | Max error 0 ✅ |
| Transcripts of 3 clips against Orb's (`open`, `skip`, `silence`) | Identical, `complete` too; ~0.75 s each in a debug build on Apple Silicon ✅ |
| Unit: end of speech after a pause, giving up with nothing said, a click isn't speech, dead microphone, resampling (level kept, no aliasing), WAV (stereo, unknown size, refused formats), listen toggles once | ✅ 162 in the workspace |
| `cube hear` on the clips | Same transcripts ✅ |
| `cube speak` through a local fake endpoint (silent WAV) and a refusing one | Key and text sent intact, played; the 400 is reported with its words ✅ |
| `cube speak` with the system voice | Spoke ✅ |
| Live socket: `status.voice`, `hush`, an unknown type | ✅ |
| `xcheck.sh` Linux and Windows clippy | Clean ✅ |

## Not tested yet
- Recording from a real microphone (Ctrl+T, `cube hear` with no file, `listen`): it asks for the terminal's microphone permission on macOS.
- Linux and Windows audio on their machines.

## Superseded

Whisper was replaced by TinyASR (see [lab 92](92-tinyasr.md)): language packs of about 35 MB instead of 250 MB, tinylid for language detection, no 30 s window or ONNX decoder. The notes above are as built.
