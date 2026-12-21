use crate::ai_connection::ConnectionHealth;
use crate::ai_runtime::ModelInstallerHub;
use crate::config::{fill_in, AiConfig, Language};
use crate::fs_engine::{format_bytes, FileCategory, FileEntry, ZipEntryInfo};
use crate::i18n::I18n;
use crate::image_editor::{render_preview_image_overlay, ImageQuickEditState};
use crate::llm::manifest::Feature;
use crate::vision::{self, Blocked, Limits, Route, Task};
use eframe::egui;
use image::GenericImageView;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Whether Quick Look is asking to download FFmpeg.
enum FfmpegOffer {
    Idle,
    Ask,
    Running {
        control: Arc<crate::llm::fetch::Control>,
        rx: std::sync::mpsc::Receiver<Result<(), crate::ffmpeg_fetch::Fail>>,
    },
    /// Pause left the `.part` and the byte counters. Resume starts again.
    Paused {
        control: Arc<crate::llm::fetch::Control>,
    },
    Failed(crate::ffmpeg_fetch::Fail),
}

/// Pause keeps the dialog. Cancel closes it. The `.part` stays either way;
/// the fetcher already keeps it for both.
fn pause_keeps_ffmpeg_dialog(code: u8) -> bool {
    code == crate::llm::fetch::PAUSE
}

#[derive(Debug, Clone)]
pub enum PreviewContent {
    None,
    Directory {
        folder_count: usize,
        file_count: usize,
        total_size: u64,
        /// The folder's own modified time, the same text the file list uses.
        modified: String,
        category_counts: Vec<(FileCategory, usize)>,
        sample_items: Vec<String>,
        /// Child folders whose listing failed.
        unread: u64,
        /// The worker is still walking descendants.
        scanning: bool,
        /// The selected folder itself could not be listed.
        error: Option<String>,
    },
    Image {
        width: u32,
        height: u32,
        color_type: String,
        rgb_histogram: [u32; 24],
    },
    TextOrCode {
        text: String,
        line_count: usize,
        word_count: usize,
        char_count: usize,
        editable_buffer: String,
        is_editing: bool,
    },
    PdfDocument {
        version: String,
        page_count: usize,
        metadata: Vec<(String, String)>,
        pages_text: Vec<String>,
        current_page: usize,
    },
    Media {
        media_kind: String, // "Video" or "Audio"
        container_info: String,
        estimated_duration_secs: f32,
        bitrate_kbps: u32,
        sample_rate_hz: u32,
        channels: u16,
        waveform_bars: Vec<f32>,
    },
    Archive {
        entries: Vec<ZipEntryInfo>,
        total_uncompressed: u64,
        total_compressed: u64,
    },
    BinaryHex {
        hex_dump: String,
        head_bytes: usize,
    },
    /// Platform metadata for a PE, ELF, Mach-O, AppImage, desktop file, or
    /// `.app` bundle. The hex page stays folded underneath.
    ExecutableMeta(Box<ExeView>),
}

/// One executable preview: the parsed rows, an optional folder summary for an
/// `.app` bundle, and the same 4096-byte hex page the fallback uses.
#[derive(Debug, Clone)]
pub struct ExeView {
    pub meta: crate::exe_meta::ExeMeta,
    pub hex_dump: String,
    pub head_bytes: usize,
    pub folder: Option<FolderFacts>,
}

/// The directory summary shown under an `.app` bundle's metadata.
#[derive(Debug, Clone)]
pub struct FolderFacts {
    pub folder_count: usize,
    pub file_count: usize,
    pub total_size: u64,
    pub modified: String,
    pub sample_items: Vec<String>,
    pub unread: u64,
}

pub struct QuickLookPreview {
    pub open: bool,
    pub current_path: Option<PathBuf>,
    pub current_entry: Option<FileEntry>,
    pub content: PreviewContent,
    pub image_texture: Option<egui::TextureHandle>,
    pub image_zoom: f32,
    pub fit_to_window: bool,
    pub image_edit_state: ImageQuickEditState,
    pub media_playing: bool,
    pub media_position_secs: f32,
    pub text_search_query: String,
    pub status_banner: Option<String>,
    pub pending_cursor_delta: isize,
    /// `window_id` of the window that opened Quick Look.
    /// Arrow keys move that window's cursor.
    pub opener: Option<usize>,
    pub describe: ImageDescription,
    /// GIF or APNG frames. Empty for a still picture. The first frame alone is
    /// not what an animation shows after time passes.
    pub frames: Vec<crate::picture_frames::Frame>,
    pub frame_clock_ms: u32,
    pub shown_frame: usize,
    /// Rendered markdown. The source stays in [`PreviewContent::TextOrCode`].
    pub markdown: Option<crate::markdown_view::Document>,
    /// SVG source, redrawn as `frame_clock_ms` moves. `None` for other files.
    pub svg_source: Option<String>,
    /// Animated WebP was recognised and not drawn as its first frame.
    pub refused_still: bool,
    /// PCM from a WAV file. The playhead follows samples this transport pulls.
    pub wav: Option<crate::wav_play::Transport>,
    /// The device thread started by Play. Dropping it stops the sound.
    speaker: Option<crate::wav_play::Speaker>,
    /// Video frames decoded off this thread. Empty until the worker finishes.
    video_rx: Option<std::sync::mpsc::Receiver<Result<Vec<crate::video_play::VideoFrame>, String>>>,
    /// Bytes read off the UI thread. Applied by [`QuickLookPreview::poll_read`].
    read_rx: Option<std::sync::mpsc::Receiver<PreviewRead>>,
    read_gen: u64,
    /// Language of banners built while loading. The window copies it from the
    /// app before a file is read.
    pub(crate) lang: crate::config::Language,
    /// Bumped each time a new file starts a metadata read. A result is applied
    /// only when this still matches the watch.
    pub(crate) meta_gen: u64,
    pub(crate) meta_watch: Option<(u64, PathBuf)>,
    /// Offer to download FFmpeg when a video has no decoder.
    ffmpeg: FfmpegOffer,
    /// The last load failed before any bytes were read.
    pub(crate) open_failed: bool,
    /// A folder total is still being counted.
    reading: bool,
    folder_gen: u64,
    folder_rx: Option<std::sync::mpsc::Receiver<crate::folder_scan::Msg>>,
    folder_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Pointer on the Quick Look viewport from the last frame it was drawn.
    /// Archive drag reads this because that viewport has its own button state.
    pub(crate) drag_sight: Option<QuickLookDragSight>,
    /// Space is down and its press has already toggled Quick Look. A later
    /// viewport can see that same hold as `repeat: false`, so the flag is
    /// shared by the root and Quick Look rather than read from one viewport.
    pub(crate) space_held: bool,
}

/// Button and pointer on the Quick Look viewport.
#[derive(Clone, Copy, Debug)]
pub(crate) struct QuickLookDragSight {
    pub primary_down: bool,
    pub pos: Option<egui::Pos2>,
    /// Hover point this frame. `None` after the pointer leaves the viewport,
    /// even when `pos` still holds the last point inside.
    pub hover: Option<egui::Pos2>,
    /// Inner rect in monitor points, when the viewport reported one.
    pub inner: Option<egui::Rect>,
}

/// Spend a plain Space press. The first press toggles. While `held` stays
/// set, a later press is consumed and does not toggle, even when this
/// viewport reports `repeat: false`. A Space release on any viewport clears
/// `held`. Windows also clears it when the key is up, in case the release
/// was missed.
pub(crate) fn consume_plain_space(held: &mut bool, input: &mut egui::InputState) -> bool {
    #[cfg(all(windows, not(test)))]
    if space_key_up() {
        *held = false;
    }
    if input.viewport().focused == Some(false) {
        *held = false;
    }
    let mut pressed = false;
    let mut released = false;
    input.events.retain(|event| match event {
        egui::Event::Key {
            key: egui::Key::Space,
            pressed: false,
            modifiers,
            ..
        } if *modifiers == egui::Modifiers::NONE => {
            released = true;
            false
        }
        egui::Event::Key {
            key: egui::Key::Space,
            pressed: true,
            modifiers,
            ..
        } if *modifiers == egui::Modifiers::NONE => {
            pressed = true;
            false
        }
        _ => true,
    });
    if released {
        *held = false;
    }
    if !pressed || *held {
        return false;
    }
    *held = true;
    true
}

#[cfg(all(windows, not(test)))]
fn space_key_up() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    // VK_SPACE. The high bit is set while the key is down.
    unsafe { GetAsyncKeyState(0x20) >= 0 }
}

/// "이미지 설명" in Quick Look: one image at a time, asked only when the user clicks.
/// The answer is shown and nothing else is done with it.
#[derive(Default)]
pub struct ImageDescription {
    running: Option<(PathBuf, vision::Running)>,
    answer: Option<(PathBuf, Result<String, String>)>,
    install_hint: bool,
    /// Why the image cannot be described now (this frame).
    blocked: Option<Blocked>,
    ask: DescribeAsk,
}

/// What the description bar asked for this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DescribeAsk {
    #[default]
    Nothing,
    Start,
    Install,
}

impl ImageDescription {
    /// Drops what belongs to another file. A request still running for it is
    /// cancelled and its answer is never shown.
    pub fn keep_only(&mut self, path: Option<&Path>) {
        let other = |p: &PathBuf| Some(p.as_path()) != path;
        if self.running.as_ref().is_some_and(|(p, _)| other(p)) {
            if let Some((_, job)) = self.running.take() {
                job.cancel();
            }
        }
        if self.answer.as_ref().is_some_and(|(p, _)| other(p)) {
            self.answer = None;
            self.install_hint = false;
        }
    }

    /// Collects a finished request, and stops one whose consent was withdrawn.
    fn poll(&mut self, cfg: &AiConfig) {
        let Some((path, job)) = &self.running else {
            return;
        };
        job.check_consent(cfg);
        let Some(out) = job.take() else {
            return;
        };
        let path = path.clone();
        self.running = None;
        self.install_hint = out.install_hint;
        let answer = out.answers.into_iter().next().map(|(_, r)| r);
        self.answer = answer.or(out.note.map(Err)).map(|r| (path, r));
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        route: Route,
        health: &ConnectionHealth,
        lang: crate::config::Language,
    ) {
        let ctx = ctx.clone();
        let job = vision::Running::start(
            Task::Describe,
            vec![path.clone()],
            route,
            health.clone(),
            lang,
            Limits::default(),
            move || ctx.request_repaint(),
        );
        self.install_hint = false;
        match job {
            Ok(job) => {
                self.answer = None;
                self.running = Some((path, job));
            }
            Err(e) => self.answer = Some((path, Err(e))),
        }
    }

    /// The bar above the image: the button (or why it is off), progress, the answer.
    fn render(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        let p = crate::ui_kit::Palette::of(ui);
        ui.horizontal_wrapped(|ui| {
            if let Some((_, job)) = &self.running {
                ui.spinner();
                crate::ui_kit::hint(
                    ui,
                    if job.preparing() {
                        i18n.describe_preparing()
                    } else {
                        i18n.describe_reading()
                    },
                );
                if ui.small_button(i18n.common_cancel()).clicked() {
                    job.cancel();
                    self.running = None;
                }
                return;
            }
            let (icon, label) = if self.answer.is_some() {
                (crate::ui_icons::VectorIcon::Refresh, i18n.describe_again())
            } else {
                (crate::ui_icons::VectorIcon::ScanText, i18n.describe_image())
            };
            let resp = ui.add_enabled_ui(self.blocked.is_none(), |ui| {
                crate::explorer_ui::icon_button(ui, icon, label)
            });
            if resp.inner.clicked() {
                self.ask = DescribeAsk::Start;
            }
            if let Some(why) = &self.blocked {
                crate::ui_kit::hint(ui, why.message(i18n.lang));
            }
            let install = self.blocked.as_ref().is_some_and(Blocked::wants_install);
            if (install || self.install_hint) && ui.small_button(i18n.describe_install()).clicked()
            {
                self.ask = DescribeAsk::Install;
            }
        });
        match self.answer.as_ref().map(|(_, a)| a) {
            Some(Ok(text)) => {
                ui.add_space(4.0);
                crate::ui_kit::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        crate::ui_icons::icon(
                            ui,
                            crate::ui_icons::VectorIcon::Sparkles,
                            14.0,
                            p.accent,
                        );
                        crate::explorer_ui::section_title(ui, i18n.describe_answer());
                    });
                    ui.add(
                        egui::Label::new(egui::RichText::new(text.as_str()).color(p.text))
                            .selectable(true),
                    );
                });
            }
            Some(Err(e)) => {
                ui.horizontal_wrapped(|ui| {
                    crate::ui_icons::icon(ui, crate::ui_icons::VectorIcon::CircleX, 14.0, p.danger);
                    crate::ui_kit::toned(ui, e.to_string(), crate::ui_kit::Tone::Danger);
                });
            }
            None => {}
        }
    }
}

impl Default for QuickLookPreview {
    fn default() -> Self {
        Self {
            open: false,
            current_path: None,
            current_entry: None,
            content: PreviewContent::None,
            image_texture: None,
            image_zoom: 1.0,
            fit_to_window: true,
            image_edit_state: ImageQuickEditState::default(),
            media_playing: false,
            media_position_secs: 0.0,
            text_search_query: String::new(),
            status_banner: None,
            pending_cursor_delta: 0,
            opener: None,
            describe: ImageDescription::default(),
            frames: Vec::new(),
            frame_clock_ms: 0,
            shown_frame: 0,
            markdown: None,
            svg_source: None,
            refused_still: false,
            wav: None,
            speaker: None,
            video_rx: None,
            read_rx: None,
            read_gen: 0,
            lang: crate::config::Language::Korean,
            ffmpeg: FfmpegOffer::Idle,
            meta_gen: 0,
            meta_watch: None,
            open_failed: false,
            reading: false,
            folder_gen: 0,
            folder_rx: None,
            folder_cancel: None,
            drag_sight: None,
            space_held: false,
        }
    }
}

impl QuickLookPreview {
    pub fn toggle(&mut self, ctx: &egui::Context, selected: Option<&FileEntry>) {
        self.open = !self.open;
        if self.open {
            if let Some(entry) = selected {
                self.load_entry(ctx, entry, true);
            }
        } else {
            self.dismiss();
        }
    }

    /// Closes Quick Look. The window that opened it is forgotten, and a cursor
    /// move that was waiting is dropped.
    pub fn dismiss(&mut self) {
        self.cancel_folder();
        self.open = false;
        self.media_playing = false;
        self.speaker = None;
        // The frame drops a move once `open` is false. Clear it here too so a
        // close that never reaches that handler does not keep one waiting.
        self.pending_cursor_delta = 0;
        self.opener = None;
        self.describe.keep_only(None);
        self.drag_sight = None;
    }

    /// Called every frame or when selection changes in the active pane so Arrow keys / Mouse clicks
    /// immediately update the Quick Look Preview Window (macOS Finder behavior).
    pub fn sync_with_selection(&mut self, ctx: &egui::Context, selected: Option<&FileEntry>) {
        if !self.open {
            return;
        }
        let Some(entry) = selected else {
            return;
        };
        if self.current_path.as_ref() != Some(&entry.path) {
            self.load_entry(ctx, entry, false);
        }
    }

    pub fn force_reload(&mut self, ctx: &egui::Context) {
        if let Some(entry) = self.current_entry.clone() {
            if let Some(refreshed) = FileEntry::from_path(entry.path.clone()) {
                self.load_entry(ctx, &refreshed, true);
            } else {
                self.load_entry(ctx, &entry, true);
            }
        }
    }

    pub fn load_entry(&mut self, ctx: &egui::Context, entry: &FileEntry, force: bool) {
        if !force && self.current_path.as_ref() == Some(&entry.path) {
            return;
        }
        self.cancel_folder();
        self.current_path = Some(entry.path.clone());
        self.current_entry = Some(entry.clone());
        self.image_texture = None;
        self.media_playing = false;
        self.media_position_secs = 0.0;
        self.open_failed = false;
        self.reading = true;
        self.content = PreviewContent::None;
        self.status_banner = Some(I18n::new(self.lang).preview_reading().to_string());
        self.frames.clear();
        self.frame_clock_ms = 0;
        self.shown_frame = 0;
        self.markdown = None;
        self.svg_source = None;
        self.refused_still = false;
        self.wav = None;
        self.speaker = None;
        self.video_rx = None;
        self.meta_watch = None;
        if !matches!(
            self.ffmpeg,
            FfmpegOffer::Running { .. } | FfmpegOffer::Paused { .. }
        ) {
            self.ffmpeg = FfmpegOffer::Idle;
        }

        if entry.category == FileCategory::ParentDir || entry.is_dir {
            self.start_folder_scan(&entry.path);
            if crate::exe_meta::is_candidate(entry) {
                self.arm_meta(&entry.path);
                self.poll_exe_meta(ctx);
            }
            self.note_diag();
            return;
        }

        self.start_file_read(ctx, entry);
    }

