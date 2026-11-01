//! Lucide icons painted straight from their SVG files.
//!
//! egui 0.29 has no SVG renderer without new crates, so this module reads the
//! few SVG shapes Lucide uses (path, circle, ellipse, rect, line, polyline,
//! polygon) into lines on Lucide's 24 × 24 grid and strokes them with the
//! egui painter. The files stay byte-for-byte as Lucide ships them; see
//! `assets/icons/lucide/LICENSE`.

use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke, Vec2};
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::OnceLock;

/// Lucide icons shipped in `assets/icons/lucide` (unmodified files, ISC licence).
pub const ICONS: &[(&str, &str)] = &[
    (
        "app-window",
        include_str!("../assets/icons/lucide/app-window.svg"),
    ),
    (
        "archive",
        include_str!("../assets/icons/lucide/archive.svg"),
    ),
    (
        "arrow-left",
        include_str!("../assets/icons/lucide/arrow-left.svg"),
    ),
    (
        "arrow-right",
        include_str!("../assets/icons/lucide/arrow-right.svg"),
    ),
    (
        "arrow-up",
        include_str!("../assets/icons/lucide/arrow-up.svg"),
    ),
    ("bot", include_str!("../assets/icons/lucide/bot.svg")),
    (
        "brain-circuit",
        include_str!("../assets/icons/lucide/brain-circuit.svg"),
    ),
    ("check", include_str!("../assets/icons/lucide/check.svg")),
    (
        "chevron-down",
        include_str!("../assets/icons/lucide/chevron-down.svg"),
    ),
    (
        "chevron-left",
        include_str!("../assets/icons/lucide/chevron-left.svg"),
    ),
    (
        "chevron-right",
        include_str!("../assets/icons/lucide/chevron-right.svg"),
    ),
    (
        "chevron-up",
        include_str!("../assets/icons/lucide/chevron-up.svg"),
    ),
    (
        "circle-check",
        include_str!("../assets/icons/lucide/circle-check.svg"),
    ),
    (
        "circle-minus",
        include_str!("../assets/icons/lucide/circle-minus.svg"),
    ),
    (
        "circle-x",
        include_str!("../assets/icons/lucide/circle-x.svg"),
    ),
    ("cloud", include_str!("../assets/icons/lucide/cloud.svg")),
    (
        "columns-2",
        include_str!("../assets/icons/lucide/columns-2.svg"),
    ),
    (
        "columns-3",
        include_str!("../assets/icons/lucide/columns-3.svg"),
    ),
    ("copy", include_str!("../assets/icons/lucide/copy.svg")),
    ("cpu", include_str!("../assets/icons/lucide/cpu.svg")),
    (
        "download",
        include_str!("../assets/icons/lucide/download.svg"),
    ),
    (
        "ellipsis",
        include_str!("../assets/icons/lucide/ellipsis.svg"),
    ),
    (
        "external-link",
        include_str!("../assets/icons/lucide/external-link.svg"),
    ),
    ("eye", include_str!("../assets/icons/lucide/eye.svg")),
    ("file", include_str!("../assets/icons/lucide/file.svg")),
    (
        "file-archive",
        include_str!("../assets/icons/lucide/file-archive.svg"),
    ),
    (
        "file-code",
        include_str!("../assets/icons/lucide/file-code.svg"),
    ),
    (
        "file-plus",
        include_str!("../assets/icons/lucide/file-plus.svg"),
    ),
    (
        "file-search",
        include_str!("../assets/icons/lucide/file-search.svg"),
    ),
    (
        "file-text",
        include_str!("../assets/icons/lucide/file-text.svg"),
    ),
    ("files", include_str!("../assets/icons/lucide/files.svg")),
    ("film", include_str!("../assets/icons/lucide/film.svg")),
    ("folder", include_str!("../assets/icons/lucide/folder.svg")),
    (
        "folder-input",
        include_str!("../assets/icons/lucide/folder-input.svg"),
    ),
    (
        "folder-open",
        include_str!("../assets/icons/lucide/folder-open.svg"),
    ),
    (
        "folder-plus",
        include_str!("../assets/icons/lucide/folder-plus.svg"),
    ),
    (
        "folder-sync",
        include_str!("../assets/icons/lucide/folder-sync.svg"),
    ),
    (
        "git-compare",
        include_str!("../assets/icons/lucide/git-compare.svg"),
    ),
    (
        "hard-drive",
        include_str!("../assets/icons/lucide/hard-drive.svg"),
    ),
    ("hash", include_str!("../assets/icons/lucide/hash.svg")),
    ("house", include_str!("../assets/icons/lucide/house.svg")),
    ("image", include_str!("../assets/icons/lucide/image.svg")),
    ("info", include_str!("../assets/icons/lucide/info.svg")),
    (
        "key-round",
        include_str!("../assets/icons/lucide/key-round.svg"),
    ),
    (
        "layout-grid",
        include_str!("../assets/icons/lucide/layout-grid.svg"),
    ),
    ("list", include_str!("../assets/icons/lucide/list.svg")),
    ("lock", include_str!("../assets/icons/lucide/lock.svg")),
    ("minus", include_str!("../assets/icons/lucide/minus.svg")),
    (
        "monitor",
        include_str!("../assets/icons/lucide/monitor.svg"),
    ),
    ("moon", include_str!("../assets/icons/lucide/moon.svg")),
    ("music", include_str!("../assets/icons/lucide/music.svg")),
    (
        "package",
        include_str!("../assets/icons/lucide/package.svg"),
    ),
    (
        "palette",
        include_str!("../assets/icons/lucide/palette.svg"),
    ),
    (
        "panel-left",
        include_str!("../assets/icons/lucide/panel-left.svg"),
    ),
    (
        "panel-right",
        include_str!("../assets/icons/lucide/panel-right.svg"),
    ),
    ("pencil", include_str!("../assets/icons/lucide/pencil.svg")),
    (
        "pencil-line",
        include_str!("../assets/icons/lucide/pencil-line.svg"),
    ),
    ("pin", include_str!("../assets/icons/lucide/pin.svg")),
    (
        "pin-off",
        include_str!("../assets/icons/lucide/pin-off.svg"),
    ),
    ("plug", include_str!("../assets/icons/lucide/plug.svg")),
    ("plus", include_str!("../assets/icons/lucide/plus.svg")),
    (
        "refresh-cw",
        include_str!("../assets/icons/lucide/refresh-cw.svg"),
    ),
    (
        "scan-text",
        include_str!("../assets/icons/lucide/scan-text.svg"),
    ),
    (
        "scroll-text",
        include_str!("../assets/icons/lucide/scroll-text.svg"),
    ),
    ("search", include_str!("../assets/icons/lucide/search.svg")),
    (
        "settings",
        include_str!("../assets/icons/lucide/settings.svg"),
    ),
    ("sheet", include_str!("../assets/icons/lucide/sheet.svg")),
    ("shield", include_str!("../assets/icons/lucide/shield.svg")),
    (
        "sliders-horizontal",
        include_str!("../assets/icons/lucide/sliders-horizontal.svg"),
    ),
    (
        "sparkles",
        include_str!("../assets/icons/lucide/sparkles.svg"),
    ),
    ("square", include_str!("../assets/icons/lucide/square.svg")),
    (
        "square-terminal",
        include_str!("../assets/icons/lucide/square-terminal.svg"),
    ),
    ("star", include_str!("../assets/icons/lucide/star.svg")),
    ("sun", include_str!("../assets/icons/lucide/sun.svg")),
    ("tag", include_str!("../assets/icons/lucide/tag.svg")),
    (
        "text-cursor-input",
        include_str!("../assets/icons/lucide/text-cursor-input.svg"),
    ),
    (
        "trash-2",
        include_str!("../assets/icons/lucide/trash-2.svg"),
    ),
    (
        "triangle-alert",
        include_str!("../assets/icons/lucide/triangle-alert.svg"),
    ),
    ("undo-2", include_str!("../assets/icons/lucide/undo-2.svg")),
    (
        "wand-sparkles",
        include_str!("../assets/icons/lucide/wand-sparkles.svg"),
    ),
    ("x", include_str!("../assets/icons/lucide/x.svg")),
    ("zap", include_str!("../assets/icons/lucide/zap.svg")),
];

