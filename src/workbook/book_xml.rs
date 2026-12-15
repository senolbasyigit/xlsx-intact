//! Reading and patching the workbook part (`xl/workbook.xml`, ECMA-376
//! Part 1 §18.2.27).
//!
//! Only what the API needs is read: the `<sheets>` list, where `<calcPr>`
//! is and where one would go. Patches splice bytes into the original part, so
//! everything else in it stays byte for byte as it was.

use crate::xml::{Event, Tag, XmlReader, escape_attr, local_name};
use crate::{Error, Limits, Result};
use std::collections::HashSet;
use std::ops::Range;

/// Namespace of relationship ids (`r:id`).
pub(super) const REL_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// One `<sheet>` of `<sheets>`.
#[derive(Debug)]
pub(super) struct SheetDecl {
    pub(super) name: String,
    pub(super) sheet_id: u32,
    pub(super) rid: String,
}

/// The `<sheets>` element.
#[derive(Debug)]
struct SheetsEl {
    /// The start tag (or the whole element when it is empty).
    tag: Range<usize>,
    /// Offset of `</sheets>`; `None` for `<sheets/>`.
    close: Option<usize>,
}

/// What [`BookXml::parse`] learned about a workbook part.
#[derive(Debug)]
pub(super) struct BookXml {
    pub(super) sheets: Vec<SheetDecl>,
    /// `<workbookPr date1904="1">`: serials count days from 1904-01-01.
    pub(super) date1904: bool,
    /// Namespace prefix of the root including the colon, or empty.
    prefix: String,
    /// A prefix bound to [`REL_NS`] on the root element.
    rel_prefix: Option<String>,
    sheets_el: SheetsEl,
    /// The `<calcPr>` start tag: (tag range, value range of
    /// `fullCalcOnLoad` if present, offset just past the last attribute).
    calc_pr: Option<(Range<usize>, Option<Range<usize>>, usize)>,
    /// Where a new `<calcPr>` goes: past the last of `sheets`,
    /// `functionGroups`, `externalReferences` and `definedNames`.
    calc_insert: usize,
}

/// The `xmlns:p` declarations of `tag` that bind [`REL_NS`].
fn rel_prefixes(tag: &Tag<'_>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for a in tag.attrs() {
        let (k, v) = a?;
        if let Some(p) = k.strip_prefix(b"xmlns:")
            && v == REL_NS
        {
            out.push(String::from_utf8_lossy(p).into_owned());
        }
    }
    Ok(out)
}

/// The attributes of a tag as (name range, value range) in the source,
/// both absolute. The tag must already have passed [`Tag::attrs`], so the
/// scan can be lenient: it stops at anything unexpected.
fn attr_spans(tag: &Tag<'_>) -> Vec<(Range<usize>, Range<usize>)> {
    let base = tag.start + 1 + tag.name.len();
    let raw = tag.attrs_raw;
    let mut out = Vec::new();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while raw.get(*i).is_some_and(|b| b.is_ascii_whitespace()) {
            *i += 1;
        }
    };
    loop {
        skip_ws(&mut i);
        let name_start = i;
        while raw
            .get(i)
            .is_some_and(|&b| !b.is_ascii_whitespace() && b != b'=')
        {
            i += 1;
        }
        if i == name_start {
            break;
        }
        let name = name_start..i;
        skip_ws(&mut i);
        if raw.get(i) != Some(&b'=') {
            break;
        }
        i += 1;
        skip_ws(&mut i);
        let Some(&q) = raw.get(i).filter(|&&b| b == b'"' || b == b'\'') else {
            break;
        };
        let value_start = i + 1;
        let Some(len) = raw
            .get(value_start..)
            .and_then(|r| r.iter().position(|&b| b == q))
        else {
            break;
        };
        i = value_start + len + 1;
        out.push((
            base + name.start..base + name.end,
            base + value_start..base + value_start + len,
        ));
    }
    out
}

