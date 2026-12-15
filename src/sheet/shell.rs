//! Sheet-level edits: everything in a worksheet part except its cells.
//!
//! A [`Shell`] holds the part's top-level elements as raw byte chunks, in
//! order, with `<sheetData>` left in the source and only pointed at. Edits
//! replace, add or remove single chunks and collect row attributes;
//! [`Shell::render`] puts the part back together. So a chunk nobody touched
//! comes back byte for byte, and setting a thousand row heights reads the
//! cells once.

use crate::model::span::{Merges, parse_sqref, range_text};
use crate::model::{CellRef, CellValue};
use crate::package::Relationships;
use crate::xml::tree::{Elem, insert_child, is, set_attrs, splice};
use crate::xml::{Event, XmlReader, local_name, raw_attrs, unescape_xml};
use crate::{Error, Limits, Result};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Namespaces of `r:id`, transitional and strict.
pub(crate) const REL_NAMESPACES: [&str; 2] = [
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    "http://purl.oclc.org/ooxml/officeDocument/relationships",
];

/// Namespaces of worksheet elements, transitional and strict.
const MAIN_NAMESPACES: [&str; 2] = [
    "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    "http://purl.oclc.org/ooxml/spreadsheetml/main",
];

/// Children of `<worksheet>` in schema order (CT_Worksheet, §18.3.1.99).
/// `AlternateContent` stands where Excel puts it: around `controls`.
const ORDER: [&str; 40] = [
    "sheetPr",
    "dimension",
    "sheetViews",
    "sheetFormatPr",
    "cols",
    "sheetData",
    "sheetCalcPr",
    "sheetProtection",
    "protectedRanges",
    "scenarios",
    "autoFilter",
    "sortState",
    "dataConsolidate",
    "customSheetViews",
    "mergeCells",
    "phoneticPr",
    "conditionalFormatting",
    "dataValidations",
    "hyperlinks",
    "printOptions",
    "pageMargins",
    "pageSetup",
    "headerFooter",
    "rowBreaks",
    "colBreaks",
    "customProperties",
    "cellWatches",
    "ignoredErrors",
    "smartTags",
    "drawing",
    "legacyDrawing",
    "legacyDrawingHF",
    "drawingHF",
    "picture",
    "oleObjects",
    "AlternateContent",
    "controls",
    "webPublishItems",
    "tableParts",
    "extLst",
];

fn rank(local: &str) -> Option<usize> {
    ORDER.iter().position(|n| *n == local)
}

/// One top-level piece of the part.
#[derive(Debug, Clone)]
struct Chunk {
    /// Local name of the element; empty for the bytes between elements and
    /// for elements of other namespaces.
    local: String,
    /// For `AlternateContent`, the elements its branches hold.
    branches: Vec<String>,
    /// The bytes; for the `<sheetData>` chunk nothing (see [`Shell::data`]).
    raw: Vec<u8>,
}

impl Chunk {
    fn new(local: &str, raw: Vec<u8>) -> Self {
        Chunk {
            local: local.to_owned(),
            branches: Vec::new(),
            raw,
        }
    }

    /// Where the element stands in the schema, if that is known.
    fn rank(&self) -> Option<usize> {
        let inner = self.branches.iter().filter_map(|b| rank(b)).min();
        inner.or_else(|| rank(&self.local))
    }
}

/// What changes on a `<row>`. The outer `None` leaves the attribute alone.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RowEdit {
    /// `Some(None)` returns the row to the default height.
    pub(crate) height: Option<Option<f64>>,
    pub(crate) hidden: Option<bool>,
}

/// A part the sheet refers to that is created or replaced on save.
#[derive(Debug, Clone)]
pub(crate) struct PartEdit {
    /// The stored part, or `None` when it is new.
    pub(crate) part: Option<String>,
    /// The sheet's relationship to it.
    pub(crate) rel_id: String,
    pub(crate) xml: Vec<u8>,
}

