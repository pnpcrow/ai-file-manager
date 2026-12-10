//! Image understanding with LFM3-VL-2B (local) or a connection that reads images:
//! a short description of one image, or a file name made from what it shows.
//!
//! Only a reduced copy of the image is sent ([`THUMB_MAX`] px on the longest side, as
//! the consent text says: "이미지 파일의 축소본"). An answer is never applied on its
//! own: a description is shown, and a name is a rename proposal the user ticks.

use crate::ai_connection::{
    AiEndpoint, AiError, AiFeature, ChatRequest, ConnectionHealth, ConnectionTarget, Halt,
    OpenAiCompatClient, SendGuard,
};
use crate::ai_runtime::{LocalModel, LocalModelLine, ModelInstallerHub};
use crate::config::{AiConfig, FeatureRoute, Language};
use crate::llm::installer::FeatureStatus;
use crate::llm::launch::Role;
use crate::llm::manifest::Feature;
use crate::llm::store::Layout;
use crate::llm::supervisor::{self, RuntimeError};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_general_category::{get_general_category, GeneralCategory};

/// The longest side of the copy that is sent, in pixels.
pub const THUMB_MAX: u32 = 512;

/// Bytes read for a picture that will be reduced before it is sent.
/// A preview stops at 32 MiB. An uncompressed photo is larger than that, and
/// this cap still refuses a multi-gigabyte file.
const VISION_READ_LIMIT: u64 = 128 * 1024 * 1024;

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

/// The image at `path` reduced to fit [`THUMB_MAX`] and turned upright by its EXIF
/// orientation (a phone photo is often stored sideways).
fn upright_from_bytes(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    // What `ImageReader::decode` does before decoding: refuse a picture whose pixels
    // would not fit the crate's default memory limit (512 MiB), so a file that only
    // claims huge dimensions is never allocated.
    let mut limits = image::Limits::default();
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let img = image::DynamicImage::from_decoder(decoder)?;
    // Reduced first: turning the full photo would cost more than the reduction.
    let mut small = if img.width() > THUMB_MAX || img.height() > THUMB_MAX {
        img.thumbnail(THUMB_MAX, THUMB_MAX)
    } else {
        img
    };
    small.apply_orientation(orientation);
    Ok(small)
}

/// The `texts` entry for `lang` (Korean, English, Japanese, Simplified Chinese,
/// Spanish, German), with each `{}` replaced by the next argument.
fn fill(lang: Language, texts: [&str; 6], args: &[impl AsRef<str>]) -> String {
    let mut text = lang.pick(texts).to_string();
    let mut from = 0;
    for arg in args {
        let arg = arg.as_ref();
        let Some(rel) = text[from..].find("{}") else {
            break;
        };
        let at = from + rel;
        text.replace_range(at..at + 2, arg);
        from = at + arg.len();
    }
    text
}

fn cannot_open(lang: Language, detail: &str) -> String {
    fill(
        lang,
        [
            "이미지를 열 수 없습니다: {}",
            "Cannot open the image: {}",
            "画像を開けません: {}",
            "无法打开图片：{}",
            "No se puede abrir la imagen: {}",
            "Das Bild kann nicht geöffnet werden: {}",
        ],
        &[detail],
    )
}

/// The `data:` URL of the reduced, upright copy of the image at `path`.
///
/// A symlink, a junction, or a link in an earlier component is refused before
/// any byte is read, so that picture is not sent to a model.
pub fn thumbnail_data_url(path: &Path, lang: Language) -> Result<String, String> {
    match crate::nofollow::walk(path) {
        crate::nofollow::Walk::Io(err) => return Err(cannot_open(lang, &err.to_string())),
        crate::nofollow::Walk::Clear => {}
        crate::nofollow::Walk::Link => {
            return Err(fill(
                lang,
                [
                    "링크의 그림은 보내지 않습니다: {}",
                    "A link is not sent: {}",
                    "リンクの画像は送りません: {}",
                    "链接中的图片不会发送: {}",
                    "Un enlace no se envía: {}",
                    "Eine Verknüpfung wird nicht gesendet: {}",
                ],
                &[&path.display().to_string()],
            ));
        }
    }
    // Higher than the preview cap: an uncompressed photo is larger than 32 MiB,
    // and reducing it is the stretch of time a revoked consent is checked against.
    // The read still stops, so a multi-gigabyte file is not loaded whole.
    let capped = crate::fs_safe::read_capped(path, VISION_READ_LIMIT, false)
        .map_err(|detail| cannot_open(lang, &detail.to_string()))?;
    if capped.truncated {
        return Err(fill(
            lang,
            [
                "이미지가 제한보다 큽니다: {}",
                "The image is larger than the limit: {}",
                "画像が制限より大きいです: {}",
                "图片超过大小限制: {}",
                "La imagen supera el límite: {}",
                "Das Bild ist größer als das Limit: {}",
            ],
            &[&path.display().to_string()],
        ));
    }
    let img = upright_from_bytes(&capped.bytes).map_err(|e| cannot_open(lang, &e.to_string()))?;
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

/// The request for `task` about the image in `data_url`.
///
/// Korean when `is_ko` is set, English otherwise. The prompt tells the model which
/// of those two languages to answer in, so it is not translated further.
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
        json_schema: None,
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

/// How long the worker waits for the local model to load before it says "준비 중"
/// (the model goes on loading; "다시 시도" asks again).
pub const LOCAL_READY_WAIT: Duration = Duration::from_secs(30);

/// How long one local image request may take (plan 3.5: 60 s for images).
pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(60);

/// The worker's limits; tests make them short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub ready_wait: Duration,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ready_wait: LOCAL_READY_WAIT,
            timeout: LOCAL_TIMEOUT,
        }
    }
}