/// Side of the square grid every Lucide icon is drawn on.
pub const GRID: f32 = 24.0;

/// Longest straight piece, in grid units, used when a curve is turned into lines.
const STEP: f32 = 1.0;

/// One stroked line of an icon, in grid units.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub points: Vec<Pos2>,
    pub closed: bool,
}

/// Why an SVG file could not be read as an icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvgError {
    UnknownElement(String),
    MissingAttribute(&'static str),
    BadNumber(String),
    BadCommand(char),
    Empty,
}

/// Reads an icon's SVG text into lines on the 24 × 24 grid.
pub fn parse_icon(svg: &str) -> Result<Vec<Line>, SvgError> {
    let mut lines = Vec::new();
    let mut rest = svg;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let close = rest.find('>').ok_or(SvgError::Empty)?;
        let tag = rest[..close].trim_end_matches('/');
        rest = &rest[close + 1..];
        if tag.starts_with('/') || tag.starts_with('?') {
            continue;
        }
        let name_end = tag
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(tag.len());
        let attrs = attributes(&tag[name_end..]);
        let attr = |key: &'static str| -> Result<f32, SvgError> {
            let value = attrs.get(key).ok_or(SvgError::MissingAttribute(key))?;
            value
                .trim()
                .parse::<f32>()
                .map_err(|_| SvgError::BadNumber((*value).to_string()))
        };
        let attr_or = |key: &'static str, default: f32| -> Result<f32, SvgError> {
            if attrs.contains_key(key) {
                attr(key)
            } else {
                Ok(default)
            }
        };
        match &tag[..name_end] {
            "svg" => {}
            "path" => {
                let d = attrs.get("d").ok_or(SvgError::MissingAttribute("d"))?;
                lines.extend(parse_path(d)?);
            }
            "circle" => {
                let r = attr("r")?;
                lines.push(ellipse(
                    Pos2::new(attr_or("cx", 0.0)?, attr_or("cy", 0.0)?),
                    r,
                    r,
                ));
            }
            "ellipse" => lines.push(ellipse(
                Pos2::new(attr_or("cx", 0.0)?, attr_or("cy", 0.0)?),
                attr("rx")?,
                attr("ry")?,
            )),
            "rect" => {
                let rx = attrs.contains_key("rx").then(|| attr("rx")).transpose()?;
                let ry = attrs.contains_key("ry").then(|| attr("ry")).transpose()?;
                lines.push(rounded_rect(
                    Rect::from_min_size(
                        Pos2::new(attr_or("x", 0.0)?, attr_or("y", 0.0)?),
                        Vec2::new(attr("width")?, attr("height")?),
                    ),
                    rx.or(ry).unwrap_or(0.0),
                    ry.or(rx).unwrap_or(0.0),
                ));
            }
            "line" => lines.push(Line {
                points: vec![
                    Pos2::new(attr_or("x1", 0.0)?, attr_or("y1", 0.0)?),
                    Pos2::new(attr_or("x2", 0.0)?, attr_or("y2", 0.0)?),
                ],
                closed: false,
            }),
            name @ ("polyline" | "polygon") => {
                let text = attrs
                    .get("points")
                    .ok_or(SvgError::MissingAttribute("points"))?;
                let mut cursor = Cursor::new(text);
                let mut points = Vec::new();
                while !cursor.at_end() {
                    points.push(Pos2::new(cursor.number()?, cursor.number()?));
                }
                lines.push(Line {
                    points,
                    closed: name == "polygon",
                });
            }
            other => return Err(SvgError::UnknownElement(other.to_string())),
        }
    }
    if lines.is_empty() {
        return Err(SvgError::Empty);
    }
    Ok(lines)
}