/// The sheet-level content of a worksheet part, with pending edits.
#[derive(Debug, Clone)]
pub(crate) struct Shell {
    /// Everything through the root's start tag.
    head: Vec<u8>,
    chunks: Vec<Chunk>,
    /// From the root's end tag on.
    tail: Vec<u8>,
    /// `<sheetData>` in the source.
    data: std::ops::Range<usize>,
    /// Namespace prefix of the root including the colon, or empty.
    pub(crate) prefix: String,
    /// The prefix bound to the relationships namespace on the root.
    rel_prefix: Option<String>,
    rows: BTreeMap<u32, RowEdit>,
    /// The sheet's relationships.
    pub(crate) rels: Relationships,
    pub(crate) comments: Option<PartEdit>,
    pub(crate) vml: Option<PartEdit>,
    /// Cells with a value or formula in the stored sheet, once needed.
    pub(crate) filled: Option<BTreeSet<CellRef>>,
    /// The merged ranges, once needed; dropped when they change.
    pub(crate) merges: Option<Merges>,
    dirty: bool,
}

impl Shell {
    /// Splits a worksheet part.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML, another root element or a missing
    /// `<sheetData>`.
    pub(crate) fn parse(xml: &[u8], rels: Relationships, limits: &Limits) -> Result<Self> {
        let mut r = XmlReader::new(xml, limits);
        let mut depth = 0usize;
        let mut chunks = Vec::new();
        let mut head = Vec::new();
        let mut tail = None;
        let (mut prefix, mut rel_prefix) = (String::new(), None);
        let mut data = None;
        // Start of the bytes not yet in a chunk, and the open child.
        let mut pos = 0usize;
        let mut open: Option<(String, usize)> = None;
        // Prefixes (as `x:`, or empty) bound to the worksheet's namespace.
        let mut main = Vec::new();
        let mut branches = Vec::new();
        while let Some(ev) = r.next()? {
            let done = match ev {
                Event::Start(t) | Event::Empty(t) => {
                    let empty = matches!(ev, Event::Empty(_));
                    if depth == 0 {
                        if !is(t.name, "worksheet") {
                            return Err(Error::corrupt("the root element is not <worksheet>"));
                        }
                        let n = t.name.len() - local_name(t.name).len();
                        prefix = String::from_utf8_lossy(&t.name[..n]).into_owned();
                        main.push(t.name[..n].to_vec());
                        for a in t.attrs() {
                            let (k, v) = a?;
                            if MAIN_NAMESPACES.contains(&&*v) {
                                if k == b"xmlns" {
                                    main.push(Vec::new());
                                } else if let Some(p) = k.strip_prefix(b"xmlns:") {
                                    main.push([p, b":"].concat());
                                }
                            }
                            if let Some(p) = k.strip_prefix(b"xmlns:")
                                && REL_NAMESPACES.contains(&&*v)
                            {
                                rel_prefix = Some(format!("{}:", String::from_utf8_lossy(p)));
                            }
                        }
                        head = xml[..t.end].to_vec();
                        pos = t.end;
                    } else if depth == 1 {
                        let local = local_name(t.name);
                        let p = &t.name[..t.name.len() - local.len()];
                        let mut ours = main.iter().any(|m| m == p);
                        // The element may bind its prefix anew.
                        for a in t.attrs() {
                            let (k, v) = a?;
                            let bound = match k.strip_prefix(b"xmlns") {
                                Some(b"") => p.is_empty(),
                                Some(k) => k.strip_prefix(b":") == p.strip_suffix(b":"),
                                None => false,
                            };
                            if bound {
                                ours = MAIN_NAMESPACES.contains(&&*v);
                            }
                        }
                        let name = if ours || local == b"AlternateContent" {
                            String::from_utf8_lossy(local).into_owned()
                        } else {
                            String::new()
                        };
                        open = Some((name, t.start));
                        branches = Vec::new();
                    } else if depth == 3
                        && open.as_ref().is_some_and(|(n, _)| n == "AlternateContent")
                    {
                        branches.push(String::from_utf8_lossy(local_name(t.name)).into_owned());
                    }
                    if !empty {
                        depth += 1;
                    }
                    if empty && depth == 1 {
                        open.take()
                    } else {
                        None
                    }
                }
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        tail = Some(xml[pos..].to_vec());
                        pos = xml.len();
                    }
                    if depth == 1 { open.take() } else { None }
                }
                _ => None,
            };
            if let Some((local, start)) = done {
                if pos < start {
                    chunks.push(Chunk::new("", xml[pos..start].to_vec()));
                }
                pos = r.position();
                let is_data = local == "sheetData" && data.is_none();
                if is_data {
                    data = Some(start..pos);
                }
                chunks.push(Chunk {
                    raw: if is_data {
                        Vec::new()
                    } else {
                        xml[start..pos].to_vec()
                    },
                    local,
                    branches: std::mem::take(&mut branches),
                });
            }
        }
        let data = data.ok_or_else(|| Error::corrupt("the worksheet has no <sheetData>"))?;
        Ok(Shell {
            head,
            chunks,
            tail: tail.unwrap_or_default(),
            data,
            prefix,
            rel_prefix,
            rows: BTreeMap::new(),
            rels,
            comments: None,
            vml: None,
            filled: None,
            merges: None,
            dirty: false,
        })
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Refuses to edit element `local` when it is inside
    /// `<mc:AlternateContent>`: every branch would have to change.
    ///
    /// # Errors
    ///
    /// `Unsupported`.
    pub(crate) fn guard(&self, local: &str) -> Result<()> {
        if self
            .chunks
            .iter()
            .any(|c| c.branches.iter().any(|b| b == local))
        {
            return Err(Error::unsupported(format!(
                "the sheet has <{local}> in alternate versions (mc:AlternateContent)"
            )));
        }
        Ok(())
    }

    /// Records a change made through a public field.
    pub(crate) fn touch(&mut self) {
        self.dirty = true;
    }

    /// The first element called `local`.
    pub(crate) fn raw(&self, local: &str) -> Option<&[u8]> {
        let c = self.chunks.iter().find(|c| c.local == local)?;
        Some(&c.raw)
    }

    /// Every element called `local`, in order.
    pub(crate) fn raws<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a [u8]> {
        self.chunks
            .iter()
            .filter(move |c| c.local == local)
            .map(|c| c.raw.as_slice())
    }

    /// The first element called `local`, parsed.
    pub(crate) fn elem(&self, local: &str, limits: &Limits) -> Result<Option<Elem>> {
        self.raw(local).map(|r| Elem::parse(r, limits)).transpose()
    }

    /// Replaces the first element called `local`, adds it at its schema
    /// position, or removes it (`None`).
    pub(crate) fn put(&mut self, local: &str, raw: Option<Vec<u8>>) {
        if local == "mergeCells" {
            self.merges = None;
        }
        let at = self.chunks.iter().position(|c| c.local == local);
        match (at, raw) {
            (Some(i), Some(raw)) => self.chunks[i].raw = raw,
            (Some(i), None) => {
                self.chunks.remove(i);
            }
            (None, Some(raw)) => self.add(local, raw),
            (None, None) => return,
        }
        self.dirty = true;
    }

    /// Adds an element called `local` after those of the same name, at its
    /// schema position.
    pub(crate) fn add(&mut self, local: &str, raw: Vec<u8>) {
        let mine = rank(local).unwrap_or(usize::MAX);
        let at = self
            .chunks
            .iter()
            .position(|c| c.rank().is_some_and(|r| r > mine))
            .unwrap_or(self.chunks.len());
        self.chunks.insert(at, Chunk::new(local, raw));
        self.dirty = true;
    }

    /// Removes every element called `local`.
    pub(crate) fn remove_all(&mut self, local: &str) {
        self.chunks.retain(|c| c.local != local);
        self.dirty = true;
    }

    /// Sets attributes on element `local`, creating it (with its missing
    /// attributes) when there is none.
    pub(crate) fn set_attrs(
        &mut self,
        local: &str,
        sets: &[(&str, Option<String>)],
        limits: &Limits,
    ) -> Result<()> {
        self.guard(local)?;
        let raw = match self.raw(local) {
            Some(raw) => set_attrs(raw, 0, sets, limits)?,
            None if sets.iter().all(|(_, v)| v.is_none()) => return Ok(()),
            None => set_attrs(
                format!("<{}{local}/>", self.prefix).as_bytes(),
                0,
                sets,
                limits,
            )?,
        };
        // An element left without attributes or content says nothing.
        let e = Elem::parse(&raw, limits)?;
        let blank = e.attrs.is_empty() && e.children.is_empty();
        self.put(local, (!blank).then_some(raw));
        Ok(())
    }

    /// Sets child `local` of element `parent` (created when missing) to
    /// `xml`, or removes it; `order` lists the parent's children in schema
    /// order.
    pub(crate) fn set_child(
        &mut self,
        parent: &str,
        local: &str,
        xml: Option<&str>,
        order: &[&str],
        limits: &Limits,
    ) -> Result<()> {
        self.guard(parent)?;
        let mut raw = match (self.raw(parent), xml) {
            (Some(r), _) => r.to_vec(),
            (None, Some(_)) => format!("<{}{parent}/>", self.prefix).into_bytes(),
            (None, None) => return Ok(()),
        };
        let e = Elem::parse(&raw, limits)?;
        if let Some(old) = e.child(local) {
            raw = splice(&raw, old.start, old.end, b"");
        }
        if let Some(xml) = xml {
            let e = Elem::parse(&raw, limits)?;
            let mine = order.iter().position(|n| *n == local);
            raw = insert_child(&raw, &e, xml.as_bytes(), |n| {
                order.iter().position(|o| *o == n) > mine
            });
        }
        let e = Elem::parse(&raw, limits)?;
        let blank = e.attrs.is_empty() && e.children.is_empty();
        self.put(parent, (!blank).then_some(raw));
        Ok(())
    }

    /// ` {prefix}:id="{id}"`, declaring the prefix when the root does not.
    pub(crate) fn rel_attr(&self, id: &str) -> String {
        let id = crate::xml::escape_attr(id);
        match &self.rel_prefix {
            Some(p) => format!(r#" {p}id="{id}""#),
            None => format!(r#" xmlns:r="{}" r:id="{id}""#, REL_NAMESPACES[0]),
        }
    }

    /// The relationship id `e` carries (`r:id`, under any prefix).
    pub(crate) fn rel_id(e: &Elem) -> Option<&str> {
        e.attrs
            .iter()
            .find(|(k, _)| k.ends_with(":id") && !k.starts_with("xmlns:"))
            .map(|(_, v)| v.as_str())
    }

    /// Whether an element of the sheet names relationship `id`.
    pub(crate) fn names_rel(&self, id: &str) -> bool {
        let quoted = [format!("\"{id}\""), format!("'{id}'")];
        self.chunks.iter().any(|c| {
            let plain = quoted
                .iter()
                .any(|q| c.raw.windows(q.len()).any(|w| w == q.as_bytes()));
            // The id may be written with character references.
            plain || (c.raw.contains(&b'&') && has_attr_value(&c.raw, id).unwrap_or(true))
        })
    }

    /// Two ids that no relationship has. One the sheet names without having
    /// the relationship is taken too: reusing it would give that element our
    /// target.
    ///
    /// # Errors
    ///
    /// `Corrupt` when an attribute cannot be read: it may name any id.
    pub(crate) fn fresh_rel_ids(&self) -> Result<[String; 2]> {
        let mut taken: HashSet<String> = self.rels.items.iter().map(|r| r.id.clone()).collect();
        for c in self.chunks.iter().filter(|c| c.raw.contains(&b'<')) {
            each_attr(&c.raw, |v| {
                if v.starts_with("rId") {
                    taken.insert(v.to_owned());
                }
            })?;
        }
        let mut free = (self.rels.items.len() + 1..)
            .map(|n| format!("rId{n}"))
            .filter(|id| !taken.contains(id));
        let mut next = || free.next().unwrap_or_default();
        Ok([next(), next()])
    }

    /// Drops relationship `id` unless an element still names it.
    pub(crate) fn release_rel(&mut self, id: &str) {
        if !self.names_rel(id) {
            self.rels.items.retain(|r| r.id != id);
        }
    }

    pub(crate) fn row_mut(&mut self, row0: u32) -> &mut RowEdit {
        self.dirty = true;
        self.rows.entry(row0).or_default()
    }

    /// The part with every edit applied. `src` is what [`parse`](Self::parse)
    /// was given.
    pub(crate) fn render(&self, src: &[u8], limits: &Limits) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(src.len() + 1024);
        out.extend_from_slice(&self.head);
        let mut data_done = false;
        for c in &self.chunks {
            if c.local == "sheetData" && !data_done {
                data_done = true;
                let data = src.get(self.data.clone()).unwrap_or_default();
                if self.rows.is_empty() {
                    out.extend_from_slice(data);
                } else {
                    patch_rows(data, &self.rows, &self.prefix, limits, &mut out)?;
                }
            } else {
                out.extend_from_slice(&c.raw);
            }
        }
        out.extend_from_slice(&self.tail);
        Ok(out)
    }
}