    fn cancel_folder(&mut self) {
        if let Some(flag) = self.folder_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.folder_rx = None;
    }

    fn start_folder_scan(&mut self, path: &Path) {
        self.folder_gen = self.folder_gen.wrapping_add(1);
        let modified = FileEntry::from_path(path.to_path_buf())
            .map(|entry| entry.modified_str)
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "-".into());
        self.content = PreviewContent::Directory {
            folder_count: 0,
            file_count: 0,
            total_size: 0,
            modified,
            category_counts: Vec::new(),
            sample_items: Vec::new(),
            unread: 0,
            scanning: true,
            error: None,
        };
        self.reading = true;
        self.status_banner = Some(I18n::new(self.lang).preview_counting().to_string());
        let job = crate::folder_scan::begin(path.to_path_buf());
        self.folder_cancel = Some(job.cancel);
        self.folder_rx = Some(job.rx);
    }

    fn apply_tally(&mut self, tally: &crate::folder_scan::Tally, scanning: bool) {
        let error = tally
            .error
            .as_ref()
            .map(|reason| fill_in(I18n::new(self.lang).preview_file_unopenable(), &[reason]));
        let folders = usize::try_from(tally.folders).unwrap_or(usize::MAX);
        let files = usize::try_from(tally.files).unwrap_or(usize::MAX);
        match &mut self.content {
            PreviewContent::Directory {
                folder_count,
                file_count,
                total_size,
                unread,
                scanning: flag,
                error: slot,
                ..
            } => {
                *folder_count = folders;
                *file_count = files;
                *total_size = tally.bytes;
                *unread = tally.unread;
                *flag = scanning;
                *slot = error;
            }
            PreviewContent::ExecutableMeta(view) => {
                let modified = view
                    .folder
                    .as_ref()
                    .map(|folder| folder.modified.clone())
                    .unwrap_or_else(|| "-".into());
                view.folder = Some(FolderFacts {
                    folder_count: folders,
                    file_count: files,
                    total_size: tally.bytes,
                    modified,
                    sample_items: Vec::new(),
                    unread: tally.unread,
                });
            }
            _ => {}
        }
        if !scanning {
            self.reading = false;
            if tally.error.is_none() {
                self.status_banner = None;
            }
        }
    }

    fn poll_folder(&mut self, ctx: &egui::Context, block: bool) {
        let Some(rx) = self.folder_rx.take() else {
            return;
        };
        loop {
            let message = if block {
                rx.recv_timeout(std::time::Duration::from_secs(30)).ok()
            } else {
                match rx.try_recv() {
                    Ok(message) => Some(message),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.folder_rx = Some(rx);
                        ctx.request_repaint_after(std::time::Duration::from_millis(50));
                        return;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
                }
            };
            let Some(message) = message else {
                return;
            };
            match message {
                crate::folder_scan::Msg::Started(_) => {
                    if !block {
                        self.folder_rx = Some(rx);
                        ctx.request_repaint();
                        return;
                    }
                }
                crate::folder_scan::Msg::Progress(tally) => {
                    self.apply_tally(&tally, true);
                    if !block {
                        self.folder_rx = Some(rx);
                        ctx.request_repaint();
                        return;
                    }
                }
                crate::folder_scan::Msg::Done(tally) => {
                    self.apply_tally(&tally, false);
                    self.folder_cancel = None;
                    self.note_diag();
                    return;
                }
            }
        }
    }

    /// Reads the file on a worker. The window applies the bytes on a later frame.
    fn start_file_read(&mut self, ctx: &egui::Context, entry: &FileEntry) {
        self.read_gen = self.read_gen.wrapping_add(1);
        let gen = self.read_gen;
        let path = entry.path.clone();
        let limit = preview_read_limit(entry);
        let (tx, rx) = std::sync::mpsc::channel();
        self.read_rx = Some(rx);
        ctx.request_repaint();
        match std::thread::Builder::new()
            .name("preview-read".into())
            .spawn(move || {
                let body =
                    crate::fs_safe::read_capped(&path, limit, true).map_err(|err| err.to_string());
                let _ = tx.send(PreviewRead { gen, body });
            }) {
            Ok(_) => {}
            Err(err) => {
                self.read_rx = None;
                self.mark_unopenable(io::Error::other(err.to_string()));
                self.note_diag();
            }
        }
    }

    /// Blocks until the worker started by [`Self::load_entry`] has been applied.
    /// Tests use this. The window uses [`Self::poll_read`] and does not block.
    pub fn finish_read(&mut self, ctx: &egui::Context) {
        self.poll_read(ctx, true);
        self.poll_folder(ctx, true);
    }

    fn poll_read(&mut self, ctx: &egui::Context, block: bool) {
        let Some(rx) = self.read_rx.take() else {
            return;
        };
        let message = if block {
            rx.recv().ok()
        } else {
            match rx.try_recv() {
                Ok(message) => Some(message),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.read_rx = Some(rx);
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            }
        };
        let Some(message) = message else {
            self.mark_unopenable(io::Error::other("preview read stopped"));
            self.note_diag();
            return;
        };
        if message.gen != self.read_gen {
            return;
        }
        let Some(entry) = self.current_entry.clone() else {
            return;
        };
        match message.body {
            Ok(capped) => {
                self.reading = false;
                if capped.truncated {
                    self.status_banner =
                        Some(I18n::new(self.lang).status_preview_limited().to_string());
                } else {
                    self.status_banner = None;
                }
                stage_preview(capped.bytes);
                self.show_file(ctx, &entry);
                let _ = take_staged_preview();
            }
            Err(err) => self.mark_unopenable(io::Error::other(err)),
        }
        self.note_diag();
    }

    fn show_file(&mut self, ctx: &egui::Context, entry: &FileEntry) {
        match entry.category {
            FileCategory::Image => {
                self.load_image_preview(ctx, &entry.path);
            }
            FileCategory::Pdf => match load_pdf_preview(&entry.path, self.lang) {
                Ok(content) => self.content = content,
                Err(err) => self.mark_unopenable(err),
            },
            FileCategory::Video | FileCategory::Audio => {
                let (content, wav, notice) =
                    load_media_preview(&entry.path, entry.category, entry.size, self.lang);
                let failed = matches!(content, PreviewContent::None);
                self.content = content;
                self.wav = wav;
                if failed {
                    self.open_failed = true;
                    self.reading = false;
                }
                if let Some(notice) = notice {
                    self.status_banner = Some(notice);
                }
                if entry.category == FileCategory::Video {
                    self.spawn_video(ctx, entry.path.clone());
                    self.note_ffmpeg();
                }
            }
            FileCategory::Text | FileCategory::Code | FileCategory::Document => {
                self.load_text_preview(&entry.path, &entry.extension);
            }
            FileCategory::Archive => {
                self.load_archive_preview(&entry.path);
            }
            FileCategory::Executable => self.load_executable_preview(ctx, entry),
            FileCategory::Binary => self.load_unknown_preview(&entry.path),
            FileCategory::ParentDir | FileCategory::Directory => {
                self.start_folder_scan(&entry.path);
            }
        }
    }

    /// Append one decision line when `AIFM_DIAG_LOG` is set. Unset, this
    /// builds nothing and writes nothing.
    fn note_diag(&self) {
        if !crate::diag::enabled() {
            return;
        }
        let path = self.current_path.clone().unwrap_or_default();
        let category = self
            .current_entry
            .as_ref()
            .map(|entry| entry.category)
            .unwrap_or(FileCategory::Binary);
        let content = self.content.clone();
        let banner = self.status_banner.clone();
        crate::diag::record(move || {
            let body = crate::diag::body_kind(&content, category);
            let nonempty = if matches!(content, PreviewContent::None) {
                "아니오"
            } else {
                "예"
            };
            format!(
                "preview path={} category={category:?} body={body} nonempty={nonempty} banner={}",
                crate::diag::one_line(&path.display().to_string()),
                crate::diag::one_line(banner.as_deref().unwrap_or("-"))
            )
        });
    }

    fn load_image_preview(&mut self, ctx: &egui::Context, path: &Path) {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "svg" {
            self.load_svg_preview(ctx, path);
            return;
        }
        let Some(bytes) = self.read_for_preview(path) else {
            return;
        };
        match crate::picture_frames::classify(&bytes, &ext) {
            Ok(crate::picture_frames::Picture::AnimatedWebp) => {
                self.refused_still = true;
                self.status_banner = Some(I18n::new(self.lang).preview_animated_webp().to_string());
                self.content = hex_content(&bytes);
            }
            Ok(crate::picture_frames::Picture::Animation(frames)) => {
                self.show_animation(ctx, path, frames);
            }
            Ok(crate::picture_frames::Picture::Still) => {
                match crate::picture_frames::load_still(&bytes) {
                    Ok(img) => self.show_still(ctx, path, &img),
                    Err(_) => self.use_hex_preview(path),
                }
            }
            Err(_) => self.use_hex_preview(path),
        }
    }

    fn use_hex_preview(&mut self, path: &Path) {
        match load_hex_preview(path) {
            Ok(content) => self.content = content,
            Err(err) => self.mark_unopenable(err),
        }
    }

    fn load_svg_preview(&mut self, ctx: &egui::Context, path: &Path) {
        let Some(bytes) = self.read_for_preview(path) else {
            return;
        };
        let source = String::from_utf8_lossy(&bytes).into_owned();
        let Ok(raster) = crate::svg_draw::raster_at(&source, 0) else {
            self.use_hex_preview(path);
            return;
        };
        self.svg_source = Some(source.clone());
        self.media_playing = crate::svg_draw::is_animated(&source);
        self.upload_rgba(ctx, path, raster.width, raster.height, &raster.rgba, 0);
        self.content = PreviewContent::Image {
            width: raster.width,
            height: raster.height,
            color_type: "svg".into(),
            rgb_histogram: histogram(&raster.rgba),
        };
    }

    fn show_animation(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        frames: Vec<crate::picture_frames::Frame>,
    ) {
        let Some(first) = frames.first() else {
            self.use_hex_preview(path);
            return;
        };
        let width = first.width;
        let height = first.height;
        let hist = histogram(&first.rgba);
        self.upload_rgba(ctx, path, width, height, &first.rgba, 0);
        self.image_edit_state.sync_dimensions(path, width, height);
        self.media_playing = frames.len() > 1;
        self.frames = frames;
        self.content = PreviewContent::Image {
            width,
            height,
            color_type: "animation".into(),
            rgb_histogram: hist,
        };
    }

    fn show_still(&mut self, ctx: &egui::Context, path: &Path, img: &image::DynamicImage) {
        let (w, h) = img.dimensions();
        let color_type = format!("{:?}", img.color());
        let rgba = img.to_rgba8();
        let display = if w > 2048 || h > 2048 {
            img.thumbnail(2048, 2048).to_rgba8()
        } else {
            rgba.clone()
        };
        self.upload_rgba(
            ctx,
            path,
            display.width(),
            display.height(),
            display.as_raw(),
            0,
        );
        self.image_edit_state.sync_dimensions(path, w, h);
        self.content = PreviewContent::Image {
            width: w,
            height: h,
            color_type,
            rgb_histogram: histogram(rgba.as_raw()),
        };
    }

    fn upload_rgba(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        width: u32,
        height: u32,
        rgba: &[u8],
        frame: usize,
    ) {
        if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
            return;
        }
        let color =
            egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], rgba);
        self.image_texture = Some(ctx.load_texture(
            format!("preview_img_{}_{frame}", path.display()),
            color,
            egui::TextureOptions::LINEAR,
        ));
    }

    fn spawn_video(&mut self, ctx: &egui::Context, path: std::path::PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::video_play::frames(&path));
        });
        self.video_rx = Some(rx);
        ctx.request_repaint();
    }

    fn poll_video(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.video_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(frames)) if frames.len() >= 2 => {
                let path = self.current_path.clone().unwrap_or_default();
                let frames: Vec<_> = frames
                    .into_iter()
                    .map(|frame| crate::picture_frames::Frame {
                        width: frame.width,
                        height: frame.height,
                        rgba: frame.rgba,
                        delay_ms: 100,
                    })
                    .collect();
                self.show_animation(ctx, &path, frames);
                self.video_rx = None;
            }
            Ok(Ok(_)) => {
                self.video_rx = None;
            }
            Ok(Err(err)) => {
                self.status_banner = Some(self.ffmpeg_error_text(&err));
                if !matches!(self.content, PreviewContent::BinaryHex { .. }) {
                    let path = self.current_path.clone().unwrap_or_default();
                    self.use_hex_preview(&path);
                }
                self.video_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint(),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.video_rx = None,
        }
    }

    fn arm_meta(&mut self, path: &Path) {
        self.meta_gen = self.meta_gen.wrapping_add(1);
        self.meta_watch = Some((self.meta_gen, path.to_path_buf()));
    }

    /// Apply a finished metadata read when it still belongs to this file.
    /// Returns whether the body changed.
    fn poll_exe_meta(&mut self, ctx: &egui::Context) -> bool {
        let Some((gen, path)) = self.meta_watch.clone() else {
            return false;
        };
        let Some(current) = self.current_path.clone() else {
            self.meta_watch = None;
            return false;
        };
        if !crate::exe_meta::same_watch(self.meta_gen, &current, gen, &path) {
            self.meta_watch = None;
            return false;
        }
        match crate::exe_meta::poll_path(&path) {
            crate::exe_meta::Poll::Pending => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                false
            }
            crate::exe_meta::Poll::Ready => {
                let Some(meta) = crate::exe_meta::cached(&path) else {
                    return false;
                };
                if !crate::exe_meta::same_watch(self.meta_gen, &current, gen, &path) {
                    return false;
                }
                self.install_meta(meta);
                self.meta_watch = None;
                true
            }
            crate::exe_meta::Poll::Failed | crate::exe_meta::Poll::Skip => {
                self.meta_watch = None;
                false
            }
        }
    }

    fn install_meta(&mut self, meta: crate::exe_meta::ExeMeta) {
        let folder = match &self.content {
            PreviewContent::Directory {
                folder_count,
                file_count,
                total_size,
                modified,
                sample_items,
                unread,
                ..
            } => Some(FolderFacts {
                folder_count: *folder_count,
                file_count: *file_count,
                total_size: *total_size,
                modified: modified.clone(),
                sample_items: sample_items.clone(),
                unread: *unread,
            }),
            _ => None,
        };
        let head_bytes = meta.hex_prefix.len();
        let hex_dump = hex_dump(&meta.hex_prefix);
        self.content = PreviewContent::ExecutableMeta(Box::new(ExeView {
            meta,
            hex_dump,
            head_bytes,
            folder,
        }));
    }

    fn note_ffmpeg(&mut self) {
        if matches!(
            self.ffmpeg,
            FfmpegOffer::Running { .. } | FfmpegOffer::Paused { .. }
        ) {
            return;
        }
        match crate::ffmpeg_fetch::playback_decoder() {
            Ok(_) => self.ffmpeg = FfmpegOffer::Idle,
            Err(crate::ffmpeg_fetch::LocateError::Missing) => self.ffmpeg = FfmpegOffer::Ask,
            Err(crate::ffmpeg_fetch::LocateError::Link(_)) => {
                self.ffmpeg = FfmpegOffer::Idle;
                self.status_banner = Some(I18n::new(self.lang).ffmpeg_link().to_string());
            }
        }
    }

    fn ffmpeg_error_text(&self, err: &str) -> String {
        let i18n = I18n::new(self.lang);
        if err.contains("not installed") {
            i18n.ffmpeg_missing().to_string()
        } else if err.contains("is a link") {
            i18n.ffmpeg_link().to_string()
        } else {
            err.to_string()
        }
    }

    fn ffmpeg_fail_text(&self, err: &crate::ffmpeg_fetch::Fail) -> String {
        let i18n = I18n::new(self.lang);
        match err {
            crate::ffmpeg_fetch::Fail::Space => i18n.ffmpeg_disk().to_string(),
            crate::ffmpeg_fetch::Fail::Network(_) => i18n.ffmpeg_network().to_string(),
            crate::ffmpeg_fetch::Fail::Hash => i18n.ffmpeg_hash().to_string(),
            crate::ffmpeg_fetch::Fail::Archive(_) => i18n.ffmpeg_archive().to_string(),
            crate::ffmpeg_fetch::Fail::Stopped => String::new(),
            crate::ffmpeg_fetch::Fail::NoBuild => i18n.ffmpeg_no_build().to_string(),
            crate::ffmpeg_fetch::Fail::Busy => i18n.ffmpeg_busy().to_string(),
        }
    }

    fn decline_ffmpeg(&mut self) {
        if let FfmpegOffer::Running { control, .. } = &self.ffmpeg {
            control
                .stop
                .store(crate::llm::fetch::CANCEL, Ordering::Relaxed);
        }
        self.ffmpeg = FfmpegOffer::Idle;
    }

    fn start_ffmpeg(&mut self, ctx: &egui::Context) {
        let Some(spec) = crate::ffmpeg_fetch::pinned_spec() else {
            self.ffmpeg = FfmpegOffer::Failed(crate::ffmpeg_fetch::Fail::NoBuild);
            return;
        };
        let Some(root) = crate::ffmpeg_fetch::data_root() else {
            self.ffmpeg =
                FfmpegOffer::Failed(crate::ffmpeg_fetch::Fail::Archive("no data folder".into()));
            return;
        };
        let available = crate::llm::disk::available_space(&root).unwrap_or(0);
        let have = crate::ffmpeg_fetch::bytes_on_disk(&root, &spec);
        let need = crate::ffmpeg_fetch::bytes_needed(spec.size, spec.exe_bytes, have);
        if !crate::ffmpeg_fetch::may_start(available, need) {
            self.status_banner = Some(I18n::new(self.lang).ffmpeg_no_space().to_string());
            return;
        }
        let control = Arc::new(crate::llm::fetch::Control::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let control_thread = Arc::clone(&control);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let fetcher = crate::llm::fetch::Fetcher::new();
            let result = crate::ffmpeg_fetch::download_pinned(
                &root,
                &spec,
                &fetcher,
                &control_thread,
                available,
            );
            let _ = tx.send(result.map(|_| ()));
            ctx.request_repaint();
        });
        self.ffmpeg = FfmpegOffer::Running { control, rx };
    }

    fn poll_ffmpeg(&mut self, ctx: &egui::Context) {
        let offer = std::mem::replace(&mut self.ffmpeg, FfmpegOffer::Idle);
        let FfmpegOffer::Running { control, rx } = offer else {
            self.ffmpeg = offer;
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {
                self.status_banner = None;
                if let Some(path) = self.current_path.clone() {
                    if self
                        .current_entry
                        .as_ref()
                        .is_some_and(|entry| entry.category == FileCategory::Video)
                    {
                        self.spawn_video(ctx, path);
                    }
                }
            }
            Ok(Err(crate::ffmpeg_fetch::Fail::Stopped)) => {
                if pause_keeps_ffmpeg_dialog(control.stop.load(Ordering::Relaxed)) {
                    self.ffmpeg = FfmpegOffer::Paused { control };
                }
            }
            Ok(Err(err)) => {
                self.status_banner = Some(self.ffmpeg_fail_text(&err));
                self.ffmpeg = FfmpegOffer::Failed(err);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.ffmpeg = FfmpegOffer::Running { control, rx };
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let err = crate::ffmpeg_fetch::Fail::Network("stopped".into());
                self.status_banner = Some(self.ffmpeg_fail_text(&err));
                self.ffmpeg = FfmpegOffer::Failed(err);
            }
        }
    }

    fn render_ffmpeg_dialog(&mut self, ctx: &egui::Context, i18n: &I18n) {
        if matches!(self.ffmpeg, FfmpegOffer::Idle) {
            return;
        }
        let spec = crate::ffmpeg_fetch::pinned_spec();
        let root = crate::ffmpeg_fetch::data_root();
        let (size_text, need_text, free_text, enough) = match (&spec, &root) {
            (Some(spec), Some(root)) => {
                let free = crate::llm::disk::available_space(root).unwrap_or(0);
                let have = crate::ffmpeg_fetch::bytes_on_disk(root, spec);
                let need = crate::ffmpeg_fetch::bytes_needed(spec.size, spec.exe_bytes, have);
                (
                    format_bytes(spec.size),
                    format_bytes(need),
                    format_bytes(free),
                    crate::ffmpeg_fetch::may_start(free, need),
                )
            }
            _ => (String::new(), String::new(), String::new(), false),
        };
        let mut start = false;
        let mut decline = false;
        let mut stop = None;
        crate::ui_kit::modal(ctx, "ffmpeg-download", 460.0, |ui| {
            ui.label(i18n.ffmpeg_missing());
            ui.add_space(6.0);
            match &self.ffmpeg {
                FfmpegOffer::Running { control, .. } => {
                    let done = control.downloaded.load(Ordering::Relaxed);
                    let total = control.total.load(Ordering::Relaxed);
                    let frac = if total > 0 {
                        (done as f32 / total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.label(i18n.ffmpeg_downloading());
                    ui.label(format!("{} / {}", format_bytes(done), format_bytes(total)));
                    ui.add(egui::ProgressBar::new(frac).show_percentage());
                    ui.horizontal(|ui| {
                        if ui.button(i18n.ffmpeg_pause()).clicked() {
                            stop = Some(crate::llm::fetch::PAUSE);
                        }
                        if ui.button(i18n.ffmpeg_cancel()).clicked() {
                            stop = Some(crate::llm::fetch::CANCEL);
                        }
                    });
                }
                FfmpegOffer::Paused { control } => {
                    let done = control.downloaded.load(Ordering::Relaxed);
                    let total = control.total.load(Ordering::Relaxed);
                    ui.label(i18n.ffmpeg_paused());
                    ui.label(format!("{} / {}", format_bytes(done), format_bytes(total)));
                    ui.horizontal(|ui| {
                        if ui.button(i18n.ffmpeg_resume()).clicked() {
                            start = true;
                        }
                        if ui.button(i18n.ffmpeg_cancel()).clicked() {
                            decline = true;
                        }
                    });
                }
                FfmpegOffer::Failed(err) => {
                    ui.label(self.ffmpeg_fail_text(err));
                    if ui.button(i18n.ffmpeg_later()).clicked() {
                        decline = true;
                    }
                }
                FfmpegOffer::Ask | FfmpegOffer::Idle => {
                    ui.label(i18n.ffmpeg_offer());
                    if spec.is_some() && root.is_some() {
                        ui.label(fill_in(
                            i18n.ffmpeg_size_free(),
                            &[&size_text, &need_text, &free_text],
                        ));
                    }
                    if !enough {
                        ui.label(if spec.is_none() {
                            i18n.ffmpeg_no_build()
                        } else {
                            i18n.ffmpeg_no_space()
                        });
                    }
                    if let Some(spec) = &spec {
                        ui.add_space(6.0);
                        ui.label(fill_in(i18n.ffmpeg_notice(), &[&spec.version, &spec.url]));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(enough, egui::Button::new(i18n.ffmpeg_download()))
                            .clicked()
                        {
                            start = true;
                        }
                        if ui.button(i18n.ffmpeg_later()).clicked() {
                            decline = true;
                        }
                    });
                }
            }
        });
        if let (Some(code), FfmpegOffer::Running { control, .. }) = (stop, &self.ffmpeg) {
            control.stop.store(code, Ordering::Relaxed);
        }
        if decline {
            self.decline_ffmpeg();
        } else if start {
            self.start_ffmpeg(ctx);
        }
    }

    /// Move an animation or a WAV by `dt_ms`. A pause adds nothing, so the
    /// frame and the playhead stay. Time alone does not invent samples.
    pub fn tick_motion(&mut self, ctx: &egui::Context, dt_ms: u32) {
        self.poll_video(ctx);
        if self.poll_exe_meta(ctx) {
            self.note_diag();
        }
        self.poll_ffmpeg(ctx);
        if self
            .speaker
            .as_ref()
            .is_some_and(|speaker| speaker.failed())
        {
            if let Some(wav) = self.wav.as_mut() {
                wav.pause();
            }
            self.media_playing = false;
            self.status_banner = Some(I18n::new(self.lang).speaker_failed().to_string());
            return;
        }
        if !self.media_playing {
            return;
        }
        if self.frames.len() >= 2 {
            self.frame_clock_ms = self.frame_clock_ms.saturating_add(dt_ms);
            let delays: Vec<u32> = self.frames.iter().map(|frame| frame.delay_ms).collect();
            let index = crate::picture_frames::frame_at(&delays, self.frame_clock_ms);
            if index != self.shown_frame {
                self.shown_frame = index;
                if let (Some(path), Some(frame)) =
                    (self.current_path.clone(), self.frames.get(index).cloned())
                {
                    self.upload_rgba(ctx, &path, frame.width, frame.height, &frame.rgba, index);
                }
            }
            ctx.request_repaint();
        } else if self.svg_source.is_some() {
            self.frame_clock_ms = self.frame_clock_ms.saturating_add(dt_ms);
            if let (Some(path), Some(source)) = (self.current_path.clone(), self.svg_source.clone())
            {
                if let Ok(raster) = crate::svg_draw::raster_at(&source, self.frame_clock_ms) {
                    self.upload_rgba(
                        ctx,
                        &path,
                        raster.width,
                        raster.height,
                        &raster.rgba,
                        self.frame_clock_ms as usize,
                    );
                    if let PreviewContent::Image { width, height, .. } = &mut self.content {
                        *width = raster.width;
                        *height = raster.height;
                    }
                }
            }
            ctx.request_repaint();
        }
        if let Some(wav) = self.wav.as_mut() {
            if !wav.is_playing() {
                wav.play();
            }
            let frames = crate::wav_play::tick_frames(wav.pcm().rate, dt_ms);
            let _samples = wav.pull(frames);
            self.media_position_secs = wav.position().as_secs_f32();
            if !wav.is_playing() {
                self.media_playing = false;
            }
            ctx.request_repaint();
        }
    }

    fn load_text_preview(&mut self, path: &Path, extension: &str) {
        let ext = extension.to_ascii_lowercase();
        let limit = if ext == "docx" {
            crate::fs_safe::PREVIEW_BINARY_LIMIT
        } else {
            crate::fs_safe::PREVIEW_TEXT_LIMIT
        };
        let bytes = match preview_bytes(path, limit) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.mark_unopenable(err);
                return;
            }
        };
        if ext == "docx" {
            self.content = match crate::search::extract::docx_text(&bytes) {
                Ok(text) => text_content(text),
                Err(_) => hex_content(&bytes),
            };
            return;
        }
        if matches!(
            ext.as_str(),
            "doc" | "xls" | "xlsx" | "ppt" | "pptx" | "hwp" | "hwpx" | "odt" | "ods"
        ) {
            self.content = hex_content(&bytes);
            return;
        }
        let text = crate::search::extract::decode_text(&bytes);
        if ext == "md" || ext == "markdown" {
            self.markdown = Some(crate::markdown_view::parse(&text));
        }
        self.content = text_content(text);
    }

    fn load_executable_preview(&mut self, ctx: &egui::Context, entry: &FileEntry) {
        let bytes = match preview_bytes(&entry.path, crate::fs_safe::PREVIEW_TEXT_LIMIT) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.mark_unopenable(err);
                return;
            }
        };
        let ext = entry.extension.to_ascii_lowercase();
        if matches!(ext.as_str(), "bat" | "cmd") && !bytes.starts_with(b"MZ") {
            self.content = text_content(crate::search::extract::decode_text(&bytes));
            return;
        }
        self.content = hex_content(&bytes);
        self.arm_meta(&entry.path);
        self.poll_exe_meta(ctx);
    }

    fn load_unknown_preview(&mut self, path: &Path) {
        let head = match preview_bytes(path, crate::fs_safe::HEX_PREVIEW_LIMIT) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.mark_unopenable(err);
                return;
            }
        };
        if looks_like_text(&head) {
            let bytes = match preview_bytes(path, crate::fs_safe::PREVIEW_TEXT_LIMIT) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.mark_unopenable(err);
                    return;
                }
            };
            self.content = text_content(crate::search::extract::decode_text(&bytes));
        } else {
            self.content = hex_content(&head);
        }
    }

    fn mark_unopenable(&mut self, err: io::Error) {
        self.reading = false;
        self.open_failed = true;
        self.status_banner = Some(unopenable_notice(self.lang, &err));
        self.content = PreviewContent::None;
    }

    fn load_archive_preview(&mut self, path: &Path) {
        let bytes = match preview_bytes(path, crate::fs_safe::PREVIEW_BINARY_LIMIT) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.mark_unopenable(err);
                return;
            }
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        match crate::archive_list::list_named(name, &bytes) {
            Ok(listed) => {
                let total_uncompressed = listed.iter().map(|item| item.size).sum();
                let entries = listed
                    .into_iter()
                    .map(|item| ZipEntryInfo {
                        name: item.name,
                        is_dir: item.is_dir,
                        uncompressed_size: item.size,
                        compressed_size: 0,
                        store_name: item.store_name.unwrap_or_default(),
                    })
                    .collect();
                self.content = PreviewContent::Archive {
                    entries,
                    total_uncompressed,
                    total_compressed: 0,
                };
            }
            Err(err) => {
                self.status_banner = Some(archive_notice(self.lang, path, &err));
                self.content = hex_content(&bytes);
            }
        }
    }

    /// Renders the Quick Look Preview in a separate native OS window (Viewport).
    /// Returns `true` if a file on disk was modified (e.g., via Quick Image Edit or inline text save)
    /// so the explorer panes can refresh.
    /// Draws Quick Look; `ai`, `hub` and `health` are for describing an image.
    pub fn render_window(
        &mut self,
        ctx: &egui::Context,
        i18n: &I18n,
        ai: &AiConfig,
        hub: &mut ModelInstallerHub,
        health: &ConnectionHealth,
        escape_spent_on_drag: bool,
    ) -> bool {
        if !self.open {
            self.describe.keep_only(None);
            self.drag_sight = None;
            return false;
        }
        self.poll_read(ctx, false);
        self.poll_folder(ctx, false);
        self.describe.keep_only(self.current_path.as_deref());
        self.describe.poll(ai);
        let image = self.current_path.clone().filter(|p| vision::is_image(p));
        let route = image.as_ref().map(|_| vision::route_now(ai, hub, health));
        self.describe.blocked = route.as_ref().and_then(|r| r.as_ref().err().cloned());

        let mut disk_modified = false;
        if text_save_pending() {
            ctx.request_repaint();
        }
        if let Some(result) = poll_text_save() {
            match result {
                Ok(()) => {
                    self.status_banner = Some(i18n.preview_saved().to_string());
                    disk_modified = true;
                }
                Err(message) => self.status_banner = Some(format!("❌ {message}")),
            }
        }
        let mut win_open = self.open;
        let title = if let Some(entry) = &self.current_entry {
            format!(
                "{} — {} {}",
                i18n.preview_window_title(),
                entry.category.icon_glyph(),
                entry.name
            )
        } else {
            i18n.preview_window_title().to_string()
        };

        let vp_id = egui::ViewportId::from_hash_of("macos_finder_quick_look_native_window");
        let builder = egui::ViewportBuilder::default()
            .with_title(&title)
            .with_decorations(false)
            .with_inner_size([660.0, 480.0])
            .with_min_inner_size([380.0, 280.0])
            .with_icon(std::sync::Arc::new(crate::icon::build_app_icon_data()));

        ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, class| {
            // Embedded Quick Look shares the root viewport, so this close flag is
            // the main window's. The preview closes with the window that opened it.
            if class != egui::ViewportClass::Embedded
                && vp_ctx.input(|i| i.viewport().close_requested())
            {
                win_open = false;
            }
            self.drag_sight = Some(QuickLookDragSight {
                primary_down: vp_ctx.input(|i| i.pointer.primary_down()),
                pos: vp_ctx.input(|i| i.pointer.latest_pos()),
                hover: vp_ctx.input(|i| i.pointer.hover_pos()),
                inner: vp_ctx.input(|i| i.viewport().inner_rect),
            });
            let ffmpeg_dialog = !matches!(self.ffmpeg, FfmpegOffer::Idle);
            let mut decline_ffmpeg = false;
            if !vp_ctx.wants_keyboard_input() {
                vp_ctx.input_mut(|i| {
                    // The root shortcut spends Space first. A dialog makes the
                    // shortcut pass return at `shortcuts_blocked` before any
                    // window spends Space, so a child cannot open Quick Look
                    // again. This viewport still has to see Space and close.
                    let space = consume_plain_space(&mut self.space_held, i);
                    let escape = i.key_pressed(egui::Key::Escape);
                    if escape {
                        // This viewport keeps its own Escape. Spend it here so a
                        // drag cancel on the root does not close Quick Look, and
                        // so the key does not reach a later handler.
                        i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                    }
                    if ffmpeg_dialog && escape {
                        decline_ffmpeg = true;
                    } else if space || (escape && !escape_spent_on_drag) {
                        win_open = false;
                    } else if i.key_pressed(egui::Key::ArrowDown) {
                        self.pending_cursor_delta = 1;
                    } else if i.key_pressed(egui::Key::ArrowUp) {
                        self.pending_cursor_delta = -1;
                    }
                });
            }
            if decline_ffmpeg {
                self.decline_ffmpeg();
            }

            if class == egui::ViewportClass::Embedded {
                let mut embedded_open = win_open;
                egui::Window::new(&title)
                    .id(egui::Id::new("macos_finder_quick_look_window_fallback"))
                    .open(&mut embedded_open)
                    .resizable(true)
                    .default_size([640.0, 460.0])
                    .show(vp_ctx, |ui| {
                        if self.render_preview_body(ui, vp_ctx, i18n, &mut win_open) {
                            disk_modified = true;
                        }
                    });
                if !embedded_open {
                    win_open = false;
                }
            } else {
                egui::CentralPanel::default().show(vp_ctx, |ui| {
                    if self.render_preview_body(ui, vp_ctx, i18n, &mut win_open) {
                        disk_modified = true;
                    }
                });
                crate::theme::ThemeEngine::render_chromeless_window_frame(
                    vp_ctx,
                    crate::ui_kit::Palette::of_ctx(vp_ctx).border_strong,
                );
            }
            self.poll_ffmpeg(vp_ctx);
            self.render_ffmpeg_dialog(vp_ctx, i18n);
        });

        match std::mem::take(&mut self.describe.ask) {
            DescribeAsk::Start => {
                if let (Some(path), Some(Ok(route))) = (image, route) {
                    self.describe.start(ctx, path, route, health, i18n.lang);
                }
            }
            DescribeAsk::Install => hub.ask_install(Feature::Vision),
            DescribeAsk::Nothing => {}
        }
        self.open = win_open;
        if !self.open {
            self.dismiss();
        }
        disk_modified
    }

    fn render_preview_body(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        i18n: &I18n,
        win_open: &mut bool,
    ) -> bool {
        let mut disk_modified = false;
        let Some(entry) = self.current_entry.clone() else {
            ui.label(i18n.preview_none_selected());
            return false;
        };

        // Slim 1-Line Chromeless Title & Drag Bar (details tucked into ℹ hover tooltip)
        ui.horizontal(|ui| {
            let title_resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{} {}", entry.category.icon_glyph(), entry.name))
                        .strong(),
                )
                .sense(egui::Sense::click_and_drag()),
            );
            crate::theme::ThemeEngine::handle_titlebar_drag(ctx, &title_resp);

            if !entry.is_dir {
                ui.small(
                    egui::RichText::new(entry.formatted_size())
                        .color(crate::ui_kit::Palette::of(ui).text_3),
                );
            }
            let info_tooltip = format!(
                "{}: {}\n{}: {}\n{}: {}",
                i18n.preview_type(),
                entry.category.label(i18n.lang),
                i18n.preview_modified_short(),
                entry.modified_str,
                i18n.preview_path(),
                entry.path.display()
            );
            let info_name = i18n.preview_file_info();
            let info = ui.small_button("ℹ").on_hover_text(info_tooltip);
            let _ = crate::ui_kit::named(info, egui::WidgetType::Button, info_name, None);

            if let Some(banner) = &self.status_banner {
                ui.colored_label(crate::ui_kit::Palette::of(ui).success, banner);
            }

            // Interactive middle drag strip for moving the chromeless preview window
            let drag_w = (ui.available_width() - 106.0).max(16.0);
            let (_, drag_resp) =
                ui.allocate_exact_size(egui::vec2(drag_w, 22.0), egui::Sense::click_and_drag());
            crate::theme::ThemeEngine::handle_titlebar_drag(ctx, &drag_resp);

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close_name = i18n.preview_close();
                let close = ui.small_button("✕").on_hover_text(close_name);
                if crate::ui_kit::named(close, egui::WidgetType::Button, close_name, None).clicked()
                {
                    *win_open = false;
                }
                let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                let max_name = i18n.preview_maximize();
                let max = ui
                    .small_button(if is_max { "❐" } else { "□" })
                    .on_hover_text(max_name);
                if crate::ui_kit::named(max, egui::WidgetType::Button, max_name, None).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                let next_name = i18n.preview_next();
                let next = ui.small_button("▶").on_hover_text(next_name);
                if crate::ui_kit::named(next, egui::WidgetType::Button, next_name, None).clicked() {
                    self.pending_cursor_delta = 1;
                }
                let prev_name = i18n.preview_previous();
                let prev = ui.small_button("◀").on_hover_text(prev_name);
                if crate::ui_kit::named(prev, egui::WidgetType::Button, prev_name, None).clicked() {
                    self.pending_cursor_delta = -1;
                }
            });
        });

        ui.separator();

        let dt_ms = (ctx.input(|i| i.stable_dt) * 1000.0) as u32;
        self.tick_motion(ctx, dt_ms);

        let mut reload_requested = false;
        let mut new_status: Option<String> = None;

        match &mut self.content {
            PreviewContent::None => {
                let text =
                    preview_none_body(self.status_banner.as_deref(), i18n.preview_unavailable());
                ui.add(egui::Label::new(text).wrap());
            }
            PreviewContent::Directory {
                folder_count,
                file_count,
                total_size,
                modified,
                category_counts: _,
                sample_items,
                unread,
                scanning,
                error,
            } => {
                ui.horizontal(|ui| {
                    ui.small(folder_summary(
                        i18n,
                        &FolderLine {
                            folders: u64::try_from(*folder_count).unwrap_or(u64::MAX),
                            files: u64::try_from(*file_count).unwrap_or(u64::MAX),
                            bytes: *total_size,
                            modified,
                            unread: *unread,
                            scanning: *scanning,
                            error: error.as_deref(),
                        },
                    ));
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for item in sample_items.iter() {
                            ui.monospace(item);
                        }
                    });
            }
            PreviewContent::Image {
                width,
                height,
                color_type: _,
                rgb_histogram: _,
            } => {
                let w = *width;
                let h = *height;
                if vision::is_image(&entry.path) {
                    self.describe.render(ui, i18n);
                }

                // Full-bleed Image Canvas occupying 100% of remaining preview window area
                egui::Frame::canvas(ui.style())
                    .fill(crate::ui_kit::Palette::of(ui).bg_subtle)
                    .rounding(egui::Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(4.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if let Some(tex) = &self.image_texture {
                                    let avail = ui.available_size();
                                    let display_size = if self.fit_to_window {
                                        let scale_x = (avail.x - 12.0).max(64.0) / w.max(1) as f32;
                                        let scale_y = (avail.y - 12.0).max(64.0) / h.max(1) as f32;
                                        let scale = scale_x.min(scale_y).min(2.5);
                                        egui::vec2(w as f32 * scale, h as f32 * scale)
                                    } else {
                                        egui::vec2(
                                            w as f32 * self.image_zoom,
                                            h as f32 * self.image_zoom,
                                        )
                                    };
                                    ui.centered_and_justified(|ui| {
                                        ui.image((tex.id(), display_size));
                                    });
                                }
                            });
                    });

                // Compact Floating Overlay Pill Bar at bottom-center of image preview
                if let Some(op_res) = render_preview_image_overlay(
                    ctx,
                    &entry.path,
                    w,
                    h,
                    &mut self.fit_to_window,
                    &mut self.image_zoom,
                    &mut self.image_edit_state,
                    i18n,
                ) {
                    match op_res {
                        Ok(saved_path) => {
                            let fname = saved_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or(i18n.preview_saved_name());
                            new_status = Some(format!("✓ {fname}"));
                            disk_modified = true;
                            reload_requested = true;
                        }
                        Err(err) => {
                            new_status = Some(format!("❌ {err}"));
                        }
                    }
                }
            }
            PreviewContent::PdfDocument {
                version,
                page_count,
                metadata: _,
                pages_text,
                current_page,
            } => {
                ui.horizontal(|ui| {
                    ui.small(fill_in(i18n.preview_pdf_version(), &[version]));
                    ui.separator();
                    let prev_page = i18n.preview_prev_page();
                    let prev = ui.small_button("◀");
                    if crate::ui_kit::named(prev, egui::WidgetType::Button, prev_page, None)
                        .clicked()
                        && *current_page > 0
                    {
                        *current_page -= 1;
                    }
                    ui.small(format!(
                        "{} / {}",
                        (*current_page + 1).min((*page_count).max(1)),
                        (*page_count).max(1)
                    ));
                    let next_page = i18n.preview_next_page();
                    let next = ui.small_button("▶");
                    if crate::ui_kit::named(next, egui::WidgetType::Button, next_page, None)
                        .clicked()
                        && *current_page + 1 < pages_text.len()
                    {
                        *current_page += 1;
                    }
                });

                let page_str = pages_text
                    .get(*current_page)
                    .map(|s| s.as_str())
                    .unwrap_or(i18n.preview_no_page_text());
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut page_str.to_string())
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20)
                                .interactive(false),
                        );
                    });
            }
            PreviewContent::Media {
                media_kind,
                container_info,
                estimated_duration_secs,
                bitrate_kbps,
                sample_rate_hz,
                channels,
                waveform_bars,
            } => {
                ui.horizontal_wrapped(|ui| {
                    ui.small(format!(
                        "🎬 {} · {} · {:.1}s · ~{} kbps",
                        media_kind, container_info, *estimated_duration_secs, bitrate_kbps
                    ));
                    if *sample_rate_hz > 0 {
                        ui.small(fill_in(
                            i18n.preview_media_rate(),
                            &[sample_rate_hz, channels],
                        ));
                    }
                });

                ui.add_space(6.0);
                let (wave_rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width().max(260.0), 96.0),
                    egui::Sense::click(),
                );
                if ui.is_rect_visible(wave_rect) {
                    let painter = ui.painter();
                    painter.rect_filled(
                        wave_rect,
                        egui::Rounding::same(6.0),
                        crate::ui_kit::Palette::of(ui).bg_subtle,
                    );
                    let n = waveform_bars.len().max(1);
                    let bw = wave_rect.width() / n as f32;
                    let progress_ratio = if *estimated_duration_secs > 0.0 {
                        (self.media_position_secs / *estimated_duration_secs).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    for (i, &amp) in waveform_bars.iter().enumerate() {
                        let bar_pos = i as f32 / n as f32;
                        let bh = (amp.clamp(0.08, 1.0)) * (wave_rect.height() - 14.0);
                        let cy = wave_rect.center().y;
                        let r = egui::Rect::from_min_max(
                            egui::pos2(wave_rect.left() + i as f32 * bw + 1.0, cy - bh * 0.5),
                            egui::pos2(wave_rect.left() + (i + 1) as f32 * bw - 1.0, cy + bh * 0.5),
                        );
                        let color = if bar_pos <= progress_ratio {
                            crate::ui_kit::Palette::of(ui).accent_text
                        } else {
                            crate::ui_kit::Palette::of(ui).border_strong
                        };
                        painter.rect_filled(r, egui::Rounding::same(2.0), color);
                    }
                }

                // WAV moves in [`QuickLookPreview::tick_motion`] by pulling samples.
                // Every other container opens the system player. A timer is not a duration.

                let max_dur = (*estimated_duration_secs).max(1.0);
                ui.horizontal(|ui| {
                    let btn_text = if self.media_playing { "⏸" } else { "▶" };
                    let play_name = if self.media_playing {
                        i18n.preview_pause()
                    } else {
                        i18n.preview_play()
                    };
                    let play = ui.button(btn_text);
                    if crate::ui_kit::named(play, egui::WidgetType::Button, play_name, None)
                        .clicked()
                    {
                        if self.wav.is_some() {
                            self.media_playing = !self.media_playing;
                            if let Some(wav) = self.wav.as_mut() {
                                if self.media_playing {
                                    wav.play();
                                    let from = (self.media_position_secs * wav.pcm().rate as f32)
                                        .max(0.0)
                                        as usize;
                                    self.speaker = Some(crate::wav_play::Speaker::start(
                                        wav.pcm().clone(),
                                        from,
                                    ));
                                } else {
                                    wav.pause();
                                    self.speaker = None;
                                }
                            }
                        } else {
                            let _ = open_with_system_default(&entry.path);
                        }
                    }
                    let stop_name = i18n.preview_stop();
                    let stop = ui.button("⏹");
                    if crate::ui_kit::named(stop, egui::WidgetType::Button, stop_name, None)
                        .clicked()
                    {
                        self.media_playing = false;
                        self.media_position_secs = 0.0;
                        self.speaker = None;
                    }
                    ui.add(
                        egui::Slider::new(&mut self.media_position_secs, 0.0..=max_dur).suffix("s"),
                    );
                    if ui.small_button(i18n.preview_open_player()).clicked() {
                        let _ = open_with_system_default(&entry.path);
                    }
                });
            }
            PreviewContent::TextOrCode {
                text,
                line_count,
                word_count: _,
                char_count: _,
                editable_buffer,
                is_editing,
            } => {
                ui.horizontal(|ui| {
                    ui.small(fill_in(i18n.preview_line_count(), &[line_count]));
                    ui.separator();
                    ui.label("🔍");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.text_search_query)
                            .desired_width(120.0)
                            .hint_text(i18n.preview_find()),
                    );
                    // A followed read can show a link's target as text. Editing
                    // and saving that buffer must not be offered for a link.
                    if let Some(names) = crate::nofollow::hard_link_count(&entry.path) {
                        ui.separator();
                        ui.small(i18n.dlg_hard_link(names, &entry.path.display().to_string()));
                    } else if preview_save_allowed(&entry.path) {
                        ui.separator();
                        ui.checkbox(is_editing, i18n.preview_edit());
                        if *is_editing && ui.small_button(i18n.preview_save()).clicked() {
                            let lang = i18n.lang;
                            let path = entry.path.clone();
                            let bytes = editable_buffer.as_bytes().to_vec();
                            start_text_save(path, bytes, lang);
                        }
                    }
                });

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if preview_save_allowed(&entry.path) && *is_editing {
                            ui.add(
                                egui::TextEdit::multiline(editable_buffer)
                                    .code_editor()
                                    .desired_rows(22)
                                    .desired_width(f32::INFINITY),
                            );
                        } else if let Some(doc) = &self.markdown {
                            crate::markdown_view::render(ui, doc);
                        } else {
                            let query = self.text_search_query.trim().to_lowercase();
                            for (idx, line) in text.lines().take(1200).enumerate() {
                                if !query.is_empty() && !line.to_lowercase().contains(&query) {
                                    continue;
                                }
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        crate::ui_kit::Palette::of(ui).text_3,
                                        format!("{:>4} │", idx + 1),
                                    );
                                    ui.monospace(line);
                                });
                            }
                        }
                    });
            }
            PreviewContent::Archive {
                entries,
                total_uncompressed,
                total_compressed: _,
            } => {
                ui.small(fill_in(
                    i18n.preview_archive_items(),
                    &[&entries.len(), &format_bytes(*total_uncompressed)],
                ));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("zip_preview_grid")
                            .striped(true)
                            .num_columns(2)
                            .show(ui, |ui| {
                                for item in entries.iter() {
                                    let row = ui
                                        .monospace(&item.name)
                                        .interact(egui::Sense::click_and_drag());
                                    if row.drag_started() && !item.store_name.is_empty() {
                                        ui.ctx().data_mut(|data| {
                                            data.insert_temp(
                                                egui::Id::new("archive_drag_member"),
                                                item.store_name.clone(),
                                            );
                                        });
                                    }
                                    ui.small(format_bytes(item.uncompressed_size));
                                    ui.end_row();
                                }
                            });
                    });
            }
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                ui.small(fill_in(i18n.preview_hex_head(), &[head_bytes]));
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(hex_dump)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20)
                                .interactive(false),
                        );
                    });
            }
            PreviewContent::ExecutableMeta(view) => {
                let lines = view.meta.lines(i18n);
                let head_bytes = view.head_bytes;
                let folder = view.folder.clone();
                let hex_dump = &mut view.hex_dump;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Grid::new("exe_meta_grid")
                            .striped(true)
                            .num_columns(2)
                            .show(ui, |ui| {
                                for (label, value) in &lines {
                                    ui.label(label);
                                    ui.label(value);
                                    ui.end_row();
                                }
                            });
                        if let Some(folder) = &folder {
                            ui.add_space(8.0);
                            ui.separator();
                            ui.small(folder_summary(
                                i18n,
                                &FolderLine {
                                    folders: u64::try_from(folder.folder_count).unwrap_or(u64::MAX),
                                    files: u64::try_from(folder.file_count).unwrap_or(u64::MAX),
                                    bytes: folder.total_size,
                                    modified: &folder.modified,
                                    unread: folder.unread,
                                    scanning: false,
                                    error: None,
                                },
                            ));
                            for item in &folder.sample_items {
                                ui.monospace(item);
                            }
                        }
                        if head_bytes > 0 {
                            ui.add_space(8.0);
                            egui::CollapsingHeader::new(fill_in(
                                i18n.preview_hex_head(),
                                &[&head_bytes],
                            ))
                            .id_salt("exe_meta_hex")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(hex_dump)
                                        .font(egui::TextStyle::Monospace)
                                        .desired_width(f32::INFINITY)
                                        .desired_rows(12)
                                        .interactive(false),
                                );
                            });
                        }
                    });
            }
        }

        if let Some(st) = new_status {
            self.status_banner = Some(st.clone());
            self.image_edit_state.last_status = Some(st);
        }
        if reload_requested {
            self.force_reload(ctx);
        }
        disk_modified
    }
}

