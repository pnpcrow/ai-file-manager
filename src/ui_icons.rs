use eframe::egui::{self, Color32, Pos2, Rect, Rounding, Sense, Stroke, Vec2};
use std::f32::consts::TAU;

/// Crisp geometric vector icons painted directly via `egui::Painter` so every button
/// has an unmistakable, resolution-independent modern File Explorer icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Back,
    Forward,
    UpDir,
    Refresh,
    NewFolder,
    NewFile,
    Copy,
    Move,
    Rename,
    Delete,
    PreviewEye,
    Search,
    SyncDirs,
    CompareDiff,
    ChecksumHash,
    ArchiveZip,
    AiOrganize,
    AiRename,
    AiConflict,
    AiModelHub,
    AiSidebar,
    Terminal,
    NewWindow,
    SinglePane,
    DualPane,
    LabelsToggle,
    CustomizeSliders,
    ThemePalette,
    BookmarkStar,
    DriveDisk,
    PinLock,
    PinUnlock,
    CloseX,
    Plus,
    CustomBolt,
}

/// Paints a crisp 2D vector icon inside a square of side `size` centered at `center`.
pub fn paint_vector_icon(
    painter: &egui::Painter,
    center: Pos2,
    size: f32,
    icon: VectorIcon,
    color: Color32,
) {
    let s = size * 0.5;
    let sw = (size * 0.105).clamp(1.3, 2.2);
    let stroke = Stroke::new(sw, color);
    let thin_stroke = Stroke::new((sw * 0.82).max(1.1), color);

    match icon {
        VectorIcon::Back => {
            let p1 = Pos2::new(center.x + s * 0.25, center.y - s * 0.55);
            let p2 = Pos2::new(center.x - s * 0.35, center.y);
            let p3 = Pos2::new(center.x + s * 0.25, center.y + s * 0.55);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
            painter.line_segment(
                [Pos2::new(center.x - s * 0.30, center.y), Pos2::new(center.x + s * 0.60, center.y)],
                 stroke,
            );
        }
        VectorIcon::Forward => {
            let p1 = Pos2::new(center.x - s * 0.25, center.y - s * 0.55);
            let p2 = Pos2::new(center.x + s * 0.35, center.y);
            let p3 = Pos2::new(center.x - s * 0.25, center.y + s * 0.55);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
            painter.line_segment(
                [Pos2::new(center.x - s * 0.60, center.y), Pos2::new(center.x + s * 0.30, center.y)],
                stroke,
            );
        }
        VectorIcon::UpDir => {
            let top = Pos2::new(center.x, center.y - s * 0.60);
            let bot = Pos2::new(center.x, center.y + s * 0.60);
            let l = Pos2::new(center.x - s * 0.48, center.y - s * 0.12);
            let r = Pos2::new(center.x + s * 0.48, center.y - s * 0.12);
            painter.line_segment([top, bot], stroke);
            painter.line_segment([top, l], stroke);
            painter.line_segment([top, r], stroke);
        }
        VectorIcon::Refresh => {
            let r = s * 0.58;
            let steps = 18;
            let start_ang = -0.35 * TAU;
            let end_ang = 0.42 * TAU;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let a = start_ang + t * (end_ang - start_ang);
                pts.push(Pos2::new(center.x + r * a.cos(), center.y + r * a.sin()));
            }
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], stroke);
            }
            if let Some(&tip) = pts.last() {
                painter.line_segment([tip, Pos2::new(tip.x - s * 0.34, tip.y - s * 0.18)], stroke);
                painter.line_segment([tip, Pos2::new(tip.x + s * 0.08, tip.y - s * 0.36)], stroke);
            }
        }
        VectorIcon::NewFolder => {
            draw_folder_outline(painter, Pos2::new(center.x - s * 0.08, center.y + s * 0.06), s * 0.85, stroke);
            // Plus badge at top-right
            let pc = Pos2::new(center.x + s * 0.48, center.y - s * 0.36);
            let pr = s * 0.28;
            painter.line_segment([Pos2::new(pc.x - pr, pc.y), Pos2::new(pc.x + pr, pc.y)], stroke);
            painter.line_segment([Pos2::new(pc.x, pc.y - pr), Pos2::new(pc.x, pc.y + pr)], stroke);
        }
        VectorIcon::NewFile => {
            let rect = Rect::from_center_size(Pos2::new(center.x - s * 0.08, center.y), Vec2::new(s * 1.0, s * 1.3));
            painter.rect_stroke(rect, Rounding::same(2.0), stroke);
            let pc = Pos2::new(center.x + s * 0.50, center.y - s * 0.36);
            let pr = s * 0.26;
            painter.line_segment([Pos2::new(pc.x - pr, pc.y), Pos2::new(pc.x + pr, pc.y)], stroke);
            painter.line_segment([Pos2::new(pc.x, pc.y - pr), Pos2::new(pc.x, pc.y + pr)], stroke);
        }
        VectorIcon::Copy => {
            let back_rect = Rect::from_center_size(
                Pos2::new(center.x - s * 0.18, center.y - s * 0.18),
                Vec2::new(s * 0.92, s * 1.08),
            );
            let front_rect = Rect::from_center_size(
                Pos2::new(center.x + s * 0.18, center.y + s * 0.18),
                Vec2::new(s * 0.92, s * 1.08),
            );
            painter.rect_stroke(back_rect, Rounding::same(2.0), thin_stroke);
            painter.rect_stroke(front_rect, Rounding::same(2.0), stroke);
        }
        VectorIcon::Move => {
            draw_folder_outline(painter, Pos2::new(center.x - s * 0.18, center.y), s * 0.78, thin_stroke);
            let a_start = Pos2::new(center.x - s * 0.10, center.y + s * 0.05);
            let a_end = Pos2::new(center.x + s * 0.68, center.y + s * 0.05);
            painter.line_segment([a_start, a_end], stroke);
            painter.line_segment([a_end, Pos2::new(a_end.x - s * 0.28, a_end.y - s * 0.26)], stroke);
            painter.line_segment([a_end, Pos2::new(a_end.x - s * 0.28, a_end.y + s * 0.26)], stroke);
        }
        VectorIcon::Rename => {
            let box_rect = Rect::from_center_size(center, Vec2::new(s * 1.45, s * 0.82));
            painter.rect_stroke(box_rect, Rounding::same(2.5), thin_stroke);
            // I-beam cursor on right side
            let cx = center.x + s * 0.26;
            let top = center.y - s * 0.56;
            let bot = center.y + s * 0.56;
            painter.line_segment([Pos2::new(cx, top), Pos2::new(cx, bot)], stroke);
            painter.line_segment([Pos2::new(cx - s * 0.22, top), Pos2::new(cx + s * 0.22, top)], stroke);
            painter.line_segment([Pos2::new(cx - s * 0.22, bot), Pos2::new(cx + s * 0.22, bot)], stroke);
        }
        VectorIcon::Delete => {
            // Lid
            painter.line_segment(
                [Pos2::new(center.x - s * 0.62, center.y - s * 0.42), Pos2::new(center.x + s * 0.62, center.y - s * 0.42)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - s * 0.22, center.y - s * 0.60), Pos2::new(center.x + s * 0.22, center.y - s * 0.60)],
                stroke,
            );
            // Can body
            let body = Rect::from_min_max(
                Pos2::new(center.x - s * 0.46, center.y - s * 0.38),
                Pos2::new(center.x + s * 0.46, center.y + s * 0.64),
            );
            painter.rect_stroke(body, Rounding::same(2.0), stroke);
            painter.line_segment(
                [Pos2::new(center.x - s * 0.14, center.y - s * 0.14), Pos2::new(center.x - s * 0.14, center.y + s * 0.42)],
                thin_stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + s * 0.14, center.y - s * 0.14), Pos2::new(center.x + s * 0.14, center.y + s * 0.42)],
                thin_stroke,
            );
        }
        VectorIcon::PreviewEye => {
            let l = Pos2::new(center.x - s * 0.72, center.y);
            let r = Pos2::new(center.x + s * 0.72, center.y);
            let top = Pos2::new(center.x, center.y - s * 0.46);
            let bot = Pos2::new(center.x, center.y + s * 0.46);
            painter.line_segment([l, top], stroke);
            painter.line_segment([top, r], stroke);
            painter.line_segment([l, bot], stroke);
            painter.line_segment([bot, r], stroke);
            painter.circle_stroke(center, s * 0.24, stroke);
            painter.circle_filled(center, s * 0.10, color);
        }
        VectorIcon::Search => {
            let c = Pos2::new(center.x - s * 0.12, center.y - s * 0.12);
            let r = s * 0.46;
            painter.circle_stroke(c, r, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.70, c.y + r * 0.70),
                    Pos2::new(center.x + s * 0.64, center.y + s * 0.64),
                ],
                Stroke::new(sw * 1.25, color),
            );
        }
        VectorIcon::SyncDirs => {
            // Top right-pointing arrow
            let y1 = center.y - s * 0.28;
            painter.line_segment(
                [Pos2::new(center.x - s * 0.60, y1), Pos2::new(center.x + s * 0.58, y1)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + s * 0.58, y1), Pos2::new(center.x + s * 0.26, y1 - s * 0.26)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x + s * 0.58, y1), Pos2::new(center.x + s * 0.26, y1 + s * 0.26)],
                stroke,
            );
            // Bottom left-pointing arrow
            let y2 = center.y + s * 0.28;
            painter.line_segment(
                [Pos2::new(center.x + s * 0.60, y2), Pos2::new(center.x - s * 0.58, y2)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - s * 0.58, y2), Pos2::new(center.x - s * 0.26, y2 - s * 0.26)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - s * 0.58, y2), Pos2::new(center.x - s * 0.26, y2 + s * 0.26)],
                stroke,
            );
        }
        VectorIcon::CompareDiff => {
            let l_rect = Rect::from_center_size(
                Pos2::new(center.x - s * 0.34, center.y),
                Vec2::new(s * 0.56, s * 1.22),
            );
            let r_rect = Rect::from_center_size(
                Pos2::new(center.x + s * 0.34, center.y),
                Vec2::new(s * 0.56, s * 1.22),
            );
            painter.rect_stroke(l_rect, Rounding::same(2.0), stroke);
            painter.rect_stroke(r_rect, Rounding::same(2.0), stroke);
        }
        VectorIcon::ChecksumHash => {
            let d = s * 0.26;
            let len = s * 0.58;
            painter.line_segment([Pos2::new(center.x - d, center.y - len), Pos2::new(center.x - d, center.y + len)], stroke);
            painter.line_segment([Pos2::new(center.x + d, center.y - len), Pos2::new(center.x + d, center.y + len)], stroke);
            painter.line_segment([Pos2::new(center.x - len, center.y - d), Pos2::new(center.x + len, center.y - d)], stroke);
            painter.line_segment([Pos2::new(center.x - len, center.y + d), Pos2::new(center.x + len, center.y + d)], stroke);
        }
        VectorIcon::ArchiveZip => {
            let box_rect = Rect::from_center_size(center, Vec2::new(s * 1.28, s * 1.22));
            painter.rect_stroke(box_rect, Rounding::same(2.5), stroke);
            painter.line_segment(
                [Pos2::new(center.x, box_rect.top()), Pos2::new(center.x, box_rect.bottom())],
                thin_stroke,
            );
            for i in -1..=1 {
                let y = center.y + (i as f32) * s * 0.28;
                painter.line_segment(
                    [Pos2::new(center.x - s * 0.18, y), Pos2::new(center.x + s * 0.18, y)],
                    stroke,
                );
            }
        }
        VectorIcon::AiOrganize => {
            draw_folder_outline(painter, Pos2::new(center.x - s * 0.10, center.y + s * 0.08), s * 0.82, stroke);
            draw_sparkle(painter, Pos2::new(center.x + s * 0.46, center.y - s * 0.36), s * 0.34, stroke);
        }
        VectorIcon::AiRename => {
            draw_sparkle(painter, Pos2::new(center.x - s * 0.30, center.y - s * 0.22), s * 0.42, stroke);
            draw_sparkle(painter, Pos2::new(center.x + s * 0.34, center.y + s * 0.22), s * 0.28, thin_stroke);
            painter.line_segment(
                [Pos2::new(center.x - s * 0.55, center.y + s * 0.56), Pos2::new(center.x + s * 0.55, center.y + s * 0.56)],
                stroke,
            );
        }
        VectorIcon::AiConflict => {
            // Balance / intersection nodes
            let l = Pos2::new(center.x - s * 0.42, center.y + s * 0.18);
            let r = Pos2::new(center.x + s * 0.42, center.y + s * 0.18);
            let top = Pos2::new(center.x, center.y - s * 0.48);
            painter.line_segment([top, l], stroke);
            painter.line_segment([top, r], stroke);
            painter.line_segment([l, r], thin_stroke);
            painter.circle_filled(top, s * 0.16, color);
            painter.circle_filled(l, s * 0.16, color);
            painter.circle_filled(r, s * 0.16, color);
        }
        VectorIcon::AiModelHub => {
            // Neural chip square with pins
            let chip = Rect::from_center_size(center, Vec2::new(s * 0.92, s * 0.92));
            painter.rect_stroke(chip, Rounding::same(2.0), stroke);
            painter.circle_filled(center, s * 0.16, color);
            for off in [-s * 0.24, s * 0.24] {
                painter.line_segment([Pos2::new(center.x + off, chip.top() - s * 0.22), Pos2::new(center.x + off, chip.top())], thin_stroke);
                painter.line_segment([Pos2::new(center.x + off, chip.bottom()), Pos2::new(center.x + off, chip.bottom() + s * 0.22)], thin_stroke);
                painter.line_segment([Pos2::new(chip.left() - s * 0.22, center.y + off), Pos2::new(chip.left(), center.y + off)], thin_stroke);
                painter.line_segment([Pos2::new(chip.right(), center.y + off), Pos2::new(chip.right() + s * 0.22, center.y + off)], thin_stroke);
            }
        }
        VectorIcon::AiSidebar => {
            let rect = Rect::from_center_size(center, Vec2::new(s * 1.36, s * 1.14));
            painter.rect_stroke(rect, Rounding::same(2.5), stroke);
            let split_x = rect.right() - s * 0.44;
            painter.line_segment(
                [Pos2::new(split_x, rect.top()), Pos2::new(split_x, rect.bottom())],
                stroke,
            );
            draw_sparkle(painter, Pos2::new( center.x - s * 0.22, center.y), s * 0.28, thin_stroke);
        }
        VectorIcon::Terminal => {
            let rect = Rect::from_center_size(center, Vec2::new(s * 1.38, s * 1.14));
            painter.rect_stroke(rect, Rounding::same(2.5), stroke);
            // `>_` prompt inside
            let p1 = Pos2::new(center.x - s * 0.38, center.y - s * 0.22);
            let p2 = Pos2::new(center.x - s * 0.10, center.y);
            let p3 = Pos2::new(center.x - s * 0.38, center.y + s * 0.22);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
            painter.line_segment(
                [Pos2::new(center.x + s * 0.02, center.y + s * 0.22), Pos2::new(center.x + s * 0.36, center.y + s * 0.22)],
                stroke,
            );
        }
        VectorIcon::NewWindow => {
            let rect = Rect::from_center_size(Pos2::new(center.x - s * 0.08, center.y + s * 0.06), Vec2::new(s * 1.18, s * 1.0));
            painter.rect_stroke(rect, Rounding::same(2.0), stroke);
            painter.line_segment(
                [Pos2::new(rect.left(), rect.top() + s * 0.26), Pos2::new(rect.right(), rect.top() + s * 0.26)],
                thin_stroke,
            );
            let pc = Pos2::new(center.x + s * 0.48, center.y - s * 0.40);
            let pr = s * 0.24;
            painter.line_segment([Pos2::new(pc.x - pr, pc.y), Pos2::new(pc.x + pr, pc.y)], stroke);
            painter.line_segment([Pos2::new(pc.x, pc.y - pr), Pos2::new(pc.x, pc.y + pr)], stroke);
        }
        VectorIcon::SinglePane => {
            let rect = Rect::from_center_size(center, Vec2::new(s * 1.34, s * 1.10));
            painter.rect_stroke(rect, Rounding::same(2.5), stroke);
        }
        VectorIcon::DualPane => {
            let rect = Rect::from_center_size(center, Vec2::new(s * 1.38, s * 1.12));
            painter.rect_stroke(rect, Rounding::same(2.5), stroke);
            painter.line_segment(
                [Pos2::new(center.x, rect.top()), Pos2::new(center.x, rect.bottom())],
                stroke,
            );
        }
        VectorIcon::LabelsToggle => {
            // Tag / Text-T symbol
            let top_y = center.y - s * 0.46;
            let bot_y = center.y + s * 0.52;
            painter.line_segment(
                [Pos2::new(center.x - s * 0.48, top_y), Pos2::new(center.x + s * 0.48, top_y)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x, top_y), Pos2::new(center.x, bot_y)],
                stroke,
            );
        }
        VectorIcon::CustomizeSliders => {
            for (idx, knob_x) in [-0.26_f32, 0.28_f32, -0.12_f32].iter().enumerate() {
                let y = center.y + (idx as f32 - 1.0) * s * 0.44;
                painter.line_segment(
                    [Pos2::new(center.x - s * 0.62, y), Pos2::new(center.x + s * 0.62, y)],
                    thin_stroke,
                );
                painter.circle_filled(Pos2::new(center.x + knob_x * s, y), s * 0.16, color);
            }
        }
        VectorIcon::ThemePalette => {
            painter.circle_stroke(center, s * 0.60, stroke);
            painter.circle_filled(Pos2::new(center.x - s * 0.22, center.y - s * 0.18), s * 0.11, color);
            painter.circle_filled(Pos2::new(center.x + s * 0.22, center.y - s * 0.18), s * 0.11, color);
            painter.circle_filled(Pos2::new(center.x, center.y + s * 0.24), s * 0.13, color);
        }
        VectorIcon::BookmarkStar => {
            let outer = s * 0.62;
            let inner = s * 0.28;
            let mut pts = Vec::with_capacity(11);
            for i in 0..=10 {
                let r = if i % 2 == 0 { outer } else { inner };
                let a = -0.25 * TAU + (i as f32) * (TAU / 10.0);
                pts.push(Pos2::new(center.x + r * a.cos(), center.y + r * a.sin()));
            }
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], thin_stroke);
            }
        }
        VectorIcon::DriveDisk => {
            let rect = Rect::from_center_size(center, Vec2::new(s * 1.36, s * 0.86));
            painter.rect_stroke(rect, Rounding::same(2.5), stroke);
            painter.circle_filled(Pos2::new(rect.right() - s * 0.28, center.y), s * 0.11, color);
            painter.line_segment(
                [Pos2::new(rect.left() + s * 0.22, center.y), Pos2::new(rect.left() + s * 0.68, center.y)],
                thin_stroke,
            );
        }
        VectorIcon::PinLock => {
            let body = Rect::from_min_max(
                Pos2::new(center.x - s * 0.44, center.y - s * 0.05),
                Pos2::new(center.x + s * 0.44, center.y + s * 0.58),
            );
            painter.rect_stroke(body, Rounding::same(2.0), stroke);
            let shackle = Rect::from_min_max(
                Pos2::new(center.x - s * 0.26, center.y - s * 0.52),
                Pos2::new(center.x + s * 0.26, center.y - s * 0.05),
            );
            painter.rect_stroke(shackle, Rounding::same(3.0), thin_stroke);
        }
        VectorIcon::PinUnlock => {
            let body = Rect::from_min_max(
                Pos2::new(center.x - s * 0.44, center.y - s * 0.05),
                Pos2::new(center.x + s * 0.44, center.y + s * 0.58),
            );
            painter.rect_stroke(body, Rounding::same(2.0), stroke);
            painter.line_segment(
                [Pos2::new(center.x - s * 0.26, center.y - s * 0.05), Pos2::new(center.x - s * 0.26, center.y - s * 0.48)],
                thin_stroke,
            );
            painter.line_segment(
                [Pos2::new(center.x - s * 0.26, center.y - s * 0.48), Pos2::new(center.x + s * 0.22, center.y - s * 0.48)],
                thin_stroke,
            );
        }
        VectorIcon::CloseX => {
            let d = s * 0.42;
            painter.line_segment([Pos2::new(center.x - d, center.y - d), Pos2::new(center.x + d, center.y + d)], stroke);
            painter.line_segment([Pos2::new(center.x + d, center.y - d), Pos2::new(center.x - d, center.y + d)], stroke);
        }
        VectorIcon::Plus => {
            let d = s * 0.52;
            painter.line_segment([Pos2::new(center.x - d, center.y), Pos2::new(center.x + d, center.y)], stroke);
            painter.line_segment([Pos2::new(center.x, center.y - d), Pos2::new(center.x, center.y + d)], stroke);
        }
        VectorIcon::CustomBolt => {
            let p1 = Pos2::new(center.x + s * 0.10, center.y - s * 0.62);
            let p2 = Pos2::new(center.x - s * 0.36, center.y + s * 0.04);
            let p3 = Pos2::new(center.x + s * 0.06, center.y + s * 0.04);
            let p4 = Pos2::new(center.x - s * 0.12, center.y + s * 0.62);
            let p5 = Pos2::new(center.x + s * 0.36, center.y - s * 0.04);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
            painter.line_segment([p3, p4], stroke);
            painter.line_segment([p4, p5], stroke);
        }
    }
}

