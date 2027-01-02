//! Small widgets and colours of the approved design (`ai-file-manager-design`, U1):
//! cards, chips, segmented buttons and the light and dark palettes. The screens that
//! use them keep their state elsewhere; these functions only draw.

use eframe::egui::{self, Color32, RichText};

/// The colour tokens of the design notes (section 3), for one theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Tab strip and window head.
    pub bg_app: Color32,
    /// Sidebar, title bar and status bar.
    pub bg_sidebar: Color32,
    /// File list and preview.
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub bg_subtle: Color32,
    pub bg_hover: Color32,
    pub bg_selected: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    /// Filled accent button. Dark uses a different blue from `accent`.
    pub accent_fill: Color32,
    pub on_accent: Color32,
    pub success_text: Color32,
    pub warning_text: Color32,
    pub danger_fill: Color32,
    pub danger_text: Color32,
    pub highlight: Color32,
    pub caption: Color32,
    /// The dimmed backdrop behind a modal.
    pub backdrop: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const LIGHT: Palette = Palette {
    bg_app: rgb(0xF7F7F8),
    bg_sidebar: rgb(0xF1F1F3),
    bg_surface: rgb(0xFFFFFF),
    bg_elevated: rgb(0xFFFFFF),
    bg_subtle: rgb(0xF4F4F6),
    bg_hover: rgb(0xEBEBEE),
    bg_selected: rgb(0xE7E9FB),
    border: rgb(0xE3E4E8),
    border_strong: rgb(0xD2D4DA),
    text: rgb(0x1B1C1F),
    text_2: rgb(0x5D616A),
    text_3: rgb(0x666B74),
    accent: rgb(0x5E6AD2),
    accent_soft: rgb(0xECEEFC),
    accent_text: rgb(0x4450B8),
    success: rgb(0x2E8F5E),
    success_soft: rgb(0xE5F4EC),
    warning: rgb(0xB7791F),
    warning_soft: rgb(0xFBF1DF),
    danger: rgb(0xCD3B3F),
    danger_soft: rgb(0xFBE9E9),
    accent_fill: rgb(0x5E6AD2),
    on_accent: rgb(0xFFFFFF),
    success_text: rgb(0x227A4D),
    warning_text: rgb(0x8A5A12),
    danger_fill: rgb(0xC0292E),
    danger_text: rgb(0xB42F33),
    highlight: rgb(0xFFF1B8),
    caption: rgb(0x1B1C1F),
    // Black at 32 %.
    backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 82),
};

pub const DARK: Palette = Palette {
    bg_app: rgb(0x0F1011),
    bg_sidebar: rgb(0x131416),
    bg_surface: rgb(0x17181A),
    bg_elevated: rgb(0x1F2023),
    bg_subtle: rgb(0x1B1C1F),
    bg_hover: rgb(0x222327),
    bg_selected: rgb(0x2D3254),
    border: rgb(0x26282C),
    border_strong: rgb(0x34363C),
    text: rgb(0xE6E7E9),
    text_2: rgb(0xA0A4AC),
    text_3: rgb(0x878C95),
    accent: rgb(0x6C76E0),
    accent_soft: rgb(0x23264A),
    accent_text: rgb(0xA7AEF5),
    success: rgb(0x4CB782),
    success_soft: rgb(0x16291F),
    warning: rgb(0xE2A33B),
    warning_soft: rgb(0x2C2314),
    danger: rgb(0xE5484D),
    danger_soft: rgb(0x2D1718),
    accent_fill: rgb(0x5A64D8),
    on_accent: rgb(0xFFFFFF),
    success_text: rgb(0x6FCB9C),
    warning_text: rgb(0xE9B35A),
    danger_fill: rgb(0xC73A3F),
    danger_text: rgb(0xFF8A8D),
    highlight: rgb(0x4A3D12),
    caption: rgb(0xE6E7E9),
    // Black at 55 %.
    backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 140),
};

/// `a` with `t` (0..=1) of `b` mixed in.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