/// `name="value"` pairs of one tag.
fn attributes(text: &str) -> HashMap<&str, &str> {
    let mut found = HashMap::new();
    let mut rest = text;
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].trim();
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            break;
        };
        let Some(end) = after[1..].find(quote) else {
            break;
        };
        found.insert(name, &after[1..1 + end]);
        rest = &after[end + 2..];
    }
    found
}

/// Reads numbers and flags out of SVG path data, where separators are optional
/// (`0-.696` is two numbers and so is `.5.5`).
struct Cursor<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text: text.as_bytes(),
            at: 0,
        }
    }

    fn skip_separators(&mut self) {
        while self
            .text
            .get(self.at)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b',')
        {
            self.at += 1;
        }
    }

    fn at_end(&mut self) -> bool {
        self.skip_separators();
        self.at >= self.text.len()
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_separators();
        self.text.get(self.at).copied()
    }

    fn number(&mut self) -> Result<f32, SvgError> {
        self.skip_separators();
        let start = self.at;
        let digits = |cursor: &mut Self| {
            let from = cursor.at;
            while cursor.text.get(cursor.at).is_some_and(u8::is_ascii_digit) {
                cursor.at += 1;
            }
            cursor.at > from
        };
        if matches!(self.text.get(self.at), Some(b'-' | b'+')) {
            self.at += 1;
        }
        let mut any = digits(self);
        if self.text.get(self.at) == Some(&b'.') {
            self.at += 1;
            any |= digits(self);
        }
        if any && matches!(self.text.get(self.at), Some(b'e' | b'E')) {
            let mark = self.at;
            self.at += 1;
            if matches!(self.text.get(self.at), Some(b'-' | b'+')) {
                self.at += 1;
            }
            if !digits(self) {
                self.at = mark;
            }
        }
        let text = String::from_utf8_lossy(&self.text[start..self.at]).into_owned();
        if !any {
            return Err(SvgError::BadNumber(text));
        }
        text.parse().map_err(|_| SvgError::BadNumber(text))
    }

    /// Arc flags are a single `0` or `1` and may run into the next number.
    fn flag(&mut self) -> Result<bool, SvgError> {
        match self.peek() {
            Some(b'0') => {
                self.at += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.at += 1;
                Ok(true)
            }
            other => Err(SvgError::BadNumber(
                other.map(|b| (b as char).to_string()).unwrap_or_default(),
            )),
        }
    }

    fn point(&mut self) -> Result<Vec2, SvgError> {
        Ok(Vec2::new(self.number()?, self.number()?))
    }
}

