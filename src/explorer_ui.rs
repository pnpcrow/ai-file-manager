//! The explorer screen of the design (`01-explorer`): navigation sidebar, path bar,
//! file rows and the preview pane. Everything here paints with the installed
//! [`Palette`] and Lucide icons, so the explorer, Commander panes and the AI screens
//! share one look.

use crate::config::PaneOrientation;
use crate::fs_engine::{FileCategory, FileEntry, SortColumn, SortSpec};
use crate::i18n::I18n;
use crate::ui_icons::{paint_vector_icon, VectorIcon};
use crate::ui_kit::{FileKind, Palette};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use std::path::{Path, PathBuf};

/// Sizes from the design notes.
pub const NAV_WIDTH: f32 = 232.0;
pub const NAV_MIN_WIDTH: f32 = 200.0;
pub const PREVIEW_WIDTH: f32 = 340.0;
pub const PREVIEW_MIN_WIDTH: f32 = 280.0;
/// The narrowest the file list gets beside the preview and AI panels.
pub const LIST_MIN_WIDTH: f32 = 360.0;
/// `tokens.css` size/titlebar, size/tabs, size/toolbar, size/status, size/row.
pub const TITLE_BAR_HEIGHT: f32 = 40.0;
pub const TAB_STRIP_HEIGHT: f32 = 36.0;
pub const TOOLBAR_HEIGHT: f32 = 48.0;
pub const STATUS_BAR_HEIGHT: f32 = 28.0;
pub const FILE_ROW_HEIGHT: f32 = 32.0;
/// Sidebar row from the design (30). It is not one of the chrome tokens above.
pub const NAV_ROW: f32 = 30.0;
pub const HEADER_ROW: f32 = 28.0;
pub const ICON: f32 = 16.0;

/// The function-key bar belongs to Commander mode only: the explorer (one pane)
/// is a plain file browser.
pub fn fkey_bar_shown(enabled: bool, panes: PaneOrientation) -> bool {
    enabled && panes != PaneOrientation::SinglePane
}

/// Open, Print, and Edit leave the shortcut menu once the selection is larger
/// than this. Explorer's default for `MultipleInvokePromptMinimum` is 15.
pub const MULTI_INVOKE_PROMPT_MINIMUM: usize = 15;

/// A folder in the selection. The parent row (`..`) is never a selected item.
pub fn selection_has_folder(entries: &[FileEntry], selected: &[PathBuf]) -> bool {
    selected.iter().any(|path| {
        entries.iter().any(|entry| {
            entry.path == *path && entry.is_dir && entry.category != FileCategory::ParentDir
        })
    })
}

/// Edit is a document verb. A folder in the set makes it uncommon, and more
/// than [`MULTI_INVOKE_PROMPT_MINIMUM`] selected items drop it as well.
pub fn show_edit_verb(clicked_can_edit: bool, selection_has_folder: bool, selected: usize) -> bool {
    clicked_can_edit
        && !selection_has_folder
        && (1..=MULTI_INVOKE_PROMPT_MINIMUM).contains(&selected)
}

/// A command that applies to files and not to folders. The shortcut menu is
/// one menu for the whole selection, so the command is absent when a folder
/// is selected, whichever row was under the pointer.
pub fn show_file_only_verb(clicked_is_file: bool, selection_has_folder: bool) -> bool {
    clicked_is_file && !selection_has_folder
}

/// Icon and colour kind of a file row.
pub fn file_icon(entry: &FileEntry) -> (VectorIcon, FileKind) {
    let kind = FileKind::of(&entry.name, entry.is_dir);
    let icon = match entry.category {
        FileCategory::ParentDir => VectorIcon::UpDir,
        FileCategory::Directory => VectorIcon::Folder,
        FileCategory::Image => VectorIcon::Image,
        FileCategory::Video => VectorIcon::Film,
        FileCategory::Audio => VectorIcon::Music,
        FileCategory::Archive => VectorIcon::Archive,
        FileCategory::Executable => VectorIcon::Package,
        FileCategory::Code => VectorIcon::FileCode,
        _ if kind == FileKind::Sheet => VectorIcon::Sheet,
        FileCategory::Pdf | FileCategory::Document | FileCategory::Text => VectorIcon::FileText,
        FileCategory::Binary => VectorIcon::File,
    };
    (icon, kind)
}

/// `name` split into the part shown in full and a dimmed extension (`.pdf`).
/// Folders and names without a stem keep everything in the first part.
pub fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if !is_dir && dot > 0 && dot + 1 < name.len() => name.split_at(dot),
        _ => (name, ""),
    }
}

/// The folders of `path` from the root, each with the path it opens. When there are
/// more than `keep`, the first ones are dropped and `true` says so.
pub fn breadcrumb_segments(path: &Path, keep: usize) -> (Vec<(String, PathBuf)>, bool) {
    let mut all: Vec<(String, PathBuf)> = path
        .ancestors()
        .map(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            (name, p.to_path_buf())
        })
        .filter(|(name, _)| !name.is_empty())
        .collect();
    all.reverse();
    let keep = keep.max(1);
    if all.len() > keep {
        (all.split_off(all.len() - keep), true)
    } else {
        (all, false)
    }
}

/// The user's usual folders that exist on this computer.
pub fn quick_access(i18n: &I18n) -> Vec<(VectorIcon, &'static str, PathBuf)> {
    [
        (VectorIcon::Home, i18n.nav_home(), dirs::home_dir()),
        (VectorIcon::Desktop, i18n.nav_desktop(), dirs::desktop_dir()),
        (
            VectorIcon::Download,
            i18n.nav_downloads(),
            dirs::download_dir(),
        ),
        (
            VectorIcon::FileText,
            i18n.nav_documents(),
            dirs::document_dir(),
        ),
        (VectorIcon::Image, i18n.nav_pictures(), dirs::picture_dir()),
    ]
    .into_iter()
    .filter_map(|(icon, label, dir)| Some((icon, label, dir.filter(|d| d.is_dir())?)))
    .collect()
}