fn rgb3(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Where [`install`] keeps the palette of the theme in use.
fn palette_id() -> egui::Id {
    egui::Id::new("aifm-ui-kit-palette")
}

/// Makes `palette` the one [`Palette::of`] returns in `ctx`.
pub fn install(ctx: &egui::Context, palette: Palette) {
    ctx.data_mut(|d| d.insert_temp(palette_id(), palette));
}

impl Palette {
    /// The design's own light or dark palette.
    pub fn for_theme(dark: bool) -> Palette {
        if dark {
            DARK
        } else {
            LIGHT
        }
    }

    /// The palette of `theme`: its colours, and for the design colours it does not
    /// set, colours mixed from the ones it has. The design themes give exactly
    /// [`LIGHT`] and [`DARK`].
    pub fn from_theme(theme: &crate::config::ThemeColors) -> Palette {
        let t = &theme.tokens;
        let surface = rgb3(theme.bg_panel);
        let accent = rgb3(theme.accent);
        let text_2 = rgb3(theme.text_secondary);
        let border = rgb3(theme.border);
        let soft =
            |c: Color32, own: Option<[u8; 3]>| own.map(rgb3).unwrap_or(mix(c, surface, 0.85));
        let success = rgb3(theme.success);
        let warning = rgb3(theme.warning);
        let danger = rgb3(theme.danger);
        Palette {
            bg_app: rgb3(theme.bg_primary),
            bg_sidebar: t.bg_sidebar.map(rgb3).unwrap_or(rgb3(theme.bg_primary)),
            bg_surface: surface,
            bg_elevated: t.bg_elevated.map(rgb3).unwrap_or(surface),
            bg_subtle: rgb3(theme.bg_secondary),
            bg_hover: rgb3(theme.bg_hover),
            bg_selected: rgb3(theme.bg_selected),
            border,
            border_strong: t
                .border_strong
                .map(rgb3)
                .unwrap_or(mix(border, text_2, 0.25)),
            text: rgb3(theme.text_primary),
            text_2,
            text_3: t
                .text_tertiary
                .map(rgb3)
                .unwrap_or(mix(text_2, surface, 0.3)),
            accent,
            accent_soft: soft(accent, t.accent_soft),
            accent_text: t.accent_text.map(rgb3).unwrap_or(accent),
            success,
            success_soft: soft(success, t.success_soft),
            warning,
            warning_soft: soft(warning, t.warning_soft),
            danger,
            danger_soft: soft(danger, t.danger_soft),
            accent_fill: t.accent_fill.map(rgb3).unwrap_or(accent),
            on_accent: t.on_accent.map(rgb3).unwrap_or(Color32::WHITE),
            success_text: t.success_text.map(rgb3).unwrap_or(success),
            warning_text: t.warning_text.map(rgb3).unwrap_or(warning),
            danger_fill: t.danger_fill.map(rgb3).unwrap_or(danger),
            danger_text: t.danger_text.map(rgb3).unwrap_or(danger),
            highlight: t.highlight.map(rgb3).unwrap_or(mix(warning, surface, 0.82)),
            caption: t.caption.map(rgb3).unwrap_or(rgb3(theme.text_primary)),
            backdrop: Self::for_theme(theme.is_dark).backdrop,
        }
    }

    /// The palette of the theme in use (see [`install`]), or the design's own light or
    /// dark one when none was installed.
    pub fn of_ctx(ctx: &egui::Context) -> Palette {
        ctx.data(|d| d.get_temp(palette_id()))
            .unwrap_or_else(|| Self::for_theme(ctx.style().visuals.dark_mode))
    }

    /// [`Self::of_ctx`] for the context of `ui`.
    pub fn of(ui: &egui::Ui) -> Palette {
        Self::of_ctx(ui.ctx())
    }

    /// Whether this is a dark palette (dark surfaces, light text).
    pub fn is_dark(&self) -> bool {
        self.bg_surface.r() < 0x80
    }

    /// The colour of a file kind's icon (design notes, section 3).
    pub fn file_kind(&self, kind: FileKind) -> Color32 {
        let dark = self.is_dark();
        let (light, dark_c) = match kind {
            FileKind::Folder => (0x6E78D9, 0x8F97F2),
            FileKind::Pdf => (0xD0494D, 0xEC6A6E),
            FileKind::Image => (0x24887B, 0x4CC0B0),
            FileKind::Archive => (0xB7791F, 0xE2A33B),
            FileKind::Code => (0x3B8F4F, 0x5FC277),
            FileKind::Document => (0x3B74D1, 0x6C9CF0),
            FileKind::Sheet => (0x2E8F5E, 0x4CB782),
            FileKind::Other => (0x7C818A, 0x8A8F98),
        };
        rgb(if dark { dark_c } else { light })
    }

    /// Text and background colours of a chip in `tone`.
    pub fn tone(&self, tone: Tone) -> (Color32, Color32) {
        match tone {
            Tone::Neutral => (self.text_2, self.bg_subtle),
            Tone::Accent => (self.accent_text, self.accent_soft),
            Tone::Success => (self.success, self.success_soft),
            Tone::Warning => (self.warning, self.warning_soft),
            Tone::Danger => (self.danger, self.danger_soft),
        }
    }
}

/// The kinds of file the design gives an icon colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    Pdf,
    Image,
    Archive,
    Code,
    Document,
    Sheet,
    Other,
}

