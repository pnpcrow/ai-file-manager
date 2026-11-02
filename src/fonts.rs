//! The fonts the app draws with: Pretendard (embedded, SIL OFL 1.1) by default, or a
//! font file the user picked in the settings, with the operating system's CJK fonts
//! behind both for Han characters, which Pretendard does not have.
//!
//! A font file that egui cannot read makes egui panic when it builds its font atlas,
//! so a user font is tried in a throwaway [`Fonts`] first (see [`check_font`]). When it
//! fails, the app keeps Pretendard and says why.

use crate::config::Language;
use crate::i18n::I18n;
use eframe::egui::{self, epaint::text::Fonts, FontData, FontDefinitions, FontFamily, FontId};
use std::path::{Path, PathBuf};

/// Pretendard 1.3.9 Regular, unmodified (see `assets/fonts/OFL.txt`).
pub static PRETENDARD_REGULAR: &[u8] = include_bytes!("../assets/fonts/Pretendard-Regular.otf");
/// Pretendard 1.3.9 SemiBold, unmodified: titles and the preview's file name.
pub static PRETENDARD_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Pretendard-SemiBold.otf");
/// The licence of both Pretendard files.
pub static PRETENDARD_LICENSE: &str = include_str!("../assets/fonts/OFL.txt");

/// The family of semibold text: `RichText::new(..).family(fonts::bold())`.
pub fn bold() -> FontFamily {
    FontFamily::Name(BOLD.into())
}

const BOLD: &str = "bold";
const REGULAR: &str = "Pretendard-Regular";
const SEMIBOLD: &str = "Pretendard-SemiBold";
const USER: &str = "user-font";

/// Font files larger than this are refused without reading them. The largest CJK
/// collections the operating systems ship are about 30 MB.
pub const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;

/// Why a font file is not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontError {
    /// The file could not be read (the message of the I/O error).
    Read(String),
    /// Not a regular file: a folder, a pipe or a device such as `/dev/zero`.
    NotAFile,
    /// Larger than [`MAX_FONT_BYTES`]; the size in bytes.
    TooLarge(u64),
    /// Does not start like a TrueType, OpenType or collection file.
    NotAFont,
    /// egui could not read it.
    Unreadable,
    /// It has neither Latin letters nor Hangul.
    NoText,
}

impl FontError {
    /// Why the font is not used, in `lang`.
    pub fn message(&self, lang: Language) -> String {
        let i18n = I18n::new(lang);
        match self {
            Self::Read(e) => format!(
                "{}: {e}",
                i18n.pick([
                    "파일을 읽을 수 없습니다",
                    "Cannot read the file",
                    "ファイルを読み込めません",
                    "无法读取文件",
                    "No se puede leer el archivo",
                    "Die Datei kann nicht gelesen werden",
                ])
            ),
            Self::TooLarge(n) => format!(
                "{} ({} MB > {} MB)",
                i18n.pick([
                    "파일이 너무 큽니다",
                    "The file is too large",
                    "ファイルが大きすぎます",
                    "文件太大",
                    "El archivo es demasiado grande",
                    "Die Datei ist zu groß",
                ]),
                n.div_ceil(1024 * 1024),
                MAX_FONT_BYTES / (1024 * 1024)
            ),
            Self::NotAFile => i18n
                .pick([
                    "일반 파일이 아닙니다 (폴더, 파이프, 장치)",
                    "Not a regular file (a folder, pipe or device)",
                    "通常のファイルではありません (フォルダー、パイプ、デバイス)",
                    "不是普通文件 (文件夹、管道或设备)",
                    "No es un archivo normal (carpeta, tubería o dispositivo)",
                    "Keine normale Datei (Ordner, Pipe oder Gerät)",
                ])
                .into(),
            Self::NotAFont => i18n
                .pick([
                    "TTF, OTF, TTC 글꼴 파일이 아닙니다",
                    "Not a TTF, OTF or TTC font file",
                    "TTF、OTF、TTC フォントファイルではありません",
                    "不是 TTF、OTF 或 TTC 字体文件",
                    "No es un archivo de fuente TTF, OTF o TTC",
                    "Keine TTF-, OTF- oder TTC-Schriftdatei",
                ])
                .into(),
            Self::Unreadable => i18n
                .pick([
                    "글꼴 파일이 손상되었거나 읽을 수 없는 형식입니다",
                    "The font file is damaged or in a format the app cannot read",
                    "フォントファイルが壊れているか、読めない形式です",
                    "字体文件已损坏或格式无法读取",
                    "El archivo de fuente está dañado o tiene un formato ilegible",
                    "Die Schriftdatei ist beschädigt oder in einem unlesbaren Format",
                ])
                .into(),
            Self::NoText => i18n
                .pick([
                    "라틴 문자도 한글도 없는 글꼴입니다",
                    "The font has neither Latin letters nor Hangul",
                    "ラテン文字もハングルもないフォントです",
                    "该字体既没有拉丁字母也没有韩文",
                    "La fuente no tiene letras latinas ni hangul",
                    "Die Schrift hat weder lateinische Buchstaben noch Hangul",
                ])
                .into(),
        }
    }
}

