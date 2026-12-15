//! What the edit checks need to know about a stored worksheet: cell
//! formats, shared- and array-formula masters, and table header rows.
//!
//! Gathered with one scan of the worksheet part (values are not decoded)
//! plus its table parts, and kept until the sheet is next written, so
//! checking an edit does not rescan the sheet.

use super::rel_is;
use crate::model::span::Merges;
use crate::model::{CellRef, SharedStrings, Styles};
use crate::package::Package;
use crate::sheet::{FormulaKind, SheetReader, merged_ranges, parse_range};
use crate::xml::{Event, XmlReader, local_name};
use crate::{Error, Limits, Result, Table};
use std::collections::{HashMap, HashSet};

/// Facts about one stored worksheet.
#[derive(Debug, Default)]
pub(super) struct SheetFacts {
    /// Cell formats other than 0.
    styles: HashMap<CellRef, u32>,
    /// Cells whose `s` attribute cannot be read.
    bad_styles: HashSet<CellRef>,
    /// Masters of shared formulas.
    shared_masters: HashSet<CellRef>,
    /// Ranges of array formulas.
    arrays: Vec<(CellRef, CellRef)>,
    /// Header rows of tables (one range per table).
    headers: Vec<(CellRef, CellRef)>,
    /// The full ranges of tables.
    pub(super) tables: Vec<(CellRef, CellRef)>,
    /// Merged ranges.
    pub(super) merges: Merges,
}

fn contains(range: &(CellRef, CellRef), at: CellRef) -> bool {
    (range.0.row..=range.1.row).contains(&at.row) && (range.0.col..=range.1.col).contains(&at.col)
}

impl SheetFacts {
    /// Scans the worksheet part `xml` (named `part` in `pkg`) and the tables
    /// it relates to.
    pub(super) fn gather(
        pkg: &Package,
        part: &str,
        xml: &[u8],
        styles: &Styles,
        limits: &Limits,
    ) -> Result<Self> {
        let mut facts = SheetFacts::default();
        let sst = SharedStrings::empty();
        let mut reader = SheetReader::new(xml, &sst, styles, limits).without_values();
        while let Some(cell) = reader.next() {
            let at = match cell {
                Ok(c) => {
                    if c.style != 0 {
                        facts.styles.insert(c.at, c.style);
                    }
                    c.at
                }
                Err(e) if reader.is_fused() => return Err(e),
                Err(e) => {
                    let at = reader.last_at().ok_or(e)?;
                    facts.bad_styles.insert(at);
                    at
                }
            };
            match reader.last_formula() {
                FormulaKind::SharedMaster => {
                    facts.shared_masters.insert(at);
                }
                FormulaKind::Array(a, b) => facts.arrays.push((a, b)),
                FormulaKind::None | FormulaKind::Plain => {}
            }
        }
        // Merges that cannot be read do not block the sheet's other edits.
        facts.merges = Merges::new(merged_ranges(xml, limits).unwrap_or_default());
        // Each distinct part counts once against the archive's total size bound.
        let mut seen = HashSet::new();
        for rel in pkg.rels(part)?.items {
            if rel.external || !rel_is(&rel.rel_type, "table") {
                continue;
            }
            let target = pkg.checked_target(part, &rel.target)?;
            let Some(table) = pkg.stored_name(&target) else {
                continue;
            };
            if !seen.insert(table) {
                continue;
            }
            let Some(bytes) = pkg.part(table)? else {
                continue;
            };
            // A table part that cannot be read does not block the sheet's
            // other edits: its header row is unknown, so no cell is refused
            // for it (the table is damaged already; Excel repairs it).
            if let Ok(Some(header)) = header_row(&bytes, limits) {
                facts.headers.push(header);
            }
            if let Ok((first, last, _)) = table_extent(&bytes, limits) {
                facts.tables.push((first, last));
            }
        }
        Ok(facts)
    }

    /// The stored format of the cell at `at` (0 when it has none).
    ///
    /// # Errors
    ///
    /// `Corrupt` when the cell's `s` attribute cannot be read.
    pub(super) fn style(&self, at: CellRef) -> Result<u32> {
        if self.bad_styles.contains(&at) {
            return Err(Error::corrupt("the cell's style index is invalid"));
        }
        Ok(self.styles.get(&at).copied().unwrap_or(0))
    }