impl FileKind {
    /// The kind of a file named `name` (`dir`: a folder).
    pub fn of(name: &str, dir: bool) -> FileKind {
        if dir {
            return FileKind::Folder;
        }
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "pdf" => FileKind::Pdf,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tif" | "tiff"
            | "ico" => FileKind::Image,
            "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "msi" | "exe" | "dmg"
            | "deb" | "rpm" | "pkg" | "apk" => FileKind::Archive,
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "cs" | "go"
            | "java" | "kt" | "swift" | "sh" | "ps1" | "bat" | "cmd" | "json" | "toml" | "yaml"
            | "yml" | "xml" | "html" | "css" | "log" | "sql" => FileKind::Code,
            "doc" | "docx" | "hwp" | "hwpx" | "txt" | "md" | "rtf" | "odt" | "ppt" | "pptx"
            | "key" | "pages" => FileKind::Document,
            "xls" | "xlsx" | "csv" | "tsv" | "ods" | "numbers" => FileKind::Sheet,
            _ => FileKind::Other,
        }
    }
}

/// What a chip or a status line means. Accent marks a model (d1) or the selection,
/// warning only "needs a look" and "treated as external", as in the design notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
}

/// A rounded box with a border, the "card" of the mockups.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = Palette::of(ui);
    egui::Frame::none()
        .fill(p.bg_surface)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(8.0)
        .inner_margin(egui::Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // `ui.columns` hands out justified layouts, which would stretch
            // the text; cards always lay out top-down and left-aligned.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), add)
                .inner
        })
        .inner
}

/// A small label on a tinted, rounded background.
pub fn chip(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) -> egui::Response {
    let (fg, bg) = Palette::of(ui).tone(tone);
    egui::Frame::none()
        .fill(bg)
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text.into()).small().color(fg))
        })
        .inner
}

/// A screen or section title with an optional grey line under it.
pub fn title(ui: &mut egui::Ui, text: &str, sub: Option<&str>) {
    let p = Palette::of(ui);
    let family = crate::fonts::strong(ui.ctx());
    ui.label(RichText::new(text).size(16.0).family(family).color(p.text));
    if let Some(sub) = sub {
        ui.label(RichText::new(sub).small().color(p.text_2));
    }
}

/// Grey helper text.
pub fn hint(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let c = Palette::of(ui).text_2;
    ui.label(RichText::new(text.into()).small().color(c))
}

/// Text in a tone's colour (no background).
pub fn toned(ui: &mut egui::Ui, text: impl Into<String>, tone: Tone) -> egui::Response {
    let (fg, _) = Palette::of(ui).tone(tone);
    let fg = if tone == Tone::Neutral {
        Palette::of(ui).text_2
    } else {
        fg
    };
    ui.label(RichText::new(text.into()).small().color(fg))
}

/// Smallest height of a dialog button. Delete, restore, and the primary
/// action share this one click target.
pub const CLICK_MIN_HEIGHT: f32 = 28.0;

/// The filled accent button (the main action of a screen).
pub fn primary_button(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let p = Palette::of(ui);
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).color(p.on_accent))
            .fill(p.accent_fill)
            .rounding(7.0)
            .min_size(egui::vec2(0.0, CLICK_MIN_HEIGHT)),
    )
}

/// One choice of a [`segmented`] control.
pub struct Segment<'a, T> {
    pub value: T,
    pub label: &'a str,
    /// Why the choice cannot be picked now, shown on hover; `None` when it can.
    pub disabled_why: Option<String>,
}