/// Reads SVG path data (`d`) into lines.
pub fn parse_path(d: &str) -> Result<Vec<Line>, SvgError> {
    let mut cursor = Cursor::new(d);
    let mut lines = Vec::new();
    let mut points: Vec<Pos2> = Vec::new();
    let mut current = Pos2::ZERO;
    let mut start = Pos2::ZERO;
    let mut command: Option<u8> = None;
    // Control point of the previous C/S (or Q/T), mirrored by S (or T).
    let mut last_cubic: Option<Pos2> = None;
    let mut last_quad: Option<Pos2> = None;

    fn finish(lines: &mut Vec<Line>, points: &mut Vec<Pos2>, closed: bool) {
        if points.len() >= 2 {
            lines.push(Line {
                points: std::mem::take(points),
                closed,
            });
        } else {
            points.clear();
        }
    }

    while let Some(next) = cursor.peek() {
        let cmd = if next.is_ascii_alphabetic() {
            cursor.at += 1;
            next
        } else {
            match command {
                Some(b'M') => b'L',
                Some(b'm') => b'l',
                Some(b'Z' | b'z') | None => return Err(SvgError::BadCommand(next as char)),
                Some(previous) => previous,
            }
        };
        command = Some(cmd);
        let relative = cmd.is_ascii_lowercase();
        let origin = if relative {
            current.to_vec2()
        } else {
            Vec2::ZERO
        };
        let mut cubic = None;
        let mut quad = None;
        match cmd.to_ascii_uppercase() {
            b'M' => {
                finish(&mut lines, &mut points, false);
                current = (origin + cursor.point()?).to_pos2();
                start = current;
                points.push(current);
            }
            b'L' => {
                current = (origin + cursor.point()?).to_pos2();
                line_to(&mut points, current);
            }
            b'H' => {
                current.x = origin.x + cursor.number()?;
                line_to(&mut points, current);
            }
            b'V' => {
                current.y = origin.y + cursor.number()?;
                line_to(&mut points, current);
            }
            b'C' => {
                let c1 = (origin + cursor.point()?).to_pos2();
                let c2 = (origin + cursor.point()?).to_pos2();
                let end = (origin + cursor.point()?).to_pos2();
                cubic_to(&mut points, current, c1, c2, end);
                cubic = Some(c2);
                current = end;
            }
            b'S' => {
                let c1 = last_cubic.map_or(current, |c| current + (current - c));
                let c2 = (origin + cursor.point()?).to_pos2();
                let end = (origin + cursor.point()?).to_pos2();
                cubic_to(&mut points, current, c1, c2, end);
                cubic = Some(c2);
                current = end;
            }
            b'Q' => {
                let c = (origin + cursor.point()?).to_pos2();
                let end = (origin + cursor.point()?).to_pos2();
                quad_to(&mut points, current, c, end);
                quad = Some(c);
                current = end;
            }
            b'T' => {
                let c = last_quad.map_or(current, |q| current + (current - q));
                let end = (origin + cursor.point()?).to_pos2();
                quad_to(&mut points, current, c, end);
                quad = Some(c);
                current = end;
            }
            b'A' => {
                let rx = cursor.number()?;
                let ry = cursor.number()?;
                let rotation = cursor.number()?;
                let large = cursor.flag()?;
                let sweep = cursor.flag()?;
                let end = (origin + cursor.point()?).to_pos2();
                arc_to(&mut points, current, rx, ry, rotation, large, sweep, end);
                current = end;
            }
            b'Z' => {
                finish(&mut lines, &mut points, true);
                current = start;
                points.push(current);
            }
            _ => return Err(SvgError::BadCommand(cmd as char)),
        }
        last_cubic = cubic;
        last_quad = quad;
    }
    finish(&mut lines, &mut points, false);
    Ok(lines)
}