    /// Why the cells of `range` cannot be merged, if they cannot.
    pub(super) fn merge_refused(&self, range: (CellRef, CellRef)) -> Option<&'static str> {
        let hits = |ranges: &[(CellRef, CellRef)]| {
            ranges
                .iter()
                .any(|r| crate::model::span::overlap(*r, range))
        };
        if hits(&self.tables) {
            return Some("cells of an Excel table cannot be merged");
        }
        if hits(&self.arrays) {
            return Some("cells of an array formula cannot be merged");
        }
        None
    }

    /// Why the value or formula of the cell at `at` cannot be changed yet,
    /// if it cannot.
    pub(super) fn content_edit_refused(&self, at: CellRef) -> Option<&'static str> {
        if self.shared_masters.contains(&at) {
            return Some(
                "overwriting the master cell of a shared formula is not supported yet \
                 (the cells that share it would lose their formula)",
            );
        }
        if self.arrays.iter().any(|r| contains(r, at)) {
            return Some("editing a cell of an array formula is not supported yet");
        }
        if self.headers.iter().any(|r| contains(r, at)) {
            return Some("editing a table header cell is not supported yet");
        }
        None
    }
}

/// The header row range of the table part `xml`: the first
/// `headerRowCount` rows (default 1) of its `ref`. `None` when the table has
/// no header row.
fn header_row(xml: &[u8], limits: &Limits) -> Result<Option<(CellRef, CellRef)>> {
    let (first, last, count) = table_extent(xml, limits)?;
    if count == 0 {
        return Ok(None);
    }
    let bottom = first.row.saturating_add(count - 1).min(last.row);
    Ok(Some((
        first,
        CellRef {
            row: bottom,
            col: last.col,
        },
    )))
}

/// The full ListObject range and its header row count.
fn table_extent(xml: &[u8], limits: &Limits) -> Result<(CellRef, CellRef, u32)> {
    let mut r = XmlReader::new(xml, limits);
    let tag = loop {
        match r.next()? {
            Some(Event::Start(t) | Event::Empty(t)) => break t,
            Some(_) => {}
            None => return Err(Error::corrupt("the table part has no root element")),
        }
    };
    if local_name(tag.name) != b"table" {
        return Err(Error::corrupt("the root element is not <table>"));
    }
    let (mut range, mut count) = (None, 1u32);
    for a in tag.attrs() {
        let (k, v) = a?;
        match k {
            b"ref" => range = Some(v),
            b"headerRowCount" => {
                count = v.trim().parse().map_err(|_| {
                    let shown: String = v.chars().take(32).collect();
                    Error::corrupt(format!("headerRowCount '{shown}' is not a number"))
                })?;
            }
            _ => {}
        }
    }
    let range = range.ok_or_else(|| Error::corrupt("the table has no ref"))?;
    let (first, last) = parse_range(&range).ok_or_else(|| {
        let shown: String = range.chars().take(32).collect();
        Error::corrupt(format!("table ref '{shown}' is not a cell range"))
    })?;
    Ok((first, last, count))
}