/// Whether an attribute in the fragment `xml` has the value `value`.
fn has_attr_value(xml: &[u8], value: &str) -> Result<bool> {
    let mut found = false;
    each_attr(xml, |v| found |= v == value)?;
    Ok(found)
}

/// Calls `f` with every attribute value in the fragment `xml`.
fn each_attr(xml: &[u8], mut f: impl FnMut(&str)) -> Result<()> {
    let limits = Limits::default();
    let mut r = XmlReader::new(xml, &limits);
    while let Some(ev) = r.next()? {
        if let Event::Start(t) | Event::Empty(t) = ev {
            for a in t.attrs() {
                f(&a?.1);
            }
        }
    }
    Ok(())
}

/// Copies `<sheetData>` to `out` with row attributes changed. Rows that do
/// not exist are added, unless the edit only restores a default.
fn patch_rows(
    data: &[u8],
    edits: &BTreeMap<u32, RowEdit>,
    prefix: &str,
    limits: &Limits,
    out: &mut Vec<u8>,
) -> Result<()> {
    let sets = |e: &RowEdit| {
        let mut sets = Vec::new();
        if let Some(h) = e.height {
            sets.push(("ht", h.map(|h| h.to_string())));
            sets.push(("customHeight", h.map(|_| "1".to_owned())));
        }
        if let Some(hidden) = e.hidden {
            sets.push(("hidden", hidden.then(|| "1".to_owned())));
        }
        sets
    };
    // First pass: the rows there are, to know which ones to add.
    let existing: HashSet<u32> = row_tags(data, limits)?.into_iter().map(|r| r.0).collect();
    let mut added: std::collections::VecDeque<(u32, Vec<u8>)> = edits
        .iter()
        .filter(|(n, e)| !existing.contains(n) && sets(e).iter().any(|s| s.1.is_some()))
        .map(|(n, e)| {
            let raw = format!(r#"<{prefix}row r="{}"/>"#, u64::from(*n) + 1);
            Ok((*n, set_attrs(raw.as_bytes(), 0, &sets(e), limits)?))
        })
        .collect::<Result<_>>()?;
    let mut pos = 0;
    let mut seen = HashSet::new();
    for (row, start, end) in row_tags(data, limits)? {
        while added.front().is_some_and(|(n, _)| *n < row) {
            if let Some((_, raw)) = added.pop_front() {
                out.extend_from_slice(&data[pos..start]);
                pos = start;
                out.extend_from_slice(&raw);
            }
        }
        let Some(e) = edits.get(&row).filter(|_| seen.insert(row)) else {
            continue;
        };
        out.extend_from_slice(&data[pos..start]);
        out.extend_from_slice(&set_attrs(&data[start..end], 0, &sets(e), limits)?);
        pos = end;
    }
    let mut rest = Vec::new();
    for (_, raw) in added {
        rest.extend_from_slice(&raw);
    }
    if rest.is_empty() {
        out.extend_from_slice(&data[pos..]);
        return Ok(());
    }
    // What is left goes before the end tag (or opens an empty element).
    let mut r = XmlReader::new(data, limits);
    if let Some(Event::Empty(t)) = r.next()? {
        out.extend_from_slice(&data[..t.end - 2]);
        out.push(b'>');
        out.extend_from_slice(&rest);
        out.extend_from_slice(b"</");
        out.extend_from_slice(t.name);
        out.push(b'>');
        return Ok(());
    }
    let close = data
        .windows(2)
        .rposition(|w| w == b"</")
        .ok_or_else(|| Error::corrupt("<sheetData> is not closed"))?;
    out.extend_from_slice(&data[pos..close]);
    out.extend_from_slice(&rest);
    out.extend_from_slice(&data[close..]);
    Ok(())
}

/// The 0-based number and start tag range of each `<row>` in document
/// order. A row without `r` follows the one before it.
fn row_tags(data: &[u8], limits: &Limits) -> Result<Vec<(u32, usize, usize)>> {
    let mut r = XmlReader::new(data, limits);
    let mut depth = 0usize;
    let mut out = Vec::new();
    let mut last = 0u32;
    while let Some(ev) = r.next()? {
        let (t, empty) = match ev {
            Event::Start(t) => (t, false),
            Event::Empty(t) => (t, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => continue,
        };
        if depth == 1 && is(t.name, "row") {
            let attrs = raw_attrs(&t)?;
            let n = match attrs.iter().find(|a| a.name == b"r") {
                Some(a) => unescape_xml(&data[a.value.clone()])?
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=crate::model::MAX_ROWS).contains(n))
                    .ok_or_else(|| Error::corrupt("a row number is invalid"))?,
                None => last.saturating_add(1),
            };
            last = n;
            out.push((n - 1, t.start, t.end));
        }
        if !empty {
            depth += 1;
        }
    }
    Ok(out)
}

