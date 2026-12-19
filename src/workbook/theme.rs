//! Palette edits preserve the font scheme, format scheme and extensions.
use super::{Package, Workbook, rel_is};
use crate::model::color::SLOTS;
use crate::xml::tree::{Elem, set_attrs, splice};
use crate::{Color, Error, Result, Rgb};
use std::fmt::Write;

const CT: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme";

/// The twelve SpreadsheetML palette entries in style-index order.
/// Light 1, dark 1, light 2, dark 2, accents 1 through 6, hyperlink and
/// followed hyperlink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePalette(pub [Rgb; 12]);
impl Default for ThemePalette {
    fn default() -> Self {
        Self(
            crate::model::color::OFFICE_THEME
                .map(|v| Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)),
        )
    }
}
fn hex(Rgb(r, g, b): Rgb) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}
fn fresh(p: &ThemePalette) -> Vec<u8> {
    let mut s = String::from(
        r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Workbook"><a:themeElements><a:clrScheme name="Workbook">"#,
    );
    for i in [1, 0, 3, 2, 4, 5, 6, 7, 8, 9, 10, 11] {
        let tag = SLOTS[i];
        let _ = write!(
            s,
            r#"<a:{tag}><a:srgbClr val="{}"/></a:{tag}>"#,
            hex(p.0[i])
        );
    }
    s.push_str(r#"</a:clrScheme><a:fontScheme name="Workbook">"#);
    for (tag, font) in [("majorFont", "Calibri Light"), ("minorFont", "Calibri")] {
        let _ = write!(
            s,
            r#"<a:{tag}><a:latin typeface="{font}"/><a:ea typeface=""/><a:cs typeface=""/></a:{tag}>"#
        );
    }
    let fill = r#"<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>"#;
    s.push_str(r#"</a:fontScheme><a:fmtScheme name="Workbook"><a:fillStyleLst>"#);
    s.push_str(&fill.repeat(3));
    s.push_str("</a:fillStyleLst><a:lnStyleLst>");
    for w in [6350, 12700, 19050] {
        let _ = write!(s, r#"<a:ln w="{w}">{fill}<a:prstDash val="solid"/></a:ln>"#);
    }
    s.push_str("</a:lnStyleLst><a:effectStyleLst>");
    s.push_str(&"<a:effectStyle><a:effectLst/></a:effectStyle>".repeat(3));
    s.push_str("</a:effectStyleLst><a:bgFillStyleLst>");
    s.push_str(&fill.repeat(3));
    s.push_str("</a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>");
    s.into_bytes()
}
impl Workbook {
    /// Current palette, including unsaved changes or the default if absent.
    pub fn theme_palette(&self) -> Result<ThemePalette> {
        let mut p = ThemePalette::default();
        for (i, c) in p.0.iter_mut().enumerate() {
            *c = self
                .resolve_color(Color::Theme {
                    index: i as u8,
                    tint: 0.,
                })
                .ok_or_else(|| Error::unsupported("cannot resolve every theme slot"))?;
        }
        Ok(p)
    }
    /// Change one palette entry without changing explicit RGB colors.
    pub fn set_theme_color(&mut self, index: u8, color: Rgb) -> Result<&mut Self> {
        let mut p = self.theme_palette()?;
        let c =
            p.0.get_mut(index as usize)
                .ok_or_else(|| Error::invalid_input("theme index must be 0 to 11"))?;
        *c = color;
        self.set_theme_palette(&p)
    }
    /// Set the palette. A workbook without a theme gets a new theme part.
    pub fn set_theme_palette(&mut self, p: &ThemePalette) -> Result<&mut Self> {
        let rels = self.pkg.rels(&self.book_part)?;
        let count = rels
            .items
            .iter()
            .filter(|r| rel_is(&r.rel_type, "theme"))
            .count();
        if count != usize::from(self.theme_part.is_some()) {
            return Err(Error::unsupported("ambiguous theme relationship"));
        }
        let (path, target, data) = if let Some(path) = &self.theme_part {
            let path = self
                .pkg
                .stored_name(path)
                .ok_or_else(|| Error::corrupt("missing theme"))?;
            if self.pkg.content_type(path) != Some(CT) {
                return Err(Error::corrupt("unexpected theme content type"));
            }
            let mut data = self.current_part(path)?.into_owned();
            let root = Elem::parse(&data, &self.limits)?;
            let scheme = root
                .child("themeElements")
                .and_then(|e| e.child("clrScheme"))
                .ok_or_else(|| Error::corrupt("missing theme color scheme"))?;
            let mut changes = vec![];
            for (i, slot) in SLOTS.iter().enumerate() {
                if self.resolve_color(Color::Theme {
                    index: i as u8,
                    tint: 0.,
                }) == Some(p.0[i])
                {
                    continue;
                }
                let item = scheme
                    .child(slot)
                    .ok_or_else(|| Error::corrupt("missing theme color"))?;
                let [color] = item.children.as_slice() else {
                    return Err(Error::unsupported("ambiguous theme color"));
                };
                if !color.children.is_empty() || !matches!(color.local(), "srgbClr" | "sysClr") {
                    return Err(Error::unsupported("complex theme slot"));
                }
                changes.push((color, hex(p.0[i])));
            }
            if changes.is_empty() {
                return Ok(self);
            }
            changes.sort_by_key(|(c, _)| std::cmp::Reverse(c.start));
            for (c, rgb) in changes {
                data = if c.local() == "srgbClr" {
                    set_attrs(&data, c.start, &[("val", Some(rgb))], &self.limits)?
                } else {
                    splice(
                        &data,
                        c.start,
                        c.end,
                        format!(r#"<{}srgbClr val="{rgb}"/>"#, c.prefix()).as_bytes(),
                    )
                };
            }
            (path.to_string(), None, data)
        } else {
            let (path, target) = match &self.pending.theme {
                Some((path, target)) => (
                    path.clone(),
                    target
                        .clone()
                        .ok_or_else(|| Error::corrupt("missing new theme target"))?,
                ),
                None => self.allocate_part(&self.book_part, "theme/theme", ".xml")?,
            };
            (path, Some(target), fresh(p))
        };
        self.check_part_size(&path, data.len())?;
        if crate::model::color::theme_colors(&data, &self.limits)? != p.0.map(Some) {
            return Err(Error::unsupported("theme cannot represent this palette"));
        }
        self.pending.put(path.clone(), data, CT);
        self.pending.theme = Some((path, target));
        self.theme.take();
        Ok(self)
    }
    pub(super) fn save_theme(&self, pkg: &mut Package) -> Result<Option<String>> {
        let Some((path, target)) = &self.pending.theme else {
            return Ok(self.theme_part.clone());
        };
        // Excel may substitute its built-in theme while this hint is present.
        let xml = pkg
            .part(&self.book_part)?
            .ok_or_else(|| Error::corrupt("missing workbook"))?;
        let root = Elem::parse(&xml, &self.limits)?;
        if let Some(pr) = root.child("workbookPr")
            && pr.attr("defaultThemeVersion").is_some()
        {
            let changed = set_attrs(
                &xml,
                pr.start,
                &[("defaultThemeVersion", None)],
                &self.limits,
            )?;
            pkg.set_part(&self.book_part, changed, None)?;
        }
        if let Some(target) = target {
            let mut rels = pkg.rels(&self.book_part)?;
            if rels.items.len() >= self.limits.max_relationships {
                return Err(Error::limit("max_relationships"));
            }
            rels.items.push(crate::package::Relationship {
                id: self.free_rel_id(pkg, &rels)?,
                rel_type: REL.into(),
                target: target.clone(),
                external: false,
            });
            pkg.set_rels(&self.book_part, &rels)?;
        }
        Ok(Some(path.clone()))
    }
}