/// Small grey section heading of the sidebar and the preview pane.
pub fn section_title(ui: &mut egui::Ui, text: &str) {
    let p = Palette::of(ui);
    ui.add_space(10.0);
    ui.label(egui::RichText::new(text).small().color(p.text_3));
    ui.add_space(2.0);
}

fn font(ui: &egui::Ui, style: egui::TextStyle) -> FontId {
    style.resolve(ui.style())
}

/// One sidebar line: icon, label and an optional count on the right.
pub fn nav_item(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    label: &str,
    active: bool,
    badge: Option<&str>,
) -> egui::Response {
    let p = Palette::of(ui);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, NAV_ROW), Sense::click());
    crate::ui_kit::speak_as(
        &response,
        egui::WidgetType::SelectableLabel,
        label,
        Some(active),
    );
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if active {
            painter.rect_filled(rect, 6.0, p.bg_selected);
        } else if response.hovered() {
            painter.rect_filled(rect, 6.0, p.bg_hover);
        }
        let color = if active { p.accent_text } else { p.text_2 };
        paint_vector_icon(
            painter,
            Pos2::new(rect.left() + 10.0 + ICON / 2.0, rect.center().y),
            ICON,
            icon,
            color,
        );
        let mut right = rect.right() - 8.0;
        if let Some(badge) = badge {
            let g = painter.layout_no_wrap(
                badge.to_string(),
                font(ui, egui::TextStyle::Small),
                p.text_3,
            );
            right -= g.size().x;
            painter.galley(
                Pos2::new(right, rect.center().y - g.size().y / 2.0),
                g,
                p.text_3,
            );
            right -= 6.0;
        }
        let text_left = rect.left() + 10.0 + ICON + 10.0;
        let g = painter.layout_no_wrap(label.to_string(), font(ui, egui::TextStyle::Body), p.text);
        let clip = Rect::from_min_max(
            Pos2::new(text_left, rect.top()),
            Pos2::new(right, rect.bottom()),
        );
        painter.with_clip_rect(clip).galley(
            Pos2::new(text_left, rect.center().y - g.size().y / 2.0),
            g,
            p.text,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A drive row with an optional 4px usage bar. No volume hides the bar and the
/// free-space words, and leaves the drive itself.
pub fn nav_drive(
    ui: &mut egui::Ui,
    spoken: &str,
    label: &str,
    active: bool,
    used: Option<f32>,
) -> egui::Response {
    let p = Palette::of(ui);
    let width = ui.available_width();
    let height = if used.is_some() {
        NAV_ROW + 8.0
    } else {
        NAV_ROW
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    crate::ui_kit::speak_as(
        &response,
        egui::WidgetType::SelectableLabel,
        spoken,
        Some(active),
    );
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if active {
            painter.rect_filled(rect, 6.0, p.bg_selected);
        } else if response.hovered() {
            painter.rect_filled(rect, 6.0, p.bg_hover);
        }
        let color = if active { p.accent_text } else { p.text_2 };
        paint_vector_icon(
            painter,
            Pos2::new(rect.left() + 10.0 + ICON / 2.0, rect.top() + NAV_ROW / 2.0),
            ICON,
            VectorIcon::DriveDisk,
            color,
        );
        let text_left = rect.left() + 10.0 + ICON + 10.0;
        let g = painter.layout_no_wrap(label.to_string(), font(ui, egui::TextStyle::Body), p.text);
        // A long drive line must not paint past the row and widen the panel.
        let clip = Rect::from_min_max(
            Pos2::new(text_left, rect.top()),
            Pos2::new(rect.right() - 4.0, rect.top() + NAV_ROW),
        );
        painter.with_clip_rect(clip).galley(
            Pos2::new(text_left, rect.top() + (NAV_ROW - g.size().y) / 2.0),
            g,
            p.text,
        );
        if let Some(used) = used {
            let bar = Rect::from_min_max(
                Pos2::new(text_left, rect.bottom() - 6.0),
                Pos2::new(rect.right() - 8.0, rect.bottom() - 2.0),
            );
            painter.rect_filled(bar, 2.0, p.bg_subtle);
            painter.rect_stroke(bar, 2.0, Stroke::new(1.0_f32, p.border));
            let fill = bar.shrink(1.0);
            let filled = Rect::from_min_max(
                fill.min,
                Pos2::new(
                    fill.left() + fill.width() * used.clamp(0.0, 1.0),
                    fill.bottom(),
                ),
            );
            painter.rect_filled(filled, 1.0, p.accent);
        }
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Which columns the file list shows after the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    pub kind: bool,
    pub size: bool,
    pub date: bool,
}

/// Where each column of a row goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnRects {
    pub name: Rect,
    pub kind: Option<Rect>,
    pub size: Option<Rect>,
    pub date: Option<Rect>,
}

impl Columns {
    pub const KIND_WIDTH: f32 = 130.0;
    pub const SIZE_WIDTH: f32 = 84.0;
    pub const DATE_WIDTH: f32 = 136.0;
    /// The name column never gets narrower than this; columns on the right give way.
    pub const NAME_MIN: f32 = 140.0;

    /// Splits a row into columns. Narrow panes drop the kind, then the date, then
    /// the size, so the name always stays readable.
    pub fn layout(self, row: Rect) -> ColumnRects {
        let inner = row.shrink2(Vec2::new(10.0, 0.0));
        let mut wanted = [
            (self.date, Self::DATE_WIDTH),
            (self.size, Self::SIZE_WIDTH),
            (self.kind, Self::KIND_WIDTH),
        ];
        let used =
            |w: &[(bool, f32); 3]| -> f32 { w.iter().filter(|c| c.0).map(|c| c.1 + 12.0).sum() };
        // Drop order: kind, date, size.
        for drop in [2, 0, 1] {
            if inner.width() - used(&wanted) >= Self::NAME_MIN {
                break;
            }
            wanted[drop].0 = false;
        }
        let mut right = inner.right();
        let mut take = |(on, width): (bool, f32)| {
            on.then(|| {
                let r = Rect::from_min_max(
                    Pos2::new(right - width, inner.top()),
                    Pos2::new(right, inner.bottom()),
                );
                right -= width + 12.0;
                r
            })
        };
        let date = take(wanted[0]);
        let size = take(wanted[1]);
        let kind = take(wanted[2]);
        ColumnRects {
            name: Rect::from_min_max(inner.left_top(), Pos2::new(right, inner.bottom())),
            kind,
            size,
            date,
        }
    }
}

fn clipped_text(
    painter: &egui::Painter,
    rect: Rect,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
) {
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .text(align.pos_in_rect(&rect), align, text, font, color);
}

/// The column header of the file list. Returns the column the user clicked.
pub fn header(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    columns: Columns,
    sort: SortSpec,
    labels: [&str; 4],
    ascending: &str,
    descending: &str,
) -> Option<SortColumn> {
    let p = Palette::of(ui);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_ROW), Sense::hover());
    let rects = columns.layout(rect);
    let small = font(ui, egui::TextStyle::Small);
    let mut clicked = None;
    let id = egui::Id::new(("aifm-col", id_salt));
    let cells = [
        (
            Some(rects.name.with_min_x(rects.name.left() + ICON + 10.0)),
            SortColumn::Name,
            labels[0],
            Align2::LEFT_CENTER,
        ),
        (
            rects.kind,
            SortColumn::Category,
            labels[1],
            Align2::LEFT_CENTER,
        ),
        (
            rects.size,
            SortColumn::Size,
            labels[2],
            Align2::RIGHT_CENTER,
        ),
        (
            rects.date,
            SortColumn::Modified,
            labels[3],
            Align2::LEFT_CENTER,
        ),
    ];
    for (cell, column, label, align) in cells {
        let Some(cell) = cell else { continue };
        let response = ui.interact(cell, id.with(column as u8), Sense::click());
        let color = if response.hovered() || sort.column == column {
            p.text
        } else {
            p.text_2
        };
        let ascending_now = sort.column == column && sort.ascending;
        let text = if sort.column == column {
            format!("{label} {}", if ascending_now { "↑" } else { "↓" })
        } else {
            label.to_string()
        };
        // The arrow is drawn. A screen reader hears the word, not the glyph.
        let spoken = if sort.column == column {
            format!(
                "{label}, {}",
                if ascending_now { ascending } else { descending }
            )
        } else {
            label.to_string()
        };
        clipped_text(ui.painter(), cell, align, &text, small.clone(), color);
        crate::ui_kit::speak_as(&response, egui::WidgetType::Button, &spoken, None);
        if response.clicked() {
            clicked = Some(column);
        }
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0_f32, p.border),
    );
    clicked
}