fn draw_folder_outline(painter: &egui::Painter, center: Pos2, s: f32, stroke: Stroke) {
    let left = center.x - s * 0.72;
    let right = center.x + s * 0.72;
    let top_tab = center.y - s * 0.56;
    let top_body = center.y - s * 0.32;
    let bottom = center.y + s * 0.56;
    let tab_mid = center.x - s * 0.10;

    painter.line_segment([Pos2::new(left, top_tab), Pos2::new(tab_mid, top_tab)], stroke);
    painter.line_segment([Pos2::new(tab_mid, top_tab), Pos2::new(tab_mid + s * 0.18, top_body)], stroke);
    painter.line_segment([Pos2::new(tab_mid + s * 0.18, top_body), Pos2::new(right, top_body)], stroke);
    painter.line_segment([Pos2::new(left, top_tab), Pos2::new(left, bottom)], stroke);
    painter.line_segment([Pos2::new(right, top_body), Pos2::new(right, bottom)], stroke);
    painter.line_segment([Pos2::new(left, bottom), Pos2::new(right, bottom)], stroke);
}

fn draw_sparkle(painter: &egui::Painter, center: Pos2, r: f32, stroke: Stroke) {
    painter.line_segment([Pos2::new(center.x - r, center.y), Pos2::new(center.x + r, center.y)], stroke);
    painter.line_segment([Pos2::new(center.x, center.y - r), Pos2::new(center.x, center.y + r)], stroke);
    let d = r * 0.55;
    painter.line_segment([Pos2::new(center.x - d, center.y - d), Pos2::new(center.x + d, center.y + d)], stroke);
    painter.line_segment([Pos2::new(center.x + d, center.y - d), Pos2::new(center.x - d, center.y + d)], stroke);
}

