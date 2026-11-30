//! SVG preview through resvg 0.50. CSS in the file is applied by usvg.
//! SMIL `<animate>` and `<animateTransform>` are written into the attributes
//! at `time_ms` before that parse, because resvg draws one state.

use crate::picture_frames::{rgba_bytes, MAX_EDGE};
use crate::svg_draw::Raster;

/// Source bytes usvg is allowed to parse.
const MAX_SVG_SOURCE: usize = 8 * 1024 * 1024;

pub fn raster_at(svg: &str, time_ms: u32) -> Result<Raster, String> {
    if svg.len() > MAX_SVG_SOURCE {
        return Err("svg is too large".into());
    }
    let rewritten = apply_smil(svg, time_ms);
    if rewritten.len() > MAX_SVG_SOURCE {
        return Err("svg is too large".into());
    }
    refuse_declared_edge(&rewritten)?;
    let options = resvg::usvg::Options {
        resources_dir: None,
        ..resvg::usvg::Options::default()
    };
    let tree = resvg::usvg::Tree::from_data(rewritten.as_bytes(), &options)
        .map_err(|err| err.to_string())?;
    let size = tree.size().to_int_size();
    let width = size.width();
    let height = size.height();
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return Err("svg is too large".into());
    }
    let bytes = rgba_bytes(width, height).ok_or_else(|| "svg is too large".to_string())?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "svg is too large".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    let rgba = pixmap.data().to_vec();
    if rgba.len() != bytes {
        return Err("svg is too large".into());
    }
    Ok(Raster {
        width,
        height,
        rgba,
    })
}

/// Copy SMIL `from`/`to` onto the parent element at `time_ms`.
fn apply_smil(svg: &str, time_ms: u32) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(start) = rest.find("<animate") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=end];
        let value = smil_value(tag, time_ms);
        if let Some((attr, number)) = value {
            if let Some(replaced) = set_attr_before(&out, &attr, number) {
                out = replaced;
            }
        }
        rest = &after[end + 1..];
        if rest.starts_with("</animate>") || rest.starts_with("</animateTransform>") {
            // The next loop finds the close tag as text. Drop a matching close.
        }
    }
    out.push_str(rest);
    strip_animate_tags(&out)
}

fn smil_value(tag: &str, time_ms: u32) -> Option<(String, f32)> {
    let attr = attr_value(tag, "attributeName")?;
    let from = attr_value(tag, "from")?.parse::<f32>().ok()?;
    let to = attr_value(tag, "to")?.parse::<f32>().ok()?;
    let dur = duration_ms(attr_value(tag, "dur").unwrap_or("0s"));
    if !from.is_finite() || !to.is_finite() {
        return None;
    }
    let t = if dur == 0 {
        1.0
    } else {
        (time_ms as f32 / dur as f32).clamp(0.0, 1.0)
    };
    Some((attr.to_string(), from + (to - from) * t))
}

fn duration_ms(text: &str) -> u32 {
    let text = text.trim();
    if let Some(ms) = text.strip_suffix("ms") {
        return ms.parse().unwrap_or(0);
    }
    if let Some(seconds) = text.strip_suffix('s') {
        return seconds
            .parse::<f32>()
            .ok()
            .and_then(|value| {
                if value.is_finite() && value >= 0.0 {
                    Some((value * 1000.0) as u32)
                } else {
                    None
                }
            })
            .unwrap_or(0);
    }
    0
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(&tag[start..end])
}

fn set_attr_before(svg: &str, attr: &str, value: f32) -> Option<String> {
    let open = svg.rfind('<')?;
    let tag = &svg[open..];
    let needle = format!("{attr}=\"");
    if let Some(at) = tag.find(&needle) {
        let value_at = open + at + needle.len();
        let end = svg[value_at..].find('"')? + value_at;
        let mut out = String::new();
        out.push_str(&svg[..value_at]);
        out.push_str(&format!("{value:.4}"));
        out.push_str(&svg[end..]);
        return Some(out);
    }
    let insert = tag.find(['>', '/']).map(|at| open + at)?;
    let mut out = String::new();
    out.push_str(&svg[..insert]);
    out.push_str(&format!(" {attr}=\"{value:.4}\""));
    out.push_str(&svg[insert..]);
    Some(out)
}

/// Width and height written on the root element, before usvg parses the file.
fn refuse_declared_edge(svg: &str) -> Result<(), String> {
    let Some(start) = svg.find("<svg") else {
        return Ok(());
    };
    let tag = &svg[start..];
    let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
    for name in ["width", "height"] {
        if let Some(raw) = attr_value(tag, name) {
            if declared_over_edge(raw) {
                return Err("svg is too large".into());
            }
        }
    }
    Ok(())
}

fn declared_over_edge(raw: &str) -> bool {
    let number: String = raw
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || matches!(ch, '.' | 'e' | 'E' | '+' | '-'))
        .collect();
    match number.parse::<f64>() {
        Ok(value) => !value.is_finite() || value > f64::from(MAX_EDGE),
        Err(_) => !number.is_empty(),
    }
}

fn strip_animate_tags(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(start) = rest.find("<animate") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            break;
        };
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out.replace("</animate>", "")
        .replace("</animateTransform>", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_over_8_mib_is_refused_before_usvg() {
        let mut huge = String::from(r#"<svg width="10" height="10">"#);
        huge.push_str(&" ".repeat(8 * 1024 * 1024));
        let err = raster_at(&huge, 0).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(declared_over_edge("4000"));
        assert!(declared_over_edge("1e20"));
        assert!(!declared_over_edge("20"));
        assert!(!declared_over_edge("100%"));
    }
}
