//! Speech to text with TinyASR (vendor/tinyasr): small recognizers, a pack
//! for every few languages. The language is the one in the settings, else the
//! one tinylid hears among all the packs', this computer's own first. Reads
//! 16 kHz mono samples in [-1, 1], in sentence-sized pieces, so a recording of
//! any length is one call.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub use cube_onnx::Pinned;
use flate2::read::GzDecoder;

/// 16 kHz mono samples in [-1, 1].
pub const SAMPLE_RATE: usize = 16_000;

const VAD: &str = "models/silero_vad.onnx.gz";
const TINYLID: &str = "models/tinylid.bin.gz";

/// What every language needs: Silero VAD, and tinylid to tell the language.
pub static SHARED: Pinned = pinned(&[
    (VAD, "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13"),
    (TINYLID, "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876"),
]);

const fn pinned(files: &'static [(&'static str, &'static str)]) -> Pinned {
    Pinned { what: "TinyASR", repo: "TelegramMessenger/TinyASR", revision: "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239", files }
}

/// A recognizer for a few languages.
pub struct Pack {
    pub name: &'static str,
    /// The languages, by the codes its file has for them.
    codes: &'static [&'static str],
    pub weights: Pinned,
}

const fn pack(name: &'static str, codes: &'static [&'static str], files: &'static [(&'static str, &'static str)]) -> Pack {
    Pack { name, codes, weights: pinned(files) }
}

impl PartialEq for Pack {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl std::fmt::Debug for Pack {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

static PACKS: [Pack; 38] = [
    pack("am", &["am"], &[("models/am.tzf.gz", "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827")]),
    pack("ar", &["ar", "ar-EG", "ar-Levantine", "ar-Gulf", "ar-IQ", "ar-MA", "ar-DZ", "ar-TN", "ar-LY", "ar-SD", "ar-YE", "ar-MR"], &[("models/ar.tzf.gz", "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3")]),
    pack("be", &["be"], &[("models/be.tzf.gz", "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744")]),
    pack("bg-sr-hr-bs-sl-mk", &["bg", "sr", "sr_latn", "hr", "bs", "sl", "mk"], &[("models/bg-sr-hr-bs-sl-mk.tzf.gz", "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189")]),
    pack("bn", &["bn"], &[("models/bn.tzf.gz", "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791")]),
    pack("el", &["el"], &[("models/el.tzf.gz", "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361")]),
    pack("en-es-it-pt", &["en", "es", "it", "pt"], &[("models/en-es-it-pt.tzf.gz", "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20")]),
    pack("en-fa", &["en", "fa"], &[("models/en-fa.tzf.gz", "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411")]),
    pack("en-km", &["en", "km"], &[("models/en-km.tzf.gz", "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590")]),
    pack("en-ru-uk", &["en", "ru", "uk"], &[("models/en-ru-uk.tzf.gz", "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53")]),
    pack("fa", &["fa"], &[("models/fa.tzf.gz", "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f")]),
    pack("fr-de", &["fr", "de"], &[("models/fr-de.tzf.gz", "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226")]),
    pack("gu-bn-pa-si-or-as", &["gu", "bn", "pa", "si", "or", "as"], &[("models/gu-bn-pa-si-or-as.tzf.gz", "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d")]),
    pack("he", &["he"], &[("models/he.tzf.gz", "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365")]),
    pack("hi-mr-ur", &["hi", "hi-Deva", "mr", "mr-Deva", "ur"], &[("models/hi-mr-ur.tzf.gz", "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed")]),
    pack("hu-fi-et", &["hu", "fi", "et"], &[("models/hu-fi-et.tzf.gz", "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353")]),
    pack("id-ms", &["id", "ms"], &[("models/id-ms.tzf.gz", "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac")]),
    pack("ja", &["ja", "ja-Hira", "ja-Kana"], &[("models/ja.tzf.gz", "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7")]),
    pack("ka-hy", &["ka", "hy"], &[("models/ka-hy.tzf.gz", "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b")]),
    pack("kk-ky", &["kk", "ky"], &[("models/kk-ky.tzf.gz", "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12")]),
    pack("ko", &["ko"], &[("models/ko.tzf.gz", "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0")]),
    pack("ku", &["ku-Kurmanji", "ku-Sorani"], &[("models/ku.tzf.gz", "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8")]),
    pack("lt-lv", &["lt", "lv"], &[("models/lt-lv.tzf.gz", "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991")]),
    pack("mn", &["mn"], &[("models/mn.tzf.gz", "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295")]),
    pack("my", &["my"], &[("models/my.tzf.gz", "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce")]),
    pack("nl-sv-no-da-is-af", &["nl", "sv", "no-Bokmål", "no-Nynorsk", "da", "is", "af"], &[("models/nl-sv-no-da-is-af.tzf.gz", "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234")]),
    pack("pl-cs-sk", &["pl", "cs", "sk"], &[("models/pl-cs-sk.tzf.gz", "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd")]),
    pack("ro-sq", &["ro", "sq"], &[("models/ro-sq.tzf.gz", "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91")]),
    pack("ta-te-kn-ml", &["ta", "te", "kn", "ml"], &[("models/ta-te-kn-ml.tzf.gz", "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853")]),
    pack("tg", &["tg"], &[("models/tg.tzf.gz", "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69")]),
    pack("th-lo", &["th", "lo"], &[("models/th-lo.tzf.gz", "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8")]),
    pack("tk", &["tk"], &[("models/tk.tzf.gz", "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967")]),
    pack("tr-az", &["tr", "az"], &[("models/tr-az.tzf.gz", "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78")]),
    pack("tt-ba", &["tt", "ba"], &[("models/tt-ba.tzf.gz", "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052")]),
    pack("uz", &["en", "uz-Latn", "uz-Latin-Russian", "uz-Cyrl"], &[("models/uz.tzf.gz", "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546")]),
    pack("vi", &["vi"], &[("models/vi.tzf.gz", "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe")]),
    pack("yue", &["yue"], &[("models/yue.tzf.gz", "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e")]),
    pack("zh", &["zh-Hans", "zh-Hant"], &[("models/zh.tzf.gz", "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59")]),
];

/// A language to read speech in: the pack that has it, and its code there.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Language {
    pack: &'static Pack,
    code: &'static str,
}

const ENGLISH: &str = "en";

/// A code without its script or region: "pt" of "pt-BR".
fn base(code: &str) -> &str {
    code.split(['-', '_', '.', '@']).next().unwrap_or(code)
}

/// The language a tag names ("pt-BR", "zh_TW.UTF-8", "nb"), in the script or
/// variant it asks for if its pack has that. A pack of only that language
/// comes before one that has others too. None: no pack has it.
fn named(tag: &str) -> Option<Language> {
    let tag = tag.trim().to_lowercase().replace('_', "-");
    // Other names for what the packs have.
    let (base_code, variant) = match base(&tag) {
        "nb" => ("no", "bokmål"),
        "nn" => ("no", "nynorsk"),
        "iw" => ("he", ""),
        "ckb" => ("ku", "sorani"),
        "kmr" => ("ku", "kurmanji"),
        "zh" if tag.split(['-', '.']).any(|part| matches!(part, "tw" | "hk" | "mo")) => ("zh", "hant"),
        code => (code, ""),
    };
    let has = |p: &&Pack| p.codes.iter().any(|c| base(c) == base_code);
    let only = |p: &&Pack| p.codes.iter().all(|c| base(c) == base_code);
    let pack = PACKS.iter().find(only).or_else(|| PACKS.iter().find(has))?;
    let codes = || pack.codes.iter().copied().filter(|c| base(c) == base_code);
    let same = |c: &&str| c.to_lowercase().replace('_', "-") == tag;
    let asked = |c: &&str| {
        let own = c[base(c).len()..].trim_start_matches(['-', '_']).to_lowercase();
        !own.is_empty() && (own == variant || tag.split(['-', '.', '@']).skip(1).any(|part| part == own || (part, own.as_str()) == ("cyrillic", "cyrl") || (part, own.as_str()) == ("latin", "latn")))
    };
    let code = codes().find(same).or_else(|| codes().find(asked)).or_else(|| codes().next())?;
    Some(Language { pack, code })
}

/// The languages this computer is set to, its first one first.
fn own_languages(locales: impl IntoIterator<Item = String>) -> Vec<Language> {
    locales.into_iter().filter_map(|l| named(&l)).collect()
}

/// How much more to expect a language than its sound alone says. A short
/// request is easily taken for another language ("Abre Chrome" for Polish), so
/// this computer's own count ten times as much, and English three times, since
/// most apps have English names. On a computer that is only in English, that
/// would drown out every other language (opensky b56f7e4).
fn likelier(code: &str, own: &[Language]) -> f32 {
    match base(code) {
        _ if own.iter().all(|o| o.code == ENGLISH) => 1.0,
        ENGLISH => 3.0,
        b if own.iter().any(|o| base(o.code) == b) => 10.0,
        _ => 1.0,
    }
}

/// The language heard, from how likely tinylid finds each. One that isn't this
/// computer's must be likelier than all others together: a second of speech is
/// easily taken for a language nobody spoke, and may need a pack downloaded
/// (lab 92). Scripts sound the same: this computer's is taken.
fn likeliest<'a>(heard: impl IntoIterator<Item = (&'a str, f32)>, own: &[Language]) -> Option<Language> {
    let heard: Vec<_> = heard.into_iter().map(|(code, p)| (code, p * likelier(code, own))).collect();
    let all: f32 = heard.iter().map(|(_, p)| p).sum();
    let of_own = |code: &str| own.iter().any(|o| base(o.code) == base(code));
    let known = heard.into_iter().filter_map(|(code, p)| Some((code, named(code)?, p))).filter(|(code, _, p)| of_own(code) || *p > all / 2.0);
    let (code, language, _) = known.max_by(|a, b| a.2.total_cmp(&b.2))?;
    let written = own.iter().copied().find(|o| base(code) == code && base(o.code) == code);
    Some(written.unwrap_or(language))
}