/// What a file row shows.
pub struct Row<'a> {
    pub entry: &'a FileEntry,
    pub kind_label: &'a str,
    pub size: String,
    /// Keyboard focus. Drawn as a ring, including when this row is not selected.
    pub selected: bool,
    /// In the selection. Drawn with the selection background, and the action target.
    pub marked: bool,
    /// The pane has the keyboard focus (selection drawn in the accent tint).
    pub focused: bool,
}

/// The name a screen reader uses. `..` and `/` are not read as punctuation.
pub fn spoken_entry_name(entry: &FileEntry, i18n: &I18n) -> String {
    if entry.category == FileCategory::ParentDir || entry.name == ".." {
        return i18n.file_kind(FileCategory::ParentDir).to_string();
    }
    if entry.name == "/" || entry.path == Path::new("/") {
        return i18n.root_folder().to_string();
    }
    entry.name.clone()
}

/// What [`file_row`] painted, including where a drag counts as the file name.
pub struct FileRowOutput {
    pub response: egui::Response,
    /// Icon and the drawn name. A drag that starts here selects the row.
    /// A drag that starts anywhere else in the row is a rubber band.
    pub name_hit: Rect,
}

/// Icon plus the drawn name. `text_width` is the width of the name galley.
/// The rest of the row (kind, size, date, and the gap after the text) is outside.
pub fn name_hit_rect(row: Rect, name_column: Rect, text_width: f32) -> Rect {
    let text_left = name_column.left() + ICON + 10.0;
    let text_right = (text_left + text_width.max(0.0)).min(name_column.right());
    let right = text_right.max(name_column.left() + ICON);
    Rect::from_min_max(
        Pos2::new(name_column.left(), row.top()),
        Pos2::new(right, row.bottom()),
    )
}