/// Why nothing can be asked about an image now. Nothing is sent, and no other
/// answer (another model, a guess) is given instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// Image description is off in the settings; `true` when the local model can be
    /// installed.
    Off(bool),
    /// The local model was chosen and cannot answer.
    Local(LocalModelLine),
    /// The chosen connection is gone from the settings.
    NoConnection,
    /// The connection (named) is external and image description was not allowed for it.
    NoConsent(String),
    /// The connection (named) failed too often and is left alone for a while.
    Disconnected(String, Duration),
    /// The connection (named) does not read images.
    NoCapability(String),
}

impl Blocked {
    /// The line shown instead of an answer.
    pub fn message(&self, lang: Language) -> String {
        match self {
            Blocked::Off(_) => lang
                .pick([
                    "이미지 설명이 꺼져 있습니다. AI 설정에서 로컬 모델이나 연결을 고르세요.",
                    "Image description is off. Choose the local model or a connection in the AI settings.",
                    "画像の説明はオフです。AI 設定でローカルモデルか接続を選んでください。",
                    "图片说明已关闭。请在 AI 设置中选择本地模型或连接。",
                    "La descripción de imágenes está desactivada. Elija el modelo local o una conexión en los ajustes de IA.",
                    "Die Bildbeschreibung ist aus. Wählen Sie in den KI-Einstellungen das lokale Modell oder eine Verbindung.",
                ])
                .to_string(),
            Blocked::Local(line) => match &line.model {
                LocalModel::Status(FeatureStatus::Damaged(f)) => fill(
                    lang,
                    [
                        "로컬 이미지 이해 모델 파일({})이 손상되었습니다.",
                        "A file of the local image model ({}) is damaged.",
                        "ローカル画像理解モデルのファイル（{}）が壊れています。",
                        "本地图像理解模型的文件（{}）已损坏。",
                        "Un archivo del modelo local de imágenes ({}) está dañado.",
                        "Eine Datei des lokalen Bildmodells ({}) ist beschädigt.",
                    ],
                    &[f.as_str()],
                ),
                LocalModel::Installing => lang
                    .pick([
                        "로컬 이미지 이해 모델을 설치하는 중입니다.",
                        "The local image model is being installed.",
                        "ローカル画像理解モデルをインストールしています。",
                        "正在安装本地图像理解模型。",
                        "El modelo local de imágenes se está instalando.",
                        "Das lokale Bildmodell wird installiert.",
                    ])
                    .to_string(),
                LocalModel::Unavailable => lang
                    .pick([
                        "이 컴퓨터에서는 로컬 이미지 이해 모델을 쓸 수 없습니다.",
                        "The local image model cannot run on this computer.",
                        "このコンピューターではローカル画像理解モデルを使えません。",
                        "这台电脑无法运行本地图像理解模型。",
                        "El modelo local de imágenes no puede ejecutarse en este equipo.",
                        "Das lokale Bildmodell kann auf diesem Computer nicht laufen.",
                    ])
                    .to_string(),
                _ => lang
                    .pick([
                        "로컬 이미지 이해 모델(LFM3-VL-2B)이 설치되어 있지 않습니다.",
                        "The local image model (LFM3-VL-2B) is not installed.",
                        "ローカル画像理解モデル（LFM3-VL-2B）がインストールされていません。",
                        "本地图像理解模型（LFM3-VL-2B）尚未安装。",
                        "El modelo local de imágenes (LFM3-VL-2B) no está instalado.",
                        "Das lokale Bildmodell (LFM3-VL-2B) ist nicht installiert.",
                    ])
                    .to_string(),
            },
            Blocked::NoConnection => lang
                .pick([
                    "이미지 설명에 고른 AI 연결이 없습니다. 설정에서 다시 고르세요.",
                    "The AI connection chosen for image description is gone. Choose one again in the settings.",
                    "画像の説明に選んだ AI 接続がありません。設定でもう一度選んでください。",
                    "为图片说明所选的 AI 连接已不存在。请在设置中重新选择。",
                    "La conexión de IA elegida para la descripción de imágenes ya no está. Elija una de nuevo en los ajustes.",
                    "Die für die Bildbeschreibung gewählte KI-Verbindung ist weg. Wählen Sie in den Einstellungen erneut eine aus.",
                ])
                .to_string(),
            Blocked::NoConsent(name) => fill(
                lang,
                [
                    "'{}'에 이미지 축소본을 보내는 데 동의하지 않아 아무것도 보내지 않았습니다. AI 설정에서 동의할 수 있습니다.",
                    "Sending reduced images to '{}' was not allowed, so nothing was sent. You can allow it in the AI settings.",
                    "'{}' へ画像の縮小版を送ることに同意していないため、何も送りませんでした。AI 設定で同意できます。",
                    "未同意向“{}”发送缩小后的图片，因此什么都没有发送。您可以在 AI 设置中同意。",
                    "No se permitió enviar imágenes reducidas a «{}», así que no se envió nada. Puede permitirlo en los ajustes de IA.",
                    "Das Senden verkleinerter Bilder an „{}“ war nicht erlaubt, daher wurde nichts gesendet. Sie können es in den KI-Einstellungen erlauben.",
                ],
                &[name.as_str()],
            ),
            Blocked::Disconnected(name, left) => {
                let secs = left.as_secs().to_string();
                fill(
                    lang,
                    [
                        "'{}' 연결이 끊겼습니다 ({}초 뒤 다시 시도).",
                        "'{}' is disconnected (tried again in {} s).",
                        "'{}' の接続が切れています（{} 秒後に再試行）。",
                        "“{}”连接已断开（{} 秒后重试）。",
                        "«{}» está desconectado (se reintenta en {} s).",
                        "„{}“ ist getrennt (erneuter Versuch in {} s).",
                    ],
                    &[name.as_str(), secs.as_str()],
                )
            }
            Blocked::NoCapability(name) => fill(
                lang,
                [
                    "'{}'는 이미지를 읽지 못합니다. [연결 시험]으로 다시 확인하세요.",
                    "'{}' does not read images. Run [Test connection] to check again.",
                    "'{}' は画像を読み取れません。[接続テスト] でもう一度確認してください。",
                    "“{}”无法读取图片。请运行［连接测试］再次确认。",
                    "«{}» no lee imágenes. Ejecute [Probar conexión] para comprobarlo de nuevo.",
                    "„{}“ liest keine Bilder. Führen Sie [Verbindung testen] erneut aus.",
                ],
                &[name.as_str()],
            ),
        }
    }