/// Buttons side by side on a subtle background; the picked one looks raised. Returns
/// the newly picked value, if the user picked one.
pub fn segmented<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    current: &T,
    segments: &[Segment<'_, T>],
) -> Option<T> {
    let p = Palette::of(ui);
    let mut picked = None;
    egui::Frame::none()
        .fill(p.bg_subtle)
        .rounding(7.0)
        .inner_margin(egui::Margin::same(2.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                for s in segments {
                    let on = s.value == *current;
                    let text =
                        RichText::new(s.label)
                            .small()
                            .color(if on { p.text } else { p.text_2 });
                    let button = egui::Button::new(text)
                        .fill(if on {
                            p.bg_elevated
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if on {
                            egui::Stroke::new(1.0_f32, p.border_strong)
                        } else {
                            egui::Stroke::NONE
                        })
                        .rounding(6.0)
                        .min_size(egui::vec2(0.0, 22.0));
                    let r = ui.add_enabled(s.disabled_why.is_none(), button);
                    // One of a set: a screen reader hears which choice is the current one.
                    speak_as(&r, egui::WidgetType::RadioButton, s.label, Some(on));
                    let r = match &s.disabled_why {
                        Some(why) => r.on_disabled_hover_text(why.as_str()),
                        None => r,
                    };
                    if r.clicked() && !on {
                        picked = Some(s.value.clone());
                    }
                }
            });
        });
    picked
}

/// A thin horizontal bar: `parts` are (fraction, colour) laid left to right over a
/// `rest` background.
pub fn bar(ui: &mut egui::Ui, height: f32, parts: &[(f32, Color32)], rest: Color32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, height / 2.0, rest);
    let mut x = rect.left();
    for (frac, color) in parts {
        let w = rect.width() * frac.clamp(0.0, 1.0);
        let right = (x + w).min(rect.right());
        if right > x {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x, rect.top()),
                    egui::pos2(right, rect.bottom()),
                ),
                height / 2.0,
                *color,
            );
        }
        x = right;
    }
}

/// Splits `free` bytes into the share this install takes and what is left, as
/// fractions of `free` for [`bar`]. Unknown free space gives `None`.
pub fn install_share(install: u64, free: Option<u64>) -> Option<(f32, f32)> {
    let free = free?;
    if free == 0 {
        return Some((1.0, 0.0));
    }
    let take = (install as f64 / free as f64).clamp(0.0, 1.0) as f32;
    Some((take, 1.0 - take))
}

/// What the user did to a [`modal`] this frame.
pub struct ModalResponse<R> {
    /// `None` only if egui skipped the body this frame.
    pub inner: Option<R>,
    /// The backdrop was clicked or Escape was pressed: the caller closes the modal.
    pub dismissed: bool,
}

/// Greys out `ui` and everything added to it after this while a modal is open, so
/// that neither clicks nor Tab and Enter reach it. A disabled widget gives up the
/// keyboard focus the moment it would get it.
pub fn inert_behind_modal(ui: &mut egui::Ui, modal_open: bool) {
    if modal_open {
        ui.disable();
    }
}

/// The id of the invisible widget at the top of a [`modal`] that holds the keyboard
/// focus when nothing in the modal has it.
pub fn modal_focus_anchor(id: &str) -> egui::Id {
    egui::Id::new((id, "focus"))
}

/// Tells a screen reader what a painted control is, as egui's own widgets do:
/// `label` is its name (in the AccessKit tree and in the focus and click events),
/// and `selected`, when given, says whether it is the chosen one.
pub fn speak_as(
    response: &egui::Response,
    typ: egui::WidgetType,
    label: &str,
    selected: Option<bool>,
) {
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(typ, response.enabled(), label);
        info.selected = selected;
        info
    });
}

/// [`speak_as`] for a control that already has a response, given back so the caller
/// keeps the same `.clicked()` or `.changed()` it had. Used where the visible text
/// is only a glyph, or a checkbox is drawn with an empty label beside its real name.
pub fn named(
    response: egui::Response,
    typ: egui::WidgetType,
    label: &str,
    selected: Option<bool>,
) -> egui::Response {
    speak_as(&response, typ, label, selected);
    response
}