/// The language to expect before anything is said.
fn expected_among(language: &str, own: &[Language]) -> Language {
    named(language).or_else(|| own.first().copied()).unwrap_or_else(|| named(ENGLISH).expect("has a pack"))
}

/// The pack to have before anything is said: for the `language` in the
/// settings, else for this computer's. Speech in another language needs another.
pub fn expected(language: &str) -> &'static Pack {
    expected_among(language, &own_languages(sys_locale::get_locales())).pack
}

/// Where the weights are kept: `CUBE_TINYASR_MODELS`, else `tinyasr` in
/// Cube's data folder.
pub fn models_dir() -> Result<PathBuf, String> {
    let named = std::env::var_os("CUBE_TINYASR_MODELS").filter(|d| !d.is_empty());
    Ok(named.map_or_else(|| cube_onnx::data_dir().join("tinyasr"), PathBuf::from))
}

/// Whether what listening for `language` starts with is in `dir`.
pub fn downloaded(dir: &Path, language: &str) -> bool {
    [&SHARED, &expected(language).weights].iter().flat_map(|w| w.files).all(|(file, _)| Pinned::path(dir, file).exists())
}

/// Read and gunzip one file of `dir`, naming the file in any error.
fn read_gz(dir: &Path, file: &str) -> Result<Vec<u8>, String> {
    let bytes = std::fs::read(Pinned::path(dir, file)).map_err(|e| format!("TinyASR: {file}: {e}"))?;
    let mut out = Vec::new();
    GzDecoder::new(&bytes[..]).read_to_end(&mut out).map_err(|e| format!("TinyASR: {file}: {e}"))?;
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transcript {
    pub text: String,
    /// The language it was read as, by its pack's code for it.
    pub language: &'static str,
}

/// Why there is no transcript.
#[derive(Clone, Debug, PartialEq)]
pub enum NotRead {
    /// It is in a language of this pack, whose file is missing or damaged.
    Needs(&'static Pack),
    Failed(String),
}

impl From<String> for NotRead {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

impl std::fmt::Display for NotRead {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Needs(pack) => write!(f, "TinyASR's language pack {} is missing or damaged", pack.name),
            Self::Failed(e) => f.write_str(e),
        }
    }
}

/// Ends a `transcribe` on another thread, before or while it runs.
#[derive(Default)]
pub struct Cancel {
    cancelled: AtomicBool,
}

impl Cancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled() { Err("cancelled".into()) } else { Ok(()) }
    }
}