fn line_to(points: &mut Vec<Pos2>, to: Pos2) {
    points.push(to);
}

fn pieces(length: f32, most: usize) -> usize {
    ((length / STEP).ceil() as usize).clamp(2, most)
}

fn cubic_to(points: &mut Vec<Pos2>, from: Pos2, c1: Pos2, c2: Pos2, to: Pos2) {
    let n = pieces(from.distance(c1) + c1.distance(c2) + c2.distance(to), 32);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let p = from.to_vec2() * (u * u * u)
            + c1.to_vec2() * (3.0 * u * u * t)
            + c2.to_vec2() * (3.0 * u * t * t)
            + to.to_vec2() * (t * t * t);
        points.push(p.to_pos2());
    }
}

fn quad_to(points: &mut Vec<Pos2>, from: Pos2, c: Pos2, to: Pos2) {
    let n = pieces(from.distance(c) + c.distance(to), 32);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let p = from.to_vec2() * (u * u) + c.to_vec2() * (2.0 * u * t) + to.to_vec2() * (t * t);
        points.push(p.to_pos2());
    }
}

/// Elliptical arc from SVG endpoint form (SVG 1.1 appendix F.6.5).
#[allow(clippy::too_many_arguments)]
fn arc_to(
    points: &mut Vec<Pos2>,
    from: Pos2,
    rx: f32,
    ry: f32,
    rotation_deg: f32,
    large: bool,
    sweep: bool,
    to: Pos2,
) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if from == to {
        return;
    }
    if rx == 0.0 || ry == 0.0 {
        points.push(to);
        return;
    }
    let (sin, cos) = rotation_deg.to_radians().sin_cos();
    let half = (from - to) * 0.5;
    let x1 = cos * half.x + sin * half.y;
    let y1 = -sin * half.x + cos * half.y;
    let scale = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if scale > 1.0 {
        rx *= scale.sqrt();
        ry *= scale.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut root = (num / den).max(0.0).sqrt();
    if large == sweep {
        root = -root;
    }
    let cx1 = root * rx * y1 / ry;
    let cy1 = -root * ry * x1 / rx;
    let mid = (from.to_vec2() + to.to_vec2()) * 0.5;
    let center = Vec2::new(cos * cx1 - sin * cy1, sin * cx1 + cos * cy1) + mid;
    let angle = |ux: f32, uy: f32| uy.atan2(ux);
    let start = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut delta = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry) - start;
    if sweep && delta < 0.0 {
        delta += TAU;
    } else if !sweep && delta > 0.0 {
        delta -= TAU;
    }
    let n = pieces(delta.abs() * rx.max(ry), 64);
    for i in 1..=n {
        let a = start + delta * i as f32 / n as f32;
        let (s, c) = a.sin_cos();
        let (x, y) = (rx * c, ry * s);
        points.push((center + Vec2::new(cos * x - sin * y, sin * x + cos * y)).to_pos2());
    }
    // Land exactly on the end point the path asked for.
    if let Some(last) = points.last_mut() {
        *last = to;
    }
}

fn ellipse(center: Pos2, rx: f32, ry: f32) -> Line {
    let n = pieces(TAU * rx.max(ry), 64).max(8);
    Line {
        points: (0..n)
            .map(|i| {
                let (s, c) = (TAU * i as f32 / n as f32).sin_cos();
                center + Vec2::new(rx * c, ry * s)
            })
            .collect(),
        closed: true,
    }
}

