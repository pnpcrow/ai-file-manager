//! Small widgets and colours of the approved design (`ai-file-manager-design`, U1):
//! cards, chips, segmented buttons and the light and dark palettes. The screens that
//! use them keep their state elsewhere; these functions only draw.

use eframe::egui::{self, Color32, RichText};

/// The colour tokens of the design notes (section 3), for one theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub bg_subtle: Color32,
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
    /// The dimmed backdrop behind a modal.
    pub backdrop: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const LIGHT: Palette = Palette {
    bg_surface: rgb(0xFFFFFF),
    bg_elevated: rgb(0xFFFFFF),
    bg_subtle: rgb(0xF4F4F6),
    bg_selected: rgb(0xE7E9FB),
    border: rgb(0xE3E4E8),
    border_strong: rgb(0xD2D4DA),
    text: rgb(0x1B1C1F),
    text_2: rgb(0x5D616A),
    text_3: rgb(0x8B9099),
    accent: rgb(0x5E6AD2),
    accent_soft: rgb(0xECEEFC),
    accent_text: rgb(0x4450B8),
    success: rgb(0x2E8F5E),
    success_soft: rgb(0xE5F4EC),
    warning: rgb(0xB7791F),
    warning_soft: rgb(0xFBF1DF),
    danger: rgb(0xCD3B3F),
    danger_soft: rgb(0xFBE9E9),
    // Black at 32 %.
    backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 82),
};

pub const DARK: Palette = Palette {
    bg_surface: rgb(0x17181A),
    bg_elevated: rgb(0x1D1E21),
    bg_subtle: rgb(0x1B1C1F),
    bg_selected: rgb(0x262A45),
    border: rgb(0x25272B),
    border_strong: rgb(0x34363C),
    text: rgb(0xE6E7E9),
    text_2: rgb(0xA0A4AC),
    // The notes suggest #767B84 when #6D727B reads too faint in egui.
    text_3: rgb(0x767B84),
    accent: rgb(0x6C76E0),
    accent_soft: rgb(0x23264A),
    accent_text: rgb(0xA7AEF5),
    success: rgb(0x4CB782),
    success_soft: rgb(0x16291F),
    warning: rgb(0xE2A33B),
    warning_soft: rgb(0x2C2314),
    danger: rgb(0xE5484D),
    danger_soft: rgb(0x2D1718),
    // Black at 55 %.
    backdrop: Color32::from_rgba_premultiplied(0, 0, 0, 140),
};

impl Palette {
    pub fn for_theme(dark: bool) -> &'static Palette {
        if dark {
            &DARK
        } else {
            &LIGHT
        }
    }

    /// The palette matching the current egui theme.
    pub fn of(ui: &egui::Ui) -> &'static Palette {
        Self::for_theme(ui.visuals().dark_mode)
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
    ui.label(RichText::new(text).size(16.0).strong().color(p.text));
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

/// The filled accent button (the main action of a screen).
pub fn primary_button(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let p = Palette::of(ui);
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).color(Color32::WHITE))
            .fill(p.accent)
            .rounding(7.0)
            .min_size(egui::vec2(0.0, 26.0)),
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
    let p = Palette::for_theme(ctx.style().visuals.dark_mode);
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
    ModalResponse {
        inner,
        dismissed: backdrop_clicked || escape,
    }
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
        assert_eq!(Palette::for_theme(true), &DARK);
        assert_eq!(Palette::for_theme(false), &LIGHT);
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