#[allow(dead_code)] // used by `audio` on macOS and Windows only
pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Add recognized words to the text: a space between words, except before one
/// flagged `join` (Khmer syllables, Chinese characters).
fn join_words(out: &mut String, words: &[tinyasr::Word]) {
    for word in words {
        if !out.is_empty() && !word.join {
            out.push(' ');
        }
        out.push_str(&word.text);
    }
}

/// tinylid, and the recognizer of the pack used last.
pub struct TinyAsr {
    dir: PathBuf,
    vad: Vec<u8>,
    lid: tinyasr::lid::Model,
    own: Vec<Language>,
    threads: usize,
    loaded: Option<(&'static Pack, tinyasr::Models)>,
}

impl TinyAsr {
    /// Load what every language needs from `dir`: `SHARED`, already verified.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
        let vad = read_gz(dir, VAD)?;
        let mut lid = tinyasr::lid::Model::from_bytes(&read_gz(dir, TINYLID)?).map_err(|e| format!("TinyASR: {TINYLID}: {e}"))?;
        lid.set_vad(&vad).map_err(|e| format!("TinyASR: {VAD}: {e}"))?;
        lid.set_threads(threads);
        Ok(Self { dir: dir.into(), vad, lid, own: own_languages(sys_locale::get_locales()), threads, loaded: None })
    }

