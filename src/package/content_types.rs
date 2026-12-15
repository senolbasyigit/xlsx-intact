//! `[Content_Types].xml`: Default (by extension) and Override (by part name).

use super::attr_map;
use crate::xml::{Event, XmlReader, XmlWriter, local_name};
use crate::{Error, Limits, Result};

pub(crate) const NAMESPACE: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Item {
    /// Extension without the dot, as written.
    Default { ext: String, content_type: String },
    /// Part name without the leading `/`, as written.
    Override { part: String, content_type: String },
}

/// The content type table, in document order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ContentTypes {
    items: Vec<Item>,
}

impl ContentTypes {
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
            if depth == 0 && name != b"Types" {
                return Err(Error::corrupt("root element is not <Types>"));
            }
            if depth == 1 {
                let attrs = attr_map(&tag)?;
                let get = |key: &str| {
                    attrs
                        .iter()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.clone())
                        .ok_or_else(|| {
                            Error::corrupt(format!(
                                "<{}> without {key} at byte {}",
                                String::from_utf8_lossy(name),
                                tag.start
                            ))
                        })
                };
                match name {
                    b"Default" => items.push(Item::Default {
                        ext: get("Extension")?,
                        content_type: get("ContentType")?,
                    }),
                    b"Override" => {
                        let part = get("PartName")?;
                        items.push(Item::Override {
                            part: part.strip_prefix('/').unwrap_or(&part).to_owned(),
                            content_type: get("ContentType")?,
                        });
                    }
                    _ => {}
                }
            }
            if is_start {
                depth += 1;
            }
        }
        Ok(ContentTypes { items })
    }

    pub(crate) fn to_xml(&self) -> Vec<u8> {
        let mut w = XmlWriter::new();
        w.decl();
        w.start("Types", &[("xmlns", NAMESPACE)]);
        for item in &self.items {
            Self::write_item(&mut w, "", item);
        }
        w.end("Types");
        w.finish()
    }

    pub(super) fn patch(&self, src: &[u8], limits: &Limits) -> Result<Vec<u8>> {
        let old = Self::parse(src, limits)?;
        super::patch_list(
            src,
            limits,
            &old.items,
            &self.items,
            &[b"Default", b"Override"],
            Self::write_item,
        )
    }

    fn write_item(w: &mut XmlWriter, prefix: &str, item: &Item) {
        match item {
            Item::Default { ext, content_type } => w.empty(
                &format!("{prefix}Default"),
                &[("Extension", ext), ("ContentType", content_type)],
            ),
            Item::Override { part, content_type } => w.empty(
                &format!("{prefix}Override"),
                &[
                    ("PartName", &format!("/{part}")),
                    ("ContentType", content_type),
                ],
            ),
        }
    }

    /// The Override for `part` (normalized name), else the Default for its
    /// extension; both compared ASCII-case-insensitively.
    pub(crate) fn lookup(&self, part: &str) -> Option<&str> {
        self.override_for(part).or_else(|| {
            let ext = extension(part)?;
            self.items.iter().find_map(|i| match i {
                Item::Default {
                    ext: e,
                    content_type,
                } if e.eq_ignore_ascii_case(ext) => Some(content_type.as_str()),
                _ => None,
            })
        })
    }

    fn override_for(&self, part: &str) -> Option<&str> {
        self.items.iter().find_map(|i| match i {
            Item::Override {
                part: p,
                content_type,
            } if p.eq_ignore_ascii_case(part) => Some(content_type.as_str()),
            _ => None,
        })
    }

    pub(crate) fn add_default(&mut self, ext: &str, content_type: &str) {
        self.items.push(Item::Default {
            ext: ext.to_owned(),
            content_type: content_type.to_owned(),
        });
    }

    /// Makes `part` resolve to `content_type`; returns whether anything changed.
    pub(crate) fn set_override(&mut self, part: &str, content_type: &str) -> bool {
        if self.lookup(part) == Some(content_type) {
            return false;
        }
        for item in &mut self.items {
            if let Item::Override {
                part: p,
                content_type: c,
            } = item
                && p.eq_ignore_ascii_case(part)
            {
                *c = content_type.to_owned();
                return true;
            }
        }
        self.items.push(Item::Override {
            part: part.to_owned(),
            content_type: content_type.to_owned(),
        });
        true
    }

    /// Removes every Override for `part`; returns whether any existed.
    pub(crate) fn remove_override(&mut self, part: &str) -> bool {
        let before = self.items.len();
        self.items.retain(
            |i| !matches!(i, Item::Override { part: p, .. } if p.eq_ignore_ascii_case(part)),
        );
        self.items.len() != before
    }
}

/// Extension of the last path segment, without the dot.
fn extension(part: &str) -> Option<&str> {
    let file = part.rsplit('/').next()?;
    file.rsplit_once('.').map(|(_, ext)| ext)
}