/// Ties `control` to the label widget `label_id`. A combo box sets an empty
/// name, which would hide that label, so an empty name is replaced with `text`.
pub fn labelled_by(control: egui::Response, label_id: egui::Id, text: &str) -> egui::Response {
    let control = control.labelled_by(label_id);
    name_if_empty(&control, text);
    control
}

/// Sets `text` as the accessible name when the control has none. Used where the
/// only caption is a hint inside the field.
pub fn name_if_empty(response: &egui::Response, text: &str) {
    if text.is_empty() {
        return;
    }
    let _ = response.ctx.accesskit_node_builder(response.id, |builder| {
        if builder.name().is_none_or(|name| name.is_empty()) {
            builder.set_name(text.to_owned());
        }
    });
}

/// Extra text a screen reader says after the name: a mark, a size, a date.
pub fn describe(response: &egui::Response, text: &str) {
    if text.is_empty() {
        return;
    }
    let _ = response.ctx.accesskit_node_builder(response.id, |builder| {
        builder.set_description(text.to_owned());
    });
}

fn default_focus_flag(modal_id: &str) -> egui::Id {
    egui::Id::new((modal_id, "default_focus_given"))
}

/// Drops the one-time default-focus flag of [`modal`] `modal_id`.
///
/// Call this when that dialog is no longer drawn, so the next open focuses
/// the safe answer again. [`focus_by_default`] sets the flag while the dialog
/// stays open, which is what keeps Tab from being pulled back to that button.
pub fn forget_default_focus(ctx: &egui::Context, modal_id: &str) {
    let given = default_focus_flag(modal_id);
    ctx.data_mut(|data| {
        data.remove::<bool>(given);
    });
}

/// Gives `button` the keyboard focus once, when [`modal`] `modal_id` opens
/// and nothing inside it is focused yet, so a dialog opens on its safe answer.
///
/// The focused widget clears the focus while it handles Tab, before this
/// runs. Taking the focus back on later frames traps Tab on this button when
/// it is the last one. The flag lasts while the dialog is drawn and is
/// forgotten when it closes, so the next open focuses the safe answer again.
/// A dialog that starts on the modal anchor (a permanent delete with no
/// default, then a Close row) still takes that anchor once.
pub fn focus_by_default(button: &egui::Response, modal_id: &str) {
    let given = default_focus_flag(modal_id);
    let already = button
        .ctx
        .data(|data| data.get_temp::<bool>(given).unwrap_or(false));
    let focused = button.ctx.memory(|memory| memory.focused());
    let anchor = modal_focus_anchor(modal_id);
    // A previous dialog, or the previous question, can leave the keyboard on a
    // widget this modal does not contain. That is not a Tab inside this dialog,
    // so the default answer still takes the focus once.
    let outside = focused.is_some_and(|id| {
        id != anchor
            && button
                .ctx
                .read_response(id)
                .is_none_or(|response| response.layer_id != button.layer_id)
    });
    if !already && (focused.is_none() || focused == Some(anchor) || outside) {
        button.request_focus();
    }
    button.ctx.data_mut(|data| data.insert_temp(given, true));
}

/// The layer a [`modal`] with this `id` is drawn on.
pub fn modal_layer(id: &str) -> egui::LayerId {
    egui::LayerId::new(egui::Order::Foreground, egui::Id::new((id, "modal")))
}