    /// Load the pack to expect for `language` ahead of the speech. If it can't
    /// be, `transcribe` says so, should it be the one needed.
    pub fn prepare(&mut self, language: &str) {
        let pack = expected_among(language, &self.own).pack;
        let _ = self.recognizer(pack);
    }

    /// The pack's recognizer, loaded in place of the last one if it is another.
    fn recognizer(&mut self, pack: &'static Pack) -> Result<&tinyasr::Models, NotRead> {
        if self.loaded.as_ref().is_none_or(|(p, _)| *p != pack) {
            pack.weights.verify(&self.dir).map_err(|_| NotRead::Needs(pack))?;
            // The last one goes first: two needn't be in memory.
            self.loaded = None;
            let asr = read_gz(&self.dir, pack.weights.files[0].0)?;
            let mut models = tinyasr::Models::load(tinyasr::Files { asr: &asr, vad: &self.vad }).map_err(|e| format!("TinyASR: {}: {e}", pack.name))?;
            models.set_threads(self.threads);
            self.loaded = Some((pack, models));
        }
        Ok(&self.loaded.as_ref().expect("just loaded").1)
    }

    /// The language spoken, by its sound and this computer's own. The one to
    /// expect when that doesn't tell.
    fn detect(&self, audio: &[f32]) -> Language {
        let speech = self.lid.speech(audio).unwrap_or_default();
        let heard = (!speech.is_empty()).then(|| self.lid.predict_parallel(&speech, tinyasr::lid::Mode::Fast));
        let heard = heard.and_then(|p| likeliest(self.lid.languages().iter().map(String::as_str).zip(p), &self.own));
        heard.unwrap_or_else(|| expected_among("", &self.own))
    }

    /// Transcribe 16 kHz mono samples in [-1, 1], of any length, as `language`
    /// (a tag as in the settings), or as the one heard when it is empty or has
    /// no pack. Empty text when nothing was said. Ends early once `cancel` says
    /// so, between two pieces of at most 20 s.
    pub fn transcribe(&mut self, audio: &[f32], language: &str, cancel: &Cancel) -> Result<Transcript, NotRead> {
        cancel.check()?;
        let Language { pack, code } = named(language).unwrap_or_else(|| self.detect(audio));
        cancel.check()?;
        let models = self.recognizer(pack)?;
        let mut pieces = tinyasr::Transcription::new(models, code, tinyasr::DEFAULT_BEAM).map_err(|e| format!("TinyASR: {e}"))?;
        pieces.push(audio);
        pieces.finish();
        let mut text = String::new();
        loop {
            cancel.check()?;
            let Some(words) = pieces.next() else { break };
            join_words(&mut text, &words);
        }
        Ok(Transcript { text, language: code })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(tag: &str) -> Option<&'static str> {
        named(tag).map(|l| l.code)
    }

    fn own(locales: &[&str]) -> Vec<Language> {
        own_languages(locales.iter().map(|l| l.to_string()))
    }