    /// Whether to offer installing the local model.
    pub fn wants_install(&self) -> bool {
        match self {
            Blocked::Off(can) => *can,
            Blocked::Local(line) => line.can_install(),
            _ => false,
        }
    }
}

/// Where the requests go.
#[derive(Debug, Clone)]
pub enum Route {
    /// LFM3-VL-2B on the app's llama-server ([`Role::Vision`]) under this data folder.
    Local(Layout),
    /// A connection that reads images.
    External(ConnectionTarget),
}

/// Picks the route from the image description setting. Cheap: no network. `local` is
/// the local model's state, read only when the setting is "로컬" or "끔".
pub fn route_for(
    cfg: &AiConfig,
    local: impl FnOnce() -> LocalModelLine,
    layout: Option<&Layout>,
    health: &ConnectionHealth,
    now: Instant,
) -> Result<Route, Blocked> {
    match cfg.route(AiFeature::Vision) {
        FeatureRoute::Off => Err(Blocked::Off(local().can_install())),
        FeatureRoute::Local => {
            let line = local();
            match layout {
                Some(layout) if line.is_ready() => Ok(Route::Local(layout.clone())),
                Some(_) => Err(Blocked::Local(line)),
                None => Err(Blocked::Local(LocalModelLine {
                    model: LocalModel::Unavailable,
                    ..line
                })),
            }
        }
        FeatureRoute::External(id) => {
            let (Some(conn), Some(target)) = (cfg.connection(id), cfg.connection_target(id)) else {
                return Err(Blocked::NoConnection);
            };
            if !conn.has_consent(AiFeature::Vision) {
                return Err(Blocked::NoConsent(conn.name.clone()));
            }
            if let Some(left) = health.disconnected_for(id, now) {
                return Err(Blocked::Disconnected(conn.name.clone(), left));
            }
            if !target.caps.vision {
                return Err(Blocked::NoCapability(conn.name.clone()));
            }
            Ok(Route::External(target))
        }
    }
}

/// [`route_for`] with the app's install record and data folder, now.
pub fn route_now(
    cfg: &AiConfig,
    hub: &mut ModelInstallerHub,
    health: &ConnectionHealth,
) -> Result<Route, Blocked> {
    let layout = hub.layout.clone();
    route_for(
        cfg,
        || hub.local_model_line(Feature::Vision),
        layout.as_ref(),
        health,
        Instant::now(),
    )
}

/// The connection and host an external run sends to, checked against the current
/// settings before each image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentScope {
    pub connection_id: String,
    /// [`crate::ai_connection::url_origin`] of the address the run sends to.
    pub origin: String,
}

impl ConsentScope {
    /// The scope of `route`; `None` for the local model.
    pub fn of(route: &Route) -> Option<Self> {
        match route {
            Route::External(t) => Some(ConsentScope {
                connection_id: t.id.clone(),
                origin: crate::ai_connection::url_origin(&t.base_url),
            }),
            Route::Local(_) => None,
        }
    }

    /// Whether `cfg` still lets images go to this connection and host: the connection
    /// exists, still points at the same origin and has the consent.
    pub fn still_given(&self, cfg: &AiConfig) -> bool {
        cfg.connection(&self.connection_id)
            .is_some_and(|c| c.origin() == self.origin && c.has_consent(AiFeature::Vision))
    }
}

/// Shared between the worker and the UI.
#[derive(Debug, Default)]
pub struct Progress {
    /// Images answered (or failed) so far.
    pub done: AtomicUsize,
    /// Waiting for the local model to load.
    pub preparing: AtomicBool,
    /// Set by the UI: stop after the current request.
    pub cancel: AtomicBool,
    /// Set by the UI when the settings no longer allow sending to this run's
    /// connection and host ([`ConsentScope::still_given`]): no further image is sent.
    pub consent_revoked: AtomicBool,
}

impl Progress {
    /// What every image is checked against right before it is sent.
    pub fn guard(&self) -> SendGuard<'_> {
        SendGuard {
            cancel: &self.cancel,
            consent_revoked: &self.consent_revoked,
        }
    }
}

/// The result of a run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    /// One per image tried, in order: the description or the file name, or why there
    /// is none. Images after a stop are left out.
    pub answers: Vec<(PathBuf, Result<String, String>)>,
    /// Why the run stopped before the last image, if it did.
    pub note: Option<String>,
    /// Offer installing the local model.
    pub install_hint: bool,
    pub cancelled: bool,
    pub consent_revoked: bool,
}

