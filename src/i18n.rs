//! The app's UI translations: LanguageSettings (xofm::libs::localization, FUN_14046f1b0) and the
//! QTranslator it installs (docs/traces/dialogs-shell.md row 3, docs/app/dialogs.md 4.3).
//!
//! The translations are the app's own .qm files, read at run time from the extracted resources
//! (`i18n/translations/reMarkable_<code>.qm`, text.rs resources_dir), never committed. Without
//! them no translation loads and every string is the English source text, as Qt gives for a
//! message no translator has.
//!
//! rmclient's strings are looked up as the QML's qsTr does: `tr(context, source)`, where the
//! context is the base name of the QML file whose text the string reproduces (qsTr's context,
//! e.g. `GeneralSettings`, `LogoutConfirmDialog`) or the C++ class for a C++ tr
//! (`xofm::libs::localization::LanguageSettings`), and the source is the app's English text
//! exactly, markup included. Each call site names its context, so a string shared by two QML
//! files translates as the file it copies. The text is translated where it is drawn; state and
//! tests keep the English source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// LanguageSettings::availableLanguageCodes (FUN_140021e60), in its order.
pub const AVAILABLE: [&str; 4] = ["en", "de", "fr", "es"];

/// The C++ context of LanguageSettings' own tr calls.
const LANGUAGE_SETTINGS: &str = "xofm::libs::localization::LanguageSettings";

/// One message of a .qm file: its context (None when the file gives none, which matches any),
/// comment and translations (more than one for a plural; None for an unfinished one).
struct Message {
    context: Option<String>,
    comment: String,
    translations: Vec<Option<String>>,
}

/// A loaded .qm file (QTranslator).
pub struct Translator {
    by_source: HashMap<String, Vec<Message>>,
}

const MAGIC: [u8; 16] = [0x3c, 0xb8, 0x64, 0x18, 0xca, 0xef, 0x9c, 0x95, 0xcd, 0x21, 0x1c, 0xbf, 0x60, 0xa1, 0xbd, 0xdd];

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

impl Translator {
    /// Parses a .qm file (qtbase qtranslator.cpp do_load: the magic, then tagged blocks; the
    /// messages block 0x69 holds each message's tags up to Tag_End). Hashes, contexts and
    /// numerus rules blocks are skipped: lookups go by context and source text directly.
    pub fn parse(d: &[u8]) -> Option<Translator> {
        if d.get(..16)? != MAGIC {
            return None;
        }
        let mut p = 16;
        let mut msgs: &[u8] = &[];
        while p + 5 <= d.len() {
            let (tag, len) = (d[p], be32(d, p + 1)? as usize);
            let block = d.get(p + 5..p + 5 + len)?;
            if tag == 0x69 {
                msgs = block;
            }
            p += 5 + len;
        }
        let mut by_source: HashMap<String, Vec<Message>> = HashMap::new();
        let (mut q, mut source, mut m) = (0, None::<String>, Message { context: None, comment: String::new(), translations: Vec::new() });
        while q < msgs.len() {
            let tag = msgs[q];
            q += 1;
            match tag {
                // Tag_End
                1 => {
                    let done = std::mem::replace(&mut m, Message { context: None, comment: String::new(), translations: Vec::new() });
                    if let Some(s) = source.take() {
                        by_source.entry(s).or_default().push(done);
                    }
                }
                // Tag_Translation: UTF-16 BE; 0xffffffff (any odd length) is a null translation.
                3 => {
                    let len = be32(msgs, q)?;
                    q += 4;
                    if len & 1 == 1 {
                        m.translations.push(None);
                    } else {
                        let b = msgs.get(q..q + len as usize)?;
                        q += len as usize;
                        let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                        m.translations.push(Some(String::from_utf16_lossy(&u)));
                    }
                }
                // Tag_Obsolete1
                5 => q += 4,
                // Tag_SourceText, Tag_Context, Tag_Comment: UTF-8.
                6..=8 => {
                    let len = be32(msgs, q)? as usize;
                    let b = msgs.get(q + 4..q + 4 + len)?;
                    q += 4 + len;
                    let t = String::from_utf8_lossy(b).into_owned();
                    match tag {
                        6 => source = Some(t),
                        7 => m.context = Some(t),
                        _ => m.comment = t,
                    }
                }
                // Tag_SourceText16, Tag_Context16 (old files): length-prefixed, skipped.
                2 | 4 => q += 4 + be32(msgs, q)? as usize,
                _ => return None,
            }
        }
        Some(Translator { by_source })
    }