/// The first four bytes of a font file egui reads: TrueType, OpenType (CFF), the old
/// Apple `true` tag, and a collection.
fn looks_like_a_font(bytes: &[u8]) -> bool {
    matches!(
        bytes.get(..4),
        Some([0, 1, 0, 0] | b"OTTO" | b"true" | b"ttcf")
    )
}

/// Whether egui can draw text with `bytes` (the first font of a collection): it
/// builds a throwaway font atlas with only this font and lays out a Latin letter and
/// a Hangul syllable. egui panics on a font it cannot parse; that panic is caught here.
pub fn check_font(bytes: &[u8]) -> Result<(), FontError> {
    if !looks_like_a_font(bytes) {
        return Err(FontError::NotAFont);
    }
    let data = FontData::from_owned(bytes.to_vec());
    let tried = std::panic::catch_unwind(move || {
        let mut defs = FontDefinitions::empty();
        defs.font_data.insert(USER.into(), data);
        defs.families
            .insert(FontFamily::Proportional, vec![USER.into()]);
        let fonts = Fonts::new(1.0, 1024, defs);
        let id = FontId::proportional(14.0);
        // Laying out builds the font at a size, where egui checks the units per em.
        let _ = fonts.layout_no_wrap("Aa가".into(), id.clone(), egui::Color32::WHITE);
        fonts.has_glyph(&id, 'A') || fonts.has_glyph(&id, '가')
    });
    match tried {
        Ok(true) => Ok(()),
        Ok(false) => Err(FontError::NoText),
        Err(_) => Err(FontError::Unreadable),
    }
}

/// Opens `path` for reading without waiting: on Unix a pipe put there after it was
/// looked at opens at once (`O_NONBLOCK`) instead of waiting for a writer, so the
/// kind check on the opened file can refuse it.
fn open_without_waiting(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    opts.open(path)
}