fn rounded_rect(rect: Rect, rx: f32, ry: f32) -> Line {
    let rx = rx.clamp(0.0, rect.width() / 2.0);
    let ry = ry.clamp(0.0, rect.height() / 2.0);
    if rx == 0.0 || ry == 0.0 {
        return Line {
            points: vec![
                rect.left_top(),
                rect.right_top(),
                rect.right_bottom(),
                rect.left_bottom(),
            ],
            closed: true,
        };
    }
    let corners = [
        (Pos2::new(rect.right() - rx, rect.top() + ry), -FRAC_PI_2),
        (Pos2::new(rect.right() - rx, rect.bottom() - ry), 0.0),
        (Pos2::new(rect.left() + rx, rect.bottom() - ry), FRAC_PI_2),
        (Pos2::new(rect.left() + rx, rect.top() + ry), PI),
    ];
    let n = pieces(FRAC_PI_2 * rx.max(ry), 16);
    let mut points = Vec::new();
    for (center, from) in corners {
        for i in 0..=n {
            let (s, c) = (from + FRAC_PI_2 * i as f32 / n as f32).sin_cos();
            points.push(center + Vec2::new(rx * c, ry * s));
        }
    }
    Line {
        points,
        closed: true,
    }
}

fn parsed() -> &'static HashMap<&'static str, Result<Vec<Line>, SvgError>> {
    static PARSED: OnceLock<HashMap<&'static str, Result<Vec<Line>, SvgError>>> = OnceLock::new();
    PARSED.get_or_init(|| {
        ICONS
            .iter()
            .map(|(name, svg)| (*name, parse_icon(svg)))
            .collect()
    })
}

/// Lines of a shipped icon, or `None` if no icon has that name.
pub fn lines(name: &str) -> Option<&'static [Line]> {
    parsed().get(name)?.as_ref().ok().map(Vec::as_slice)
}

/// Stroke width that matches Lucide's look at `size` points.
pub fn stroke_width(size: f32) -> f32 {
    (size / GRID * 1.75).max(1.1)
}