fn local_error(e: &RuntimeError, lang: Language) -> String {
    match e {
        RuntimeError::Preparing(_) => lang
            .pick([
                "로컬 이미지 이해 모델을 준비하는 중입니다. 준비가 끝나면 다시 시도하세요.",
                "The local image model is getting ready. Try again when it is ready.",
                "ローカル画像理解モデルを準備しています。準備ができたらもう一度試してください。",
                "本地图像理解模型正在准备。准备好后再试。",
                "El modelo local de imágenes se está preparando. Inténtelo de nuevo cuando esté listo.",
                "Das lokale Bildmodell wird vorbereitet. Versuchen Sie es erneut, wenn es bereit ist.",
            ])
            .to_string(),
        e => {
            let why = e.message(lang);
            fill(
                lang,
                [
                    "로컬 AI를 쓸 수 없습니다: {}",
                    "The local AI cannot be used: {}",
                    "ローカル AI を使えません: {}",
                    "无法使用本地 AI：{}",
                    "No se puede usar la IA local: {}",
                    "Die lokale KI kann nicht verwendet werden: {}",
                ],
                &[&why],
            )
        }
    }
}

/// Asks `task` about every image of `paths` on `route`, one after another. Blocks on
/// the network and on the local model, so call it on a worker thread. A file that
/// cannot be read fails alone; a failed request stops the run (the rest is not sent).
pub fn run(
    task: Task,
    paths: &[PathBuf],
    route: Route,
    health: &ConnectionHealth,
    progress: &Progress,
    lang: Language,
    limits: Limits,
) -> Outcome {
    let mut out = Outcome::default();
    match route {
        Route::Local(layout) => {
            progress.preparing.store(true, Ordering::SeqCst);
            let ep =
                supervisor::for_layout(&layout).endpoint_within(Role::Vision, limits.ready_wait);
            progress.preparing.store(false, Ordering::SeqCst);
            match ep {
                Err(e) => {
                    out.install_hint =
                        matches!(e, RuntimeError::NotInstalled(_) | RuntimeError::Broken(..));
                    out.note = Some(local_error(&e, lang));
                }
                Ok(ep) => {
                    let ep = ep.with_timeout(limits.timeout);
                    each(task, paths, progress, lang, &mut out, false, |req| {
                        ep.chat(req)
                    });
                }
            }
        }
        Route::External(target) => {
            let id = target.id.clone();
            let client = OpenAiCompatClient::new(target);
            let sleep = |d: Duration| std::thread::sleep(d);
            let guard = progress.guard();
            each(task, paths, progress, lang, &mut out, true, |req| {
                health.run_guarded(&id, &guard, || client.chat(req), sleep)
            });
        }
    }
    out
}

fn each(
    task: Task,
    paths: &[PathBuf],
    progress: &Progress,
    lang: Language,
    out: &mut Outcome,
    external: bool,
    ask: impl FnMut(&ChatRequest) -> Result<String, AiError>,
) {
    let thumb = |path: &Path| thumbnail_data_url(path, lang);
    each_with(task, paths, progress, lang, out, external, thumb, ask);
}

/// [`each`] with the reduced copy made by `thumb`.
#[allow(clippy::too_many_arguments)]
fn each_with(
    task: Task,
    paths: &[PathBuf],
    progress: &Progress,
    lang: Language,
    out: &mut Outcome,
    external: bool,
    mut thumb: impl FnMut(&Path) -> Result<String, String>,
    mut ask: impl FnMut(&ChatRequest) -> Result<String, AiError>,
) {
    let guard = progress.guard();
    for path in paths {
        // Checked before every image: a consent revoked mid-run sends nothing more.
        if let Err(halt) = guard.check() {
            stop(halt, lang, out);
            return;
        }
        let url = thumb(path);
        // Checked again right before sending, with the guard every external send (and
        // retry) goes through: a big image takes seconds to decode, and a cancel or a
        // revoked consent meanwhile must keep it here.
        let answer = url.map(|url| match guard.check() {
            // The prompt only asks the model to answer in Korean or English.
            Ok(()) => ask(&request(task, url, lang == Language::Korean)),
            Err(halt) => Err(AiError::Stopped(halt)),
        });
        let result = match answer {
            Err(e) => Err(e),
            Ok(Err(AiError::Stopped(halt))) => {
                let why = stop(halt, lang, out);
                out.answers.push((path.clone(), Err(why)));
                return;
            }
            Ok(Err(e)) => {
                let who = if external {
                    lang.pick([
                        "외부 AI 연결",
                        "external AI connection",
                        "外部 AI 接続",
                        "外部 AI 连接",
                        "conexión de IA externa",
                        "externe KI-Verbindung",
                    ])
                } else {
                    lang.pick([
                        "로컬 AI",
                        "local AI",
                        "ローカル AI",
                        "本地 AI",
                        "IA local",
                        "lokale KI",
                    ])
                };
                let why = e.message(lang);
                let e = format!("({who}) {why}");
                out.answers.push((path.clone(), Err(e.clone())));
                progress.done.fetch_add(1, Ordering::SeqCst);
                out.note = Some(e);
                return;
            }
            Ok(Ok(text)) => read_answer(task, &text, path, lang),
        };
        out.answers.push((path.clone(), result));
        progress.done.fetch_add(1, Ordering::SeqCst);
    }
}

