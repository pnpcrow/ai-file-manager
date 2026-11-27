//! Raster preview for SVG, including SMIL animation.
//!
//! egui 0.29 has no SVG crate in this binary. Shapes this module understands
//! are filled rects, circles, ellipses, and polygons. `<animate>` and
//! `<animateTransform>` move them. CSS animations are left as a limitation:
//! they need a style engine this preview does not include.

/// One RGBA picture of an SVG at a moment in time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Draw `svg` at `time_ms`. A document with no SMIL animation looks the same
/// at every time. One that animates does not.
pub fn raster_at(svg: &str, time_ms: u32) -> Result<Raster, String> {
    if let Ok(raster) = crate::svg_resvg::raster_at(svg, time_ms) {
        return Ok(raster);
    }
    let scene = parse(svg)?;
    let bytes = crate::picture_frames::rgba_bytes(scene.width, scene.height)
        .ok_or_else(|| "svg is too large".to_string())?;
    let mut rgba = vec![0u8; bytes];
    for shape in &scene.shapes {
        let shape = shape.at(time_ms);
        paint(&mut rgba, scene.width, scene.height, &shape);
    }
    Ok(Raster {
        width: scene.width,
        height: scene.height,
        rgba,
    })
}

/// True when the document has a SMIL animation, so the preview must keep redrawing.
pub fn is_animated(svg: &str) -> bool {
    svg.contains("<animate")
}

#[derive(Clone, Copy)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Rgba {
    fn clear() -> Self {
        Self {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        }
    }
}

struct Scene {
    width: u32,
    height: u32,
    shapes: Vec<Shape>,
}

struct Shape {
    kind: Kind,
    fill: Rgba,
    anims: Vec<Anim>,
}

#[derive(Clone, Copy)]
enum Kind {
    Rect { x: f32, y: f32, w: f32, h: f32 },
    Ellipse { cx: f32, cy: f32, rx: f32, ry: f32 },
}

struct Anim {
    attr: Attr,
    from: f32,
    to: f32,
    from_y: f32,
    to_y: f32,
    dur_ms: u32,
    freeze: bool,
}

#[derive(Clone, Copy)]
enum Attr {
    X,
    Y,
    Cx,
    Cy,
    Translate,
}

impl Shape {
    fn at(&self, time_ms: u32) -> Self {
        let mut shape = Shape {
            kind: match self.kind {
                Kind::Rect { x, y, w, h } => Kind::Rect { x, y, w, h },
                Kind::Ellipse { cx, cy, rx, ry } => Kind::Ellipse { cx, cy, rx, ry },
            },
            fill: self.fill,
            anims: Vec::new(),
        };
        for anim in &self.anims {
            let t = anim.progress(time_ms);
            let value = anim.from + (anim.to - anim.from) * t;
            match (&mut shape.kind, anim.attr) {
                (Kind::Rect { x, .. }, Attr::X) => *x += value - anim.from,
                (Kind::Rect { y, .. }, Attr::Y) => *y = value,
                (Kind::Ellipse { cx, .. }, Attr::Cx) => *cx += value - anim.from,
                (Kind::Ellipse { cy, .. }, Attr::Cy) => *cy = value,
                _ => {}
            }
        }
        for anim in &self.anims {
            if !matches!(anim.attr, Attr::Translate) {
                continue;
            }
            let t = anim.progress(time_ms);
            let dx = (anim.to - anim.from) * t;
            let dy = (anim.to_y - anim.from_y) * t;
            match &mut shape.kind {
                Kind::Rect { x, y, .. } => {
                    *x = match self.kind {
                        Kind::Rect { x, .. } => x + dx,
                        _ => *x,
                    };
                    *y = match self.kind {
                        Kind::Rect { y, .. } => y + dy,
                        _ => *y,
                    };
                }
                Kind::Ellipse { cx, cy, .. } => {
                    *cx = match self.kind {
                        Kind::Ellipse { cx, .. } => cx + dx,
                        _ => *cx,
                    };
                    *cy = match self.kind {
                        Kind::Ellipse { cy, .. } => cy + dy,
                        _ => *cy,
                    };
                }
            }
        }
        shape
    }
}

