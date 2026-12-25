# 75: Transcribing during the pause, recording while Whisper loads

Date: 2026-12-25. Code: `cube-voice/src/audio.rs` (`Moment`, `Talk::tell`), `cube-voice/src/whisper.rs` (`Cancel`), `cube-host/src/voice.rs` (`listen`). Idea for the first: opensky `e989d92`.

## What changed
- **A transcript starts after 400 ms of quiet**, on a thread of its own, while the recording waits out its 1.2 s. If no speech frame came after its copy, that transcript is the answer. If you go on, it is cancelled (`RunOptions::terminate`, and a flag for a run not yet begun) and the next pause starts another.
- **No limit on how many.** The plan had two, and one on slow machines. But a cancelled run costs at most the pause it ran in, and a limit takes the gain from exactly the messages with pauses in them.
- **The microphone opens at once.** The SHA-256 check and the loading happen on the same thread meanwhile. Only a download still comes first ("Getting ready to listen"). A model that can't load ends the recording with its error. Damaged files are fetched again if the listening may download, and you are asked to say it again.

## Measured
Ryzen 7 5800X3D, Linux, 4 threads, ONNX Runtime 1.31.1, debug build. A stand-in for `parec` played clips at real speed.

| | Before | Now |
|---|---|---|
| First press to an open microphone | 1.10 s | 0.02 s |
| Last word to the text, 5.4 s clip | 4.5 s | 3.7 s |
| Last word to the text, 5.1 s clip | 4.0 s | 3.2 s |

Check 140 ms and loading 715–930 ms, files in the page cache. A transcript takes ~2.5–3 s here, against 0.75 s on Apple Silicon (lab 42). Cancelling took 0.2–45 ms at every moment tried, and the next run was fine.

**0.4 s of trailing quiet against 1.2 s**, on up to 90 recordings (LibriSpeech, and MInDS-14 telephone speech in English, German, French and Spanish; the run was cut off at its time limit near the end): 14 transcripts differed, 12 of them in words. Word errors in those 14 against the reference: 108 with 1.2 s, 106 with 0.4 s. So they differ more often than "a rare word", the plan's limit, but neither is better: a tie falls the other way.

## Not tested
- A real microphone, macOS and Windows (clippy only). Cancelling there is ONNX Runtime's own.
- Ubuntu's ONNX Runtime 1.23.2 can't load the encoder at all (`ConvInteger(10)`), before this change too. Releases bring 1.31.1; a build from source that finds only the system's has no voice.
