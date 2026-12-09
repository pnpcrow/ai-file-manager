//! `.desktop` files and the AppStream metainfo an AppImage carries.
//!
//! `Exec` is stored as text. Nothing in this module spawns it. XML is read
//! with the crate's `quick-xml`, and a document type or entity declaration
//! is rejected before any value is kept.

use super::read::{self, MetaError, DESKTOP_CAP, TEXT_CAP};
use super::Localized;

#[derive(Debug, Clone, Default)]
pub struct Desktop {
    pub kind: Option<String>,
    pub name: Localized,
    pub generic: Option<String>,
    pub comment: Option<String>,
    pub exec: Option<String>,
    pub icon: Option<String>,
    pub categories: Option<String>,
    pub terminal: Option<String>,
    pub version: Option<String>,
}

pub struct AppStream {
    pub names: Localized,
    pub version: Option<String>,
}

pub fn parse_bytes(bytes: &[u8]) -> Result<Desktop, MetaError> {
    if bytes.len() > DESKTOP_CAP.max(TEXT_CAP) {
        return Err(MetaError::limit());
    }
    let text = String::from_utf8_lossy(bytes);
    let mut in_entry = false;
    let mut saw_entry = false;
    let mut parsed = Desktop::default();
    for line in text.lines().take(4000) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let group = line[1..line.len() - 1].trim();
            in_entry = group == "Desktop Entry";
            saw_entry |= in_entry;
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = read::clean(value.trim());
        if value.is_empty() {
            continue;
        }
        let (base, lang) = split_locale(key.trim());
        match base {
            "Type" => parsed.kind = Some(value),
            "Name" => store_name(&mut parsed.name, lang, value),
            "GenericName" => {
                if lang.is_none() {
                    parsed.generic = Some(value);
                }
            }
            "Comment" => {
                if lang.is_none() {
                    parsed.comment = Some(value);
                }
            }
            "Exec" => parsed.exec = Some(value),
            "Icon" => parsed.icon = Some(value),
            "Categories" => parsed.categories = Some(value),
            "Terminal" => parsed.terminal = Some(value),
            "Version" => parsed.version = Some(value),
            _ => {}
        }
    }
    if !saw_entry {
        return Err(MetaError::format());
    }
    Ok(parsed)
}

fn store_name(names: &mut Localized, lang: Option<&str>, value: String) {
    match lang {
        Some(lang) => names.by_lang.push((lang.to_string(), value)),
        None => {
            if names.plain.is_none() {
                names.plain = Some(value);
            }
        }
    }
}

fn split_locale(key: &str) -> (&str, Option<&str>) {
    let Some(rest) = key.strip_suffix(']') else {
        return (key, None);
    };
    let Some((base, lang)) = rest.split_once('[') else {
        return (key, None);
    };
    if base.is_empty() || lang.is_empty() {
        (key, None)
    } else {
        (base, Some(lang))
    }
}

pub fn appstream(bytes: &[u8]) -> Result<AppStream, MetaError> {
    if bytes.len() > TEXT_CAP {
        return Err(MetaError::limit());
    }
    let lower = bytes.to_ascii_lowercase();
    if find_sub(&lower, b"<!doctype").is_some() || find_sub(&lower, b"<!entity").is_some() {
        return Err(MetaError::format());
    }
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut names = Localized::default();
    let mut version = None;
    let mut in_name = false;
    let mut name_lang: Option<String> = None;
    let mut name_buf = String::new();
    let mut depth = 0usize;
    loop {
        if depth > 32 {
            return Err(MetaError::limit());
        }
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(event)) => {
                depth += 1;
                let tag = local_owned(event.name().as_ref());
                if tag == b"name" {
                    in_name = true;
                    name_lang = attr_lang(&event);
                    name_buf.clear();
                } else if tag == b"release" && version.is_none() {
                    version = attr_value(&event, b"version");
                }
            }
            Ok(Event::Empty(event)) => {
                let tag = local_owned(event.name().as_ref());
                if tag == b"release" && version.is_none() {
                    version = attr_value(&event, b"version");
                }
            }
            Ok(Event::Text(text)) if in_name => {
                name_buf.push_str(&text.decode().unwrap_or_default());
            }
            Ok(Event::End(event)) => {
                let tag = local_owned(event.name().as_ref());
                if tag == b"name" && in_name {
                    let cleaned = read::clean(&name_buf);
                    if !cleaned.is_empty() {
                        store_name(&mut names, name_lang.as_deref(), cleaned);
                    }
                    in_name = false;
                }
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Ok(Event::DocType(_)) => return Err(MetaError::format()),
            Ok(_) => {}
            Err(_) => return Err(MetaError::format()),
        }
        buf.clear();
    }
    Ok(AppStream { names, version })
}

fn local_owned(name: &[u8]) -> Vec<u8> {
    name.rsplit(|byte| *byte == b':')
        .next()
        .unwrap_or(name)
        .to_vec()
}

fn local_is(name: &[u8], want: &[u8]) -> bool {
    name.rsplit(|byte| *byte == b':').next().unwrap_or(name) == want
}

fn attr_lang(event: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    attr_value(event, b"lang")
}

fn attr_value(event: &quick_xml::events::BytesStart<'_>, key: &[u8]) -> Option<String> {
    for attr in event.attributes().flatten() {
        if !local_is(attr.key.as_ref(), key) {
            continue;
        }
        let text = String::from_utf8_lossy(&attr.value);
        let cleaned = read::clean(&unescape(&text));
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len())
        .position(|window| window == needle)
}
