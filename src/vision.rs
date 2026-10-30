//! Image understanding with LFM3-VL-2B (local) or a connection that reads images:
//! a short description of one image, or a file name made from what it shows.
//!
//! Only a reduced copy of the image is sent ([`THUMB_MAX`] px on the longest side, as
//! the consent text says: "이미지 파일의 축소본"). An answer is never applied on its
//! own: a description is shown, and a name is a rename proposal the user ticks.

use crate::ai_connection::ChatRequest;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use unicode_general_category::{get_general_category, GeneralCategory};

/// The longest side of the copy that is sent, in pixels.
pub const THUMB_MAX: u32 = 512;

/// The longest name stem kept from a model's answer, in characters.
pub const NAME_MAX_CHARS: usize = 48;

/// The extensions this app can decode and send.
const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"];

/// What to ask about an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Task {
    /// Two or three sentences, with any text in the picture.
    Describe,
    /// One short file name.
    Name,
}

/// Whether `path` names an image this app can reduce and send.
pub fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// The JPEG bytes of `img` shrunk to fit [`THUMB_MAX`] (never enlarged).
pub fn thumbnail_jpeg(img: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let small = if img.width() > THUMB_MAX || img.height() > THUMB_MAX {
        img.thumbnail(THUMB_MAX, THUMB_MAX)
    } else {
        img.clone()
    };
    // JPEG has no alpha channel.
    let rgb = image::DynamicImage::ImageRgb8(small.to_rgb8());
    let mut out = Cursor::new(Vec::new());
    rgb.write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// The `data:` URL of the reduced copy of the image at `path`.
pub fn thumbnail_data_url(path: &Path, is_ko: bool) -> Result<String, String> {
    let img = image::open(path).map_err(|e| {
        if is_ko {
            format!("이미지를 열 수 없습니다: {e}")
        } else {
            format!("Cannot open the image: {e}")
        }
    })?;
    let jpeg = thumbnail_jpeg(&img)?;
    Ok(format!("data:image/jpeg;base64,{}", base64(&jpeg)))
}

/// Standard base64 with padding (RFC 4648 §4).
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The request for `task` about the image in `data_url`, in the UI language.
pub fn request(task: Task, data_url: String, is_ko: bool) -> ChatRequest {
    let (system, user, max_tokens) = match (task, is_ko) {
        (Task::Describe, true) => (
            "너는 이미지 설명 도우미다. 이미지에 보이는 것을 한국어 2~3문장으로 짧게 설명한다. 이미지 속에 글자가 있으면 그 내용도 적는다. 보이지 않는 것은 추측하지 않는다.",
            "이 이미지를 설명해 줘.",
            256,
        ),
        (Task::Describe, false) => (
            "You describe images. Say what the image shows in two or three short English sentences. If there is text in the image, include what it says. Do not guess at what cannot be seen.",
            "Describe this image.",
            256,
        ),
        (Task::Name, true) => (
            "너는 파일 이름 도우미다. 이미지 내용을 나타내는 짧은 파일 이름 하나만 한국어로 답한다. 3~6단어, 단어 사이는 밑줄(_). 확장자, 따옴표, 설명은 쓰지 않는다.",
            "이 이미지 파일의 이름을 지어 줘.",
            32,
        ),
        (Task::Name, false) => (
            "You name files. Answer with one short English file name for what the image shows and nothing else: three to six words joined by underscores, no extension, no quotes, no explanation.",
            "Name this image file.",
            32,
        ),
    };
    ChatRequest {
        system: system.to_string(),
        user: user.to_string(),
        image_data_url: Some(data_url),
        max_tokens: Some(max_tokens),
    }
}

/// The model's answer without its thinking, code fences and surrounding blanks.
pub fn clean_answer(raw: &str) -> String {
    crate::ai_agent::strip_code_fences(&crate::ai_agent::strip_think(raw))
        .trim()
        .to_string()
}

/// A file name for the image `original` made from a model's answer: its first line,
/// unquoted, without an extension the model added, with every blank and every
/// character a file name cannot hold turned into `_` (one for a run), at most [`NAME_MAX_CHARS`] long,
/// plus the original extension. `None` when nothing usable is left.
pub fn name_hint(answer: &str, original: &str) -> Option<String> {
    let cleaned = clean_answer(answer);
    let line = cleaned.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_matches(|c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | '*' | '“' | '”' | '‘' | '’' | '「' | '」'
        )
    });
    let line = match Path::new(line).extension().and_then(|e| e.to_str()) {
        Some(ext) if IMAGE_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()) => {
            &line[..line.len() - ext.len() - 1]
        }
        _ => line,
    };
    let mut stem = String::new();
    for c in line.chars() {
        let bad = c.is_whitespace()
            || c.is_control()
            || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            || get_general_category(c) == GeneralCategory::Format;
        let c = if bad { '_' } else { c };
        if !(c == '_' && stem.ends_with('_')) {
            stem.push(c);
        }
    }
    let trim = |s: &str| s.trim_matches(|c: char| c == '_' || c == '.').to_string();
    let stem: String = trim(&stem).chars().take(NAME_MAX_CHARS).collect();
    let stem = trim(&stem);
    if stem.is_empty() {
        return None;
    }
    let name = match Path::new(original).extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem,
    };
    crate::model_download::normalize_file_name(&name).ok()
}

