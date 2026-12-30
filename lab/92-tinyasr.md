# 92: TinyASR

Date: 2026-12-30. Code: `crates/cube-voice/src/tinyasr.rs`, `crates/cube-host/src/voice.rs`, `crates/cube-cli/src/voice.rs`. Replaces the Whisper recognizer of lab 42.

## Why

Whisper-small int8 was 250 MB, and the recognizer around it was a hand port: the log-mel front end (Slaney, 400-point FFT, hop 160, 30 s window, log10, clamp to max − 8) and the greedy decoder with its key/value cache, ported from Orb's `backend/inference/local_models/whisper` and checked against Orb's own outputs. Language came from the first decoder pass, biased by `likelier`: this computer's own locales ten times as likely, English three times, so a short request in another language was not taken for English. Longer recordings were cut into 30 s parts (`in_parts`, `cuts`, `MAX_SECONDS`) and the parts stitched back together. The model itself was not the problem; the weight of the code around it was.

## What replaced it

TinyASR, https://github.com/dkaraush/tinyasr, copied into `vendor/tinyasr` from revision `c2e03f26442ab2e4b9e14c3919a85eede2f86d84` (Apache-2.0). Its repository has every language pack committed: as a git dependency each clean build cloned 2.0 GB and checked out 1.3 GB, and `deny.toml` refuses git sources. The source alone is under 1 MB. `vendor` is outside the workspace, so Cube's lints and tests leave it alone.

`TinyAsr::load(dir)` loads what every language needs, Silero VAD and tinylid. The recognizer of one pack is loaded beside them, and replaced when another language needs another. `transcribe` checks `Cancel` between pieces of at most 20 s.

## Packs and languages

38 packs of 30 to 40 MB, pinned by hash (`PACKS`, with the codes each file has). The first use downloads the shared files (6 MB) and the pack to expect: for `voice_language`, else for this computer's first language that has one, else `en-es-it-pt`.

- **A language in the settings** is read as that. `named` takes any tag: `pt-BR`, `nb`, `nn`, `iw`, `ckb`, `zh-TW` (Traditional), `sr-Latn`. The recognizer itself takes only its file's codes and refuses the others.
- **No language, or one without a pack** (`sw`): tinylid listens, over the languages of all packs, not only of the one loaded. The pack for expected speech is not enough: `fr-de` gives empty text for English.
- **This computer's languages count ten times, English three times**, as with Whisper. Another language must also be likelier than all others together, else this computer's is taken: see below.
- **A pack that isn't there** is downloaded after you spoke, and the recording is kept meanwhile. Only if the listening may download: `NotRead::Needs` otherwise ends in a message.
- Scripts sound the same, so the computer's is written: Traditional Chinese on `zh_TW`.

## Measured

84 clips of FLEURS (dev, 6 each of 14 languages: cmn de en es fr hi it ja nb nl pl pt ru uk), cut from where the speech starts. Right language, before the "likelier than all others together" rule:

| Computer | 1.5 s | 3 s | whole (2 per language) |
|---|---|---|---|
| en_US | 65/84 | 77/84 | 27/28 |
| fr_FR | 65/84 | 77/84 | 27/28 |
| pt_BR | 64/84 | 77/84 | 27/28 |
| zh_TW | 65/84 | 77/84 | 27/28 |

English was right every time on all four (with the rule below, all but one 1.5 s clip on pt_BR). The whole clip that was wrong is Hindi taken for Urdu. In short clips many wrong guesses were languages nobody spoke (Tajik, Lithuanian, Finnish), each a 35 MB download. tinylid is unsure of those: at 1.5 s, 12 of 14 wrong guesses were under 0.5, and 55 of 64 right ones over it. Hence the rule. Its cost: an unsure guess at a language that isn't the computer's is read as the computer's. `voice_language` settles it.

With the rule, on the same clips:

| Computer | 1.5 s | 3 s | whole |
|---|---|---|---|
| en_US | 57/84 | 77/84 | 27/28 |
| fr_FR | 56/84 | 76/84 | 27/28 |
| pt_BR | 57/84 | 76/84 | 27/28 |
| zh_TW | 57/84 | 76/84 | 27/28 |

Nearly every miss is now read as the computer's language. Of the languages nobody spoke, only Spanish for Polish (one 1.5 s clip) and English for Hindi are left.

On a Linux desktop, debug build: `cube hear` with an empty folder and a French locale read French, English and Russian clips, and fetched each pack once. 78 s of audio take 2.0 s; cancelled after 100 ms, it returns after 120 ms. `cargo deny check licenses sources` passes.

## What stays the same

The host `listen()` still starts a draft on each pause that may be the end and cancels it when you go on; `audio::record` still caps a recording at 120 s and ends it on a pause; `cube hear` still takes a file or the microphone; the socket `listen` protocol and the `voice_language` setting are unchanged.

## What is gone

`whisper.rs` with its log-mel, decoder and 30 s parts, `realfft`, and `complete`, as there is no budget to run out of. Whisper kept the parts a draft had read; TinyASR reads the whole recording again.

## Not tested yet

- Word accuracy against Whisper.
- A real microphone, and macOS and Windows beyond clippy.
- Languages outside the 14 above.