/// Renders a modern File Explorer button:
/// - **Borderless by default** (smooth subtle hover/active background, no heavy box outline when idle).
/// - **Icon-only or Icon + Label** controlled by `show_label`.
/// - **Rich hover tooltip** that always displays the full feature title, shortcut badge, and description so hiding labels never sacrifices discoverability.
#[allow(clippy::too_many_arguments)]
pub fn explorer_action_button(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    label: &str,
    shortcut: &str,
    description: &str,
    show_label: bool,
    borderless: bool,
    is_active: bool,
    icon_tint: Option<Color32>,
) -> egui::Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let icon_color = icon_tint.unwrap_or(text_color);

    let icon_side = 15.0_f32;
    let btn_height = 28.0_f32;

    let (desired_size, galley_opt) = if show_label && !label.is_empty() {
        let galley = ui.painter().layout_no_wrap(label.to_string(), font_id, text_color);
        let w = 10.0 + icon_side + 6.0 + galley.size().x + 10.0;
        (Vec2::new(w, btn_height), Some(galley))
    } else {
        (Vec2::new(btn_height, btn_height), None)
    };

    let (rect, resp) = ui.allocate_exact_size(desired_size, Sense::click());

    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        let rounding = Rounding::same(6.0);

        if is_active {
            ui.painter().rect_filled(rect, rounding, ui.visuals().selection.bg_fill);
            if !borderless {
                ui.painter().rect_stroke(rect, rounding, ui.visuals().selection.stroke);
            }
        } else if resp.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, rounding, ui.visuals().widgets.active.bg_fill);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, rounding, ui.visuals().widgets.hovered.bg_fill);
        } else if !borderless {
            ui.painter().rect_filled(rect, rounding, ui.visuals().widgets.inactive.bg_fill);
            ui.painter().rect_stroke(rect, rounding, visuals.bg_stroke);
        }

        if let Some(galley) = galley_opt {
            let icon_center = Pos2::new(rect.left() + 10.0 + icon_side * 0.5, rect.center().y);
            paint_vector_icon(ui.painter(), icon_center, icon_side, icon, icon_color);
            let text_pos = Pos2::new(
                rect.left() + 10.0 + icon_side + 6.0,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, text_color);
        } else {
            paint_vector_icon(ui.painter(), rect.center(), icon_side, icon, icon_color);
        }
    }

    // Always attach a rich, informative tooltip on hover so icon-only mode is 100% self-explanatory
    resp.on_hover_ui(|ui| {
        ui.set_max_width(280.0);
        ui.horizontal(|ui| {
            ui.strong(label);
            if !shortcut.is_empty() {
                ui.colored_label(
                    ui.visuals().hyperlink_color,
                    format!("[{}]", shortcut),
                );
            }
        });
        if !description.is_empty() {
            ui.small(description);
        }
    })
}