/// Where `name` would put a file of the folder `dir`: inside it, never elsewhere.
pub fn proposed_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    crate::model_download::safe_child_path(dir, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), want, "{input:?}");
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn only_decodable_images_count_as_images() {
        for name in [
            "a.png", "b.JPG", "c.jpeg", "d.webp", "e.gif", "f.bmp", "g.ico",
        ] {
            assert!(is_image(Path::new(name)), "{name}");
        }
        for name in ["a.svg", "b.tiff", "c.txt", "noext", ".png"] {
            assert!(!is_image(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn a_large_image_is_sent_as_a_small_jpeg_and_a_small_one_is_not_enlarged() {
        let big = image::DynamicImage::ImageRgba8(image::RgbaImage::new(2000, 1000));
        let jpeg = thumbnail_jpeg(&big).unwrap();
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (THUMB_MAX, THUMB_MAX / 2));
        assert_eq!(&jpeg[..2], &[0xff, 0xd8]);

        let small = image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 30));
        let back = image::load_from_memory(&thumbnail_jpeg(&small).unwrap()).unwrap();
        assert_eq!((back.width(), back.height()), (40, 30));
    }

    #[test]
    fn the_data_url_holds_the_reduced_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        image::RgbImage::new(1024, 768).save(&path).unwrap();
        let url = thumbnail_data_url(&path, true).unwrap();
        let b64 = url.strip_prefix("data:image/jpeg;base64,").unwrap();
        assert!(b64.len().is_multiple_of(4));
        assert!(thumbnail_data_url(&dir.path().join("missing.png"), true)
            .unwrap_err()
            .contains("이미지를 열 수 없습니다"));
    }

    #[test]
    fn requests_carry_the_image_and_ask_in_the_ui_language() {
        let r = request(Task::Name, "data:x".into(), true);
        assert_eq!(r.image_data_url.as_deref(), Some("data:x"));
        assert_eq!(r.max_tokens, Some(32));
        assert!(r.system.contains("한국어"));
        let r = request(Task::Describe, "data:y".into(), false);
        assert_eq!(r.max_tokens, Some(256));
        assert!(r.system.contains("English"));
    }

    #[test]
    fn a_name_answer_becomes_a_safe_file_name_with_the_original_extension() {
        let cases = [
            ("바다_위의_노을", "IMG_0001.JPG", Some("바다_위의_노을.JPG")),
            (
                "<think></think>\n\"sunset over the sea\"",
                "a.png",
                Some("sunset_over_the_sea.png"),
            ),
            (
                "```\ncat_on_sofa.jpg\n```",
                "x.jpeg",
                Some("cat_on_sofa.jpeg"),
            ),
            (
                "receipt: 2026/10/30 *total*",
                "r.png",
                Some("receipt_2026_10_30_total.png"),
            ),
            ("  first line\nsecond line", "a.png", Some("first_line.png")),
            ("a\u{0}b\u{200b}c", "a.png", Some("a_b_c.png")),
            ("..hidden..", "a.png", Some("hidden.png")),
            ("CON", "a.png", None),
            ("???", "a.png", None),
            ("", "a.png", None),
            ("<think>only thinking", "a.png", None),
            ("no_extension", "README", Some("no_extension")),
        ];
        for (answer, original, want) in cases {
            assert_eq!(name_hint(answer, original).as_deref(), want, "{answer:?}");
        }
    }

    #[test]
    fn a_long_name_is_cut_without_a_trailing_separator() {
        let long = format!("{}_tail", "가".repeat(NAME_MAX_CHARS - 1));
        let name = name_hint(&long, "a.png").unwrap();
        assert_eq!(name, format!("{}.png", "가".repeat(NAME_MAX_CHARS - 1)));
        let name = name_hint(&"x".repeat(500), "a.png").unwrap();
        assert_eq!(name.chars().count(), NAME_MAX_CHARS + 4);
    }

    #[test]
    fn a_proposed_path_stays_in_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let p = proposed_path(dir.path(), "노을.png").unwrap();
        assert_eq!(
            p.parent().unwrap(),
            dunce::canonicalize(dir.path()).unwrap()
        );
        for bad in ["../up.png", "a/b.png", "..", "nul.png"] {
            assert!(proposed_path(dir.path(), bad).is_err(), "{bad}");
        }
    }
}