impl BookXml {
    /// Reads the workbook part.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML, a root other than `<workbook>`, a missing
    /// `<sheets>`, or a `<sheet>` without `name` or relationship id;
    /// `LimitExceeded` past `limits.max_xml_depth`. The caller adds the part
    /// name as context.
    pub(super) fn parse(xml: &[u8], limits: &Limits) -> Result<Self> {
        let mut r = XmlReader::new(xml, limits);
        let mut depth = 0usize;
        let mut prefix = String::new();
        let mut root_rel = Vec::new();
        let mut sheets_rel = Vec::new();
        let mut sheets = Vec::new();
        let mut sheets_el: Option<SheetsEl> = None;
        let mut calc_pr = None;
        let mut calc_insert = 0usize;
        let mut date1904 = false;
        // name of the depth-1 element currently open
        let mut open_child: Vec<u8> = Vec::new();
        loop {
            let before = r.position();
            let Some(ev) = r.next()? else { break };
            let (tag, empty) = match ev {
                Event::Start(t) => (t, false),
                Event::Empty(t) => (t, true),
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if depth == 1 {
                        let name = std::mem::take(&mut open_child);
                        if is_before_calc_pr(&name) {
                            calc_insert = calc_insert.max(r.position());
                        }
                        if name == b"sheets"
                            && let Some(el) = sheets_el.as_mut()
                        {
                            el.close = Some(before);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            let local = local_name(tag.name);
            match depth {
                0 => {
                    if local != b"workbook" {
                        return Err(Error::corrupt(format!(
                            "workbook root is <{:.64}>, expected <workbook>",
                            String::from_utf8_lossy(tag.name)
                        )));
                    }
                    let n = tag.name.len() - local.len();
                    prefix = String::from_utf8_lossy(&tag.name[..n]).into_owned();
                    root_rel = rel_prefixes(&tag)?;
                }
                1 => {
                    if local == b"sheets" && sheets_el.is_none() {
                        sheets_rel = rel_prefixes(&tag)?;
                        sheets_el = Some(SheetsEl {
                            tag: tag.start..tag.end,
                            close: None,
                        });
                    } else if local == b"workbookPr" {
                        for a in tag.attrs() {
                            let (k, v) = a?;
                            if local_name(k) == b"date1904" {
                                date1904 = matches!(v.trim(), "1" | "true");
                            }
                        }
                    } else if local == b"calcPr" && calc_pr.is_none() {
                        tag.attrs().collect::<Result<Vec<_>>>()?;
                        let spans = attr_spans(&tag);
                        let full = spans
                            .iter()
                            .find(|(n, _)| xml.get(n.clone()) == Some(b"fullCalcOnLoad"))
                            .map(|(_, v)| v.clone());
                        let after = spans
                            .last()
                            .map_or(tag.start + 1 + tag.name.len(), |(_, v)| v.end + 1);
                        calc_pr = Some((tag.start..tag.end, full, after));
                    }
                    if empty {
                        if is_before_calc_pr(local) {
                            calc_insert = calc_insert.max(tag.end);
                        }
                    } else {
                        open_child = local.to_vec();
                    }
                }
                2 if open_child == b"sheets" && local == b"sheet" => {
                    if sheets.len() >= limits.max_sheets {
                        return Err(Error::limit("max_sheets"));
                    }
                    let mut bound: HashSet<String> =
                        root_rel.iter().chain(&sheets_rel).cloned().collect();
                    bound.extend(rel_prefixes(&tag)?);
                    sheets.push(
                        sheet_decl(&tag, &bound).map_err(|e| {
                            e.context(format!("<sheet> number {}", sheets.len() + 1))
                        })?,
                    );
                }
                _ => {}
            }
            if !empty {
                depth += 1;
            }
        }
        let sheets_el =
            sheets_el.ok_or_else(|| Error::corrupt("the workbook has no <sheets> element"))?;
        Ok(BookXml {
            sheets,
            date1904,
            prefix,
            rel_prefix: root_rel.into_iter().next(),
            sheets_el,
            calc_pr,
            calc_insert,
        })
    }

    /// The part with `fullCalcOnLoad="1"` on `<calcPr>`, adding the attribute
    /// or the element when missing. `None` when it is already set.
    pub(super) fn set_full_calc(&self, xml: &[u8]) -> Option<Vec<u8>> {
        let (at, remove, insert): (usize, Range<usize>, Vec<u8>) = match &self.calc_pr {
            Some((_, Some(v), _)) => {
                let current = xml.get(v.clone())?;
                if current == b"1" || current == b"true" {
                    return None;
                }
                (v.start, v.clone(), b"1".to_vec())
            }
            Some((_, None, after)) => (*after, *after..*after, br#" fullCalcOnLoad="1""#.to_vec()),
            None => {
                let at = self.calc_insert;
                let el = format!(r#"<{}calcPr fullCalcOnLoad="1"/>"#, self.prefix);
                (at, at..at, el.into_bytes())
            }
        };
        Some(splice(xml, at, remove, &insert))
    }

    /// The part with a new `<sheet>` appended to `<sheets>`.
    pub(super) fn add_sheet(&self, xml: &[u8], name: &str, sheet_id: u32, rid: &str) -> Vec<u8> {
        let p = &self.prefix;
        let name = escape_attr(name);
        let rid = escape_attr(rid);
        let el = match &self.rel_prefix {
            Some(r) => format!(r#"<{p}sheet name="{name}" sheetId="{sheet_id}" {r}:id="{rid}"/>"#),
            None => format!(
                r#"<{p}sheet name="{name}" sheetId="{sheet_id}" xmlns:r="{REL_NS}" r:id="{rid}"/>"#
            ),
        };
        match self.sheets_el.close {
            Some(close) => splice(xml, close, close..close, el.as_bytes()),
            None => {
                // `<sheets .../>` becomes `<sheets ...>` + el + `</sheets>`
                let tag = &self.sheets_el.tag;
                let open = xml.get(tag.clone()).unwrap_or_default();
                let open = open.strip_suffix(b"/>").unwrap_or(open);
                let open = open.trim_ascii_end();
                let mut b = open.to_vec();
                b.push(b'>');
                b.extend_from_slice(el.as_bytes());
                b.extend_from_slice(format!("</{p}sheets>").as_bytes());
                splice(xml, tag.start, tag.clone(), &b)
            }
        }
    }
}

/// The children of `<workbook>` that come before `<calcPr>` in schema order
/// and after which it is inserted.
fn is_before_calc_pr(local: &[u8]) -> bool {
    matches!(
        local,
        b"sheets" | b"functionGroups" | b"externalReferences" | b"definedNames"
    )
}

fn sheet_decl(tag: &Tag<'_>, rel_prefixes: &HashSet<String>) -> Result<SheetDecl> {
    let (mut name, mut sheet_id, mut rid) = (None, 0u32, None);
    for a in tag.attrs() {
        let (k, v) = a?;
        match k {
            b"name" => name = Some(v.into_owned()),
            b"sheetId" => sheet_id = v.trim().parse().unwrap_or(0),
            _ => {
                if let Some((p, b"id")) = k
                    .iter()
                    .position(|&b| b == b':')
                    .map(|i| (&k[..i], &k[i + 1..]))
                    && rel_prefixes.contains(String::from_utf8_lossy(p).as_ref())
                {
                    rid = Some(v.into_owned());
                }
            }
        }
    }
    Ok(SheetDecl {
        name: name.ok_or_else(|| Error::corrupt("missing name"))?,
        sheet_id,
        rid: rid.ok_or_else(|| Error::corrupt("missing relationship id (r:id)"))?,
    })
}

/// `xml` with `remove` replaced by `insert` (`at` == `remove.start`).
fn splice(xml: &[u8], at: usize, remove: Range<usize>, insert: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(xml.len() + insert.len());
    out.extend_from_slice(xml.get(..at).unwrap_or_default());
    out.extend_from_slice(insert);
    out.extend_from_slice(xml.get(remove.end..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    fn book(body: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><workbook xmlns="{MAIN}" xmlns:r="{REL_NS}">{body}</workbook>"#
        )
    }

    fn parse(xml: &str) -> BookXml {
        BookXml::parse(xml.as_bytes(), &Limits::default()).unwrap()
    }

    fn full_calc(xml: &str) -> Option<String> {
        parse(xml)
            .set_full_calc(xml.as_bytes())
            .map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn reads_sheets_with_any_rel_prefix() {
        let xml = format!(
            r#"<x:workbook xmlns:x="{MAIN}" xmlns:rel="{REL_NS}"><x:sheets><x:sheet name="A &amp; B" sheetId="4" rel:id="rId9"/><x:sheet name="C" sheetId="2" xmlns:q="{REL_NS}" q:id="rId1"/></x:sheets></x:workbook>"#
        );
        let b = parse(&xml);
        let got: Vec<_> = b
            .sheets
            .iter()
            .map(|s| (s.name.as_str(), s.sheet_id, s.rid.as_str()))
            .collect();
        assert_eq!(got, [("A & B", 4, "rId9"), ("C", 2, "rId1")]);
        let out = b.add_sheet(xml.as_bytes(), "Ş'n", 5, "rId10");
        assert!(String::from_utf8(out).unwrap().contains(
            r#"q:id="rId1"/><x:sheet name="Ş'n" sheetId="5" rel:id="rId10"/></x:sheets>"#
        ));
    }

    #[test]
    fn reads_the_date_system() {
        let sheets = r#"<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>"#;
        for (pr, want) in [
            (r#"<workbookPr date1904="1"/>"#, true),
            (r#"<workbookPr date1904="true" codeName="x"/>"#, true),
            (r#"<workbookPr date1904="0"/>"#, false),
            (r#"<workbookPr/>"#, false),
            ("", false),
        ] {
            assert_eq!(
                parse(&book(&format!("{pr}{sheets}"))).date1904,
                want,
                "{pr}"
            );
        }
        let xml = format!(
            r#"<x:workbook xmlns:x="{MAIN}" xmlns:r="{REL_NS}"><x:workbookPr date1904="1"/><x:sheets/></x:workbook>"#
        );
        assert!(parse(&xml).date1904);
    }

    #[test]
    fn sheet_without_name_or_id_is_corrupt() {
        for s in [
            r#"<sheet sheetId="1" r:id="rId1"/>"#,
            r#"<sheet name="a" sheetId="1" id="rId1"/>"#,
        ] {
            let xml = book(&format!("<sheets>{s}</sheets>"));
            let err = BookXml::parse(xml.as_bytes(), &Limits::default()).unwrap_err();
            assert!(err.to_string().contains("<sheet> number 1"), "{err}");
        }
        let err = BookXml::parse(book("").as_bytes(), &Limits::default()).unwrap_err();
        assert!(err.to_string().contains("no <sheets>"), "{err}");
        let err = BookXml::parse(b"<worksheet/>", &Limits::default()).unwrap_err();
        assert!(err.to_string().contains("expected <workbook>"), "{err}");
    }

    #[test]
    fn full_calc_patches_only_calc_pr() {
        let sheets = r#"<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>"#;
        // attribute added after the last one, spacing kept
        let xml = book(&format!(r#"{sheets}<calcPr calcId="181029" />"#));
        assert_eq!(
            full_calc(&xml).unwrap(),
            xml.replace(
                r#"calcId="181029" />"#,
                r#"calcId="181029" fullCalcOnLoad="1" />"#
            )
        );
        // value replaced
        let xml = book(&format!(
            r#"{sheets}<calcPr fullCalcOnLoad='0' calcId="1"></calcPr>"#
        ));
        assert_eq!(
            full_calc(&xml).unwrap(),
            xml.replace("fullCalcOnLoad='0'", "fullCalcOnLoad='1'")
        );
        // already set
        let xml = book(&format!(r#"{sheets}<calcPr fullCalcOnLoad="1"/>"#));
        assert_eq!(full_calc(&xml), None);
        // no attributes at all
        let xml = book(&format!(r#"{sheets}<calcPr/>"#));
        assert_eq!(
            full_calc(&xml).unwrap(),
            xml.replace("<calcPr/>", r#"<calcPr fullCalcOnLoad="1"/>"#)
        );
    }

    #[test]
    fn missing_calc_pr_is_inserted_in_schema_order() {
        let sheets = r#"<sheets><sheet name="S" sheetId="1" r:id="rId1"/></sheets>"#;
        let names = r#"<definedNames><definedName name="x">S!$A$1</definedName></definedNames>"#;
        let tail = r#"<oleSize ref="A1"/><extLst/>"#;
        let xml = book(&format!("<bookViews/>{sheets}{names}{tail}"));
        assert_eq!(
            full_calc(&xml).unwrap(),
            book(&format!(
                r#"<bookViews/>{sheets}{names}<calcPr fullCalcOnLoad="1"/>{tail}"#
            ))
        );
        let xml = format!(
            r#"<x:workbook xmlns:x="{MAIN}" xmlns:r="{REL_NS}"><x:sheets/><x:externalReferences><x:externalReference r:id="rId2"/></x:externalReferences><x:pivotCaches/></x:workbook>"#
        );
        assert_eq!(
            full_calc(&xml).unwrap(),
            xml.replace(
                "</x:externalReferences>",
                r#"</x:externalReferences><x:calcPr fullCalcOnLoad="1"/>"#
            )
        );
    }

    #[test]
    fn add_sheet_to_empty_sheets_and_without_rel_prefix() {
        let xml = format!(r#"<workbook xmlns="{MAIN}"><sheets /><calcPr/></workbook>"#);
        let out = parse(&xml).add_sheet(xml.as_bytes(), "N", 1, "rId1");
        let out = String::from_utf8(out).unwrap();
        assert_eq!(
            out,
            xml.replace(
                "<sheets />",
                &format!(r#"<sheets><sheet name="N" sheetId="1" xmlns:r="{REL_NS}" r:id="rId1"/></sheets>"#)
            )
        );
        let b = parse(&out);
        assert_eq!(b.sheets[0].rid, "rId1");
    }
}