    /// QTranslator::translate (do_translate, getMessage): the message with this context and
    /// source whose comment is empty or equal to `comment`; failing that, the lookup again with
    /// an empty comment. A null or empty translation is no translation (getMessage gives a null
    /// QString for both), so QCoreApplication::translate falls back to the source.
    pub fn translate(&self, context: &str, source: &str, comment: &str) -> Option<&str> {
        let list = self.by_source.get(source)?;
        let find = |c: &str| {
            list.iter().find(|m| m.context.as_deref().is_none_or(|x| x == context) && (m.comment.is_empty() || m.comment == c))
        };
        let m = find(comment).or_else(|| if comment.is_empty() { None } else { find("") })?;
        m.translations.first()?.as_deref().filter(|t| !t.is_empty())
    }
}

/// The active language: LanguageSettings' code (+0x28) and its installed translator.
#[derive(Default, Clone)]
struct Active {
    code: String,
    translator: Option<Arc<Translator>>,
}

// The UI runs on one thread, but a background thread may format a message too, so the active
// language is process-wide. Unit tests run in parallel threads and each sets its own language,
// so under test it is per thread.
#[cfg(not(test))]
static ACTIVE: std::sync::RwLock<Option<Active>> = std::sync::RwLock::new(None);
#[cfg(test)]
thread_local! {
    static ACTIVE: std::cell::RefCell<Option<Active>> = const { std::cell::RefCell::new(None) };
}

fn active() -> Active {
    #[cfg(not(test))]
    return ACTIVE.read().map(|a| a.clone().unwrap_or_default()).unwrap_or_default();
    #[cfg(test)]
    ACTIVE.with(|a| a.borrow().clone().unwrap_or_default())
}

fn set_active(a: Active) {
    #[cfg(not(test))]
    if let Ok(mut g) = ACTIVE.write() {
        *g = Some(a);
    }
    #[cfg(test)]
    ACTIVE.with(|g| *g.borrow_mut() = Some(a));
}

/// qsTr(source) in `context`: the active translation, else the source text.
pub fn tr(context: &str, source: &str) -> String {
    tr_c(context, source, "")
}

/// qsTr(source, comment) in `context` (the comment is the disambiguation).
pub fn tr_c(context: &str, source: &str, comment: &str) -> String {
    match active().translator.as_deref().and_then(|t| t.translate(context, source, comment)) {
        Some(t) => t.to_owned(),
        None => source.to_owned(),
    }
}

/// LanguageSettings.languageCode: the active code, empty while no translation has loaded.
pub fn language_code() -> String {
    active().code
}

/// The folders installTranslator (FUN_14046f740) tries in order: xochitl's system folder, then
/// the resources' `:/i18n/translations` (here the extracted resources, when present).
pub fn translation_dirs(resources: Option<&Path>) -> Vec<PathBuf> {
    let mut v = vec![PathBuf::from("/usr/share/remarkable/xochitl/translations")];
    if let Some(r) = resources {
        v.push(r.join("i18n").join("translations"));
    }
    v
}

/// translation_dirs over the app's extracted resources (text.rs resources_dir).
pub fn app_dirs() -> Vec<PathBuf> {
    translation_dirs(crate::text::resources_dir().as_deref())
}

/// The app's extracted resources root (text.rs resources_dir), for callers outside the crate.
pub fn resources() -> Option<PathBuf> {
    crate::text::resources_dir()
}