/// A centred, `width` wide window over a dimmed backdrop that takes the clicks meant
/// for the screen behind it. There is no title bar; `add` draws everything inside.
///
/// The modal keeps the keyboard: when it opens, and whenever the focus is outside it
/// (Tab past its last widget, Escape), the focus goes to an invisible anchor at its
/// top, and the next Tab reaches its first widget. The screen behind should be drawn
/// with [`inert_behind_modal`] so that Tab never stops there.
pub fn modal<R>(
    ctx: &egui::Context,
    id: &str,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> ModalResponse<R> {
    let p = Palette::of_ctx(ctx);
    let screen = ctx.screen_rect();
    let backdrop_clicked = egui::Area::new(egui::Id::new((id, "backdrop")))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .movable(false)
        .sense(egui::Sense::hover())
        .show(ctx, |ui| {
            // Clicks only: Tab does not stop on the backdrop.
            let sense = egui::Sense {
                focusable: false,
                ..egui::Sense::click()
            };
            let (rect, response) = ui.allocate_exact_size(screen.size(), sense);
            ui.painter().rect_filled(rect, 0.0, p.backdrop);
            response.clicked()
        })
        .inner;
    let frame = egui::Frame::window(&ctx.style())
        .fill(p.bg_elevated)
        .stroke(egui::Stroke::new(1.0_f32, p.border))
        .rounding(10.0)
        .inner_margin(egui::Margin::same(16.0));
    let shown = egui::Window::new(id)
        .id(egui::Id::new((id, "modal")))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .fixed_size(egui::vec2(width, 0.0))
        .frame(frame)
        .show(ctx, |ui| {
            let at = egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::ZERO);
            let anchor = ui.interact(
                at,
                modal_focus_anchor(id),
                egui::Sense::focusable_noninteractive(),
            );
            (anchor, add(ui))
        });
    let inner = shown.and_then(|r| {
        // Keep the window above its own backdrop.
        ctx.move_to_top(r.response.layer_id);
        let (anchor, inner) = r.inner?;
        let layer = r.response.layer_id;
        let focus_inside = ctx
            .memory(|m| m.focused())
            .and_then(|f| ctx.read_response(f))
            .is_some_and(|f| f.layer_id == layer);
        if !focus_inside {
            anchor.request_focus();
        }
        Some(inner)
    });
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let dismissed = backdrop_clicked || escape;
    if dismissed {
        forget_default_focus(ctx, id);
    }
    ModalResponse { inner, dismissed }
}

/// One frame of `run` with AccessKit on.
#[cfg(test)]
fn accesskit_frame(
    ctx: &egui::Context,
    run: impl FnMut(&egui::Context),
) -> egui::accesskit::TreeUpdate {
    ctx.enable_accesskit();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 800.0),
        )),
        ..Default::default()
    };
    let out = ctx.run(input, run);
    out.platform_output
        .accesskit_update
        .expect("AccessKit is on")
}

/// What a screen reader is given in one frame of `run`, with AccessKit on: the
/// role, name and toggled state of each named node.
#[cfg(test)]
pub(crate) fn heard(
    ctx: &egui::Context,
    run: impl FnMut(&egui::Context),
) -> Vec<(
    egui::accesskit::Role,
    String,
    Option<egui::accesskit::Toggled>,
)> {
    accesskit_frame(ctx, run)
        .nodes
        .iter()
        .filter_map(|(_, n)| Some((n.role(), n.name()?.to_string(), n.toggled())))
        .collect()
}