/// Paints one file row and returns its click and drag response.
pub fn file_row(
    ui: &mut egui::Ui,
    columns: Columns,
    height: f32,
    row: &Row<'_>,
    i18n: &I18n,
) -> FileRowOutput {
    let p = Palette::of(ui);
    let width = ui.available_width();
    // Click and drag: a drag on the name is reserved for a later file drag,
    // and a drag on the rest of the row starts a rubber band. The scroll area
    // does not take either drag.
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    crate::ui_kit::speak_as(
        &response,
        egui::WidgetType::SelectableLabel,
        &spoken_entry_name(row.entry, i18n),
        // The selection fill is `marked`. The screen reader hears that, not the
        // focus ring (`selected`).
        Some(row.marked),
    );
    if !ui.is_rect_visible(rect) {
        return FileRowOutput {
            response,
            name_hit: Rect::NOTHING,
        };
    }
    let painter = ui.painter();
    let fill = if row.marked && row.focused {
        Some(p.bg_selected)
    } else if row.marked {
        Some(p.bg_subtle)
    } else if response.hovered() {
        Some(p.bg_hover)
    } else {
        None
    };
    if let Some(fill) = fill {
        painter.rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 6.0, fill);
    }
    // A selected row carries a 3px accent bar on the left (design v1.2.1).
    if row.marked {
        painter.rect_filled(
            Rect::from_min_size(rect.left_top(), Vec2::new(3.0, rect.height())),
            0.0,
            p.accent,
        );
    }
    // The focus ring stays visible when Ctrl+arrow leaves the selection behind,
    // and shows which selected row has the cursor.
    if row.selected {
        let color = if row.focused {
            p.accent
        } else {
            p.border_strong
        };
        painter.rect_stroke(rect.shrink(1.0_f32), 6.0, Stroke::new(1.0_f32, color));
    }
    let rects = columns.layout(rect);
    let (icon, kind) = file_icon(row.entry);
    paint_vector_icon(
        painter,
        Pos2::new(rects.name.left() + ICON / 2.0, rect.center().y),
        ICON,
        icon,
        p.file_kind(kind),
    );
    let body = font(ui, egui::TextStyle::Body);
    let (stem, ext) = split_name(&row.entry.name, row.entry.is_dir);
    let name_rect = rects.name.with_min_x(rects.name.left() + ICON + 10.0);
    let name_color = p.text;
    let mut job = egui::text::LayoutJob::default();
    job.append(
        stem,
        0.0,
        egui::TextFormat::simple(body.clone(), name_color),
    );
    job.append(ext, 0.0, egui::TextFormat::simple(body.clone(), p.text_3));
    job.wrap = egui::text::TextWrapping::truncate_at_width(name_rect.width());
    let galley = ui.fonts(|f| f.layout_job(job));
    let name_hit = name_hit_rect(rect, rects.name, galley.size().x);
    painter.galley(
        Pos2::new(name_rect.left(), rect.center().y - galley.size().y / 2.0),
        galley,
        name_color,
    );
    let secondary = font(ui, egui::TextStyle::Body);
    if let Some(r) = rects.kind {
        clipped_text(
            painter,
            r,
            Align2::LEFT_CENTER,
            row.kind_label,
            secondary.clone(),
            p.text_2,
        );
    }
    if let Some(r) = rects.size {
        clipped_text(
            painter,
            r,
            Align2::RIGHT_CENTER,
            &row.size,
            font(ui, egui::TextStyle::Monospace),
            p.text_2,
        );
    }
    if let Some(r) = rects.date {
        clipped_text(
            painter,
            r,
            Align2::LEFT_CENTER,
            &row.entry.modified_str,
            font(ui, egui::TextStyle::Monospace),
            p.text_2,
        );
    }
    FileRowOutput { response, name_hit }
}

/// The path bar: the folders of `path` as clickable segments in an input-like box.
/// Returns the folder the user clicked, and whether the box beside the folders was
/// clicked (to type a path instead).
pub fn path_bar(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    path: &Path,
    width: f32,
) -> (Option<PathBuf>, bool) {
    let p = Palette::of(ui);
    let height = 30.0;
    let id = egui::Id::new(("aifm-crumbs", id_salt));
    let rect = ui
        .allocate_exact_size(Vec2::new(width, height), Sense::hover())
        .0;
    let response = ui.interact(rect, id, Sense::click());
    // Pressing the box beside the folders lets the path be typed.
    crate::ui_kit::speak_as(
        &response,
        egui::WidgetType::Button,
        &path.display().to_string(),
        None,
    );
    let painter = ui.painter().clone();
    painter.rect(rect, 7.0, p.bg_surface, Stroke::new(1.0_f32, p.border));
    paint_vector_icon(
        &painter,
        Pos2::new(rect.left() + 10.0 + 7.0, rect.center().y),
        14.0,
        VectorIcon::DriveDisk,
        p.text_3,
    );
    let body = font(ui, egui::TextStyle::Body);
    let mut x = rect.left() + 32.0;
    let room = rect.right() - 8.0;
    // Keep as many trailing folders as fit.
    let (all, _) = breadcrumb_segments(path, usize::MAX);
    let widths: Vec<f32> = all
        .iter()
        .map(|(name, _)| {
            ui.fonts(|f| {
                f.layout_no_wrap(name.clone(), body.clone(), p.text)
                    .size()
                    .x
            }) + 22.0
        })
        .collect();
    let mut start = 0;
    while start + 1 < all.len() && widths[start..].iter().sum::<f32>() + 20.0 > room - x {
        start += 1;
    }
    if start > 0 {
        painter.text(
            Pos2::new(x, rect.center().y),
            Align2::LEFT_CENTER,
            "…",
            body.clone(),
            p.text_3,
        );
        x += 16.0;
    }
    let mut clicked = None;
    let last = all.len().saturating_sub(1);
    for (i, (name, target)) in all.iter().enumerate().skip(start) {
        let galley = ui.fonts(|f| {
            f.layout_no_wrap(
                name.clone(),
                body.clone(),
                if i == last { p.text } else { p.text_2 },
            )
        });
        let seg = Rect::from_min_size(
            Pos2::new(x, rect.top() + 4.0),
            Vec2::new(galley.size().x + 8.0, height - 8.0),
        )
        .intersect(rect);
        let r = ui.interact(seg, id.with(i), Sense::click());
        crate::ui_kit::speak_as(&r, egui::WidgetType::Button, name, None);
        if r.hovered() {
            painter.rect_filled(seg, 5.0, p.bg_hover);
        }
        let color = if i == last { p.text } else { p.text_2 };
        painter.with_clip_rect(rect).galley(
            Pos2::new(x + 4.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if r.clicked() {
            clicked = Some(target.clone());
        }
        x += seg.width();
        if i != last {
            paint_vector_icon(
                &painter,
                Pos2::new(x + 7.0, rect.center().y),
                12.0,
                VectorIcon::ChevronRight,
                p.text_3,
            );
            x += 14.0;
        }
    }
    (clicked, response.clicked())
}

/// Pictures larger than this are not decoded for the preview pane.
pub const THUMB_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Longest side of a preview-pane picture, in pixels.
pub const THUMB_SIDE: u32 = 640;

/// Decodes `path` into a picture no larger than [`THUMB_SIDE`] on its longest side.
pub fn decode_thumbnail(path: &Path) -> Result<egui::ColorImage, String> {
    // Preview follows a link. The write path still uses `contains_link`.
    let len = match crate::nofollow::file_len(path) {
        Ok(len) => len,
        Err(_) => std::fs::metadata(path)
            .map_err(|err| err.to_string())?
            .len(),
    };
    if len > THUMB_MAX_BYTES {
        return Err(format!("{len} bytes"));
    }
    let bytes = match crate::nofollow::read(path) {
        Ok(bytes) => bytes,
        Err(_) => std::fs::read(path).map_err(|err| err.to_string())?,
    };
    let image = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    // `thumbnail` also enlarges small pictures; those stay as they are.
    let small = if image.width().max(image.height()) > THUMB_SIDE {
        image.thumbnail(THUMB_SIDE, THUMB_SIDE).to_rgba8()
    } else {
        image.to_rgba8()
    };
    let (w, h) = small.dimensions();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        small.as_flat_samples().as_slice(),
    ))
}