/// The file names `QTranslator::load(QLocale(code), "reMarkable", "_", dir)` tries
/// (qtranslator.cpp find_translation): for each of the locale's UI languages, `<name>.qm` then
/// `<name>`, each also lower-cased; then `reMarkable_.qm`... and `reMarkable`. The UI languages
/// of QLocale(code) are approximated as the code itself (`-` read as `_`) followed by its
/// language part (APPROX: Qt adds likely-subtag forms such as `de_Latn_DE`, which no file in
/// the app is named after, so the file found is the same).
fn candidates(code: &str) -> Vec<String> {
    let code = code.replace('-', "_");
    let mut langs = vec![code.clone()];
    if let Some((lang, _)) = code.split_once('_') {
        langs.push(lang.to_owned());
    }
    let mut v = Vec::new();
    for l in langs {
        let mut forms = vec![l.clone()];
        if l.to_lowercase() != l {
            forms.push(l.to_lowercase());
        }
        for f in forms {
            v.push(format!("reMarkable_{f}.qm"));
            v.push(format!("reMarkable_{f}"));
        }
    }
    v.extend(["reMarkable.qm".into(), "reMarkable_".into(), "reMarkable".into()]);
    v
}

/// installTranslator (FUN_14046f740): the first folder with a file that loads as a .qm.
fn load(code: &str, dirs: &[PathBuf]) -> Option<Translator> {
    if code.is_empty() {
        return None;
    }
    for dir in dirs {
        for name in candidates(code) {
            let p = dir.join(&name);
            if !p.is_file() {
                continue;
            }
            if let Some(t) = std::fs::read(&p).ok().and_then(|b| Translator::parse(&b)) {
                return Some(t);
            }
        }
    }
    None
}

/// What setLanguageCode did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Set {
    /// The code is already active (exact compare): nothing happens, true.
    Same,
    /// The translation loaded and is active; languageCodeChanged is emitted, which PlatformApp
    /// saves as `LanguageCode`.
    Changed,
    /// No translation loaded: nothing changes, false.
    Failed,
}

/// LanguageSettings::setLanguageCode (FUN_14046feb0). Validation is "a translation loads",
/// not membership in AVAILABLE. Logs `Activated translation: {}` as the app does.
pub fn set_language_code(code: &str, dirs: &[PathBuf]) -> Set {
    if active().code == code {
        return Set::Same;
    }
    match load(code, dirs) {
        Some(t) => {
            set_active(Active { code: code.to_owned(), translator: Some(Arc::new(t)) });
            log::info!("Activated translation: {code}");
            Set::Changed
        }
        None => Set::Failed,
    }
}

/// PlatformApp's startup (FUN_140039210, PlatformApp.c:604-628) and the LanguageSettings
/// constructor (FUN_14046f1b0): the stored `LanguageCode`, or when empty the system locale's
/// language code; if its translation does not load, `en`. If `en` fails too (no translations
/// at all), the code stays empty and the source texts show. The constructor's activation is
/// not saved: PlatformApp connects languageCodeChanged to the save only later, in
/// FUN_14003aee0 (PlatformApp.c:1202; inferred from the two functions' order).
pub fn start(stored: Option<&str>, system: &str, dirs: &[PathBuf]) {
    let code = stored.filter(|c| !c.is_empty()).unwrap_or(system);
    if set_language_code(code, dirs) == Set::Failed {
        set_language_code("en", dirs);
    }
}