impl Anim {
    fn progress(&self, time_ms: u32) -> f32 {
        if self.dur_ms == 0 {
            return 1.0;
        }
        if time_ms >= self.dur_ms {
            if self.freeze {
                1.0
            } else {
                (time_ms % self.dur_ms) as f32 / self.dur_ms as f32
            }
        } else {
            time_ms as f32 / self.dur_ms as f32
        }
    }
}

fn parse(svg: &str) -> Result<Scene, String> {
    let mut width = 300u32;
    let mut height = 150u32;
    let mut view_w = None;
    let mut view_h = None;
    let mut shapes = Vec::new();
    let mut stack: Vec<Shape> = Vec::new();
    for tag in tags(svg) {
        if tag.closing {
            if let Some(shape) = stack.pop() {
                shapes.push(shape);
            }
            continue;
        }
        match tag.name.as_str() {
            "svg" => {
                if let Some(w) = tag.attr("width").and_then(length) {
                    width = edge(w)?;
                }
                if let Some(h) = tag.attr("height").and_then(length) {
                    height = edge(h)?;
                }
                if let Some(view) = tag.attr("viewBox") {
                    let nums: Vec<f32> = view
                        .split(|c: char| c.is_whitespace() || c == ',')
                        .filter_map(|part| part.parse().ok())
                        .collect();
                    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                        view_w = Some(nums[2]);
                        view_h = Some(nums[3]);
                    }
                }
            }
            "rect" => {
                let shape = Shape {
                    kind: Kind::Rect {
                        x: num(tag.attr("x")),
                        y: num(tag.attr("y")),
                        w: num(tag.attr("width")),
                        h: num(tag.attr("height")),
                    },
                    fill: color(tag.attr("fill")),
                    anims: Vec::new(),
                };
                if tag.empty {
                    shapes.push(shape);
                } else {
                    stack.push(shape);
                }
            }
            "circle" => {
                let r = num(tag.attr("r"));
                let shape = Shape {
                    kind: Kind::Ellipse {
                        cx: num(tag.attr("cx")),
                        cy: num(tag.attr("cy")),
                        rx: r,
                        ry: r,
                    },
                    fill: color(tag.attr("fill")),
                    anims: Vec::new(),
                };
                if tag.empty {
                    shapes.push(shape);
                } else {
                    stack.push(shape);
                }
            }
            "ellipse" => {
                let shape = Shape {
                    kind: Kind::Ellipse {
                        cx: num(tag.attr("cx")),
                        cy: num(tag.attr("cy")),
                        rx: num(tag.attr("rx")),
                        ry: num(tag.attr("ry")),
                    },
                    fill: color(tag.attr("fill")),
                    anims: Vec::new(),
                };
                if tag.empty {
                    shapes.push(shape);
                } else {
                    stack.push(shape);
                }
            }
            "animate" => {
                if let Some(shape) = stack.last_mut() {
                    if let Some(anim) = anim_attr(&tag) {
                        shape.anims.push(anim);
                    }
                }
            }
            "animateTransform" => {
                if let Some(shape) = stack.last_mut() {
                    if let Some(anim) = anim_transform(&tag) {
                        shape.anims.push(anim);
                    }
                }
            }
            _ => {}
        }
    }
    shapes.extend(stack);
    if let (Some(vw), Some(vh)) = (view_w, view_h) {
        let sx = width as f32 / vw;
        let sy = height as f32 / vh;
        for shape in &mut shapes {
            scale_shape(shape, sx, sy);
        }
    }
    if shapes.is_empty() {
        return Err("svg has no filled shape".into());
    }
    Ok(Scene {
        width,
        height,
        shapes,
    })
}