enum ThumbState {
    Loading(std::sync::mpsc::Receiver<Result<ThumbDecoded, String>>),
    Ready {
        texture: egui::TextureHandle,
        frames: Vec<crate::picture_frames::Frame>,
        shown: usize,
        clock_ms: u32,
    },
    Failed,
}

struct ThumbDecoded {
    image: egui::ColorImage,
    frames: Vec<crate::picture_frames::Frame>,
}

fn animation_frames(path: &Path, bytes: &[u8]) -> Vec<crate::picture_frames::Frame> {
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    match crate::picture_frames::classify(bytes, ext) {
        Ok(crate::picture_frames::Picture::Animation(frames)) => frames,
        _ => Vec::new(),
    }
}

/// The preview pane's picture of the selected file, decoded off the UI thread.
/// Only the latest file is kept.
#[derive(Default)]
pub struct Thumbnails {
    current: Option<(PathBuf, ThumbState)>,
}

/// What the preview pane can show for a picture.
pub enum Thumb<'a> {
    Loading,
    Ready(&'a egui::TextureHandle),
    Failed,
}

impl Thumbnails {
    /// The picture for `path`, starting its decoding on first use.
    pub fn get(&mut self, ctx: &egui::Context, path: &Path) -> Thumb<'_> {
        if self.current.as_ref().map(|(p, _)| p.as_path()) != Some(path) {
            let (tx, rx) = std::sync::mpsc::channel();
            let job = path.to_path_buf();
            let repaint = ctx.clone();
            std::thread::spawn(move || {
                let decoded = decode_thumbnail(&job).map(|image| {
                    let frames = crate::nofollow::read(&job)
                        .ok()
                        .map(|bytes| animation_frames(&job, &bytes))
                        .unwrap_or_default();
                    ThumbDecoded { image, frames }
                });
                let _ = tx.send(decoded);
                repaint.request_repaint();
            });
            self.current = Some((path.to_path_buf(), ThumbState::Loading(rx)));
        }
        let (_, state) = self.current.as_mut().expect("set above");
        if let ThumbState::Loading(rx) = state {
            match rx.try_recv() {
                Ok(Ok(decoded)) => {
                    let texture = ctx.load_texture(
                        "aifm-preview-thumb",
                        decoded.image,
                        egui::TextureOptions::LINEAR,
                    );
                    *state = ThumbState::Ready {
                        texture,
                        frames: decoded.frames,
                        shown: 0,
                        clock_ms: 0,
                    };
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *state = ThumbState::Failed
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let ThumbState::Ready {
            frames,
            shown,
            clock_ms,
            texture,
        } = state
        {
            if frames.len() >= 2 {
                let dt = (ctx.input(|i| i.stable_dt) * 1000.0) as u32;
                *clock_ms = clock_ms.saturating_add(dt.max(1));
                let delays: Vec<u32> = frames.iter().map(|frame| frame.delay_ms).collect();
                let index = crate::picture_frames::frame_at(&delays, *clock_ms);
                if index != *shown {
                    *shown = index;
                    let frame = &frames[index];
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [frame.width as usize, frame.height as usize],
                        &frame.rgba,
                    );
                    *texture = ctx.load_texture(
                        format!("aifm-preview-thumb-{index}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                }
                ctx.request_repaint();
            }
        }
        match state {
            ThumbState::Loading(_) => Thumb::Loading,
            ThumbState::Ready { texture, .. } => Thumb::Ready(texture),
            ThumbState::Failed => Thumb::Failed,
        }
    }

    /// The animation frame on screen, once the picture has been decoded.
    pub fn shown_frame(&self) -> Option<usize> {
        match self.current.as_ref().map(|(_, state)| state) {
            Some(ThumbState::Ready { shown, frames, .. }) if frames.len() >= 2 => Some(*shown),
            _ => None,
        }
    }
}

/// What the user asked for in the preview pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewAction {
    Open,
    QuickLook,
    CopyPath,
}

/// A small outlined button with an icon, as in the preview pane.
pub fn icon_button(ui: &mut egui::Ui, icon: VectorIcon, text: &str) -> egui::Response {
    let p = Palette::of(ui);
    let body = font(ui, egui::TextStyle::Button);
    let galley = ui.fonts(|f| f.layout_no_wrap(text.to_string(), body, p.text));
    let size = Vec2::new(galley.size().x + ICON + 26.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    crate::ui_kit::speak_as(&response, egui::WidgetType::Button, text, None);
    if ui.is_rect_visible(rect) {
        let fill = if response.hovered() {
            p.bg_hover
        } else {
            p.bg_elevated
        };
        ui.painter()
            .rect(rect, 6.0, fill, Stroke::new(1.0_f32, p.border_strong));
        paint_vector_icon(
            ui.painter(),
            Pos2::new(rect.left() + 10.0 + 7.0, rect.center().y),
            14.0,
            icon,
            p.text_2,
        );
        ui.painter().galley(
            Pos2::new(
                rect.left() + 10.0 + ICON + 4.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            p.text,
        );
    }
    response
}

fn info_line(ui: &mut egui::Ui, key: &str, value: &str) {
    let p = Palette::of(ui);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(92.0, 20.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(92.0);
                ui.add(egui::Label::new(egui::RichText::new(key).color(p.text_2)).truncate());
            },
        );
        ui.add(egui::Label::new(egui::RichText::new(value).color(p.text)).wrap());
    });
}

/// Extra rows for the docked pane. Empty options are omitted.
#[derive(Default)]
pub struct PaneLines {
    pub folder: Option<String>,
    pub taken: Option<String>,
    pub camera: Option<String>,
    pub resolution: Option<String>,
    pub location: Option<String>,
    pub class_folder: Option<String>,
    pub class_reason: Option<String>,
    pub show_class: bool,
    pub class_pending: bool,
}

/// The docked preview pane for `entry` (the selected file).
pub fn preview_pane(
    ui: &mut egui::Ui,
    entry: Option<&FileEntry>,
    picture: Option<Thumb<'_>>,
    kind_label: &str,
    i18n: &I18n,
    exe: Option<&crate::exe_meta::ExeBrief>,
    lines: &PaneLines,
) -> Option<PreviewAction> {
    let p = Palette::of(ui);
    section_title(ui, i18n.preview_pane());
    let Some(entry) = entry.filter(|e| e.category != FileCategory::ParentDir) else {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            paint_icon_block(ui, VectorIcon::PreviewEye, p.text_3, 96.0);
            ui.add_space(8.0);
            ui.label(egui::RichText::new(i18n.preview_nothing()).color(p.text_2));
        });
        return None;
    };
    let (icon, kind) = file_icon(entry);
    ui.add_space(4.0);
    let width = ui.available_width();
    match picture {
        Some(Thumb::Ready(texture)) => {
            let size = texture.size_vec2();
            let scale = (width / size.x).min(220.0 / size.y).min(1.0);
            let shown = size * scale;
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(width, shown.y.max(120.0)), Sense::hover());
            ui.painter().rect_filled(rect, 10.0, p.bg_subtle);
            let image_rect = Rect::from_center_size(rect.center(), shown);
            egui::Image::new((texture.id(), shown))
                .rounding(8.0)
                .paint_at(ui, image_rect);
        }
        Some(Thumb::Loading) => {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 150.0), Sense::hover());
            ui.painter().rect_filled(rect, 10.0, p.bg_subtle);
            ui.put(
                Rect::from_center_size(rect.center(), Vec2::splat(24.0)),
                egui::Spinner::new(),
            );
        }
        Some(Thumb::Failed) | None => paint_icon_block(ui, icon, p.file_kind(kind), 150.0),
    }
    ui.add_space(12.0);
    ui.add(
        egui::Label::new(
            egui::RichText::new(&entry.name)
                .strong()
                .size(15.0)
                .color(p.text),
        )
        .wrap(),
    );
    let size = if entry.is_dir {
        String::new()
    } else {
        format!(" · {}", entry.formatted_size())
    };
    ui.label(egui::RichText::new(format!("{kind_label}{size}")).color(p.text_2));
    ui.add_space(10.0);
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if icon_button(ui, VectorIcon::ExternalLink, i18n.preview_open()).clicked() {
            action = Some(PreviewAction::Open);
        }
        if !entry.is_dir
            && icon_button(ui, VectorIcon::PreviewEye, i18n.preview_quick_look()).clicked()
        {
            action = Some(PreviewAction::QuickLook);
        }
        if icon_button(ui, VectorIcon::Copy, i18n.preview_copy_path()).clicked() {
            action = Some(PreviewAction::CopyPath);
        }
    });
    ui.add_space(6.0);
    ui.separator();
    section_title(ui, i18n.preview_info());
    info_line(ui, i18n.preview_kind(), kind_label);
    if !entry.is_dir {
        info_line(ui, i18n.preview_size(), &entry.formatted_size());
    }
    if !entry.modified_str.is_empty() {
        info_line(ui, i18n.preview_modified(), &entry.modified_str);
    }
    if let Some(parent) = entry.path.parent() {
        info_line(ui, i18n.preview_location(), &parent.display().to_string());
    }
    if let Some(exe) = exe {
        if let Some(name) = &exe.app_name {
            info_line(ui, i18n.exe_label(crate::i18n::ExeLabel::AppName), name);
        }
        if let Some(version) = &exe.version {
            info_line(ui, i18n.exe_label(crate::i18n::ExeLabel::Version), version);
        }
        info_line(
            ui,
            i18n.exe_label(crate::i18n::ExeLabel::Signature),
            &exe.signature,
        );
        info_line(
            ui,
            i18n.exe_label(crate::i18n::ExeLabel::Verify),
            &exe.verify,
        );
        if let Some(publisher) = &exe.publisher {
            info_line(ui, i18n.exe_label(crate::i18n::ExeLabel::Signer), publisher);
        }
    }
    if let Some(folder) = &lines.folder {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(folder).color(p.text));
    }
    if lines.taken.is_some()
        || lines.camera.is_some()
        || lines.resolution.is_some()
        || lines.location.is_some()
    {
        if let Some(taken) = &lines.taken {
            info_line(ui, i18n.preview_taken(), taken);
        }
        if let Some(camera) = &lines.camera {
            info_line(ui, i18n.preview_camera(), camera);
        }
        if let Some(resolution) = &lines.resolution {
            info_line(ui, i18n.preview_resolution(), resolution);
        }
        if let Some(location) = &lines.location {
            info_line(ui, i18n.preview_gps(), location);
        }
    }
    if lines.show_class {
        ui.add_space(6.0);
        section_title(ui, i18n.preview_class_section());
        match (&lines.class_folder, &lines.class_reason) {
            (Some(folder), Some(reason)) => {
                info_line(ui, i18n.preview_class_section(), folder);
                ui.label(egui::RichText::new(reason).small().color(p.text_2));
            }
            _ if lines.class_pending => {
                ui.label(egui::RichText::new(i18n.preview_counting()).color(p.text_2));
            }
            _ => {
                ui.label(egui::RichText::new(i18n.preview_class_none()).color(p.text_2));
            }
        }
    }
    action
}