/// Records in `out` why the run stopped; returns the line for an image not sent.
fn stop(halt: Halt, lang: Language, out: &mut Outcome) -> String {
    match halt {
        Halt::Cancelled => {
            out.cancelled = true;
            lang.pick([
                "취소되어 보내지 않았습니다.",
                "Cancelled; not sent.",
                "キャンセルされたため、送信しませんでした。",
                "已取消，未发送。",
                "Cancelado; no se envió.",
                "Abgebrochen; nicht gesendet.",
            ])
            .to_string()
        }
        Halt::ConsentRevoked => {
            out.consent_revoked = true;
            let note = lang
                .pick([
                    "중단됨: 이미지 설명 동의가 철회되어 남은 이미지는 보내지 않았습니다.",
                    "Stopped: the consent for image description was revoked, so the remaining images were not sent.",
                    "中断しました: 画像説明の同意が撤回されたため、残りの画像は送りませんでした。",
                    "已停止：图片说明的同意已撤回，因此剩余图片未发送。",
                    "Detenido: se revocó el consentimiento para la descripción de imágenes, así que las imágenes restantes no se enviaron.",
                    "Angehalten: Die Einwilligung zur Bildbeschreibung wurde widerrufen, daher wurden die übrigen Bilder nicht gesendet.",
                ])
                .to_string();
            out.note = Some(note.clone());
            note
        }
    }
}

/// The description or the file name in a model's answer.
fn read_answer(task: Task, text: &str, path: &Path, lang: Language) -> Result<String, String> {
    let unusable = || {
        lang.pick([
            "모델의 답에서 쓸 수 있는 내용을 찾지 못했습니다.",
            "The model's answer had nothing usable.",
            "モデルの答えから使える内容が見つかりませんでした。",
            "在模型的回答中没有找到可用内容。",
            "La respuesta del modelo no tenía nada utilizable.",
            "Die Antwort des Modells enthielt nichts Verwendbares.",
        ])
        .to_string()
    };
    match task {
        Task::Describe => Some(clean_answer(text))
            .filter(|t| !t.is_empty())
            .ok_or_else(unusable),
        Task::Name => {
            let original = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            name_hint(text, original).ok_or_else(unusable)
        }
    }
}

/// A run on a worker thread, as the UI holds it.
pub struct Running {
    pub progress: Arc<Progress>,
    result: Arc<Mutex<Option<Outcome>>>,
    pub total: usize,
    consent: Option<ConsentScope>,
}

impl Running {
    /// Starts `run` on a thread; `done` is called when it ends (a repaint request).
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        task: Task,
        paths: Vec<PathBuf>,
        route: Route,
        health: ConnectionHealth,
        lang: Language,
        limits: Limits,
        done: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        let consent = ConsentScope::of(&route);
        let progress = Arc::new(Progress::default());
        let result = Arc::new(Mutex::new(None));
        let (p, r, total) = (progress.clone(), result.clone(), paths.len());
        std::thread::Builder::new()
            .name("vision".into())
            .spawn(move || {
                let out = run(task, &paths, route, &health, &p, lang, limits);
                if let Ok(mut slot) = r.lock() {
                    *slot = Some(out);
                }
                done();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            progress,
            result,
            total,
            consent,
        })
    }

    /// A run whose outcome is already in hand. Tests use it to deliver a result
    /// without a model.
    #[cfg(test)]
    pub fn finished_for_test(outcome: Outcome) -> Self {
        Self {
            progress: Arc::new(Progress {
                done: AtomicUsize::new(outcome.answers.len()),
                preparing: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                consent_revoked: AtomicBool::new(false),
            }),
            result: Arc::new(Mutex::new(Some(outcome))),
            total: 1,
            consent: None,
        }
    }

    /// The outcome once the worker has finished (only once).
    pub fn take(&self) -> Option<Outcome> {
        self.result.lock().ok().and_then(|mut slot| slot.take())
    }

    /// Tells the worker to send no further image once `cfg` no longer allows its
    /// connection and host.
    pub fn check_consent(&self, cfg: &AiConfig) {
        if let Some(scope) = &self.consent {
            if !scope.still_given(cfg) {
                self.progress.consent_revoked.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Stops after the current request.
    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::SeqCst);
    }

    /// Waiting for the local model to load.
    pub fn preparing(&self) -> bool {
        self.progress.preparing.load(Ordering::SeqCst)
    }

    /// Images answered so far.
    pub fn done(&self) -> usize {
        self.progress.done.load(Ordering::SeqCst).min(self.total)
    }
}