/// At most `max` + 1 bytes of `reader`: one more than allowed tells it is too large
/// without reading the rest.
fn read_capped(reader: impl std::io::Read, max: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader.take(max + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Reads and checks the font file at `path`. Only a regular file is read, and at most
/// [`MAX_FONT_BYTES`] + 1 bytes of it: a pipe would block the app (at every launch,
/// once saved) and a device such as `/dev/zero` never ends, and both report size 0.
pub fn load_font_file(path: &Path) -> Result<Vec<u8>, FontError> {
    let read_err = |e: std::io::Error| FontError::Read(e.to_string());
    // The path is looked at before it is opened: opening a pipe waits for a writer.
    let meta = std::fs::metadata(path).map_err(read_err)?;
    if !meta.is_file() {
        return Err(FontError::NotAFile);
    }
    if meta.len() > MAX_FONT_BYTES {
        return Err(FontError::TooLarge(meta.len()));
    }
    let file = open_without_waiting(path).map_err(read_err)?;
    // The path may have been swapped since: what was opened must be a file too.
    if !file.metadata().map_err(read_err)?.is_file() {
        return Err(FontError::NotAFile);
    }
    let bytes = read_capped(file, MAX_FONT_BYTES).map_err(read_err)?;
    // The file may have grown since its size was read.
    if bytes.len() as u64 > MAX_FONT_BYTES {
        return Err(FontError::TooLarge(bytes.len() as u64));
    }
    check_font(&bytes)?;
    Ok(bytes)
}

/// Fonts of the operating system for the Han characters of Japanese and Chinese file
/// names and texts, in the order tried. Only the first that loads of each group is used.
fn system_fallback_groups() -> Vec<Vec<PathBuf>> {
    let groups: &[&[&str]] = &[
        // Japanese
        &[
            "C:\\Windows\\Fonts\\YuGothR.ttc",
            "C:\\Windows\\Fonts\\msgothic.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        ],
        // Simplified Chinese
        &[
            "C:\\Windows\\Fonts\\msyh.ttc",
            "/System/Library/Fonts/PingFang.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        ],
        // Symbols and emoji Windows has
        &["C:\\Windows\\Fonts\\seguisym.ttf"],
        &["C:\\Windows\\Fonts\\seguiemj.ttf"],
    ];
    groups
        .iter()
        .map(|g| g.iter().map(PathBuf::from).collect())
        .collect()
}

/// A monospace font of the operating system, tried before egui's Hack.
fn system_monospace() -> Vec<PathBuf> {
    [
        "C:\\Windows\\Fonts\\consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

/// The first file of `paths` that loads and passes [`check_font`].
fn first_usable(paths: &[PathBuf]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| load_font_file(p).ok())
}

/// The fonts the app installs, before the operating system's fallbacks are added.
///
/// - Proportional: the user's font if any, then Pretendard, then egui's defaults.
/// - [`bold`]: the user's font if any (it has no separate bold), then Pretendard
///   SemiBold, then the proportional list.
/// - Monospace: egui's Hack, then Pretendard for Hangul.
///
/// A user font without Hangul still shows Hangul: Pretendard comes right after it.
pub fn definitions(user: Option<Vec<u8>>) -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    defs.font_data
        .insert(REGULAR.into(), FontData::from_static(PRETENDARD_REGULAR));
    defs.font_data
        .insert(SEMIBOLD.into(), FontData::from_static(PRETENDARD_SEMIBOLD));
    let egui_prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut prop = vec![REGULAR.to_string()];
    let mut strong = vec![SEMIBOLD.to_string(), REGULAR.to_string()];
    if let Some(bytes) = user {
        defs.font_data
            .insert(USER.into(), FontData::from_owned(bytes));
        prop.insert(0, USER.into());
        strong.insert(0, USER.into());
    }
    prop.extend(egui_prop.iter().cloned());
    strong.extend(egui_prop);
    defs.families.insert(FontFamily::Proportional, prop);
    defs.families.insert(bold(), strong);
    if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
        mono.insert(1, REGULAR.into());
    }
    defs
}

/// Adds the operating system's fallbacks to every family of `defs`.
fn add_system_fonts(defs: &mut FontDefinitions) {
    for (i, group) in system_fallback_groups().iter().enumerate() {
        let Some(bytes) = first_usable(group) else {
            continue;
        };
        let name = format!("system-{i}");
        defs.font_data
            .insert(name.clone(), FontData::from_owned(bytes));
        for family in defs.families.values_mut() {
            family.push(name.clone());
        }
    }
    if let Some(bytes) = first_usable(&system_monospace()) {
        defs.font_data
            .insert("system-mono".into(), FontData::from_owned(bytes));
        if let Some(mono) = defs.families.get_mut(&FontFamily::Monospace) {
            mono.insert(0, "system-mono".into());
        }
    }
}

fn installed_id() -> egui::Id {
    egui::Id::new("aifm-fonts-installed")
}

/// The family for semibold text in `ctx`: [`bold`] once [`install`] has run there, else
/// the plain proportional family (egui panics on a family it has no fonts for).
pub fn strong(ctx: &egui::Context) -> FontFamily {
    if ctx
        .data(|d| d.get_temp::<bool>(installed_id()))
        .unwrap_or(false)
    {
        bold()
    } else {
        FontFamily::Proportional
    }
}

/// Installs the app's fonts in `ctx`: `user_font` when it is set and usable, else
/// Pretendard. Returns why the user's font is not used, if it is set and is not.
pub fn install(ctx: &egui::Context, user_font: Option<&Path>) -> Option<FontError> {
    let (user, error) = match user_font.map(load_font_file) {
        None => (None, None),
        Some(Ok(bytes)) => (Some(bytes), None),
        Some(Err(e)) => (None, Some(e)),
    };
    let mut defs = definitions(user);
    add_system_fonts(&mut defs);
    ctx.set_fonts(defs);
    ctx.data_mut(|d| d.insert_temp(installed_id(), true));
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usable(defs: FontDefinitions) -> Fonts {
        Fonts::new(1.0, 1024, defs)
    }

    #[test]
    fn pretendard_is_embedded_and_draws_hangul_latin_and_bold() {
        assert!(check_font(PRETENDARD_REGULAR).is_ok());
        assert!(check_font(PRETENDARD_SEMIBOLD).is_ok());
        assert!(PRETENDARD_LICENSE.contains("SIL OPEN FONT LICENSE Version 1.1"));
        let fonts = usable(definitions(None));
        for family in [FontFamily::Proportional, bold(), FontFamily::Monospace] {
            let id = FontId::new(13.0, family);
            assert!(fonts.has_glyphs(&id, "파일 File 가힣"), "{id:?}");
        }
    }

    #[test]
    fn pretendard_comes_first_and_bold_uses_semibold() {
        let defs = definitions(None);
        assert_eq!(defs.families[&FontFamily::Proportional][0], REGULAR);
        assert_eq!(defs.families[&bold()][0], SEMIBOLD);
        // egui's own fonts stay behind for symbols and emoji.
        assert!(defs.families[&FontFamily::Proportional].contains(&"NotoEmoji-Regular".into()));
        // Hangul in code and paths.
        assert_eq!(defs.families[&FontFamily::Monospace][0], "Hack");
        assert_eq!(defs.families[&FontFamily::Monospace][1], REGULAR);
    }

    #[test]
    fn a_user_font_goes_first_with_pretendard_right_behind() {
        let defs = definitions(Some(PRETENDARD_SEMIBOLD.to_vec()));
        assert_eq!(
            defs.families[&FontFamily::Proportional][..2],
            [USER, REGULAR]
        );
        assert_eq!(defs.families[&bold()][..2], [USER, SEMIBOLD]);
        assert_eq!(defs.families[&FontFamily::Monospace][0], "Hack");
    }

    #[test]
    fn files_that_are_not_fonts_are_refused_without_a_panic() {
        assert_eq!(check_font(b""), Err(FontError::NotAFont));
        assert_eq!(check_font(b"PK\x03\x04 zip"), Err(FontError::NotAFont));
        assert_eq!(check_font(b"%PDF-1.7"), Err(FontError::NotAFont));
        // The right magic, then garbage: egui's parser fails; the panic is caught.
        let mut broken = b"OTTO".to_vec();
        broken.extend([0xFF; 64]);
        assert_eq!(check_font(&broken), Err(FontError::Unreadable));
        let mut cut = PRETENDARD_REGULAR[..200].to_vec();
        cut.extend([0; 8]);
        assert_eq!(check_font(&cut), Err(FontError::Unreadable));
        for magic in [&[0u8, 1, 0, 0][..], b"true", b"ttcf"] {
            let mut f = magic.to_vec();
            f.extend([0; 32]);
            assert_eq!(check_font(&f), Err(FontError::Unreadable), "{magic:?}");
        }
    }

    #[test]
    fn a_font_without_latin_or_hangul_is_refused() {
        // egui's emoji font parses but has no letters.
        let emoji = FontDefinitions::default().font_data["NotoEmoji-Regular"]
            .font
            .to_vec();
        assert_eq!(check_font(&emoji), Err(FontError::NoText));
    }

    #[test]
    fn load_font_file_reads_checks_and_limits_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.otf");
        std::fs::write(&good, PRETENDARD_REGULAR).unwrap();
        assert_eq!(
            load_font_file(&good).unwrap().len(),
            PRETENDARD_REGULAR.len()
        );
        let bad = dir.path().join("bad.ttf");
        std::fs::write(&bad, b"not a font").unwrap();
        assert_eq!(load_font_file(&bad), Err(FontError::NotAFont));
        let missing = dir.path().join("missing.ttf");
        assert!(matches!(load_font_file(&missing), Err(FontError::Read(_))));
        // A sparse file over the limit is refused before it is read.
        let big = dir.path().join("big.ttf");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_FONT_BYTES + 1).unwrap();
        assert_eq!(
            load_font_file(&big),
            Err(FontError::TooLarge(MAX_FONT_BYTES + 1))
        );
        let edge = dir.path().join("edge.ttf");
        std::fs::File::create(&edge)
            .unwrap()
            .set_len(MAX_FONT_BYTES)
            .unwrap();
        assert_eq!(load_font_file(&edge), Err(FontError::NotAFont));
    }

    /// The size comes from the file system before any byte is read: an unreadable
    /// file over the limit is still called too large, not unreadable.
    #[cfg(unix)]
    #[test]
    fn size_is_checked_before_the_file_is_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.ttf");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FONT_BYTES + 1)
            .unwrap();
        std::fs::set_permissions(&big, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&big).is_ok() {
            return; // Running as root: permissions do not stop the read.
        }
        assert_eq!(
            load_font_file(&big),
            Err(FontError::TooLarge(MAX_FONT_BYTES + 1))
        );
    }

    /// `load_font_file(path)` on its own thread, given `secs` to answer.
    #[cfg(unix)]
    fn load_within(path: &Path, secs: u64) -> Option<Result<Vec<u8>, FontError>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(load_font_file(&path));
        });
        rx.recv_timeout(std::time::Duration::from_secs(secs)).ok()
    }

    /// A folder is refused as not a file.
    #[test]
    fn a_folder_is_not_a_font_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_font_file(dir.path()), Err(FontError::NotAFile));
    }

    /// A named pipe reports size 0; it is refused at once instead of blocking the
    /// app until something writes to it.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_refused_without_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("font.ttf");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.map(|s| s.success()).unwrap_or(false) {
            return; // No mkfifo on this system.
        }
        assert_eq!(load_within(&fifo, 5), Some(Err(FontError::NotAFile)));
    }

    /// A pipe put at the path after it was looked at (between the check and the
    /// open) is opened without waiting for a writer, so it can be refused.
    #[cfg(unix)]
    #[test]
    fn a_pipe_swapped_in_after_the_check_does_not_block_the_open() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("font.ttf");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.map(|s| s.success()).unwrap_or(false) {
            return; // No mkfifo on this system.
        }
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let kind = open_without_waiting(&fifo).map(|f| f.metadata().unwrap().is_file());
            let _ = tx.send(kind.ok());
        });
        let opened = rx.recv_timeout(std::time::Duration::from_secs(5));
        assert_eq!(opened, Ok(Some(false)), "the open waited for a writer");
    }

    /// At most one byte more than allowed is read, whatever is behind it.
    #[test]
    fn reading_stops_one_byte_past_the_limit() {
        let endless = std::io::repeat(7);
        assert_eq!(read_capped(endless, 10).unwrap().len(), 11);
        let short: &[u8] = &[1, 2, 3];
        assert_eq!(read_capped(short, 10).unwrap(), vec![1, 2, 3]);
        let exact: &[u8] = &[0; 10];
        assert_eq!(read_capped(exact, 10).unwrap().len(), 10);
    }

    /// `/dev/zero` reports size 0 and never ends; it is refused, not read.
    #[cfg(unix)]
    #[test]
    fn an_endless_device_is_refused_without_reading_it() {
        let zero = Path::new("/dev/zero");
        if !zero.exists() {
            return;
        }
        assert_eq!(load_within(zero, 5), Some(Err(FontError::NotAFile)));
    }

    /// One frame with `ctx`, to make egui build its fonts.
    fn frame(ctx: &egui::Context) {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("파일 File");
                ui.label(egui::RichText::new("제목").family(bold()));
            });
        });
    }

    #[test]
    fn install_falls_back_to_pretendard_when_the_user_font_is_bad() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.ttf");
        let mut broken = b"OTTO".to_vec();
        broken.extend([0xFF; 64]);
        std::fs::write(&bad, broken).unwrap();
        let ctx = egui::Context::default();
        assert_eq!(install(&ctx, Some(&bad)), Some(FontError::Unreadable));
        // egui would panic here if the broken font had been installed.
        frame(&ctx);
        frame(&ctx);
        ctx.fonts(|f| {
            assert!(!f.lock().fonts.definitions().font_data.contains_key(USER));
            assert!(f.has_glyph(&FontId::proportional(13.0), '가'));
        });
    }

    #[test]
    fn strong_text_is_bold_only_once_the_fonts_are_installed() {
        let ctx = egui::Context::default();
        assert_eq!(strong(&ctx), FontFamily::Proportional);
        install(&ctx, None);
        assert_eq!(strong(&ctx), bold());
    }

    #[test]
    fn install_uses_a_good_user_font() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("mine.otf");
        std::fs::write(&good, PRETENDARD_SEMIBOLD).unwrap();
        let ctx = egui::Context::default();
        assert_eq!(install(&ctx, Some(&good)), None);
        frame(&ctx);
        frame(&ctx);
        ctx.fonts(|f| {
            let defs = f.lock().fonts.definitions().clone();
            assert_eq!(defs.families[&FontFamily::Proportional][0], USER);
        });
        assert_eq!(install(&ctx, None), None);
    }

    #[test]
    fn errors_are_told_in_every_language() {
        let langs = [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ];
        for e in [
            FontError::Read("x".into()),
            FontError::NotAFile,
            FontError::TooLarge(MAX_FONT_BYTES + 1),
            FontError::NotAFont,
            FontError::Unreadable,
            FontError::NoText,
        ] {
            let all: Vec<_> = langs.iter().map(|l| e.message(*l)).collect();
            assert!(all.iter().all(|m| !m.is_empty()));
            assert_ne!(all[0], all[1]);
        }
        let big = FontError::TooLarge(100 * 1024 * 1024).message(Language::English);
        assert!(big.contains("(100 MB > 64 MB)"), "{big}");
        let read = FontError::Read("denied".into()).message(Language::German);
        assert!(read.ends_with(": denied"), "{read}");
    }
}