/// The `<row>` attributes of a sheet, for the reading side: number, height
/// when set by hand, hidden.
pub(crate) fn row_infos(xml: &[u8], limits: &Limits) -> Result<Vec<(u32, Option<f64>, bool)>> {
    let shell = Shell::parse(xml, Relationships::default(), limits)?;
    let data = &xml[shell.data];
    let mut out = Vec::new();
    for (row, start, end) in row_tags(data, limits)? {
        // The start tag alone is not a document; close it.
        let mut raw = data[start..end].to_vec();
        if !raw.ends_with(b"/>") {
            raw.truncate(raw.len() - 1);
            raw.extend_from_slice(b"/>");
        }
        let e = Elem::parse(&raw, limits)?;
        let height = e
            .num::<f64>("ht")
            .filter(|h| h.is_finite() && e.flag("customHeight") == Some(true));
        let hidden = e.flag("hidden") == Some(true);
        if height.is_some() || hidden {
            out.push((row, height, hidden));
        }
    }
    Ok(out)
}

/// `(ranges, element)` of each child of `list` with a `sqref`.
pub(crate) fn sqref(e: &Elem) -> Result<Vec<(CellRef, CellRef)>> {
    e.attr("sqref")
        .and_then(parse_sqref)
        .ok_or_else(|| Error::corrupt(format!("<{:.40}> has no valid sqref", e.name)))
}