pub fn open_with_system_default(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path.to_string_lossy()])
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn load_pdf_preview(path: &Path, lang: Language) -> io::Result<PreviewContent> {
    let mut version = "1.x".to_string();
    let mut pages_text = Vec::new();
    let mut metadata = Vec::new();

    let bytes = preview_bytes(path, crate::fs_safe::PREVIEW_BINARY_LIMIT)?;
    if let Ok(doc) = lopdf::Document::load_mem(&bytes) {
        version = doc.version.clone();
        let pages = doc.get_pages();
        let page_numbers: Vec<u32> = pages.keys().copied().collect();
        let total_pages = page_numbers.len();

        for &page_num in page_numbers.iter().take(50) {
            let extracted = doc
                .extract_text(&[page_num])
                .unwrap_or_default()
                .trim()
                .to_string();
            let text = I18n::new(lang);
            if extracted.is_empty() {
                pages_text.push(fill_in(
                    text.preview_pdf_page_empty(),
                    &[&page_num, &total_pages],
                ));
            } else {
                pages_text.push(fill_in(
                    text.preview_pdf_page(),
                    &[&page_num, &total_pages, &extracted],
                ));
            }
        }

        if pages_text.is_empty() {
            pages_text.push(extract_fallback_pdf_strings(&bytes, lang));
        }

        return Ok(PreviewContent::PdfDocument {
            version,
            page_count: total_pages.max(1),
            metadata,
            pages_text,
            current_page: 0,
        });
    }

    // Fallback raw PDF parser if lopdf encounters non-standard xref
    let raw_text = extract_fallback_pdf_strings(&bytes, lang);
    metadata.push(("Parser".to_string(), "Raw Stream Extractor".to_string()));
    pages_text.push(raw_text);
    Ok(PreviewContent::PdfDocument {
        version,
        page_count: 1,
        metadata,
        pages_text,
        current_page: 0,
    })
}