/// An append must not extend a filter or ListObject implicitly. Unlike
/// ordinary cell edits, it requires every referenced table to be resolved.
pub(super) fn check_insert(
    pkg: &Package,
    part: &str,
    xml: &[u8],
    limits: &Limits,
    table: &Table,
    row: u32,
) -> Result<()> {
    let check = |first: CellRef, last: CellRef| {
        if (first.row..=last.row + 1).contains(&row) && table.overlaps_columns(first.col, last.col)
        {
            return Err(Error::unsupported(crate::table::INSERT_BLOCKED));
        }
        Ok(())
    };
    let mut parts = HashMap::new();
    let mut reader = XmlReader::new(xml, limits);
    let mut depth = 0usize;
    let mut in_parts = false;
    while let Some(ev) = reader.next()? {
        let (tag, empty) = match ev {
            Event::Start(t) => (t, false),
            Event::Empty(t) => (t, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => continue,
        };
        let name = local_name(tag.name);
        if depth == 1 {
            in_parts = name == b"tableParts";
        }
        match (depth, name) {
            (1, b"autoFilter") => {
                for attr in tag.attrs() {
                    let (k, v) = attr?;
                    if k == b"ref" {
                        let (a, b) = parse_range(&v)
                            .ok_or_else(|| Error::unsupported("invalid autoFilter range"))?;
                        check(a, b)?;
                    }
                }
            }
            (2, b"tablePart") if in_parts => {
                let mut id = None;
                for attr in tag.attrs() {
                    let (k, v) = attr?;
                    if k.ends_with(b":id") && !k.starts_with(b"xmlns:") && id.replace(v).is_some() {
                        return Err(Error::unsupported("ambiguous table part relationship"));
                    }
                }
                let id = id
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| Error::unsupported("missing table part relationship"))?;
                parts.insert(id, None);
                if parts.len() > limits.max_relationships {
                    return Err(Error::unsupported("too many table part relationships"));
                }
            }
            _ => {}
        }
        if !empty {
            depth += 1;
        }
    }
    if parts.is_empty() {
        return Ok(());
    }
    let unresolved = || Error::unsupported("cannot resolve a worksheet table part");
    for rel in pkg.rels(part).map_err(|_| unresolved())?.items {
        if let Some(slot) = parts.get_mut(rel.id.as_str())
            && slot.replace(rel).is_some()
        {
            return Err(unresolved());
        }
    }
    let mut seen = HashSet::new();
    for rel in parts.into_values() {
        let rel = rel.ok_or_else(unresolved)?;
        if rel.external || !rel_is(&rel.rel_type, "table") {
            return Err(unresolved());
        }
        let target = pkg
            .checked_target(part, &rel.target)
            .map_err(|_| unresolved())?;
        let name = pkg.stored_name(&target).ok_or_else(unresolved)?;
        if seen.insert(name) {
            let bytes = pkg
                .part(name)
                .map_err(|_| unresolved())?
                .ok_or_else(unresolved)?;
            let (a, b, _) = table_extent(&bytes, limits).map_err(|_| unresolved())?;
            check(a, b)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_aliases_scanned_once() {
        let mut pkg = Package::new_empty();
        pkg.set_part("xl/t.xml", br#"<table ref="A1:B2"/>"#.to_vec(), None)
            .unwrap();
        let part = "xl/s.xml";
        let mut rels = pkg.rels(part).unwrap();
        for target in ["t.xml", "./T.xml", "/xl/%74.xml"] {
            rels.items.push(crate::package::Relationship {
                id: rels.next_id(),
                target: target.into(),
                external: false,
                rel_type: format!("{}/table", super::super::REL_NS),
            });
        }
        pkg.set_rels(part, &rels).unwrap();
        let facts = SheetFacts::gather(
            &pkg,
            part,
            b"<worksheet><sheetData/></worksheet>",
            &Styles::new_default(),
            &Limits::default(),
        )
        .unwrap();
        assert_eq!(facts.headers.len(), 1);
    }

    fn at(s: &str) -> CellRef {
        s.parse().unwrap()
    }

    #[test]
    fn header_rows_of_tables() {
        let l = Limits::default();
        let ns = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;
        let h = |attrs: &str| header_row(format!("<table {ns} {attrs}/>").as_bytes(), &l);
        assert_eq!(
            h(r#"id="1" ref="B2:D9""#).unwrap(),
            Some((at("B2"), at("D2")))
        );
        assert_eq!(h(r#"ref="B2:D9" headerRowCount="0""#).unwrap(), None);
        assert_eq!(
            h(r#"ref="B2:D9" headerRowCount="2""#).unwrap(),
            Some((at("B2"), at("D3")))
        );
        for bad in [r#"ref="nope""#, "", r#"ref="A1:B2" headerRowCount="x""#] {
            assert!(h(bad).is_err(), "{bad}");
        }
        assert!(header_row(b"<other/>", &l).is_err());
        assert!(header_row(b"", &l).is_err());
    }
}