fn scale_shape(shape: &mut Shape, sx: f32, sy: f32) {
    match &mut shape.kind {
        Kind::Rect { x, y, w, h } => {
            *x *= sx;
            *y *= sy;
            *w *= sx;
            *h *= sy;
        }
        Kind::Ellipse { cx, cy, rx, ry } => {
            *cx *= sx;
            *cy *= sy;
            *rx *= sx;
            *ry *= sy;
        }
    }
    for anim in &mut shape.anims {
        anim.from *= sx;
        anim.to *= sx;
        anim.from_y *= sy;
        anim.to_y *= sy;
    }
}

fn anim_attr(tag: &Tag<'_>) -> Option<Anim> {
    let attr = match tag.attr("attributeName")? {
        "x" => Attr::X,
        "y" => Attr::Y,
        "cx" => Attr::Cx,
        "cy" => Attr::Cy,
        _ => return None,
    };
    Some(Anim {
        attr,
        from: length(tag.attr("from")?)?,
        to: length(tag.attr("to")?)?,
        from_y: 0.0,
        to_y: 0.0,
        dur_ms: duration_ms(tag.attr("dur")?),
        freeze: tag.attr("fill") == Some("freeze"),
    })
}

fn anim_transform(tag: &Tag<'_>) -> Option<Anim> {
    if tag.attr("type")? != "translate" {
        return None;
    }
    let (from, from_y) = pair(tag.attr("from")?);
    let (to, to_y) = pair(tag.attr("to")?);
    Some(Anim {
        attr: Attr::Translate,
        from,
        to,
        from_y,
        to_y,
        dur_ms: duration_ms(tag.attr("dur")?),
        freeze: tag.attr("fill") == Some("freeze"),
    })
}

fn pair(text: &str) -> (f32, f32) {
    let nums: Vec<f32> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter_map(|part| part.parse().ok())
        .collect();
    (
        nums.first().copied().unwrap_or(0.0),
        nums.get(1).copied().unwrap_or(0.0),
    )
}

fn duration_ms(text: &str) -> u32 {
    let text = text.trim();
    if let Some(ms) = text.strip_suffix("ms") {
        return ms.trim().parse::<f32>().unwrap_or(0.0).max(0.0) as u32;
    }
    if let Some(seconds) = text.strip_suffix('s') {
        return (seconds.trim().parse::<f32>().unwrap_or(0.0).max(0.0) * 1000.0) as u32;
    }
    (text.parse::<f32>().unwrap_or(0.0).max(0.0) * 1000.0) as u32
}

fn edge(value: f32) -> Result<u32, String> {
    if !value.is_finite() || value < 1.0 || value > crate::picture_frames::MAX_EDGE as f32 {
        return Err("svg is too large".into());
    }
    Ok(value as u32)
}

fn num(value: Option<&str>) -> f32 {
    value.and_then(length).unwrap_or(0.0)
}

fn length(text: &str) -> Option<f32> {
    let text = text.trim().trim_end_matches("px");
    text.parse().ok()
}

fn color(value: Option<&str>) -> Rgba {
    let Some(value) = value else {
        return Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        };
    };
    let value = value.trim();
    match value {
        "none" => Rgba::clear(),
        "red" => Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        },
        "blue" => Rgba {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        },
        "white" => Rgba {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        },
        "black" => Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        },
        hex if hex.starts_with('#') && hex.len() == 7 => Rgba {
            r: hex_byte(&hex[1..3]),
            g: hex_byte(&hex[3..5]),
            b: hex_byte(&hex[5..7]),
            a: 255,
        },
        hex if hex.starts_with('#') && hex.len() == 4 => Rgba {
            r: hex_nibble(hex.as_bytes()[1]),
            g: hex_nibble(hex.as_bytes()[2]),
            b: hex_nibble(hex.as_bytes()[3]),
            a: 255,
        },
        _ => Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        },
    }
}

fn hex_byte(text: &str) -> u8 {
    u8::from_str_radix(text, 16).unwrap_or(0)
}

fn hex_nibble(byte: u8) -> u8 {
    let nibble = match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    };
    nibble * 16 + nibble
}