    #[test]
    fn hashes_are_whole() {
        for (file, hash) in PACKS.iter().map(|p| &p.weights).chain([&SHARED]).flat_map(|w| w.files) {
            assert!(hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{file}: {hash}");
        }
    }

    #[test]
    fn tags_name_a_code_their_pack_has() {
        for (tag, pack, code) in [
            ("en", "en-es-it-pt", "en"),
            ("en_US.UTF-8", "en-es-it-pt", "en"),
            ("PT-br", "en-es-it-pt", "pt"),
            ("de", "fr-de", "de"),
            ("fa", "fa", "fa"),
            ("bn", "bn", "bn"),
            ("iw", "he", "he"),
            ("nb_NO.UTF-8", "nl-sv-no-da-is-af", "no-Bokmål"),
            ("no", "nl-sv-no-da-is-af", "no-Bokmål"),
            ("nn-NO", "nl-sv-no-da-is-af", "no-Nynorsk"),
            ("ckb", "ku", "ku-Sorani"),
            ("kmr", "ku", "ku-Kurmanji"),
            ("ku-Sorani", "ku", "ku-Sorani"),
            ("zh", "zh", "zh-Hans"),
            ("zh-CN", "zh", "zh-Hans"),
            ("zh_TW.UTF-8", "zh", "zh-Hant"),
            ("zh-Hant-HK", "zh", "zh-Hant"),
            ("yue-Hant-HK", "yue", "yue"),
            ("sr", "bg-sr-hr-bs-sl-mk", "sr"),
            ("sr_RS@latin", "bg-sr-hr-bs-sl-mk", "sr_latn"),
            ("sr-Latn-RS", "bg-sr-hr-bs-sl-mk", "sr_latn"),
            ("uz-Cyrl-UZ", "uz", "uz-Cyrl"),
            ("ar-EG", "ar", "ar-EG"),
            ("ar-SA", "ar", "ar"),
        ] {
            let l = named(tag).unwrap_or_else(|| panic!("{tag} has no pack"));
            assert_eq!((l.pack.name, l.code), (pack, code), "{tag}");
        }
        for tag in ["", "C", "C.UTF-8", "POSIX", "sw", "other"] {
            assert_eq!(code(tag), None, "{tag}");
        }
    }

    #[test]
    fn the_settings_language_is_expected_first_then_the_computers() {
        let expected = |language, locales: &[&str]| expected_among(language, &own(locales)).code;
        assert_eq!(expected("ja", &["fr_FR"]), "ja");
        assert_eq!(expected("", &["C", "fr_FR", "en_US"]), "fr");
        assert_eq!(expected("sw", &["fr_FR"]), "fr");
        assert_eq!(expected("", &[]), "en");
    }

    #[test]
    fn the_computers_language_wins_when_two_sound_alike() {
        let heard = |scores: &[(&'static str, f32)], locales: &[&str]| likeliest(scores.iter().copied(), &own(locales)).map(|l| l.code);
        let abre = [("es", 0.5), ("pt", 0.4), ("en", 0.01)];
        assert_eq!(heard(&abre, &["pt_BR"]), Some("pt"));
        assert_eq!(heard(&abre, &["en_US"]), Some("es"));
        // Clearly another language, on whatever computer.
        assert_eq!(heard(&[("en", 0.98), ("fr", 0.001)], &["fr_FR"]), Some("en"));
        assert_eq!(heard(&[("ru", 0.98), ("en", 0.001)], &["en_US"]), Some("ru"));
        // Hard to tell: one of the computer's, not one that is only a little likelier.
        assert_eq!(heard(&[("lt", 0.3), ("pl", 0.2), ("en", 0.1), ("fi", 0.1)], &["en_US"]), Some("en"));
        // No pack has it.
        assert_eq!(heard(&[("ca", 0.9), ("es", 0.05), ("en", 0.05)], &["en_US"]), Some("en"));
        assert_eq!(heard(&[("ca", 0.9), ("es", 0.1)], &[]), None);
    }

    #[test]
    fn what_sounds_the_same_is_written_as_the_computer_does() {
        let heard = |code: &'static str, locales: &[&str]| likeliest([(code, 0.9)], &own(locales)).unwrap().code;
        assert_eq!(heard("zh", &["zh_TW"]), "zh-Hant");
        assert_eq!(heard("zh", &["en_US"]), "zh-Hans");
        assert_eq!(heard("no", &["nn_NO"]), "no-Nynorsk");
        assert_eq!(heard("uz", &["uz-Cyrl-UZ"]), "uz-Cyrl");
        // tinylid tells these two apart.
        assert_eq!(heard("ku-Kurmanji", &["ckb_IQ"]), "ku-Kurmanji");
    }

    #[test]
    fn words_join_without_space_when_flagged() {
        let word = |text: &str, join: bool| tinyasr::Word { text: text.to_owned(), start: 0.0, end: 0.0, join };
        let mut out = String::new();
        join_words(&mut out, &[word("Hello", false), word("world", false)]);
        assert_eq!(out, "Hello world");
        out.clear();
        join_words(&mut out, &[word("你", false), word("好", true)]);
        assert_eq!(out, "你好");
        // A second piece still joins onto the first with a space.
        join_words(&mut out, &[word("again", false)]);
        assert_eq!(out, "你好 again");
    }

    /// Every pack in the folder has the languages the table says.
    #[test]
    #[ignore = "needs TinyASR's weights: CUBE_TINYASR_MODELS"]
    fn packs_have_their_languages() {
        let mut model = TinyAsr::load(&models_dir().unwrap()).unwrap();
        for pack in &PACKS {
            match model.recognizer(pack) {
                Ok(m) => assert_eq!(m.langs(), pack.codes, "{}", pack.name),
                Err(NotRead::Needs(_)) => println!("{}: not here", pack.name),
                Err(e) => panic!("{e}"),
            }
        }
    }
}