/// Interactive nodes in one frame that have no name and no named label.
/// Empty means a screen reader can name every control.
#[cfg(test)]
pub(crate) fn heard_unnamed(
    ctx: &egui::Context,
    run: impl FnMut(&egui::Context),
) -> Vec<(egui::accesskit::Role, String)> {
    use egui::accesskit::Role;
    let update = accesskit_frame(ctx, run);
    let interactive = |role: Role| {
        matches!(
            role,
            Role::Button
                | Role::CheckBox
                | Role::RadioButton
                | Role::ComboBox
                | Role::Slider
                | Role::SpinButton
                | Role::TextInput
                | Role::MultilineTextInput
                | Role::PasswordInput
                | Role::ColorWell
                | Role::Link
                | Role::Tab
        )
    };
    let mut unnamed = Vec::new();
    for (_, node) in &update.nodes {
        if !interactive(node.role()) {
            continue;
        }
        let name = node.name().unwrap_or("");
        if !name.is_empty() {
            continue;
        }
        let labelled = node.labelled_by().iter().any(|id| {
            update.nodes.iter().any(|(other, label)| {
                other == id && label.name().is_some_and(|text| !text.is_empty())
            })
        });
        if !labelled {
            unnamed.push((node.role(), name.to_string()));
        }
    }
    unnamed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_use_the_design_tokens() {
        assert_eq!(LIGHT.accent, Color32::from_rgb(0x5E, 0x6A, 0xD2));
        assert_eq!(DARK.accent, Color32::from_rgb(0x6C, 0x76, 0xE0));
        assert_eq!(LIGHT.warning_soft, Color32::from_rgb(0xFB, 0xF1, 0xDF));
        assert_eq!(DARK.bg_surface, Color32::from_rgb(0x17, 0x18, 0x1A));
        assert_eq!(Palette::for_theme(true), DARK);
        assert_eq!(Palette::for_theme(false), LIGHT);
    }

    /// The design themes of the settings give exactly the design's palettes.
    #[test]
    fn the_default_themes_are_the_design_palettes() {
        use crate::config::ThemeColors;
        assert_eq!(Palette::from_theme(&ThemeColors::default_light()), LIGHT);
        assert_eq!(Palette::from_theme(&ThemeColors::default_dark()), DARK);
    }

    /// An older theme without the new colours gets ones mixed from its own.
    #[test]
    fn older_themes_get_mixed_colours() {
        use crate::config::ThemeColors;
        let t = ThemeColors::nord_frost();
        let p = Palette::from_theme(&t);
        assert_eq!(p.accent, rgb3(t.accent));
        assert_eq!(p.accent_text, rgb3(t.accent));
        assert_eq!(p.bg_elevated, rgb3(t.bg_panel));
        assert_eq!(p.accent_soft, mix(rgb3(t.accent), rgb3(t.bg_panel), 0.85));
        assert_ne!(p.accent_soft, p.accent);
        assert_eq!(p.accent_fill, p.accent);
        assert_eq!(p.danger_fill, p.danger);
        assert_eq!(p.danger_text, p.danger);
        assert_eq!(p.on_accent, Color32::WHITE);
        assert_eq!(p.backdrop, DARK.backdrop);
    }

    #[test]
    fn mix_goes_from_one_colour_to_the_other() {
        let a = Color32::from_rgb(0, 100, 200);
        let b = Color32::from_rgb(200, 100, 0);
        assert_eq!(mix(a, b, 0.0), a);
        assert_eq!(mix(a, b, 1.0), b);
        assert_eq!(mix(a, b, 0.5), Color32::from_rgb(100, 100, 100));
    }

    #[test]
    fn the_installed_palette_is_the_one_used() {
        let ctx = egui::Context::default();
        let dark = ctx.style().visuals.dark_mode;
        assert_eq!(Palette::of_ctx(&ctx), Palette::for_theme(dark));
        let other = Palette::for_theme(!dark);
        install(&ctx, other);
        assert_eq!(Palette::of_ctx(&ctx), other);
    }

    #[test]
    fn file_kinds_follow_the_extension() {
        assert_eq!(FileKind::of("a.PDF", false), FileKind::Pdf);
        assert_eq!(FileKind::of("photo.jpeg", false), FileKind::Image);
        assert_eq!(FileKind::of("x.tar.gz", false), FileKind::Archive);
        assert_eq!(FileKind::of("main.rs", false), FileKind::Code);
        assert_eq!(FileKind::of("notes.md", false), FileKind::Document);
        assert_eq!(FileKind::of("q.xlsx", false), FileKind::Sheet);
        assert_eq!(FileKind::of("README", false), FileKind::Other);
        assert_eq!(FileKind::of("photos.jpg", true), FileKind::Folder);
        assert_eq!(LIGHT.file_kind(FileKind::Pdf), rgb(0xD0494D));
        assert_eq!(DARK.file_kind(FileKind::Pdf), rgb(0xEC6A6E));
    }

    #[test]
    fn tones_map_to_their_colours() {
        assert_eq!(
            LIGHT.tone(Tone::Accent),
            (LIGHT.accent_text, LIGHT.accent_soft)
        );
        assert_eq!(DARK.tone(Tone::Danger), (DARK.danger, DARK.danger_soft));
        assert_eq!(LIGHT.tone(Tone::Neutral).1, LIGHT.bg_subtle);
    }

    /// One frame: a button on the screen, then a modal with two buttons.
    fn modal_frame(ctx: &egui::Context, key: Option<egui::Key>) {
        let events = key
            .into_iter()
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            predicted_dt: 1.0,
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.push_id("screen", |ui| ui.button("screen"));
            });
            modal(ctx, "m", 300.0, |ui| {
                ui.push_id("first", |ui| ui.button("first"));
                ui.push_id("second", |ui| ui.button("second"));
            });
        });
    }

    /// Escape dismisses the modal and forgets its one-time default focus. The
    /// next open focuses the safe button again. This frame does not go through
    /// the app's dialog closer, so only `modal` can clear the flag.
    #[test]
    fn dismissing_a_modal_lets_the_next_open_focus_the_default_button() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.debug.show_interactive_widgets = true);
        let draw = |ctx: &egui::Context, open: bool, key: Option<egui::Key>| {
            let events = key
                .into_iter()
                .map(|key| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .collect();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                predicted_dt: 1.0,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                if !open {
                    return;
                }
                let shown = modal(ctx, "reopen", 300.0, |ui| {
                    let yes = ui.button("safe");
                    focus_by_default(&yes, "reopen");
                    let _ = ui.button("other");
                });
                assert!(!shown.dismissed || key == Some(egui::Key::Escape));
            });
        };
        let label = |ctx: &egui::Context| {
            let id = ctx.memory(|memory| memory.focused())?;
            ctx.viewport(|viewport| {
                viewport
                    .prev_pass
                    .widgets
                    .info(id)
                    .and_then(|info| info.label.clone())
            })
        };
        for open in 1..=2 {
            draw(&ctx, true, None);
            draw(&ctx, true, None);
            assert_eq!(
                label(&ctx).as_deref(),
                Some("safe"),
                "open {open}: the modal did not focus its default button"
            );
            draw(&ctx, true, Some(egui::Key::Tab));
            assert_ne!(
                label(&ctx).as_deref(),
                Some("safe"),
                "open {open}: Tab stayed on the default button"
            );
            draw(&ctx, true, Some(egui::Key::Escape));
            draw(&ctx, false, None);
        }
    }

    /// Tab from the modal's anchor goes to the modal's first widget, even when the
    /// screen behind is not made inert.
    #[test]
    fn tab_from_the_anchor_goes_to_the_first_widget_of_the_modal() {
        let ctx = egui::Context::default();
        modal_frame(&ctx, None);
        modal_frame(&ctx, None);
        assert_eq!(ctx.memory(|m| m.focused()), Some(modal_focus_anchor("m")));
        modal_frame(&ctx, Some(egui::Key::Tab));
        let first = ctx.memory(|m| m.focused()).unwrap();
        let layer = ctx.read_response(first).unwrap().layer_id;
        assert_eq!(layer, modal_layer("m"));
        assert_ne!(first, modal_focus_anchor("m"));
    }

    /// The picked segment is a selected radio button; the others are not.
    #[test]
    fn a_segmented_control_tells_which_choice_is_selected() {
        use egui::accesskit::{Role, Toggled};
        let ctx = egui::Context::default();
        let heard = heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = segmented(
                    ui,
                    &1,
                    &[
                        Segment {
                            value: 0,
                            label: "끄기",
                            disabled_why: None,
                        },
                        Segment {
                            value: 1,
                            label: "이 컴퓨터",
                            disabled_why: None,
                        },
                        Segment {
                            value: 2,
                            label: "외부",
                            disabled_why: Some("not now".into()),
                        },
                    ],
                );
            });
        });
        for (name, on) in [
            ("끄기", Toggled::False),
            ("이 컴퓨터", Toggled::True),
            ("외부", Toggled::False),
        ] {
            assert!(
                heard.contains(&(Role::RadioButton, name.to_string(), Some(on))),
                "{name}: {heard:?}"
            );
        }
    }

    /// A control with no name of its own is still named when a label is tied to
    /// it. A button with an empty name is not.
    #[test]
    fn heard_unnamed_is_empty_only_when_every_control_is_named() {
        let ctx = egui::Context::default();
        let unnamed = heard_unnamed(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let label = ui.label("주소");
                let mut text = String::new();
                let _ = labelled_by(ui.text_edit_singleline(&mut text), label.id, "주소");
                let _ = ui.button("확인");
            });
        });
        assert!(unnamed.is_empty(), "{unnamed:?}");
        let ctx = egui::Context::default();
        let unnamed = heard_unnamed(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("x");
                speak_as(&response, egui::WidgetType::Button, "", None);
            });
        });
        assert!(!unnamed.is_empty(), "{unnamed:?}");
    }

    #[test]
    fn install_share_is_a_fraction_of_free_space() {
        assert_eq!(install_share(1, None), None);
        assert_eq!(install_share(5, Some(0)), Some((1.0, 0.0)));
        let (take, left) = install_share(25, Some(100)).unwrap();
        assert!((take - 0.25).abs() < 1e-6 && (left - 0.75).abs() < 1e-6);
        // More than is free fills the bar.
        assert_eq!(install_share(300, Some(100)), Some((1.0, 0.0)));
    }
}