/// `sqref` text.
pub(crate) fn sqref_text(ranges: &[(CellRef, CellRef)]) -> String {
    let parts: Vec<_> = ranges.iter().map(|r| range_text(*r)).collect();
    parts.join(" ")
}

/// Whether a cell with this value and formula holds something.
pub(crate) fn is_filled(value: &CellValue, formula: bool) -> bool {
    formula || *value != CellValue::Empty
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = "<?xml version=\"1.0\"?>\n<x:worksheet xmlns:x=\"m\">\n <x:sheetViews/>\n\
        <x:sheetData><x:row r=\"2\" spans='1:1'><x:c r=\"A2\"/></x:row><x:row/><x:row r=\"6\"/></x:sheetData>\
        <!-- c --><x:pageMargins left=\"1\"/><x:tableParts/>\n</x:worksheet>\n";

    fn shell(src: &str) -> Shell {
        Shell::parse(src.as_bytes(), Relationships::default(), &Limits::default()).unwrap()
    }

    fn render(s: &Shell, src: &str) -> String {
        String::from_utf8(s.render(src.as_bytes(), &Limits::default()).unwrap()).unwrap()
    }

    #[test]
    fn untouched_shell_renders_the_same_bytes() {
        assert_eq!(render(&shell(SRC), SRC), SRC);
    }

    #[test]
    fn elements_go_to_their_schema_position() {
        let mut s = shell(SRC);
        s.put("mergeCells", Some(b"<M/>".to_vec()));
        s.put("cols", Some(b"<C/>".to_vec()));
        s.put("legacyDrawing", Some(b"<L/>".to_vec()));
        s.put("extLst", Some(b"<E/>".to_vec()));
        let out = render(&s, SRC);
        let order: Vec<_> = [
            "sheetViews",
            "<C/>",
            "sheetData>",
            "<M/>",
            "pageMargins",
            "<L/>",
            "tableParts",
            "<E/>",
        ]
        .iter()
        .map(|n| out.find(n).unwrap())
        .collect();
        assert!(order.is_sorted(), "{out}");
        s.put("mergeCells", None);
        s.put("cols", None);
        s.put("legacyDrawing", None);
        s.put("extLst", None);
        assert_eq!(render(&s, SRC), SRC);
    }

    #[test]
    fn rows_are_patched_and_added_in_order() {
        let mut s = shell(SRC);
        for (row, h) in [(0, 10.0), (1, 20.5), (2, 30.0), (3, 40.0), (8, 50.0)] {
            s.row_mut(row).height = Some(Some(h));
        }
        s.row_mut(5).hidden = Some(true);
        s.row_mut(7).hidden = Some(false); // nothing to write
        let out = render(&s, SRC);
        let data = &out[out.find("<x:sheetData>").unwrap()..out.find("</x:sheetData>").unwrap()];
        assert_eq!(
            data,
            concat!(
                r#"<x:sheetData><x:row r="1" ht="10" customHeight="1"/>"#,
                r#"<x:row r="2" spans='1:1' ht="20.5" customHeight="1"><x:c r="A2"/></x:row>"#,
                r#"<x:row ht="30" customHeight="1"/>"#,
                r#"<x:row r="4" ht="40" customHeight="1"/><x:row r="6" hidden="1"/>"#,
                r#"<x:row r="9" ht="50" customHeight="1"/>"#,
            )
        );
        assert_eq!(
            row_infos(out.as_bytes(), &Limits::default()).unwrap(),
            [
                (0, Some(10.0), false),
                (1, Some(20.5), false),
                (2, Some(30.0), false),
                (3, Some(40.0), false),
                (5, None, true),
                (8, Some(50.0), false),
            ]
        );
        let empty = "<worksheet><sheetData/></worksheet>";
        let mut s = shell(empty);
        s.row_mut(1).hidden = Some(true);
        assert_eq!(
            render(&s, empty),
            r#"<worksheet><sheetData><row r="2" hidden="1"/></sheetData></worksheet>"#
        );
    }

    #[test]
    fn broken_sheets_are_errors() {
        let parse = |s: &str| {
            Shell::parse(s.as_bytes(), Relationships::default(), &Limits::default()).is_err()
        };
        for bad in [
            "",
            "<worksheet/>",
            "<other><sheetData/></other>",
            "<worksheet><sheetData>",
        ] {
            assert!(parse(bad), "{bad}");
        }
        let src = r#"<worksheet><sheetData><row r="0"/></sheetData></worksheet>"#;
        let mut s = shell(src);
        s.row_mut(0).hidden = Some(true);
        assert!(s.render(src.as_bytes(), &Limits::default()).is_err());
    }
}