/// A rounded tile with a large icon, for files without a picture preview.
fn paint_icon_block(ui: &mut egui::Ui, icon: VectorIcon, color: Color32, height: f32) {
    let p = Palette::of(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 10.0, p.bg_subtle);
    paint_vector_icon(
        ui.painter(),
        rect.center(),
        (height * 0.36).min(56.0),
        icon,
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, dir: bool) -> FileEntry {
        let path = PathBuf::from("/x").join(name);
        FileEntry {
            name: name.into(),
            extension: path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default(),
            category: FileCategory::from_path(&path, dir),
            path,
            is_dir: dir,
            is_hidden: false,
            is_readonly: false,
            size: 1,
            modified: None,
            modified_str: String::new(),
        }
    }

    #[test]
    fn edit_stays_for_a_few_text_files_and_leaves_a_mix_or_a_long_selection() {
        assert!(show_edit_verb(true, false, 1));
        assert!(show_edit_verb(true, false, MULTI_INVOKE_PROMPT_MINIMUM));
        assert!(!show_edit_verb(
            true,
            false,
            MULTI_INVOKE_PROMPT_MINIMUM + 1
        ));
        assert!(!show_edit_verb(true, true, 2));
        assert!(!show_edit_verb(false, false, 1));
        assert!(!show_edit_verb(true, false, 0));
    }

    #[test]
    fn a_folder_in_the_selection_drops_a_file_only_verb() {
        let file = entry("a.txt", false);
        let folder = entry("sub", true);
        let entries = [file.clone(), folder.clone()];
        assert!(!selection_has_folder(
            &entries,
            std::slice::from_ref(&file.path)
        ));
        assert!(selection_has_folder(
            &entries,
            &[file.path.clone(), folder.path.clone()]
        ));
        assert!(show_file_only_verb(true, false));
        assert!(!show_file_only_verb(true, true));
        assert!(!show_file_only_verb(false, false));
    }

    /// The name hit is the icon and 40px of text. The date column is outside it,
    /// and so is the point just past the text. Those are where a rubber band starts.
    #[test]
    fn the_name_hit_stops_at_the_text_and_leaves_the_date_column() {
        let row = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 30.0));
        let columns = Columns {
            kind: true,
            size: true,
            date: true,
        };
        let rects = columns.layout(row);
        let hit = name_hit_rect(row, rects.name, 40.0);
        assert_eq!(hit.left(), 10.0);
        assert_eq!(hit.right(), 76.0);
        assert!(hit.contains(egui::pos2(14.0, 15.0)));
        assert!(hit.contains(egui::pos2(50.0, 15.0)));
        assert!(!hit.contains(egui::pos2(80.0, 15.0)));
        assert!(!hit.contains(egui::pos2(722.0, 15.0)));
    }

    /// The painted controls of the explorer reach a screen reader by name, as
    /// egui's own buttons do.
    #[test]
    fn painted_controls_have_names_for_a_screen_reader() {
        use egui::accesskit::{Role, Toggled};
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                nav_item(ui, VectorIcon::Folder, "문서", true, Some("3"));
                nav_item(ui, VectorIcon::Folder, "사진", false, None);
                icon_button(ui, VectorIcon::Copy, "경로 복사");
                path_bar(ui, "p", Path::new("/home/me/docs"), 600.0);
                let columns = Columns {
                    kind: true,
                    size: true,
                    date: true,
                };
                let sort = SortSpec {
                    column: SortColumn::Name,
                    ascending: true,
                };
                header(
                    ui,
                    "h",
                    columns,
                    sort,
                    ["이름", "종류", "크기", "날짜"],
                    "오름차순",
                    "내림차순",
                );
                let e = entry("report.pdf", false);
                let i18n = I18n::new(crate::config::Language::Korean);
                // The spoken selected state is the selection fill, not the focus ring.
                file_row(
                    ui,
                    columns,
                    24.0,
                    &Row {
                        entry: &e,
                        kind_label: "PDF",
                        size: "1 B".into(),
                        selected: false,
                        marked: true,
                        focused: true,
                    },
                    &i18n,
                );
                let other = entry("notes.txt", false);
                file_row(
                    ui,
                    columns,
                    24.0,
                    &Row {
                        entry: &other,
                        kind_label: "TXT",
                        size: "1 B".into(),
                        selected: true,
                        marked: false,
                        focused: true,
                    },
                    &i18n,
                );
            });
        });
        let has = |role: Role, name: &str, toggled: Option<Toggled>| {
            assert!(
                heard.contains(&(role, name.to_string(), toggled)),
                "{name}: {heard:?}"
            );
        };
        has(Role::Button, "문서", Some(Toggled::True));
        has(Role::Button, "사진", Some(Toggled::False));
        has(Role::Button, "경로 복사", None);
        has(Role::Button, "/home/me/docs", None);
        has(Role::Button, "docs", None);
        has(Role::Button, "이름, 오름차순", None);
        has(Role::Button, "크기", None);
        has(Role::Button, "report.pdf", Some(Toggled::True));
        has(Role::Button, "notes.txt", Some(Toggled::False));
    }

    #[test]
    fn pictures_are_shrunk_for_the_preview_and_bad_files_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let big = tmp.path().join("big.png");
        image::RgbaImage::from_pixel(1280, 320, image::Rgba([10, 20, 30, 255]))
            .save(&big)
            .unwrap();
        let shown = decode_thumbnail(&big).unwrap();
        assert_eq!(shown.size, [THUMB_SIDE as usize, 160]);
        assert_eq!(shown.pixels[0], Color32::from_rgb(10, 20, 30));
        let small = tmp.path().join("small.png");
        image::RgbaImage::new(40, 30).save(&small).unwrap();
        assert_eq!(decode_thumbnail(&small).unwrap().size, [40, 30]);
        let broken = tmp.path().join("broken.jpg");
        std::fs::write(&broken, b"not a picture").unwrap();
        assert!(decode_thumbnail(&broken).is_err());
        let huge = tmp.path().join("huge.png");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(THUMB_MAX_BYTES + 1)
            .unwrap();
        assert!(decode_thumbnail(&huge).unwrap_err().contains("bytes"));
    }

    #[test]
    fn a_gif_thumbnail_reaches_its_second_frame() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("anim.gif");
        std::fs::write(
            &path,
            crate::picture_frames::sample_gif(
                [255, 0, 0, 255],
                [0, 0, 255, 255],
                std::time::Duration::from_millis(0),
            ),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut thumbs = Thumbnails::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while thumbs.shown_frame().is_none() {
            assert!(until > std::time::Instant::now(), "the gif never decoded");
            let _ = thumbs.get(&ctx, &path);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(thumbs.shown_frame(), Some(0));
        for _ in 0..120 {
            let _ = thumbs.get(&ctx, &path);
        }
        assert_eq!(thumbs.shown_frame(), Some(1));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_picture_is_decoded() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.png");
        image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]))
            .save(&real)
            .unwrap();
        let link = tmp.path().join("link.png");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let image = decode_thumbnail(&link).expect("a picture link was not previewed");
        assert_eq!(image.size, [4, 4]);
    }

    #[test]
    fn the_function_key_bar_is_only_for_commander() {
        use PaneOrientation::*;
        assert!(!fkey_bar_shown(true, SinglePane));
        for panes in [HorizontalDual, VerticalDual] {
            assert!(fkey_bar_shown(true, panes));
            assert!(!fkey_bar_shown(false, panes));
        }
    }

    #[test]
    fn rows_get_the_icon_and_colour_of_their_kind() {
        assert_eq!(
            file_icon(&entry("docs", true)),
            (VectorIcon::Folder, FileKind::Folder)
        );
        assert_eq!(
            file_icon(&entry("a.pdf", false)),
            (VectorIcon::FileText, FileKind::Pdf)
        );
        assert_eq!(
            file_icon(&entry("b.xlsx", false)),
            (VectorIcon::Sheet, FileKind::Sheet)
        );
        assert_eq!(file_icon(&entry("c.png", false)).0, VectorIcon::Image);
        assert_eq!(
            file_icon(&entry("d.zip", false)),
            (VectorIcon::Archive, FileKind::Archive)
        );
        assert_eq!(
            file_icon(&entry("e.rs", false)),
            (VectorIcon::FileCode, FileKind::Code)
        );
        assert_eq!(
            file_icon(&entry("f.docx", false)),
            (VectorIcon::FileText, FileKind::Document)
        );
        let mut up = entry("..", true);
        up.category = FileCategory::ParentDir;
        assert_eq!(file_icon(&up).0, VectorIcon::UpDir);
    }

    #[test]
    fn names_split_off_their_extension_for_dimming() {
        assert_eq!(
            split_name("report.final.pdf", false),
            ("report.final", ".pdf")
        );
        assert_eq!(split_name("archive.d", true), ("archive.d", ""));
        assert_eq!(split_name(".bashrc", false), (".bashrc", ""));
        assert_eq!(split_name("README", false), ("README", ""));
        assert_eq!(split_name("trailing.", false), ("trailing.", ""));
    }

    #[test]
    fn breadcrumbs_run_from_the_root_and_keep_the_last_folders() {
        let path = Path::new("/home/jihoon/Downloads");
        let (all, cut) = breadcrumb_segments(path, 10);
        assert!(!cut);
        let names: Vec<_> = all.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(names, ["/", "home", "jihoon", "Downloads"]);
        assert_eq!(all[2].1, PathBuf::from("/home/jihoon"));
        let (last, cut) = breadcrumb_segments(path, 2);
        assert!(cut);
        assert_eq!(
            last.iter().map(|s| s.0.as_str()).collect::<Vec<_>>(),
            ["jihoon", "Downloads"]
        );
        assert_eq!(breadcrumb_segments(path, 0).0.len(), 1);
    }

    #[test]
    fn narrow_rows_drop_kind_then_date_then_size() {
        let all = Columns {
            kind: true,
            size: true,
            date: true,
        };
        let row = |w: f32| Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 30.0));
        let wide = all.layout(row(900.0));
        assert!(wide.kind.is_some() && wide.size.is_some() && wide.date.is_some());
        assert!(wide.name.right() < wide.kind.unwrap().left());
        assert!(wide.kind.unwrap().right() < wide.size.unwrap().left());
        assert!(wide.size.unwrap().right() < wide.date.unwrap().left());
        assert!((wide.date.unwrap().right() - 890.0).abs() < 0.01);
        let no_kind = all.layout(row(420.0));
        assert!(no_kind.kind.is_none() && no_kind.date.is_some() && no_kind.size.is_some());
        let only_size = all.layout(row(280.0));
        assert!(only_size.kind.is_none() && only_size.date.is_none() && only_size.size.is_some());
        let name_only = all.layout(row(160.0));
        assert_eq!(
            (name_only.kind, name_only.size, name_only.date),
            (None, None, None)
        );
        for w in [160.0, 280.0, 420.0, 900.0] {
            assert!(
                all.layout(row(w)).name.width() >= Columns::NAME_MIN.min(w - 20.0),
                "{w}"
            );
        }
        let hidden = Columns {
            kind: false,
            size: false,
            date: true,
        }
        .layout(row(900.0));
        assert!(hidden.kind.is_none() && hidden.size.is_none() && hidden.date.is_some());
    }
}