fn extract_fallback_pdf_strings(bytes: &[u8], lang: Language) -> String {
    let text = I18n::new(lang);
    if bytes.is_empty() {
        return text.preview_pdf_unreadable().to_string();
    }
    let lossy = String::from_utf8_lossy(bytes);
    let mut lines = Vec::new();
    for segment in lossy.split('(').skip(1).take(300) {
        if let Some(end) = segment.find(')') {
            let candidate = &segment[..end];
            if candidate.len() >= 2 && candidate.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
                lines.push(candidate.to_string());
            }
        }
    }
    if lines.is_empty() {
        fill_in(text.preview_pdf_document(), &[&bytes.len()])
    } else {
        lines.join("\n")
    }
}

fn histogram(bytes: &[u8]) -> [u32; 24] {
    let mut hist = [0u32; 24];
    let step = (bytes.len() / 4 / 4000).max(1) * 4;
    let mut idx = 0;
    while idx + 2 < bytes.len() {
        let r_bin = (bytes[idx] as usize * 8) / 256;
        let g_bin = (bytes[idx + 1] as usize * 8) / 256;
        let b_bin = (bytes[idx + 2] as usize * 8) / 256;
        hist[r_bin.min(7)] += 1;
        hist[8 + g_bin.min(7)] += 1;
        hist[16 + b_bin.min(7)] += 1;
        idx += step;
    }
    hist
}

