//! Relationship parts (`_rels/*.rels`).

use super::attr_map;
use crate::xml::{Event, XmlReader, XmlWriter, local_name};
use crate::{Error, Limits, Result};

pub(crate) const NAMESPACE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const CONTENT_TYPE: &str = "application/vnd.openxmlformats-package.relationships+xml";

/// The relationships of one source part (or of the package), in document order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Relationships {
    pub items: Vec<Relationship>,
}

/// One `<Relationship>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Relationship {
    /// `Id`, unique within the part (`rId1`, ...).
    pub id: String,
    /// `Type`, a URI.
    pub rel_type: String,
    /// `Target` as written: relative to the source part's folder, absolute
    /// (`/xl/...`), or a URI when `external`.
    pub target: String,
    /// `TargetMode="External"`: the target is outside the package.
    pub external: bool,
}

impl Relationships {
    #[cfg(test)]
    /// The smallest `rIdN` (N ≥ 1) that no relationship uses.
    pub fn next_id(&self) -> String {
        let used: std::collections::HashSet<&str> =
            self.items.iter().map(|r| r.id.as_str()).collect();
        (1..)
            .map(|n: usize| format!("rId{n}"))
            .find(|id| !used.contains(id.as_str()))
            .unwrap_or_default()
    }

    pub(crate) fn parse(data: &[u8], limits: &Limits) -> Result<Self> {
        let mut r = XmlReader::new(data, limits);
        let mut items = Vec::new();
        let mut depth = 0usize;
        while let Some(ev) = r.next()? {
            let (tag, is_start) = match ev {
                Event::Start(t) => (t, true),
                Event::Empty(t) => (t, false),
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                _ => continue,
            };
            let name = local_name(tag.name);
            if depth == 0 && name != b"Relationships" {
                return Err(Error::corrupt("root element is not <Relationships>"));
            }
            if depth == 1 && name == b"Relationship" {
                if items.len() >= limits.max_relationships {
                    return Err(Error::limit("max_relationships"));
                }
                let attrs = attr_map(&tag)?;
                let get = |key: &str| attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
                let need = |key: &str| {
                    get(key).ok_or_else(|| {
                        Error::corrupt(format!(
                            "<Relationship> without {key} at byte {}",
                            tag.start
                        ))
                    })
                };
                items.push(Relationship {
                    id: need("Id")?,
                    rel_type: need("Type")?,
                    target: need("Target")?,
                    external: get("TargetMode").as_deref() == Some("External"),
                });
            }
            if is_start {
                depth += 1;
            }
        }
        Ok(Relationships { items })
    }

    pub(crate) fn to_xml(&self) -> Vec<u8> {
        let mut w = XmlWriter::new();
        w.decl();
        w.start("Relationships", &[("xmlns", NAMESPACE)]);
        for r in &self.items {
            Self::write_item(&mut w, "", r);
        }
        w.end("Relationships");
        w.finish()
    }

    pub(super) fn patch(&self, src: &[u8], limits: &Limits) -> Result<Option<Vec<u8>>> {
        let old = Self::parse(src, limits)?;
        if old == *self {
            return Ok(None);
        }
        super::patch_list(
            src,
            limits,
            &old.items,
            &self.items,
            &[b"Relationship"],
            Self::write_item,
        )
        .map(Some)
    }

    fn write_item(w: &mut XmlWriter, prefix: &str, r: &Relationship) {
        let mut attrs = vec![
            ("Id", r.id.as_str()),
            ("Type", r.rel_type.as_str()),
            ("Target", r.target.as_str()),
        ];
        if r.external {
            attrs.push(("TargetMode", "External"));
        }
        w.empty(&format!("{prefix}Relationship"), &attrs);
    }
}

/// Name of the relationship part for `source` (normalized): `_rels/.rels` for
/// the package (`""`), else `dir/_rels/file.rels`.
pub(crate) fn rels_part_name(source: &str) -> String {
    match source.rsplit_once('/') {
        _ if source.is_empty() => "_rels/.rels".to_owned(),
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{source}.rels"),
    }
}

/// Resolves `target` against the folder of `source` (both without a leading
/// `/`): an absolute target (`/x`) is taken from the package root; `.` and
/// `..` segments are applied, `..` stopping at the root. `%XX` escapes of
/// ASCII characters other than `/` are decoded; other escapes stay as written.
pub(crate) fn resolve(source: &str, target: &str) -> String {
    let target = target.replace('\\', "/");
    let mut segments: Vec<String> = Vec::new();
    let rest = if let Some(abs) = target.strip_prefix('/') {
        abs
    } else {
        if let Some((dir, _)) = source.trim_start_matches('/').rsplit_once('/') {
            segments.extend(dir.split('/').filter(|s| !s.is_empty()).map(str::to_owned));
        }
        &target
    };
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(percent_decode_ascii(s)),
        }
    }
    segments.join("/")
}

fn percent_decode_ascii(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                let v = (h * 16 + l) as u8;
                if v.is_ascii() && v != b'/' {
                    out.push(v as char);
                    i += 3;
                    continue;
                }
            }
        }
        // copy one UTF-8 character
        let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    out
}