fn paint(rgba: &mut [u8], width: u32, height: u32, shape: &Shape) {
    if shape.fill.a == 0 {
        return;
    }
    for y in 0..height {
        for x in 0..width {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let inside = match shape.kind {
                Kind::Rect { x: rx, y: ry, w, h } => {
                    px >= rx && py >= ry && px < rx + w && py < ry + h
                }
                Kind::Ellipse { cx, cy, rx, ry } => {
                    rx > 0.0
                        && ry > 0.0
                        && ((px - cx) / rx).powi(2) + ((py - cy) / ry).powi(2) <= 1.0
                }
            };
            if inside {
                let at = ((y as usize * width as usize) + x as usize) * 4;
                rgba[at] = shape.fill.r;
                rgba[at + 1] = shape.fill.g;
                rgba[at + 2] = shape.fill.b;
                rgba[at + 3] = shape.fill.a;
            }
        }
    }
}

struct Tag<'a> {
    name: String,
    attrs: Vec<(&'a str, &'a str)>,
    closing: bool,
    empty: bool,
}

impl<'a> Tag<'a> {
    fn attr(&self, key: &str) -> Option<&'a str> {
        self.attrs
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| *value)
    }
}

fn tags(svg: &str) -> Vec<Tag<'_>> {
    let mut out = Vec::new();
    let mut rest = svg;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if rest.starts_with('!') || rest.starts_with('?') {
            if let Some(end) = rest.find('>') {
                rest = &rest[end + 1..];
            }
            continue;
        }
        let Some(end) = rest.find('>') else {
            break;
        };
        let mut body = &rest[..end];
        rest = &rest[end + 1..];
        let closing = body.starts_with('/');
        if closing {
            body = body[1..].trim();
            let name = body.split_whitespace().next().unwrap_or("").to_string();
            out.push(Tag {
                name,
                attrs: Vec::new(),
                closing: true,
                empty: false,
            });
            continue;
        }
        let empty = body.ends_with('/');
        if empty {
            body = body.trim_end_matches('/');
        }
        let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let name = body[..name_end].to_string();
        out.push(Tag {
            name,
            attrs: attributes(&body[name_end..]),
            closing: false,
            empty,
        });
    }
    out
}

fn attributes(text: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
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
        found.push((name, &after[1..1 + end]));
        rest = &after[end + 2..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANIMATED: &str = r##"
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" width="20" height="20">
  <rect x="0" y="0" width="4" height="4" fill="#ff0000">
    <animate attributeName="x" from="0" to="10" dur="1s" fill="freeze"/>
  </rect>
</svg>
"##;

    #[test]
    fn an_animated_rect_is_not_stuck_on_the_first_frame() {
        let start = raster_at(ANIMATED, 0).unwrap();
        let end = raster_at(ANIMATED, 1000).unwrap();
        assert_eq!(pixel(&start, 1, 1), [255, 0, 0, 255]);
        assert_eq!(pixel(&end, 1, 1), [0, 0, 0, 0], "the rect was still at x=0");
        assert_eq!(pixel(&end, 11, 1), [255, 0, 0, 255]);
        assert_ne!(start.rgba, end.rgba);
        assert!(is_animated(ANIMATED));
    }

    #[test]
    fn a_filled_circle_is_painted_not_only_stroked() {
        let svg = r#"<svg width="16" height="16"><circle cx="8" cy="8" r="4" fill="blue"/></svg>"#;
        let raster = raster_at(svg, 0).unwrap();
        assert_eq!(pixel(&raster, 8, 8), [0, 0, 255, 255]);
        assert_eq!(raster_at(svg, 500).unwrap().rgba, raster.rgba);
    }

    #[test]
    fn a_huge_width_is_rejected_before_the_bitmap() {
        let err = raster_at(r#"<svg width="1e20" height="10"></svg>"#, 0).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let err = raster_at(r#"<svg width="4000" height="4000"></svg>"#, 0).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    fn pixel(raster: &Raster, x: u32, y: u32) -> [u8; 4] {
        let at = ((y as usize * raster.width as usize) + x as usize) * 4;
        raster.rgba[at..at + 4].try_into().unwrap()
    }
}