/// `QLocale::languageToCode(QLocale::system().language())` as Qt computes it on Linux
/// (qlocale_unix.cpp QSystemLocale::fallbackLocale): LC_ALL, else LC_MESSAGES, else LANG; when
/// that is set and not C or POSIX, the first entry of LANGUAGE wins if its language differs.
/// The language part is lower-cased; an empty, C or POSIX locale gives `C` (QLocale::C's code),
/// whose translation never loads, so startup falls back to `en`.
pub fn system_language(var: impl Fn(&str) -> Option<String>) -> String {
    let get = |k: &str| var(k).filter(|v| !v.is_empty());
    let lang = get("LC_ALL").or_else(|| get("LC_MESSAGES")).or_else(|| get("LANG")).unwrap_or_default();
    let part = |s: &str| s.split(['_', '-', '.', '@']).next().unwrap_or("").to_lowercase();
    if lang.is_empty() || lang == "C" || lang == "POSIX" {
        return "C".into();
    }
    let mut code = part(&lang);
    if let Some(first) = get("LANGUAGE").map(|l| l.split(':').next().unwrap_or("").to_owned())
        && !first.is_empty()
        && part(&first) != code
    {
        code = part(&first);
    }
    if code.is_empty() { "C".into() } else { code }
}

/// `QLocale::languageToCode(QLocale::system().language())` on this OS: system_language over the
/// environment on Linux; on Windows the user's default locale (GetUserDefaultLocaleName, which
/// Qt's qlocale_win.cpp reads as LOCALE_USER_DEFAULT; inferred from Qt's source, not traced);
/// on macOS the first preferred language (CFLocaleCopyPreferredLanguages through sys-locale;
/// Qt reads CFLocaleCopyCurrent, whose language normally matches it: inferred). A name like
/// `de-DE` gives `de`; none gives `C`.
pub fn os_system_language() -> String {
    #[cfg(windows)]
    {
        let mut buf = [0u16; 85]; // LOCALE_NAME_MAX_LENGTH
        // SAFETY: buf is writable for its whole length, which is passed.
        let n = unsafe { windows_sys::Win32::Globalization::GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        let name = if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { String::new() };
        locale_language(&name)
    }
    #[cfg(target_os = "macos")]
    {
        locale_language(&sys_locale::get_locale().unwrap_or_default())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        system_language(|k| std::env::var(k).ok())
    }
}

/// The language part of a locale name (`de-DE`, `pt_BR`, `en`), lower-cased; `C` for none.
pub fn locale_language(name: &str) -> String {
    let code = name.split(['_', '-', '.', '@']).next().unwrap_or("").to_lowercase();
    if code.is_empty() { "C".into() } else { code }
}

/// LanguageSettings::getLanguageDisplayName (FUN_14046f550): `en` is `English`; the other three
/// are Qt 6.10.3's native names with the first letter upper-cased (`es` looked up as `es_US`);
/// any other code is `Other (%1)`, translated. rmclient's empty code (no translation could load)
/// reads as `English`, the language the source texts are in (the app always ships its
/// translations, so it never shows this case).
pub fn display_name(code: &str) -> String {
    match code {
        "en" | "" => "English".into(),
        "de" => "Deutsch".into(),
        "fr" => "Fran\u{e7}ais".into(),
        "es" | "es_US" => "Espa\u{f1}ol".into(),
        _ => tr(LANGUAGE_SETTINGS, "Other (%1)").replace("%1", code),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes a .qm file the way lrelease lays it out (magic, a hashes block, the messages
    /// block), with these (context, source, comment, translations) messages.
    pub(crate) fn qm(messages: &[(&str, &str, &str, &[Option<&str>])]) -> Vec<u8> {
        let mut msgs = Vec::new();
        for (ctx, src, cmt, trs) in messages {
            for t in *trs {
                msgs.push(3u8);
                match t {
                    Some(t) => {
                        let u: Vec<u8> = t.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
                        msgs.extend((u.len() as u32).to_be_bytes());
                        msgs.extend(u);
                    }
                    None => msgs.extend(0xffff_ffffu32.to_be_bytes()),
                }
            }
            for (tag, s) in [(6u8, src), (7, ctx), (8, cmt)] {
                msgs.push(tag);
                msgs.extend((s.len() as u32).to_be_bytes());
                msgs.extend(s.as_bytes());
            }
            msgs.push(1);
        }
        let mut d = MAGIC.to_vec();
        d.push(0x42);
        d.extend(0u32.to_be_bytes());
        d.push(0x69);
        d.extend((msgs.len() as u32).to_be_bytes());
        d.extend(msgs);
        d
    }

    /// A folder, unique to this test thread, holding reMarkable_<code>.qm files built by `qm`.
    /// The guard removes it.
    pub(crate) fn translations(files: &[(&str, Vec<u8>)]) -> (Dir, Vec<PathBuf>) {
        let t = std::env::temp_dir().join(format!("rmclient-i18n-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        std::fs::create_dir_all(&t).unwrap();
        for (code, bytes) in files {
            std::fs::write(t.join(format!("reMarkable_{code}.qm")), bytes).unwrap();
        }
        let dirs = vec![t.clone()];
        (Dir(t), dirs)
    }

    pub(crate) struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn lookups_follow_qtranslator() {
        let d = qm(&[
            ("GeneralSettings", "Language", "", &[Some("Sprache")]),
            ("Other", "Language", "", &[Some("Wrong context")]),
            ("PageActions", "Unable to paste pages", "cut&paste", &[Some("Cut")]),
            ("PageActions", "Unable to paste pages", "copy&paste", &[Some("Copy")]),
            ("AboutSettingsDialog", "About", "", &[None]),
            ("HelpDialog", "Recovery", "", &[Some("")]),
            ("StringUtils", "%n day(s) ago", "", &[Some("vor %n Tag"), Some("vor %n Tagen")]),
        ]);
        let t = Translator::parse(&d).unwrap();
        assert_eq!(t.translate("GeneralSettings", "Language", ""), Some("Sprache"));
        assert_eq!(t.translate("Missing", "Language", ""), None, "the context must match");
        assert_eq!(t.translate("PageActions", "Unable to paste pages", "copy&paste"), Some("Copy"));
        assert_eq!(t.translate("AboutSettingsDialog", "About", ""), None, "unfinished: the source shows");
        assert_eq!(t.translate("HelpDialog", "Recovery", ""), None, "empty: the source shows");
        assert_eq!(t.translate("GeneralSettings", "Language", "a comment"), Some("Sprache"), "an empty stored comment matches any");
        assert_eq!(t.translate("StringUtils", "%n day(s) ago", ""), Some("vor %n Tag"));
        assert!(Translator::parse(b"not a qm file at all").is_none());
    }

    /// setLanguageCode: the same code is a no-op, a code without a loadable file changes
    /// nothing, and a new one activates its translation at once.
    #[test]
    fn set_language_code_activates_only_what_loads() {
        let (_t, dirs) = translations(&[("de", qm(&[("GeneralSettings", "Language", "", &[Some("Sprache")])])), ("en", qm(&[]))]);
        assert_eq!(set_language_code("de", &dirs), Set::Changed);
        assert_eq!((language_code().as_str(), tr("GeneralSettings", "Language").as_str()), ("de", "Sprache"));
        assert_eq!(set_language_code("de", &dirs), Set::Same);
        assert_eq!(set_language_code("ja", &dirs), Set::Failed);
        assert_eq!(language_code(), "de", "a failed switch keeps the language");
        // QLocale("de_AT") finds reMarkable_de.qm through its language part.
        assert_eq!(set_language_code("de_AT", &dirs), Set::Changed);
        assert_eq!(tr("GeneralSettings", "Language"), "Sprache");
        assert_eq!(set_language_code("en", &dirs), Set::Changed);
        assert_eq!(tr("GeneralSettings", "Language"), "Language");
    }

    /// Startup: the stored code, else the system's; `en` when that fails; nothing at all
    /// without translations.
    #[test]
    fn startup_picks_stored_then_system_then_en() {
        let (_t, dirs) = translations(&[("de", qm(&[])), ("fr", qm(&[])), ("en", qm(&[]))]);
        start(Some("fr"), "de", &dirs);
        assert_eq!(language_code(), "fr");
        set_active(Active::default());
        start(None, "de", &dirs);
        assert_eq!(language_code(), "de");
        set_active(Active::default());
        start(Some(""), "ja", &dirs);
        assert_eq!(language_code(), "en");
        set_active(Active::default());
        start(None, "de", &[]);
        assert_eq!((language_code().as_str(), tr("GeneralSettings", "Language").as_str()), ("", "Language"));
    }

    #[test]
    fn system_language_reads_the_environment_like_qt() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|p| p.0 == k).map(|p| p.1.to_owned());
        assert_eq!(system_language(env(&[("LANG", "de_DE.UTF-8")])), "de");
        assert_eq!(system_language(env(&[("LANG", "de_DE.UTF-8"), ("LC_MESSAGES", "fr_FR.UTF-8")])), "fr");
        assert_eq!(system_language(env(&[("LANG", "fr_FR.UTF-8"), ("LC_ALL", "es_ES.UTF-8")])), "es");
        assert_eq!(system_language(env(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "de:en")])), "de");
        assert_eq!(system_language(env(&[("LANG", "en_GB.UTF-8"), ("LANGUAGE", "en_US:en")])), "en");
        assert_eq!(system_language(env(&[("LANG", "C"), ("LANGUAGE", "de")])), "C");
        assert_eq!((locale_language("de-DE"), locale_language("pt_BR"), locale_language("en"), locale_language("")), ("de".into(), "pt".into(), "en".into(), "C".into()));
        assert!(!os_system_language().is_empty());
        assert_eq!(system_language(env(&[])), "C");
    }

    #[test]
    fn display_names_match_language_settings() {
        let names: Vec<String> = AVAILABLE.iter().map(|c| display_name(c)).collect();
        assert_eq!(names, ["English", "Deutsch", "Fran\u{e7}ais", "Espa\u{f1}ol"]);
        assert_eq!(display_name("ja"), "Other (ja)");
    }

    /// The app's own files, when extracted: every language loads, and every
    /// `tr("context", "source")` written in rmclient's UI names a message the German file
    /// has, so a wrong context or a source text that differs from the app's fails here.
    #[test]
    fn every_ui_string_is_in_the_apps_translations() {
        let Some(res) = crate::text::resources_dir() else { return };
        let dirs = translation_dirs(Some(&res));
        for code in AVAILABLE {
            assert!(load(code, &dirs).is_some(), "reMarkable_{code}.qm");
        }
        let de = load("de", &dirs).unwrap();
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut checked = 0;
        let mut missing = Vec::new();
        let mut files: Vec<PathBuf> = vec![src_dir.join("i18n.rs")];
        files.extend(rs_files(&src_dir.join("ui")));
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for (i, _) in text.match_indices("tr(\"") {
                // Only the calls of this module: `tr(` not preceded by an identifier character.
                if text[..i].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                // Not the examples in comments.
                let line = &text[text[..i].rfind('\n').map_or(0, |n| n + 1)..i];
                if line.contains("//") {
                    continue;
                }
                // Only literal pairs: `tr("context", "source")`.
                let rest = &text[i + 4..];
                let Some(q) = rest.find('"') else { continue };
                let (ctx, rest) = (&rest[..q], &rest[q + 1..]);
                let Some(rest) = rest.strip_prefix(", \"") else { continue };
                let Some(end) = rest.find("\")") else { continue };
                let src = rest[..end].replace("\\\"", "\"").replace("\\u{a0}", "\u{a0}").replace("\\n", "\n");
                checked += 1;
                if de.translate(ctx, &src, "").is_none() {
                    missing.push(format!("{}: ({ctx}, {src})", f.file_name().unwrap().to_string_lossy()));
                }
            }
        }
        assert!(checked > 20, "found only {checked} calls");
        assert!(missing.is_empty(), "not in reMarkable_de.qm: {missing:#?}");
    }
}

/// The .rs files under `dir`, subdirectories included, sorted (for source scans in tests).
#[cfg(test)]
pub(crate) fn rs_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(rs_files(&p));
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
    out.sort();
    out
}