/// Paints icon `name` inside the square of side `size` centred on `center`.
/// Returns false, painting nothing, when no icon has that name.
pub fn paint(painter: &egui::Painter, center: Pos2, size: f32, name: &str, color: Color32) -> bool {
    let Some(lines) = lines(name) else {
        return false;
    };
    let scale = size / GRID;
    let origin = center - Vec2::splat(GRID / 2.0 * scale);
    let width = stroke_width(size);
    let stroke = Stroke::new(width, color);
    for line in lines {
        let points: Vec<Pos2> = line
            .points
            .iter()
            .map(|p| origin + p.to_vec2() * scale)
            .collect();
        let length: f32 = points.windows(2).map(|w| w[0].distance(w[1])).sum();
        if length < width * 0.5 {
            // Lucide draws dots as tiny round-capped strokes.
            painter.circle_filled(points[0], width * 0.6, color);
            continue;
        }
        if line.closed {
            painter.add(Shape::closed_line(points, stroke));
        } else {
            let (first, last) = (points[0], points[points.len() - 1]);
            painter.add(Shape::line(points, stroke));
            // Round caps, as Lucide's stroke-linecap="round".
            painter.circle_filled(first, width * 0.5, color);
            painter.circle_filled(last, width * 0.5, color);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Pos2, b: Pos2) -> bool {
        a.distance(b) < 1e-3
    }

    #[test]
    fn every_shipped_icon_parses_inside_the_grid() {
        assert!(ICONS.len() >= 80);
        for (name, svg) in ICONS {
            let parsed = parse_icon(svg).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            for line in &parsed {
                assert!(line.points.len() >= 2, "{name}");
                for p in &line.points {
                    assert!(
                        (-0.5..=24.5).contains(&p.x) && (-0.5..=24.5).contains(&p.y),
                        "{name}: {p:?}"
                    );
                }
            }
            assert!(lines(name).is_some(), "{name}");
        }
        assert!(lines("no-such-icon").is_none());
    }

    #[test]
    fn numbers_run_together_like_svg_allows() {
        let mut c = Cursor::new("0-.696.5.5 1e1,-2E-1 +3");
        let got: Vec<f32> = (0..7).map(|_| c.number().unwrap()).collect();
        assert_eq!(got, vec![0.0, -0.696, 0.5, 0.5, 10.0, -0.2, 3.0]);
        assert!(c.at_end());
        assert!(Cursor::new("-").number().is_err());
        assert!(Cursor::new(".").number().is_err());
        assert!(Cursor::new("x").number().is_err());
    }

    #[test]
    fn straight_commands_absolute_and_relative() {
        let lines = parse_path("M1 2L3 4h2v-1H1V0l1 1z m1 1 2 0").unwrap();
        assert_eq!(lines.len(), 2);
        let want = [
            (1.0, 2.0),
            (3.0, 4.0),
            (5.0, 4.0),
            (5.0, 3.0),
            (1.0, 3.0),
            (1.0, 0.0),
            (2.0, 1.0),
        ];
        let got: Vec<(f32, f32)> = lines[0].points.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(got, want);
        assert!(lines[0].closed);
        // After z the pen is back at the start (1, 2); `m1 1` moves from there
        // and the extra pair is an implicit relative line.
        let got: Vec<(f32, f32)> = lines[1].points.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(got, vec![(2.0, 3.0), (4.0, 3.0)]);
        assert!(!lines[1].closed);
    }

    #[test]
    fn a_lone_move_draws_nothing_and_a_dot_is_kept() {
        assert!(parse_path("M5 5").unwrap().is_empty());
        let dot = parse_path("M12 8h.01").unwrap();
        assert_eq!(dot.len(), 1);
        assert!(close(dot[0].points[1], Pos2::new(12.01, 8.0)));
    }

    #[test]
    fn curves_start_and_end_where_asked() {
        for d in [
            "M0 0C0 10 10 10 10 0",
            "M0 0c0 10 10 10 10 0",
            "M0 0Q5 10 10 0",
            "M0 0q5 10 10 0",
        ] {
            let line = &parse_path(d).unwrap()[0];
            assert!(close(line.points[0], Pos2::ZERO), "{d}");
            assert!(
                close(*line.points.last().unwrap(), Pos2::new(10.0, 0.0)),
                "{d}"
            );
            // The curve bulges downwards, as its control points do.
            assert!(line.points.iter().any(|p| p.y > 4.0), "{d}");
        }
        // S mirrors the previous control point: (0,10) about (10,0) → (20,-10).
        let s = &parse_path("M0 0C0 10 10 10 10 0S20 -10 20 0").unwrap()[0];
        assert!(s.points.iter().any(|p| p.x > 10.0 && p.y < -4.0));
        // Without a previous curve, S starts from the current point.
        let lone = &parse_path("M0 0S10 10 10 0").unwrap()[0];
        assert!(close(*lone.points.last().unwrap(), Pos2::new(10.0, 0.0)));
        let t = &parse_path("M0 0Q5 10 10 0T20 0").unwrap()[0];
        assert!(t.points.iter().any(|p| p.x > 10.0 && p.y < -4.0));
    }

    #[test]
    fn arcs_follow_the_flags() {
        // Half circle of radius 5 from (0,0) to (10,0). Sweep 1 turns the angle
        // up from π, which is clockwise on a y-down screen: over the top (y < 0).
        let up = &parse_path("M0 0A5 5 0 0 1 10 0").unwrap()[0];
        let down = &parse_path("M0 0A5 5 0 0 0 10 0").unwrap()[0];
        assert!(up.points.iter().any(|p| p.y < -4.9));
        assert!(down.points.iter().any(|p| p.y > 4.9));
        for line in [up, down] {
            assert!(close(*line.points.last().unwrap(), Pos2::new(10.0, 0.0)));
            for p in &line.points {
                assert!((p.distance(Pos2::new(5.0, 0.0)) - 5.0).abs() < 1e-3);
            }
        }
        // Flags may run into the next number, and relative arcs move from the pen.
        let packed = &parse_path("M0 0a5 5 0 0110 0").unwrap()[0];
        assert_eq!(packed.points, up.points);
        // Large-arc picks the long way round a radius-10 circle.
        let short = &parse_path("M0 0A10 10 0 0 1 10 10").unwrap()[0];
        let long = &parse_path("M0 0A10 10 0 1 1 10 10").unwrap()[0];
        let length = |l: &Line| -> f32 { l.points.windows(2).map(|w| w[0].distance(w[1])).sum() };
        assert!(length(long) > 2.5 * length(short));
        // A radius too small is scaled up so the arc still reaches the end.
        let small = &parse_path("M0 0A1 1 0 0 1 10 0").unwrap()[0];
        assert!(small.points.iter().any(|p| p.y < -4.9));
        // Zero radius is a straight line.
        assert_eq!(
            parse_path("M0 0A0 5 0 0 1 10 0").unwrap()[0].points.len(),
            2
        );
        assert!(parse_path("M0 0A5 5 0 2 1 10 0").is_err());
    }

    #[test]
    fn shapes_come_out_where_the_attributes_say() {
        let lines = parse_icon(
            r#"<!-- c --><svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="3"/>
            <rect x="2" y="4" width="20" height="10" rx="2"/>
            <rect width="4" height="4"/>
            <line x1="1" y1="2" x2="3" y2="4"/>
            <polyline points="1,1 2,2 3,1"/><polygon points="1 1 2 2 3 1"/>
            <ellipse cx="5" cy="5" rx="2" ry="1"/></svg>"#,
        )
        .unwrap();
        assert_eq!(lines.len(), 7);
        assert!(lines[0].closed);
        assert!(lines[0]
            .points
            .iter()
            .all(|p| (p.distance(Pos2::new(12.0, 12.0)) - 3.0).abs() < 1e-3));
        let r = &lines[1];
        let (min_x, max_x) = r
            .points
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.x), b.max(p.x)));
        let (min_y, max_y) = r
            .points
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.y), b.max(p.y)));
        assert!((min_x - 2.0).abs() < 1e-3 && (max_x - 22.0).abs() < 1e-3);
        assert!((min_y - 4.0).abs() < 1e-3 && (max_y - 14.0).abs() < 1e-3);
        // Rounded corners: the exact corner point is not on the outline.
        assert!(r
            .points
            .iter()
            .all(|p| p.distance(Pos2::new(2.0, 4.0)) > 0.5));
        assert_eq!(
            lines[2].points,
            vec![
                Pos2::ZERO,
                Pos2::new(4.0, 0.0),
                Pos2::new(4.0, 4.0),
                Pos2::new(0.0, 4.0)
            ]
        );
        assert_eq!(
            lines[3].points,
            vec![Pos2::new(1.0, 2.0), Pos2::new(3.0, 4.0)]
        );
        assert!(!lines[4].closed && lines[5].closed);
        assert_eq!(lines[4].points, lines[5].points);
        assert!(lines[6]
            .points
            .iter()
            .any(|p| close(*p, Pos2::new(7.0, 5.0))));
        assert!(lines[6]
            .points
            .iter()
            .all(|p| p.x >= 3.0 - 1e-3 && p.y >= 4.0 - 1e-3));
    }

    #[test]
    fn broken_svg_is_an_error_not_a_panic() {
        assert_eq!(parse_icon("<svg></svg>"), Err(SvgError::Empty));
        assert_eq!(
            parse_icon(r#"<svg><text x="1"/></svg>"#),
            Err(SvgError::UnknownElement("text".into()))
        );
        assert_eq!(
            parse_icon("<svg><circle cx=\"1\"/></svg>"),
            Err(SvgError::MissingAttribute("r"))
        );
        assert_eq!(
            parse_icon("<svg><path/></svg>"),
            Err(SvgError::MissingAttribute("d"))
        );
        assert!(matches!(
            parse_icon(r#"<circle r="x"/>"#),
            Err(SvgError::BadNumber(_))
        ));
        assert_eq!(parse_path("L1 2"), Ok(vec![]));
        assert_eq!(parse_path("1 2"), Err(SvgError::BadCommand('1')));
        assert_eq!(parse_path("M1 2z 3 4"), Err(SvgError::BadCommand('3')));
        assert_eq!(parse_path("M1 2X"), Err(SvgError::BadCommand('X')));
        assert!(parse_path("M1").is_err());
        assert!(parse_icon("<svg").is_err());
    }

    #[test]
    fn painting_scales_the_grid_into_the_square() {
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            assert!(paint(
                &painter,
                Pos2::new(100.0, 100.0),
                48.0,
                "minus",
                Color32::RED
            ));
            assert!(!paint(
                &painter,
                Pos2::new(100.0, 100.0),
                48.0,
                "no-such-icon",
                Color32::RED
            ));
        });
        let shapes: Vec<Shape> = output.shapes.into_iter().map(|s| s.shape).collect();
        // minus is "M5 12h14": at 48 px (scale 2) it runs from (86,100) to (114,100).
        let line = shapes
            .iter()
            .find_map(|s| match s {
                Shape::Path(p) => Some(p.points.clone()),
                _ => None,
            })
            .expect("a stroked line");
        assert!(close(line[0], Pos2::new(86.0, 100.0)));
        assert!(close(line[1], Pos2::new(114.0, 100.0)));
        assert_eq!(
            shapes
                .iter()
                .filter(|s| matches!(s, Shape::Circle(_)))
                .count(),
            2
        );
        assert!((stroke_width(24.0) - 1.75).abs() < 1e-6);
        assert!((stroke_width(8.0) - 1.1).abs() < 1e-6);
    }
}