fn text_content(text: String) -> PreviewContent {
    let line_count = text.lines().count();
    let word_count = text.split_whitespace().count();
    let char_count = text.chars().count();
    PreviewContent::TextOrCode {
        editable_buffer: text.clone(),
        text,
        line_count,
        word_count,
        char_count,
        is_editing: false,
    }
}

fn load_media_preview(
    path: &Path,
    cat: FileCategory,
    file_size: u64,
    lang: Language,
) -> (
    PreviewContent,
    Option<crate::wav_play::Transport>,
    Option<String>,
) {
    let text = I18n::new(lang);
    let within_cap = file_size <= 32 * 1024 * 1024;
    // Video and a sound too large to decode are shown as hex. Hex is one page.
    let hex_only = cat == FileCategory::Video || !within_cap;
    let bytes = if hex_only {
        match preview_head(path, crate::fs_safe::HEX_PREVIEW_LIMIT as usize) {
            Ok(bytes) => bytes,
            Err(err) => {
                return (
                    PreviewContent::None,
                    None,
                    Some(unopenable_notice(lang, &err)),
                );
            }
        }
    } else {
        match preview_bytes(path, crate::fs_safe::PREVIEW_BINARY_LIMIT) {
            Ok(bytes) => bytes,
            Err(err) => {
                return (
                    PreviewContent::None,
                    None,
                    Some(unopenable_notice(lang, &err)),
                );
            }
        }
    };
    // A video stays hex until frames arrive. Hex shows one page, so only that
    // page is kept.
    if cat == FileCategory::Video {
        let page = bytes.len().min(crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
        return (hex_content(&bytes[..page]), None, None);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !within_cap {
        let page = bytes.len().min(crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
        return (
            hex_content(&bytes[..page]),
            None,
            Some(text.preview_unavailable().to_string()),
        );
    }
    if ext == "wav" {
        if let Some(pcm) = crate::wav_play::decode_wav(&bytes) {
            let media_kind = text.preview_media_audio().to_string();
            let sample_rate_hz = pcm.rate;
            let channels = pcm.channels;
            let estimated_duration_secs = pcm.duration().as_secs_f32();
            let byte_rate = pcm.rate.saturating_mul(u32::from(pcm.channels.max(1))) * 2;
            let bitrate_kbps = if byte_rate > 0 {
                byte_rate * 8 / 1000
            } else {
                0
            };
            let waveform_bars = sample_bars(&pcm.samples);
            let transport = crate::wav_play::Transport::new(pcm);
            return (
                PreviewContent::Media {
                    media_kind,
                    container_info: text.preview_media_wave().to_string(),
                    estimated_duration_secs,
                    bitrate_kbps,
                    sample_rate_hz,
                    channels,
                    waveform_bars,
                },
                Some(transport),
                None,
            );
        }
        let page = bytes.len().min(crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
        return (hex_content(&bytes[..page]), None, Some("wav".into()));
    }
    match crate::audio_decode::decode(&bytes, &ext) {
        Ok(clip) => {
            let pcm = crate::wav_play::Pcm {
                rate: clip.rate,
                channels: clip.channels,
                samples: clip.samples,
            };
            let container_info = if ext == "flac" {
                text.preview_media_flac().to_string()
            } else if ext == "mp3" {
                text.preview_media_mpeg().to_string()
            } else {
                fill_in(text.preview_media_stream(), &[&ext])
            };
            let waveform_bars = sample_bars(&pcm.samples);
            let estimated_duration_secs = pcm.duration().as_secs_f32();
            let sample_rate_hz = pcm.rate;
            let channels = pcm.channels;
            let transport = crate::wav_play::Transport::new(pcm);
            (
                PreviewContent::Media {
                    media_kind: text.preview_media_audio().to_string(),
                    container_info,
                    estimated_duration_secs,
                    bitrate_kbps: 0,
                    sample_rate_hz,
                    channels,
                    waveform_bars,
                },
                Some(transport),
                None,
            )
        }
        Err(err) => {
            let page = bytes.len().min(crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
            (hex_content(&bytes[..page]), None, Some(err))
        }
    }
}

fn sample_bars(samples: &[i16]) -> Vec<f32> {
    if samples.is_empty() {
        return vec![0.0; 64];
    }
    let chunk = (samples.len() / 64).max(1);
    (0..64)
        .map(|index| {
            let start = (index * chunk).min(samples.len().saturating_sub(1));
            let end = ((index + 1) * chunk).min(samples.len());
            let slice = &samples[start..end];
            if slice.is_empty() {
                0.0
            } else {
                let sum: u64 = slice
                    .iter()
                    .map(|sample| sample.unsigned_abs() as u64)
                    .sum();
                (sum as f32 / (slice.len() as f32 * f32::from(i16::MAX))).clamp(0.0, 1.0)
            }
        })
        .collect()
}

/// How many leading bytes a hex preview shows. The rest of the file is not read.
fn hex_page() -> usize {
    crate::fs_safe::HEX_PREVIEW_LIMIT as usize
}

fn load_hex_preview(path: &Path) -> io::Result<PreviewContent> {
    preview_head(path, hex_page()).map(|bytes| hex_content(&bytes))
}

/// The save control is hidden when the path is a symlink, a junction, another
/// name-surrogate reparse point, or a path the walk cannot prove is free of
/// links. [`save_preview_text`] refuses the same paths before it writes.
fn preview_save_allowed(path: &Path) -> bool {
    matches!(crate::nofollow::walk(path), crate::nofollow::Walk::Clear)
        && !crate::nofollow::is_name_surrogate(path)
        && crate::nofollow::hard_link_count(path).is_none()
}

/// Write edited preview text.
///
/// A symlink, a junction, or any link component is refused before a byte is
/// written, and the error is the string the preview shows. The write itself
/// uses a nofollow handle, so a link swapped in after the check is not
/// followed either. Reading a preview may still follow a link.
fn save_preview_text(path: &Path, bytes: &[u8], i18n: &I18n) -> Result<(), String> {
    if let Some(names) = crate::nofollow::hard_link_count(path) {
        return Err(i18n.dlg_hard_link(names, &path.display().to_string()));
    }
    match crate::nofollow::walk(path) {
        crate::nofollow::Walk::Link => {
            return Err(fill_in(i18n.preview_refused_link(), &[&path.display()]));
        }
        crate::nofollow::Walk::Io(_) => {
            return Err(fill_in(i18n.preview_file_unopenable(), &[&path.display()]));
        }
        crate::nofollow::Walk::Clear => {}
    }
    if crate::nofollow::is_name_surrogate(path) {
        return Err(fill_in(i18n.preview_refused_link(), &[&path.display()]));
    }
    match crate::fs_safe::replace_or_create(path, bytes) {
        Ok(()) => Ok(()),
        Err(err) if err.contains("link") || err.contains("링크") => {
            Err(fill_in(i18n.preview_refused_link(), &[&path.display()]))
        }
        Err(err) => Err(err),
    }
}

struct PreviewRead {
    gen: u64,
    body: Result<crate::fs_safe::Capped, String>,
}

std::thread_local! {
    static STAGED_PREVIEW: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

std::thread_local! {
    static TEXT_SAVE: std::cell::RefCell<Option<std::sync::mpsc::Receiver<Result<(), String>>>> =
        const { std::cell::RefCell::new(None) };
}

fn start_text_save(path: PathBuf, bytes: Vec<u8>, lang: crate::config::Language) {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("preview-save".into())
        .spawn(move || {
            let result = save_preview_text(&path, &bytes, &I18n::new(lang));
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        return;
    }
    TEXT_SAVE.with(|slot| *slot.borrow_mut() = Some(rx));
}

fn text_save_pending() -> bool {
    TEXT_SAVE.with(|slot| slot.borrow().is_some())
}

fn poll_text_save() -> Option<Result<(), String>> {
    TEXT_SAVE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let rx = slot.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                *slot = None;
                Some(result)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *slot = None;
                Some(Err("the save stopped before it finished".into()))
            }
        }
    })
}

fn stage_preview(bytes: Vec<u8>) {
    STAGED_PREVIEW.with(|slot| *slot.borrow_mut() = Some(bytes));
}

fn take_staged_preview() -> Option<Vec<u8>> {
    STAGED_PREVIEW.with(|slot| slot.borrow_mut().take())
}

fn preview_read_limit(entry: &FileEntry) -> u64 {
    let ext = entry.extension.to_ascii_lowercase();
    let hex = crate::fs_safe::HEX_PREVIEW_LIMIT;
    match ext.as_str() {
        "bat" | "cmd" | "csv" | "rtf" => crate::fs_safe::PREVIEW_TEXT_LIMIT,
        "docx" => crate::fs_safe::PREVIEW_BINARY_LIMIT,
        "doc" | "xls" | "xlsx" | "ppt" | "pptx" | "hwp" | "hwpx" | "odt" | "ods" => hex,
        _ => match entry.category {
            FileCategory::Text | FileCategory::Code | FileCategory::Document => {
                crate::fs_safe::PREVIEW_TEXT_LIMIT
            }
            FileCategory::Executable | FileCategory::Binary | FileCategory::Video => hex,
            FileCategory::Audio if entry.size > crate::fs_safe::PREVIEW_BINARY_LIMIT => {
                crate::fs_safe::HEX_PREVIEW_LIMIT
            }
            FileCategory::Image
            | FileCategory::Pdf
            | FileCategory::Archive
            | FileCategory::Audio => crate::fs_safe::PREVIEW_BINARY_LIMIT,
            FileCategory::ParentDir | FileCategory::Directory => hex,
        },
    }
}

/// Bytes for a read-only preview, never more than `limit`.
///
/// A symlink may be followed. A FIFO, a device, or any other open error is
/// returned. It is not opened a second time.
fn preview_bytes(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    if let Some(bytes) = take_staged_preview() {
        return Ok(bytes);
    }
    match crate::fs_safe::read_capped(path, limit, true) {
        Ok(capped) => Ok(capped.bytes),
        Err(err) => Err(io::Error::other(err.to_string())),
    }
}

fn preview_head(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let bytes = preview_bytes(path, limit as u64)?;
    read_prefix(&mut std::io::Cursor::new(bytes), limit)
}

/// Read at most `limit` bytes. A longer source is left unread.
fn read_prefix(input: &mut impl std::io::Read, limit: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    input.take(limit as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn hex_content(buf: &[u8]) -> PreviewContent {
    let head = buf.len().min(hex_page());
    PreviewContent::BinaryHex {
        hex_dump: hex_dump(&buf[..head]),
        head_bytes: head,
    }
}

fn looks_like_text(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return true;
    }
    if buf.contains(&0) {
        return false;
    }
    encoding_rs::UTF_8
        .decode_without_bom_handling_and_without_replacement(buf)
        .is_some()
        || encoding_rs::EUC_KR
            .decode_without_bom_handling_and_without_replacement(buf)
            .is_some()
}

pub(crate) struct FolderLine<'a> {
    pub folders: u64,
    pub files: u64,
    pub bytes: u64,
    pub modified: &'a str,
    pub unread: u64,
    pub scanning: bool,
    pub error: Option<&'a str>,
}

pub(crate) fn folder_summary(i18n: &I18n, line: &FolderLine<'_>) -> String {
    let folders = line.folders;
    let files = line.files;
    let bytes = line.bytes;
    let modified = line.modified;
    let unread = line.unread;
    let scanning = line.scanning;
    let error = line.error;
    if let Some(error) = error {
        return error.to_string();
    }
    let mut line = format!(
        "📁 {} {folders}   📄 {} {files}   💾 {}   {}: {modified}",
        i18n.preview_folders(),
        i18n.preview_files(),
        format_bytes(bytes),
        i18n.preview_modified(),
    );
    if unread > 0 {
        line.push(' ');
        line.push_str(&fill_in(i18n.preview_unread_dirs(), &[&unread]));
    }
    if scanning {
        line.push(' ');
        line.push_str(i18n.preview_counting());
    }
    line
}

fn unopenable_notice(lang: Language, err: &io::Error) -> String {
    fill_in(I18n::new(lang).preview_file_unopenable(), &[err])
}

fn hex_dump(buf: &[u8]) -> String {
    if buf.is_empty() {
        return "00000000\n".into();
    }
    let mut out = String::new();
    for (row_idx, chunk) in buf.chunks(16).enumerate() {
        out.push_str(&format!("{:08X}  ", row_idx * 16));
        for i in 0..16 {
            if let Some(b) = chunk.get(i) {
                out.push_str(&format!("{b:02X} "));
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" │");
        for &b in chunk {
            let c = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            out.push(c);
        }
        out.push_str("│\n");
    }
    out
}

/// The preview body when there is nothing to draw. A refusal or a failure
/// is this text. The title bar is a separate label and can clip a long path.
pub(crate) fn preview_none_body(reason: Option<&str>, unavailable: &str) -> String {
    match reason {
        Some(reason) if !reason.is_empty() => reason.to_string(),
        _ => unavailable.to_string(),
    }
}

impl QuickLookPreview {
    /// Bytes of `path` for a read-only preview. A link is followed. An open
    /// failure leaves a hex body and the unopenable notice, not an empty one.
    fn read_for_preview(&mut self, path: &Path) -> Option<Vec<u8>> {
        match preview_bytes(path, crate::fs_safe::PREVIEW_BINARY_LIMIT) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                self.mark_unopenable(err);
                None
            }
        }
    }
}

fn archive_notice(lang: Language, path: &Path, err: &crate::archive_list::ListError) -> String {
    match err {
        crate::archive_list::ListError::NoDecoder => {
            I18n::new(lang).preview_xz_no_decoder().to_string()
        }
        crate::archive_list::ListError::Link => {
            fill_in(I18n::new(lang).preview_refused_link(), &[&path.display()])
        }
        crate::archive_list::ListError::Unreadable(detail) => {
            fill_in(I18n::new(lang).preview_file_unopenable(), &[detail])
        }
        crate::archive_list::ListError::Unsupported(_)
        | crate::archive_list::ListError::Broken(_) => err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_a_hard_link_leaves_both_names_and_explains_in_every_language() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        std::fs::write(&path, b"original").unwrap();
        let other = tmp.path().join("other.txt");
        if std::fs::hard_link(&path, &other).is_err() {
            crate::fs_safe::skip_link("hard link");
            return;
        }
        let names = crate::nofollow::hard_link_count(&path).unwrap();
        for lang in [
            crate::config::Language::Korean,
            crate::config::Language::English,
            crate::config::Language::Japanese,
            crate::config::Language::ChineseSimplified,
            crate::config::Language::Spanish,
            crate::config::Language::German,
        ] {
            let i18n = I18n::new(lang);
            let err = save_preview_text(&path, b"changed", &i18n).unwrap_err();
            assert_eq!(err, i18n.dlg_hard_link(names, &path.display().to_string()));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        assert_eq!(std::fs::read(&other).unwrap(), b"original");
    }

    use crate::ai_connection::AiFeature;
    use crate::config::{AppConfig, ConnectionPreset, FeatureRoute};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    /// A source that records every byte it hands out. It keeps offering data
    /// well past the hex page, so a full-file read cannot hide in the result.
    struct CountingSource {
        served: usize,
        total: usize,
    }

    impl std::io::Read for CountingSource {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.served >= self.total {
                return Ok(0);
            }
            let n = buf.len().min(self.total - self.served);
            for (offset, slot) in buf[..n].iter_mut().enumerate() {
                *slot = ((self.served + offset) % 251) as u8;
            }
            self.served += n;
            Ok(n)
        }
    }

    #[test]
    fn a_hex_preview_reads_only_the_first_page() {
        let total = 8 * 1024 * 1024;
        let mut source = CountingSource { served: 0, total };
        let got = read_prefix(&mut source, 4096).unwrap();
        assert_eq!(source.served, 4096);
        assert_eq!(got.len(), 4096);
        let expected: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        assert_eq!(got, expected);
        let page = hex_content(&expected);
        match hex_content(&got) {
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                assert_eq!(head_bytes, crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
                match &page {
                    PreviewContent::BinaryHex { hex_dump: want, .. } => assert_eq!(&hex_dump, want),
                    other => panic!("page was not hex: {other:?}"),
                }
            }
            other => panic!("the counted read was not hex: {other:?}"),
        }

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("wide.bin");
        let mut file = std::fs::File::create(&path).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();
        use std::io::{Seek, Write};
        file.write_all(&expected).unwrap();
        file.seek(std::io::SeekFrom::Start(hex_page() as u64))
            .unwrap();
        file.write_all(&[0xFF]).unwrap();
        drop(file);
        match load_hex_preview(&path).unwrap() {
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                assert_eq!(head_bytes, crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
                match &page {
                    PreviewContent::BinaryHex { hex_dump: want, .. } => assert_eq!(&hex_dump, want),
                    other => panic!("page was not hex: {other:?}"),
                }
            }
            other => panic!("the sparse file was not hex: {other:?}"),
        }

        let short_path = tmp.path().join("short.bin");
        std::fs::write(&short_path, b"hello hex").unwrap();
        match load_hex_preview(&short_path).unwrap() {
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                assert_eq!(head_bytes, b"hello hex".len());
                match hex_content(b"hello hex") {
                    PreviewContent::BinaryHex { hex_dump: want, .. } => assert_eq!(hex_dump, want),
                    other => panic!("short page was not hex: {other:?}"),
                }
            }
            other => panic!("the short file was not hex: {other:?}"),
        }
    }

    #[test]
    fn a_missing_xz_decoder_is_said_in_the_preview_language() {
        let err = crate::archive_list::ListError::NoDecoder;
        for lang in Language::all() {
            assert_eq!(
                archive_notice(*lang, Path::new("notes.xz"), &err),
                I18n::new(*lang).preview_xz_no_decoder()
            );
            let unopenable = I18n::new(*lang).preview_file_unopenable();
            assert_eq!(unopenable.matches("{}").count(), 1, "{lang:?} {unopenable}");
            assert_ne!(unopenable, I18n::new(*lang).preview_refused_link());
        }
        let other = crate::archive_list::ListError::Broken("torn".into());
        assert_eq!(
            archive_notice(Language::English, Path::new("x.7z"), &other),
            "torn"
        );
        let texts: Vec<_> = Language::all()
            .iter()
            .map(|lang| I18n::new(*lang).preview_file_unopenable())
            .collect();
        for (i, text) in texts.iter().enumerate() {
            for other in &texts[i + 1..] {
                assert_ne!(text, other, "{texts:?}");
            }
        }
    }

    /// A connection on this computer that reads images (nothing listens there).
    fn route() -> (AiConfig, Route) {
        let mut cfg = AppConfig::default().ai;
        let id = cfg.add_connection(ConnectionPreset::LlamaServer);
        let conn = cfg.connection_mut(&id).unwrap();
        conn.base_url = "http://127.0.0.1:9/v1".into();
        conn.caps.vision = true;
        cfg.set_route(AiFeature::Vision, FeatureRoute::External(id));
        let health = ConnectionHealth::default();
        let mut hub = ModelInstallerHub::new(None);
        let route = vision::route_now(&cfg, &mut hub, &health).unwrap();
        (cfg, route)
    }

    fn started(path: &str) -> (ImageDescription, AiConfig) {
        let (cfg, route) = route();
        let mut d = ImageDescription::default();
        let ctx = egui::Context::default();
        let health = ConnectionHealth::default();
        d.start(
            &ctx,
            PathBuf::from(path),
            route,
            &health,
            crate::config::Language::Korean,
        );
        assert!(d.running.is_some());
        (d, cfg)
    }

    #[test]
    fn the_answer_for_another_file_is_dropped() {
        let mut d = ImageDescription {
            answer: Some((PathBuf::from("/p/a.png"), Ok("A cat.".into()))),
            install_hint: true,
            ..Default::default()
        };
        d.keep_only(Some(Path::new("/p/a.png")));
        assert!(d.answer.is_some());
        d.keep_only(Some(Path::new("/p/b.png")));
        assert_eq!(d.answer, None);
        assert!(!d.install_hint);
    }

    #[test]
    fn moving_to_another_file_cancels_the_request() {
        let (mut d, _) = started("/missing/a.png");
        let progress = d.running.as_ref().unwrap().1.progress.clone();
        d.keep_only(Some(Path::new("/missing/a.png")));
        assert!(d.running.is_some());
        d.keep_only(None);
        assert!(d.running.is_none());
        assert!(progress.cancel.load(Ordering::SeqCst));
    }

    #[test]
    fn a_finished_request_shows_its_answer_for_that_file() {
        let (mut d, cfg) = started("/missing/a.png");
        let until = Instant::now() + Duration::from_secs(10);
        while d.running.is_some() {
            assert!(Instant::now() < until, "the request did not finish");
            std::thread::sleep(Duration::from_millis(10));
            d.poll(&cfg);
        }
        let (path, answer) = d.answer.clone().unwrap();
        assert_eq!(path, PathBuf::from("/missing/a.png"));
        assert!(answer.unwrap_err().starts_with("이미지를 열 수 없습니다"));
    }

    fn entry(path: &Path) -> FileEntry {
        FileEntry::from_path(path.to_path_buf())
            .unwrap_or_else(|| panic!("no entry for {}", path.display()))
    }

    #[test]
    fn a_gif_preview_plays_the_second_frame_and_a_pause_holds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("anim.gif");
        let bytes = crate::picture_frames::sample_gif(
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            Duration::from_millis(0),
        );
        std::fs::write(&path, bytes).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&path), true);
        preview.finish_read(&ctx);
        assert_eq!(preview.frames.len(), 2, "the gif was shown as one still");
        assert_ne!(preview.frames[0].rgba, preview.frames[1].rgba);
        assert_eq!(preview.shown_frame, 0);
        preview.tick_motion(&ctx, 100);
        assert_eq!(preview.shown_frame, 1, "time did not change the frame");
        preview.media_playing = false;
        preview.tick_motion(&ctx, 500);
        assert_eq!(preview.shown_frame, 1, "a pause moved the frame");
    }

    #[test]
    fn an_animated_svg_is_not_stuck_on_the_first_picture() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("move.svg");
        std::fs::write(
            &path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
              <rect x="0" y="0" width="4" height="4" fill="#ff0000">
                <animate attributeName="x" from="0" to="10" dur="1s" fill="freeze"/>
              </rect>
            </svg>"##,
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&path), true);
        preview.finish_read(&ctx);
        assert!(preview.svg_source.is_some(), "the svg was not drawn");
        let start = crate::svg_draw::raster_at(preview.svg_source.as_ref().unwrap(), 0).unwrap();
        preview.tick_motion(&ctx, 1000);
        let end = crate::svg_draw::raster_at(preview.svg_source.as_ref().unwrap(), 1000).unwrap();
        assert_ne!(start.rgba, end.rgba, "the svg did not move");
        preview.media_playing = false;
        let held = preview.frame_clock_ms;
        preview.tick_motion(&ctx, 500);
        assert_eq!(preview.frame_clock_ms, held);
    }

    #[test]
    fn an_animated_webp_is_not_drawn_as_a_still() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("anim.webp");
        std::fs::write(&path, crate::picture_frames::animated_webp_header()).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&path), true);
        preview.finish_read(&ctx);
        assert!(preview.refused_still);
        assert!(preview.image_texture.is_none());
        assert!(preview.frames.is_empty());
        assert!(
            matches!(preview.content, PreviewContent::BinaryHex { .. }),
            "an undecoded webp was not hex: {:?}",
            preview.content
        );
    }

    #[test]
    fn markdown_is_shown_without_its_markers() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("note.md");
        std::fs::write(&path, b"# Title\n\nHello **there**.\n").unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&path), true);
        preview.finish_read(&ctx);
        let lines = crate::markdown_view::visible_lines(preview.markdown.as_ref().unwrap());
        assert!(lines.iter().any(|line| line == "Title"), "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|line| !line.contains('#') && !line.contains("**")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_tar_lists_its_members_and_a_seven_zip_does_not_pretend() {
        let tmp = tempfile::tempdir().unwrap();
        let tar_path = tmp.path().join("pack.tar");
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_path("notes.txt").unwrap();
        header.set_size(4);
        header.set_cksum();
        builder.append(&header, &b"note"[..]).unwrap();
        let bytes = builder.into_inner().unwrap();
        std::fs::write(&tar_path, bytes).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&tar_path), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::Archive { entries, .. } => {
                assert!(
                    entries.iter().any(|item| item.name == "notes.txt"),
                    "{entries:?}"
                );
            }
            other => panic!("tar was not listed: {other:?}"),
        }
        let seven = tmp.path().join("pack.7z");
        std::fs::write(&seven, b"7z not really").unwrap();
        preview.load_entry(&ctx, &entry(&seven), true);
        preview.finish_read(&ctx);
        assert!(
            matches!(preview.content, PreviewContent::BinaryHex { .. }),
            "a broken 7z was not shown as hex: {:?}",
            preview.content
        );
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(!banner.is_empty(), "a broken 7z should explain itself");
    }

    #[test]
    fn a_wav_duration_is_its_samples_and_a_video_has_no_invented_length() {
        let tmp = tempfile::tempdir().unwrap();
        let pcm = crate::wav_play::Pcm {
            rate: 8000,
            channels: 1,
            samples: vec![1000; 4000],
        };
        let mut wav = crate::wav_play::wrap_wav(&pcm);
        wav.extend(std::iter::repeat_n(0, 80_000));
        let wav_path = tmp.path().join("tone.wav");
        std::fs::write(&wav_path, wav).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&wav_path), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::Media {
                estimated_duration_secs,
                ..
            } => {
                assert!(
                    (*estimated_duration_secs - 0.5).abs() < 0.05,
                    "duration {estimated_duration_secs} came from the file size"
                );
            }
            other => panic!("wav was not audio: {other:?}"),
        }
        preview.media_playing = true;
        // One tick is capped at 50 ms. Five ticks are a quarter of a second.
        for _ in 0..5 {
            preview.tick_motion(&ctx, 50);
        }
        let position = preview.wav.as_ref().unwrap().position();
        assert!(position >= Duration::from_millis(200), "{position:?}");
        let heard = {
            let wav = preview.wav.as_mut().unwrap();
            wav.pause();
            wav.play();
            wav.pull(1)
        };
        assert_eq!(heard, vec![1000]);

        let movie = tmp.path().join("clip.mp4");
        std::fs::write(&movie, b"....ftypisom....").unwrap();
        let caller = std::thread::current().id();
        let before = crate::video_play::last_decode_thread();
        preview.load_entry(&ctx, &entry(&movie), true);
        preview.finish_read(&ctx);
        assert!(
            matches!(preview.content, PreviewContent::BinaryHex { .. }),
            "an undecoded video was not hex: {:?}",
            preview.content
        );
        assert!(preview.wav.is_none());
        let (_content, wav, _notice) = super::load_media_preview(
            &wav_path,
            super::FileCategory::Audio,
            32 * 1024 * 1024 + 1,
            super::Language::Korean,
        );
        assert!(wav.is_none(), "a wav over 32MiB was decoded");

        let until = Instant::now() + Duration::from_secs(2);
        while crate::video_play::last_decode_thread() == before && Instant::now() < until {
            preview.tick_motion(&ctx, 16);
            std::thread::sleep(Duration::from_millis(10));
        }
        let saw = crate::video_play::last_decode_thread();
        assert_ne!(saw, before, "the video decoder did not start");
        assert_ne!(saw, Some(caller), "ffmpeg ran on the ui thread");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_gif_is_previewed() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.gif");
        std::fs::write(
            &real,
            crate::picture_frames::sample_gif(
                [255, 0, 0, 255],
                [0, 0, 255, 255],
                Duration::from_millis(100),
            ),
        )
        .unwrap();
        let link = tmp.path().join("link.gif");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&link), true);
        preview.finish_read(&ctx);
        assert!(
            preview.frames.len() >= 2,
            "the preview did not follow the gif link"
        );
        assert!(preview.image_texture.is_some());
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(
            !banner.contains("거부") && !banner.contains("link"),
            "{banner}"
        );
    }

    fn manual_entry(path: &Path, category: FileCategory) -> FileEntry {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        FileEntry {
            extension: path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_string(),
            category,
            name,
            path: path.to_path_buf(),
            is_dir: false,
            is_hidden: false,
            is_readonly: false,
            size: 1,
            modified: None,
            modified_str: "-".into(),
        }
    }

    /// Body text for an empty preview. The title-bar label is not this text.
    fn shown_body(preview: &QuickLookPreview) -> String {
        preview_none_body(
            preview.status_banner.as_deref(),
            I18n::new(preview.lang).preview_unavailable(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn an_open_error_on_a_plain_file_is_not_a_link_refusal() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plain");
        std::fs::create_dir(&dir).unwrap();
        let photo = dir.join("pic.gif");
        let archive = dir.join("pack.zip");
        std::fs::write(&photo, b"GIF89a").unwrap();
        std::fs::write(&archive, b"PK\x03\x04").unwrap();
        let mut perms = std::fs::metadata(&dir).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&dir, perms).unwrap();
        struct Restore(std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let mut perms = std::fs::metadata(&self.0).unwrap().permissions();
                perms.set_mode(0o755);
                let _ = std::fs::set_permissions(&self.0, perms);
            }
        }
        let _restore = Restore(dir.clone());
        if std::fs::read_dir(&dir).is_ok() {
            crate::fs_safe::skip_environment("chmod 000 did not hide the directory");
            return;
        }

        assert!(
            !crate::nofollow::is_name_surrogate(&photo),
            "a directory we cannot search is not a symlink"
        );
        assert!(
            !crate::nofollow::contains_link(&photo),
            "an open error is not a link"
        );
        assert!(
            crate::nofollow::refuse_link_overwrite(&photo),
            "writes still fail closed when the walk cannot be sure"
        );

        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &manual_entry(&photo, FileCategory::Image), true);
        preview.finish_read(&ctx);
        let photo_body = shown_body(&preview);
        let unavailable = I18n::new(preview.lang).preview_unavailable();
        assert_ne!(
            photo_body, unavailable,
            "an open error cleared the body with no reason"
        );
        assert!(
            !photo_body.contains("거부") && !photo_body.contains("refused"),
            "an open error was reported as a link: {photo_body}"
        );
        assert!(
            photo_body.contains("열 수 없습니다"),
            "the body did not say the file could not be opened: {photo_body}"
        );
        assert!(
            matches!(preview.content, PreviewContent::None),
            "an open error was drawn as hex: {:?}",
            preview.content
        );

        preview.load_entry(&ctx, &manual_entry(&archive, FileCategory::Archive), true);
        preview.finish_read(&ctx);
        let archive_body = shown_body(&preview);
        assert_eq!(
            photo_body, archive_body,
            "a zip with the same open failure was not handled like the photo"
        );
        assert!(
            matches!(preview.content, PreviewContent::None),
            "the unreadable zip was drawn as hex"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_previewed_and_a_broken_archive_is_not_called_unopenable() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.gif");
        std::fs::write(&real, b"GIF89a").unwrap();
        let link = tmp.path().join("link.gif");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&link), true);
        preview.finish_read(&ctx);
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(
            !banner.contains("거부") && !banner.contains("refused"),
            "a symlink was refused: {banner}"
        );
        assert!(
            matches!(
                preview.content,
                PreviewContent::BinaryHex { .. } | PreviewContent::Image { .. }
            ),
            "a symlink had no body: {:?}",
            preview.content
        );

        let seven = tmp.path().join("pack.7z");
        std::fs::write(&seven, b"7z not really").unwrap();
        preview.load_entry(&ctx, &entry(&seven), true);
        preview.finish_read(&ctx);
        let body = shown_body(&preview);
        assert!(
            !body.contains("열 수 없습니다"),
            "a readable broken archive was told as a file that would not open: {body}"
        );
        assert_ne!(
            body,
            I18n::new(preview.lang).preview_unavailable(),
            "the broken archive hid its reason"
        );

        let note = tmp.path().join("real.md");
        std::fs::write(&note, b"# Secret title\n").unwrap();
        let note_link = tmp.path().join("link.md");
        std::os::unix::fs::symlink(&note, &note_link).unwrap();
        preview.load_entry(&ctx, &entry(&note_link), true);
        preview.finish_read(&ctx);
        assert!(
            preview.markdown.is_some(),
            "the markdown link was not followed"
        );
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => {
                assert!(text.contains("Secret"), "{text}");
            }
            other => panic!("the markdown link was not shown: {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_will_not_open_uses_the_same_notice_for_a_photo_and_an_archive() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("pic.gif");
        let archive = tmp.path().join("pack.zip");
        std::fs::write(&photo, b"GIF89a").unwrap();
        std::fs::write(&archive, b"PK\x03\x04").unwrap();
        for path in [&photo, &archive] {
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o000);
            std::fs::set_permissions(path, perms).unwrap();
        }
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &manual_entry(&photo, FileCategory::Image), true);
        preview.finish_read(&ctx);
        let photo_body = shown_body(&preview);
        preview.load_entry(&ctx, &manual_entry(&archive, FileCategory::Archive), true);
        preview.finish_read(&ctx);
        let archive_body = shown_body(&preview);
        assert_eq!(photo_body, archive_body);
        assert!(
            photo_body.contains("열 수 없습니다"),
            "the file itself was not described as unopenable: {photo_body}"
        );
        assert!(
            !photo_body.contains("거부") && !photo_body.contains("refused"),
            "a file that will not open was refused as a link: {photo_body}"
        );
        for path in [&photo, &archive] {
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o644);
            std::fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn a_missing_photo_and_archive_share_the_unopenable_notice() {
        let tmp = tempfile::tempdir().unwrap();
        let photo = tmp.path().join("gone.gif");
        let archive = tmp.path().join("gone.zip");
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &manual_entry(&photo, FileCategory::Image), true);
        preview.finish_read(&ctx);
        let photo_body = shown_body(&preview);
        preview.load_entry(&ctx, &manual_entry(&archive, FileCategory::Archive), true);
        preview.finish_read(&ctx);
        assert_eq!(photo_body, shown_body(&preview));
        assert!(photo_body.contains("열 수 없습니다"), "{photo_body}");
        assert!(!photo_body.contains("거부"), "{photo_body}");
        assert_ne!(photo_body, I18n::new(preview.lang).preview_unavailable());
    }

    #[test]
    fn pausing_ffmpeg_keeps_the_dialog_and_cancel_closes_it() {
        assert!(pause_keeps_ffmpeg_dialog(crate::llm::fetch::PAUSE));
        assert!(!pause_keeps_ffmpeg_dialog(crate::llm::fetch::CANCEL));
        assert!(!pause_keeps_ffmpeg_dialog(crate::llm::fetch::RUN));
        use crate::config::Language;
        for lang in [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ] {
            let i18n = I18n::new(lang);
            assert_eq!(
                i18n.ffmpeg_size_free().matches("{}").count(),
                3,
                "{lang:?} {}",
                i18n.ffmpeg_size_free()
            );
            assert!(
                i18n.ffmpeg_notice().contains("LGPL-3.0-or-later"),
                "{lang:?} {}",
                i18n.ffmpeg_notice()
            );
            assert!(!i18n.ffmpeg_paused().is_empty());
            assert!(!i18n.ffmpeg_resume().is_empty());
            assert!(i18n.ffmpeg_busy().contains("FFmpeg"));
        }
    }

    /// Preview the link, then save. The target bytes must be the ones we wrote.
    fn assert_previewed_link_save_refused(
        preview: &mut QuickLookPreview,
        ctx: &egui::Context,
        link: &Path,
        original: &[u8],
        target: &Path,
    ) {
        preview.load_entry(ctx, &entry(link), true);
        preview.finish_read(ctx);
        let marker = std::str::from_utf8(original).unwrap();
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => {
                assert!(
                    text.contains(marker),
                    "the link was not shown as its target text: {text}"
                );
            }
            other => {
                panic!("the link was not text, so save would not have been offered: {other:?}")
            }
        }
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(
            !banner.contains("거부") && !banner.contains("refused"),
            "reading the link was refused: {banner}"
        );
        assert!(
            !preview_save_allowed(link),
            "the save button would still be drawn for {}",
            link.display()
        );
        let err = save_preview_text(link, b"no", &I18n::new(preview.lang)).unwrap_err();
        assert!(
            err.contains("거부") || err.contains("refused"),
            "the save error was not shown as a link refusal: {err}"
        );
        assert_eq!(
            std::fs::read(target).unwrap(),
            original,
            "saving the preview changed the link target {}",
            target.display()
        );
    }

    #[test]
    fn a_plain_text_preview_still_saves() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.txt");
        std::fs::write(&plain, b"old-contents").unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&plain), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => assert!(text.contains("old-contents")),
            other => panic!("the plain file was not text: {other:?}"),
        }
        assert!(preview_save_allowed(&plain));
        save_preview_text(&plain, b"saved-body", &I18n::new(preview.lang)).unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"saved-body");
    }

    /// A 2×1 PNG. A clockwise quarter-turn makes it 1×2, so a real save is visible.
    fn write_wide_png(path: &Path) {
        let mut img = image::RgbaImage::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 255, 255]));
        img.save(path).unwrap();
    }

    fn rotate_preview_in_place(path: &Path) -> Result<PathBuf, String> {
        crate::image_editor::apply_preview_image_operation(
            path,
            &crate::image_editor::ImageEditOp::Rotate90Cw,
            crate::image_editor::SaveTargetMode::OverwriteInPlace,
        )
    }

    fn rotate_preview_as_copy(path: &Path) -> Result<PathBuf, String> {
        crate::image_editor::apply_preview_image_operation(
            path,
            &crate::image_editor::ImageEditOp::Rotate90Cw,
            crate::image_editor::SaveTargetMode::SaveAsCopy,
        )
    }

    fn convert_preview_png(path: &Path) -> Result<PathBuf, String> {
        crate::image_editor::apply_preview_image_operation(
            path,
            &crate::image_editor::ImageEditOp::ConvertFormat("png".into()),
            crate::image_editor::SaveTargetMode::SaveAsCopy,
        )
    }

    /// The overlay would have called this after a link decoded as an image.
    fn assert_previewed_image_rotate_refused(link: &Path, target: &Path, original: &[u8]) {
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(link), true);
        preview.finish_read(&ctx);
        assert!(
            matches!(preview.content, PreviewContent::Image { .. }),
            "the link was not shown as an image: {:?}",
            preview.content
        );
        let err = rotate_preview_in_place(link).unwrap_err();
        assert!(
            err.contains("refused"),
            "rotating the preview was not refused: {err}"
        );
        assert_eq!(
            std::fs::read(target).unwrap(),
            original,
            "rotating the preview changed {}",
            target.display()
        );
    }

    #[test]
    fn a_plain_image_rotate_still_saves_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.png");
        write_wide_png(&plain);
        let before = std::fs::read(&plain).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&plain), true);
        preview.finish_read(&ctx);
        assert!(
            matches!(preview.content, PreviewContent::Image { .. }),
            "the plain png was not an image: {:?}",
            preview.content
        );
        rotate_preview_in_place(&plain).unwrap();
        assert_ne!(std::fs::read(&plain).unwrap(), before);
        assert_eq!(image::open(&plain).unwrap().dimensions(), (1, 2));

        let source = tmp.path().join("source.png");
        write_wide_png(&source);
        let source_bytes = std::fs::read(&source).unwrap();
        let copy = rotate_preview_as_copy(&source).unwrap();
        assert_eq!(copy, tmp.path().join("source_rot90cw.png"));
        assert_eq!(std::fs::read(&source).unwrap(), source_bytes);
        assert_eq!(image::open(&copy).unwrap().dimensions(), (1, 2));
    }

    /// A link preview must not create a sibling or a converted file either.
    fn assert_preview_copy_and_convert_refused(link: &Path, target: &Path, original: &[u8]) {
        let copy_err = rotate_preview_as_copy(link).unwrap_err();
        assert!(
            copy_err.contains("refused"),
            "saving a copy was not refused: {copy_err}"
        );
        let convert_err = convert_preview_png(link).unwrap_err();
        assert!(
            convert_err.contains("refused"),
            "converting the preview was not refused: {convert_err}"
        );
        let parent = link.parent().unwrap_or_else(|| Path::new("."));
        let stem = link.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
        assert!(
            !parent.join(format!("{stem}_rot90cw.png")).exists(),
            "a copy was written beside {}",
            link.display()
        );
        assert!(
            !parent.join(format!("{stem}_converted.png")).exists(),
            "a converted file was written beside {}",
            link.display()
        );
        assert_eq!(
            std::fs::read(target).unwrap(),
            original,
            "a copy or conversion changed {}",
            target.display()
        );
    }

    #[cfg(unix)]
    #[test]
    fn rotating_a_previewed_image_link_leaves_the_target_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.png");
        write_wide_png(&real);
        let original = std::fs::read(&real).unwrap();
        let link = tmp.path().join("link.png");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_previewed_image_rotate_refused(&link, &real, &original);
        assert_preview_copy_and_convert_refused(&link, &real, &original);
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());

        let dir = tmp.path().join("real-dir");
        std::fs::create_dir(&dir).unwrap();
        let pic = dir.join("pic.png");
        write_wide_png(&pic);
        let pic_bytes = std::fs::read(&pic).unwrap();
        let via = tmp.path().join("via");
        std::os::unix::fs::symlink(&dir, &via).unwrap();
        let through = via.join("pic.png");
        assert_previewed_image_rotate_refused(&through, &pic, &pic_bytes);
        assert_preview_copy_and_convert_refused(&through, &pic, &pic_bytes);
        assert!(!dir.join("pic_rot90cw.png").exists());
        assert!(!dir.join("pic_converted.png").exists());
        assert_eq!(std::fs::read(&real).unwrap(), original);
    }

    #[test]
    fn hex_of_a_long_buffer_keeps_only_the_first_page() {
        let page = hex_content(&vec![0u8; 10_000_000]);
        match page {
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                assert_eq!(head_bytes, crate::fs_safe::HEX_PREVIEW_LIMIT as usize);
                assert!(hex_dump.len() <= 4096 / 16 * 90);
            }
            other => panic!("a long buffer was not hex: {other:?}"),
        }
    }

    #[test]
    fn a_binary_and_a_video_are_read_as_4096_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        let blob = tmp.path().join("blob.zzz");
        std::fs::write(&blob, vec![0xFFu8; 200_000]).unwrap();
        let blob_entry = entry(&blob);
        assert_eq!(
            preview_read_limit(&blob_entry),
            crate::fs_safe::HEX_PREVIEW_LIMIT
        );
        preview.load_entry(&ctx, &blob_entry, true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::BinaryHex { head_bytes, .. } => {
                assert_eq!(*head_bytes, crate::fs_safe::HEX_PREVIEW_LIMIT as usize)
            }
            other => panic!("the unknown bytes were not hex: {other:?}"),
        }
        let video = tmp.path().join("clip.mp4");
        std::fs::File::create(&video)
            .unwrap()
            .set_len(6 * 1024 * 1024)
            .unwrap();
        let video_entry = entry(&video);
        assert_eq!(
            preview_read_limit(&video_entry),
            crate::fs_safe::HEX_PREVIEW_LIMIT
        );
        preview.load_entry(&ctx, &video_entry, true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::BinaryHex { head_bytes, .. } => {
                assert_eq!(*head_bytes, crate::fs_safe::HEX_PREVIEW_LIMIT as usize)
            }
            other => panic!("the video was not one hex page: {other:?}"),
        }
    }

    #[test]
    fn a_large_video_a_broken_archive_and_a_broken_wav_stay_on_one_hex_page() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        let video = tmp.path().join("clip.mp4");
        let file = std::fs::File::create(&video).unwrap();
        file.set_len(6 * 1024 * 1024).unwrap();
        drop(file);
        preview.load_entry(&ctx, &entry(&video), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::BinaryHex {
                hex_dump,
                head_bytes,
            } => {
                assert!(*head_bytes <= hex_page());
                assert!(hex_dump.len() <= hex_page() / 16 * 90);
            }
            other => panic!("the video was not one hex page: {other:?}"),
        }

        let broken = tmp.path().join("notes.7z");
        std::fs::write(&broken, vec![0xABu8; 1024 * 1024]).unwrap();
        preview.load_entry(&ctx, &entry(&broken), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::BinaryHex { head_bytes, .. } => {
                assert!(*head_bytes <= hex_page());
            }
            other => panic!("the broken archive was not hex: {other:?}"),
        }

        let wav = tmp.path().join("noise.wav");
        std::fs::write(&wav, vec![0x11u8; 64 * 1024]).unwrap();
        preview.load_entry(&ctx, &entry(&wav), true);
        preview.finish_read(&ctx);
        assert!(
            matches!(preview.content, PreviewContent::BinaryHex { head_bytes, .. } if head_bytes <= hex_page()),
            "{:?}",
            preview.content
        );
    }

    #[test]
    fn documents_and_unknown_bytes_pick_text_or_one_hex_page() {
        let tmp = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();

        let docx = tmp.path().join("note.docx");
        {
            let file = std::fs::File::create(&docx).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            use std::io::Write;
            zip.write_all(r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>견적 본문</w:t></w:r></w:p></w:body></w:document>"#.as_bytes())
                .unwrap();
            zip.finish().unwrap();
        }
        preview.load_entry(&ctx, &entry(&docx), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => {
                assert!(text.contains("견적 본문"), "{text}")
            }
            other => panic!("the docx body was not text: {other:?}"),
        }

        let kr = tmp.path().join("quote.txt");
        let (bytes, _, _) = encoding_rs::EUC_KR.encode("견적서 보고");
        std::fs::write(&kr, &bytes).unwrap();
        preview.load_entry(&ctx, &entry(&kr), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => {
                assert!(text.contains("견적서 보고"), "{text}")
            }
            other => panic!("euc-kr was not text: {other:?}"),
        }

        let hwp = tmp.path().join("scan.hwp");
        std::fs::write(&hwp, [0u8, 1, 2, 3, 255, 0, 9]).unwrap();
        preview.load_entry(&ctx, &entry(&hwp), true);
        preview.finish_read(&ctx);
        assert!(matches!(preview.content, PreviewContent::BinaryHex { .. }));

        let mystery = tmp.path().join("notes.zzz");
        std::fs::write(&mystery, "plain words\n").unwrap();
        preview.load_entry(&ctx, &entry(&mystery), true);
        preview.finish_read(&ctx);
        assert!(matches!(preview.content, PreviewContent::TextOrCode { .. }));
    }

    #[test]
    fn the_body_says_reading_until_the_new_file_arrives() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        std::fs::write(&a, "alpha-unique-body").unwrap();
        std::fs::write(&b, "beta-unique-body").unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&a), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => assert!(text.contains("alpha-unique-body")),
            other => panic!("file a was not text: {other:?}"),
        }
        preview.load_entry(&ctx, &entry(&b), true);
        let shown = format!("{:?}", preview.content);
        assert!(!shown.contains("alpha-unique-body"), "{shown}");
        assert!(matches!(preview.content, PreviewContent::None));
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(banner.contains("읽는 중"), "{banner}");
    }

    #[test]
    fn a_text_batch_file_is_text_and_an_mz_command_is_executable_meta() {
        let tmp = tempfile::tempdir().unwrap();
        let bat = tmp.path().join("run.bat");
        std::fs::write(&bat, b"@echo hello\r\n").unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&bat), true);
        preview.finish_read(&ctx);
        match &preview.content {
            PreviewContent::TextOrCode { text, .. } => {
                assert!(text.contains("echo hello"), "{text}")
            }
            other => panic!("the batch file was not text: {other:?}"),
        }

        let cmd = tmp.path().join("tool.cmd");
        let pe = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/preview/exe/pe-unsigned.exe");
        std::fs::copy(&pe, &cmd).unwrap();
        preview.load_entry(&ctx, &entry(&cmd), true);
        preview.finish_read(&ctx);
        let mut saw = false;
        for _ in 0..300 {
            preview.tick_motion(&ctx, 20);
            if matches!(preview.content, PreviewContent::ExecutableMeta(_)) {
                saw = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(saw, "an MZ command file did not become executable meta");
    }

    #[test]
    fn a_missing_file_is_a_sentence_and_not_hex() {
        let missing = std::env::temp_dir().join("aifm-missing-preview-file.txt");
        let _ = std::fs::remove_file(&missing);
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &manual_entry(&missing, FileCategory::Text), true);
        preview.finish_read(&ctx);
        assert!(matches!(preview.content, PreviewContent::None));
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(banner.contains("열 수 없습니다"), "{banner}");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_and_an_unreadable_file_are_sentences_and_not_hex() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        if unsafe {
            libc::mkfifo(
                std::ffi::CString::new(fifo.to_str().unwrap())
                    .unwrap()
                    .as_ptr(),
                0o644,
            )
        } != 0
        {
            crate::fs_safe::skip_environment("this environment cannot create a fifo");
            return;
        }
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        preview.load_entry(&ctx, &entry(&fifo), true);
        preview.finish_read(&ctx);
        assert!(matches!(preview.content, PreviewContent::None));
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(banner.contains("열 수 없습니다"), "{banner}");

        let locked = tmp.path().join("locked.bin");
        std::fs::write(&locked, b"secret").unwrap();
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&locked, perms).unwrap();
        if std::fs::read(&locked).is_ok() {
            let mut back = std::fs::metadata(&locked).unwrap().permissions();
            back.set_mode(0o644);
            let _ = std::fs::set_permissions(&locked, back);
            crate::fs_safe::skip_environment("chmod 000 did not hide the file");
            return;
        }
        preview.load_entry(&ctx, &entry(&locked), true);
        preview.finish_read(&ctx);
        let mut back = std::fs::metadata(&locked).unwrap().permissions();
        back.set_mode(0o644);
        let _ = std::fs::set_permissions(&locked, back);
        assert!(matches!(preview.content, PreviewContent::None));
        let banner = preview.status_banner.as_deref().unwrap_or("");
        assert!(banner.contains("열 수 없습니다"), "{banner}");
    }

    #[cfg(windows)]
    #[test]
    fn rotating_a_previewed_image_link_or_junction_leaves_the_target_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.png");
        write_wide_png(&real);
        let original = std::fs::read(&real).unwrap();
        let link = tmp.path().join("link.png");
        if std::os::windows::fs::symlink_file(&real, &link).is_ok()
            && crate::nofollow::is_name_surrogate(&link)
        {
            assert_previewed_image_rotate_refused(&link, &real, &original);
            assert_preview_copy_and_convert_refused(&link, &real, &original);
        } else {
            crate::fs_safe::skip_link("skipped: this environment cannot create a file symlink");
        }

        let dir = tmp.path().join("real-dir");
        std::fs::create_dir(&dir).unwrap();
        let pic = dir.join("pic.png");
        write_wide_png(&pic);
        let pic_bytes = std::fs::read(&pic).unwrap();
        let via = tmp.path().join("via");
        if std::os::windows::fs::symlink_dir(&dir, &via).is_ok()
            && crate::nofollow::is_name_surrogate(&via)
        {
            let through = via.join("pic.png");
            assert_previewed_image_rotate_refused(&through, &pic, &pic_bytes);
            assert_preview_copy_and_convert_refused(&through, &pic, &pic_bytes);
            assert!(!dir.join("pic_rot90cw.png").exists());
            assert!(!dir.join("pic_converted.png").exists());
        } else {
            crate::fs_safe::skip_link(
                "skipped: this environment cannot create a directory symlink",
            );
        }

        let junction_target = tmp.path().join("junction-target");
        std::fs::create_dir(&junction_target).unwrap();
        let secret = junction_target.join("pic.png");
        write_wide_png(&secret);
        let secret_bytes = std::fs::read(&secret).unwrap();
        let junction = tmp.path().join("junction");
        match create_junction(&junction, &junction_target) {
            Ok(()) if crate::nofollow::is_name_surrogate(&junction) => {
                let through = junction.join("pic.png");
                assert_previewed_image_rotate_refused(&through, &secret, &secret_bytes);
                assert_preview_copy_and_convert_refused(&through, &secret, &secret_bytes);
                assert!(!junction_target.join("pic_rot90cw.png").exists());
                assert!(!junction_target.join("pic_converted.png").exists());
            }
            Ok(()) => crate::fs_safe::skip_link("skipped: the junction was not a name surrogate"),
            Err(err) if err.raw_os_error() == Some(50) => {
                crate::fs_safe::skip_link("skipped: this environment cannot create a junction");
            }
            Err(err) => panic!("junction: {err}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn saving_a_previewed_symlink_is_refused_and_the_target_is_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let original = b"TARGET-BYTES-MUST-STAY-INTACT";
        let real = tmp.path().join("real.txt");
        std::fs::write(&real, original).unwrap();
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();
        assert_previewed_link_save_refused(&mut preview, &ctx, &link, original, &real);
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let english = save_preview_text(&link, b"no", &I18n::new(Language::English)).unwrap_err();
        assert!(english.contains("refused"), "{english}");
        assert_eq!(std::fs::read(&real).unwrap(), original);

        let dir = tmp.path().join("real-dir");
        std::fs::create_dir(&dir).unwrap();
        let note = dir.join("note.txt");
        std::fs::write(&note, original).unwrap();
        let via = tmp.path().join("via");
        std::os::unix::fs::symlink(&dir, &via).unwrap();
        let through = via.join("note.txt");
        assert_previewed_link_save_refused(&mut preview, &ctx, &through, original, &note);
        assert!(std::fs::symlink_metadata(&via)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&note).unwrap(), original);

        let plain = tmp.path().join("plain.txt");
        std::fs::write(&plain, b"old-contents").unwrap();
        preview.load_entry(&ctx, &entry(&plain), true);
        preview.finish_read(&ctx);
        assert!(preview_save_allowed(&plain));
        save_preview_text(&plain, b"saved-body", &I18n::new(preview.lang)).unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"saved-body");
        assert_eq!(std::fs::read(&real).unwrap(), original);
        assert_eq!(std::fs::read(&note).unwrap(), original);
    }

    #[cfg(windows)]
    #[test]
    fn saving_a_previewed_symlink_or_junction_is_refused_and_the_target_is_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let original = b"TARGET-BYTES-MUST-STAY-INTACT";
        let ctx = egui::Context::default();
        let mut preview = QuickLookPreview::default();

        let real = tmp.path().join("real.txt");
        std::fs::write(&real, original).unwrap();
        let link = tmp.path().join("link.txt");
        if std::os::windows::fs::symlink_file(&real, &link).is_ok()
            && crate::nofollow::is_name_surrogate(&link)
        {
            assert_previewed_link_save_refused(&mut preview, &ctx, &link, original, &real);
            assert!(std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
        } else {
            crate::fs_safe::skip_link("skipped: this environment cannot create a file symlink");
        }

        let dir = tmp.path().join("real-dir");
        std::fs::create_dir(&dir).unwrap();
        let note = dir.join("note.txt");
        std::fs::write(&note, original).unwrap();
        let via = tmp.path().join("via");
        if std::os::windows::fs::symlink_dir(&dir, &via).is_ok()
            && crate::nofollow::is_name_surrogate(&via)
        {
            assert_previewed_link_save_refused(
                &mut preview,
                &ctx,
                &via.join("note.txt"),
                original,
                &note,
            );
        } else {
            crate::fs_safe::skip_link(
                "skipped: this environment cannot create a directory symlink",
            );
        }

        let junction_target = tmp.path().join("junction-target");
        std::fs::create_dir(&junction_target).unwrap();
        let secret = junction_target.join("secret.txt");
        std::fs::write(&secret, original).unwrap();
        let junction = tmp.path().join("junction");
        match create_junction(&junction, &junction_target) {
            Ok(()) if crate::nofollow::is_name_surrogate(&junction) => {
                assert_previewed_link_save_refused(
                    &mut preview,
                    &ctx,
                    &junction.join("secret.txt"),
                    original,
                    &secret,
                );
            }
            Ok(()) => crate::fs_safe::skip_link("skipped: the junction was not a name surrogate"),
            Err(err) if err.raw_os_error() == Some(50) => {
                crate::fs_safe::skip_link("skipped: this environment cannot create a junction");
            }
            Err(err) => panic!("junction: {err}"),
        }

        let plain = tmp.path().join("plain.txt");
        std::fs::write(&plain, b"old-contents").unwrap();
        preview.load_entry(&ctx, &entry(&plain), true);
        preview.finish_read(&ctx);
        assert!(preview_save_allowed(&plain));
        save_preview_text(&plain, b"saved-body", &I18n::new(preview.lang)).unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"saved-body");
        assert_eq!(std::fs::read(&real).unwrap(), original);
        assert_eq!(std::fs::read(&note).unwrap(), original);
        assert_eq!(std::fs::read(&secret).unwrap(), original);
    }

    /// A directory mount point. `mklink /J` is not used: Wine can report
    /// success and leave the name missing. The reparse buffer is written on
    /// the directory handle.
    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) -> std::io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;

        std::fs::create_dir(link)?;
        let absolute = std::fs::canonicalize(target)?;
        let text = absolute.to_string_lossy();
        let bare = text.strip_prefix(r"\\?\").unwrap_or(text.as_ref());
        let substitute: Vec<u16> = format!(r"\??\{bare}").encode_utf16().collect();
        let print: Vec<u16> = bare.encode_utf16().collect();
        let mut path_buf = substitute.clone();
        path_buf.push(0);
        let print_offset = u16::try_from(path_buf.len() * 2).unwrap();
        path_buf.extend_from_slice(&print);
        path_buf.push(0);
        let sub_len = u16::try_from(substitute.len() * 2).unwrap();
        let print_len = u16::try_from(print.len() * 2).unwrap();
        let path_bytes = u16::try_from(path_buf.len() * 2).unwrap();
        let data_len = 8u16 + path_bytes;
        let mut buf = Vec::with_capacity(8 + path_buf.len() * 2);
        buf.extend_from_slice(&0xA000_0003u32.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&sub_len.to_le_bytes());
        buf.extend_from_slice(&print_offset.to_le_bytes());
        buf.extend_from_slice(&print_len.to_le_bytes());
        for unit in &path_buf {
            buf.extend_from_slice(&unit.to_le_bytes());
        }

        let mut link_w: Vec<u16> = link.as_os_str().encode_wide().collect();
        link_w.push(0);
        let handle = unsafe {
            CreateFileW(
                link_w.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                589988,
                buf.as_ptr().cast(),
                u32::try_from(buf.len()).unwrap(),
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[test]
    fn losing_focus_clears_a_held_space() {
        let ctx = egui::Context::default();
        let mut held = true;
        let viewport = egui::ViewportInfo {
            focused: Some(false),
            ..Default::default()
        };
        let mut viewports = egui::ViewportIdMap::default();
        viewports.insert(egui::ViewportId::ROOT, viewport);
        let input = egui::RawInput {
            viewports,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            ctx.input_mut(|state| {
                let _ = consume_plain_space(&mut held, state);
            });
        });
        assert!(!held, "focus loss left Space held");
    }
}