#[cfg(test)]
mod tests {
    fn upright_thumbnail(path: &Path) -> image::ImageResult<image::DynamicImage> {
        upright_from_bytes(&std::fs::read(path)?)
    }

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
        let url = thumbnail_data_url(&path, Language::Korean).unwrap();
        let b64 = url.strip_prefix("data:image/jpeg;base64,").unwrap();
        assert!(b64.len().is_multiple_of(4));
        assert!(
            thumbnail_data_url(&dir.path().join("missing.png"), Language::Korean)
                .unwrap_err()
                .contains("이미지를 열 수 없습니다")
        );
    }

    /// A symlink is refused before any byte of the target is read. Following
    /// the link would return a data URL and this test would fail.
    #[cfg(unix)]
    #[test]
    fn a_symlink_image_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("photo.png");
        image::RgbImage::new(8, 8).save(&real).unwrap();
        let before = std::fs::read(&real).unwrap();
        let link = dir.path().join("link.png");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = thumbnail_data_url(&link, Language::Korean).unwrap_err();
        assert!(err.contains("링크의 그림은 보내지 않습니다"), "{err}");
        assert!(!err.contains("data:image"), "{err}");
        assert_eq!(std::fs::read(&real).unwrap(), before);
    }

    /// A JPEG of `img` at `path`, with an EXIF Orientation tag when `orientation` is set.
    fn jpeg_with_orientation(path: &Path, img: &image::RgbImage, orientation: Option<u8>) {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
        if let Some(o) = orientation {
            // A TIFF block with one entry: Orientation (0x0112), a SHORT.
            let exif = [
                b"II*\0".as_slice(),
                &[8, 0, 0, 0, 1, 0],
                &[0x12, 0x01, 3, 0, 1, 0, 0, 0, o, 0, 0, 0],
                &[0, 0, 0, 0],
            ]
            .concat();
            enc.set_exif_metadata(exif).unwrap();
        }
        let (w, h) = img.dimensions();
        enc.write_image(img, w, h, image::ExtendedColorType::Rgb8)
            .unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn the_reduced_copy_is_turned_upright_by_the_exif_orientation() {
        let dir = tempfile::tempdir().unwrap();
        for (name, sideways) in [("plain.jpg", None), ("sideways.jpg", Some(6))] {
            let path = dir.path().join(name);
            jpeg_with_orientation(&path, &image::RgbImage::new(1600, 800), sideways);
            let back = upright_thumbnail(&path).unwrap();
            let size = if sideways.is_some() {
                (THUMB_MAX / 2, THUMB_MAX)
            } else {
                (THUMB_MAX, THUMB_MAX / 2)
            };
            assert_eq!((back.width(), back.height()), size, "{name}");
        }
    }

    #[test]
    fn every_exif_orientation_puts_the_corners_where_they_belong() {
        const R: [u8; 3] = [255, 0, 0];
        const G: [u8; 3] = [0, 255, 0];
        const B: [u8; 3] = [0, 0, 255];
        const W: [u8; 3] = [255, 255, 255];
        // Stored: red top left, green top right, blue bottom left, white bottom right.
        let img = image::RgbImage::from_fn(64, 32, |x, y| {
            image::Rgb(match (x < 32, y < 16) {
                (true, true) => R,
                (false, true) => G,
                (true, false) => B,
                (false, false) => W,
            })
        });
        let dir = tempfile::tempdir().unwrap();
        // EXIF orientation -> upright size and corners (top left, top right,
        // bottom left, bottom right).
        for (o, size, corners) in [
            (1, (64, 32), [R, G, B, W]),
            (2, (64, 32), [G, R, W, B]), // mirrored left-right
            (3, (64, 32), [W, B, G, R]), // turned 180°
            (4, (64, 32), [B, W, R, G]), // mirrored top-bottom
            (5, (32, 64), [R, B, G, W]), // mirrored across the main diagonal
            (6, (32, 64), [B, R, W, G]), // turned 90° clockwise
            (7, (32, 64), [W, G, B, R]), // mirrored across the other diagonal
            (8, (32, 64), [G, W, R, B]), // turned 90° counterclockwise
        ] {
            let path = dir.path().join(format!("o{o}.jpg"));
            jpeg_with_orientation(&path, &img, Some(o));
            let back = upright_thumbnail(&path).unwrap().to_rgb8();
            assert_eq!(back.dimensions(), size, "orientation {o}");
            let (w, h) = size;
            let at = [(4, 4), (w - 5, 4), (4, h - 5), (w - 5, h - 5)];
            for ((x, y), want) in at.into_iter().zip(corners) {
                let got = back.get_pixel(x, y).0;
                let near = got.iter().zip(want).all(|(g, w)| g.abs_diff(w) < 40);
                assert!(
                    near,
                    "orientation {o} at ({x}, {y}): {got:?}, want {want:?}"
                );
            }
        }
    }

    /// A PNG with no pixel data whose header claims `width` x `height` RGB pixels.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xedb8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, no interlace
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        // The decoder reads up to the first IDAT before it reports the size.
        for chunk in [ihdr, b"IDAT".to_vec(), b"IEND".to_vec()] {
            png.extend_from_slice(&(chunk.len() as u32 - 4).to_be_bytes());
            png.extend_from_slice(&chunk);
            png.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        png
    }

    #[test]
    fn a_file_claiming_huge_dimensions_is_refused_before_any_allocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.png");
        // 40000 x 40000 RGB is 4.8 GB, far over the 512 MiB limit.
        std::fs::write(&path, png_header(40_000, 40_000)).unwrap();
        let err = upright_thumbnail(&path).unwrap_err();
        assert!(matches!(err, image::ImageError::Limits(_)), "{err:?}");
        assert!(thumbnail_data_url(&path, Language::English)
            .unwrap_err()
            .starts_with("Cannot open the image"));

        // A real picture under the limit still opens.
        let ok = dir.path().join("ok.png");
        image::RgbImage::new(64, 32).save(&ok).unwrap();
        let back = upright_thumbnail(&ok).unwrap();
        assert_eq!((back.width(), back.height()), (64, 32));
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

    fn line(model: LocalModel) -> LocalModelLine {
        LocalModelLine {
            model,
            name: Some("LFM3-VL-2B-QAD-Q4_0.gguf".into()),
            size: 1,
        }
    }

    fn installed() -> LocalModelLine {
        line(LocalModel::Status(FeatureStatus::Installed))
    }

    fn not_installed() -> LocalModelLine {
        line(LocalModel::Status(FeatureStatus::NotInstalled))
    }

    /// Settings with image description on an external connection that reads images.
    fn external_config(consent: bool) -> (AiConfig, String) {
        let mut cfg = crate::config::AppConfig::default().ai;
        let id = cfg.add_connection(crate::config::ConnectionPreset::LlamaServer);
        let conn = cfg.connection_mut(&id).unwrap();
        conn.name = "Team server".into();
        conn.base_url = "https://ai.example.com/v1".into();
        conn.caps.vision = true;
        let origin = conn.origin();
        if consent {
            assert!(cfg.grant_consent(&id, AiFeature::Vision, &origin));
        }
        cfg.set_route(AiFeature::Vision, FeatureRoute::External(id.clone()));
        (cfg, id)
    }

    fn route(cfg: &AiConfig, local: LocalModelLine) -> Result<Route, Blocked> {
        let layout = Layout::new("/data".into());
        route_for(
            cfg,
            || local,
            Some(&layout),
            &ConnectionHealth::default(),
            Instant::now(),
        )
    }

    #[test]
    fn off_or_a_missing_local_model_blocks_and_offers_the_install() {
        let mut cfg = crate::config::AppConfig::default().ai;
        assert_eq!(
            route(&cfg, not_installed()).unwrap_err(),
            Blocked::Off(true)
        );
        assert_eq!(route(&cfg, installed()).unwrap_err(), Blocked::Off(false));
        assert!(Blocked::Off(true).wants_install());
        assert!(!Blocked::Off(false).wants_install());

        cfg.set_route(AiFeature::Vision, FeatureRoute::Local);
        let blocked = route(&cfg, not_installed()).unwrap_err();
        assert!(blocked.wants_install());
        assert!(blocked
            .message(Language::Korean)
            .contains("설치되어 있지 않습니다"));
        let damaged = line(LocalModel::Status(FeatureStatus::Damaged("m.gguf".into())));
        let blocked = route(&cfg, damaged).unwrap_err();
        assert!(blocked.wants_install());
        assert!(blocked.message(Language::Korean).contains("m.gguf"));
        let blocked = route(&cfg, line(LocalModel::Installing)).unwrap_err();
        assert!(!blocked.wants_install());
        let update = line(LocalModel::Status(FeatureStatus::UpdateAvailable));
        assert!(matches!(route(&cfg, update), Ok(Route::Local(_))));
        assert!(matches!(route(&cfg, installed()), Ok(Route::Local(_))));
        // No data folder: nothing local can run.
        let none = route_for(
            &cfg,
            installed,
            None,
            &ConnectionHealth::default(),
            Instant::now(),
        );
        assert!(matches!(
            none,
            Err(Blocked::Local(LocalModelLine {
                model: LocalModel::Unavailable,
                ..
            }))
        ));
    }

    #[test]
    fn an_external_connection_needs_the_consent_and_image_input() {
        let (cfg, _) = external_config(false);
        let blocked = route(&cfg, installed()).unwrap_err();
        assert_eq!(blocked, Blocked::NoConsent("Team server".into()));
        assert!(blocked
            .message(Language::Korean)
            .contains("아무것도 보내지 않았습니다"));

        let (mut cfg, id) = external_config(true);
        assert!(matches!(route(&cfg, installed()), Ok(Route::External(t)) if t.id == id));
        cfg.connection_mut(&id).unwrap().caps.vision = false;
        assert_eq!(
            route(&cfg, installed()).unwrap_err(),
            Blocked::NoCapability("Team server".into())
        );

        let (cfg, id) = external_config(true);
        let health = ConnectionHealth::default();
        for _ in 0..crate::ai_connection::FAILURES_TO_DISCONNECT {
            let _ = health.run(
                &id,
                || Err::<(), _>(AiError::Connect("down".into())),
                |_| {},
            );
        }
        let blocked = route_for(&cfg, installed, None, &health, Instant::now()).unwrap_err();
        assert!(matches!(&blocked, Blocked::Disconnected(n, _) if n == "Team server"));

        let (mut cfg, _) = external_config(true);
        cfg.connections.clear();
        assert_eq!(route(&cfg, installed()).unwrap_err(), Blocked::NoConnection);
    }

    #[test]
    fn the_consent_scope_follows_the_connection_and_its_host() {
        let (mut cfg, id) = external_config(true);
        let Ok(r) = route(&cfg, installed()) else {
            panic!("an external route");
        };
        let scope = ConsentScope::of(&r).unwrap();
        assert!(scope.still_given(&cfg));
        cfg.connection_mut(&id).unwrap().base_url = "https://other.example.com/v1".into();
        assert!(!scope.still_given(&cfg));
        // Pointed at this computer, the connection needs no consent, but the run was
        // set up for the external host and still sends there.
        cfg.connection_mut(&id).unwrap().base_url = "http://127.0.0.1:8080/v1".into();
        assert!(!scope.still_given(&cfg));

        let (mut cfg, id) = external_config(true);
        let scope = ConsentScope::of(&route(&cfg, installed()).unwrap()).unwrap();
        cfg.revoke_consent(&id, AiFeature::Vision);
        assert!(!scope.still_given(&cfg));
        assert_eq!(
            ConsentScope::of(&Route::Local(Layout::new("/x".into()))),
            None
        );
    }

    /// Three images in a fresh folder; the second is not an image at all.
    fn three_images() -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = ["a.png", "b.png", "c.png"]
            .iter()
            .map(|n| dir.path().join(n))
            .collect();
        image::RgbImage::new(8, 8).save(&paths[0]).unwrap();
        std::fs::write(&paths[1], b"not a png").unwrap();
        image::RgbImage::new(8, 8).save(&paths[2]).unwrap();
        (dir, paths)
    }

    #[test]
    fn an_unreadable_image_fails_alone_and_answers_are_cleaned() {
        let (_dir, paths) = three_images();
        let progress = Progress::default();
        let mut out = Outcome::default();
        let mut sent = Vec::new();
        each(
            Task::Name,
            &paths,
            &progress,
            Language::Korean,
            &mut out,
            false,
            |req| {
                sent.push(req.image_data_url.clone().unwrap());
                Ok("<think></think>\n\"작은 검은 사각형\"".into())
            },
        );
        assert_eq!(sent.len(), 2);
        assert!(sent
            .iter()
            .all(|u| u.starts_with("data:image/jpeg;base64,")));
        assert_eq!(out.answers.len(), 3);
        assert_eq!(out.answers[0].1, Ok("작은_검은_사각형.png".into()));
        assert!(out.answers[1]
            .1
            .as_ref()
            .unwrap_err()
            .contains("이미지를 열 수 없습니다"));
        assert_eq!(out.answers[2].1, Ok("작은_검은_사각형.png".into()));
        assert_eq!(progress.done.load(Ordering::SeqCst), 3);
        assert_eq!(out.note, None);
    }

    #[test]
    fn a_failed_request_stops_the_run_and_sends_nothing_more() {
        let (_dir, paths) = three_images();
        let paths = [paths[0].clone(), paths[2].clone(), paths[0].clone()];
        let mut out = Outcome::default();
        let mut asked = 0;
        each(
            Task::Describe,
            &paths,
            &Progress::default(),
            Language::Korean,
            &mut out,
            true,
            |_| {
                asked += 1;
                if asked == 1 {
                    Ok("검은 사각형입니다.".into())
                } else {
                    Err(AiError::Timeout("timed out".into()))
                }
            },
        );
        assert_eq!(asked, 2);
        assert_eq!(out.answers.len(), 2);
        assert_eq!(out.answers[0].1, Ok("검은 사각형입니다.".into()));
        let err = out.answers[1].1.clone().unwrap_err();
        assert!(err.starts_with("(외부 AI 연결)"), "{err}");
        assert_eq!(out.note, Some(err));
    }

    #[test]
    fn an_empty_answer_is_a_failure_not_a_description() {
        let (_dir, paths) = three_images();
        let mut out = Outcome::default();
        each(
            Task::Describe,
            &paths[..1],
            &Progress::default(),
            Language::Korean,
            &mut out,
            false,
            |_| Ok("<think>hmm</think>  ".into()),
        );
        assert!(out.answers[0]
            .1
            .as_ref()
            .unwrap_err()
            .contains("쓸 수 있는 내용"));
    }

    #[test]
    fn cancel_and_a_revoked_consent_stop_before_the_next_image() {
        let (_dir, paths) = three_images();
        for revoke in [false, true] {
            let progress = Progress::default();
            let mut out = Outcome::default();
            let mut asked = 0;
            each(
                Task::Name,
                &paths,
                &progress,
                Language::Korean,
                &mut out,
                true,
                |_| {
                    asked += 1;
                    if revoke {
                        progress.consent_revoked.store(true, Ordering::SeqCst);
                    } else {
                        progress.cancel.store(true, Ordering::SeqCst);
                    }
                    Ok("name".into())
                },
            );
            assert_eq!(asked, 1);
            assert_eq!(out.answers.len(), 1);
            assert_eq!(out.cancelled, !revoke);
            assert_eq!(out.consent_revoked, revoke);
            assert_eq!(out.note.is_some(), revoke);
        }
    }

    #[test]
    fn a_cancel_or_revoke_while_the_copy_is_made_sends_nothing() {
        let (_dir, paths) = three_images();
        for revoke in [false, true] {
            let progress = Progress::default();
            let mut out = Outcome::default();
            let mut asked = 0;
            let thumb = |_: &Path| {
                if revoke {
                    progress.consent_revoked.store(true, Ordering::SeqCst);
                } else {
                    progress.cancel.store(true, Ordering::SeqCst);
                }
                Ok("data:image/jpeg;base64,".to_string())
            };
            each_with(
                Task::Name,
                &paths,
                &progress,
                Language::Korean,
                &mut out,
                true,
                thumb,
                |_| {
                    asked += 1;
                    Ok("name".into())
                },
            );
            assert_eq!(asked, 0);
            assert_eq!(out.answers.len(), 1);
            assert_eq!(out.answers[0].0, paths[0]);
            let why = out.answers[0].1.clone().unwrap_err();
            assert_eq!(out.cancelled, !revoke);
            assert_eq!(out.consent_revoked, revoke);
            if revoke {
                assert!(why.contains("동의가 철회"), "{}", why);
            } else {
                assert!(why.contains("취소"), "{}", why);
            }
            assert_eq!(progress.done.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn a_send_the_guard_stopped_is_a_stop_not_a_failure() {
        let (_dir, paths) = three_images();
        let progress = Progress::default();
        let mut out = Outcome::default();
        let mut asked = 0;
        each(
            Task::Name,
            &paths,
            &progress,
            Language::English,
            &mut out,
            true,
            |_| {
                asked += 1;
                Err(AiError::Stopped(Halt::ConsentRevoked))
            },
        );
        assert_eq!(asked, 1);
        assert!(out.consent_revoked && !out.cancelled);
        assert_eq!(out.answers.len(), 1);
        let why = out.answers[0].1.clone().unwrap_err();
        assert!(why.starts_with("Stopped: the consent"), "{}", why);
        assert_eq!(out.note, Some(why));
        assert_eq!(progress.done.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_running_job_is_told_when_its_consent_goes() {
        let (mut cfg, id) = external_config(true);
        let r = route(&cfg, installed()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Running::start(
            Task::Name,
            Vec::new(),
            r,
            ConnectionHealth::default(),
            Language::Korean,
            Limits::default(),
            move || tx.send(()).unwrap(),
        )
        .unwrap();
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(job.take(), Some(Outcome::default()));
        assert_eq!(job.take(), None);
        job.check_consent(&cfg);
        assert!(!job.progress.consent_revoked.load(Ordering::SeqCst));
        cfg.revoke_consent(&id, AiFeature::Vision);
        job.check_consent(&cfg);
        assert!(job.progress.consent_revoked.load(Ordering::SeqCst));
        job.cancel();
        assert!(job.progress.cancel.load(Ordering::SeqCst));
    }
}
