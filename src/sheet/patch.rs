//! Lossless cell-level patching of a worksheet part (ECMA-376 Part 1 §18.3.1).
//!
//! [`apply`] copies the original bytes verbatim and splices in only what the
//! edits change: edited `<c>` elements, new `<row>`/`<c>` elements, the
//! `spans` of an edited row and the `ref` of `<dimension>`. Rules:
//!
//! * An edited cell keeps every attribute except `t` and `s`, in order and
//!   with its raw bytes; `s` changes only when a style is given; `r` is added
//!   when the cell had none. When its value or formula changes (or is
//!   cleared), `cm` and `vm` (cell and value metadata, such as a dynamic
//!   array or a linked data type) are dropped too: they describe the old
//!   content. A style-only edit keeps them. Its `<v>`, `<f>` and `<is>` children are
//!   replaced; any other child (such as `extLst`) is kept, raw, after them.
//! * A value is written without `t` (numbers, dates), as `t="s"` with a
//!   shared-string index (text), `t="b"` or `t="e"`. A formula is written as
//!   `<f>` with no cached `<v>`. `Clear` keeps the cell (and its style) with
//!   no value; clearing a cell that does not exist adds nothing.
//! * Overwriting the master of a shared formula (`<f t="shared" ref=..>`) is
//!   `Unsupported`; overwriting a dependent just drops its `<f>`. Changing
//!   the value or formula of any cell inside an array formula's range
//!   (`<f t="array" ref=..>`, master included) is `Unsupported`. Style-only
//!   edits are allowed on all of them. (The workbook API refuses these edits
//!   when they are made; this is the backstop.)
//! * A new row goes before the first existing row, in document order, whose
//!   number is greater (at the end of `<sheetData>` if none); a new cell
//!   likewise within its row. With sorted input that is the sorted position.
//!   A row or cell that appears twice (malformed) is edited at its first
//!   occurrence only.
//! * New elements use the prefix of `<sheetData>` (`x:` documents stay
//!   consistent). A row's `spans="a:b"` is widened to cover new cells; other
//!   forms are left alone. `<dimension ref>` grows to cover every edit except
//!   `Clear` and never shrinks; a missing `<dimension>` is not added.
//!
//! To know which rows and cells already exist when the source is unsorted, the
//! part is read twice: a scan (which also performs every check, so a failing
//! patch leaves the shared strings untouched) and the writing pass.

use super::read::{FormulaKind, formula_kind};
use crate::model::{CellRef, CellValue, SharedStrings};
use crate::xml::{
    Event, RawAttr, Tag, XmlReader, encode_ooxml_x, escape_text, local_name, raw_attrs,
    unescape_xml,
};
use crate::{Error, Limits, Result};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ops::Range;

/// Number of rows in a worksheet; the last row number.
const MAX_ROW: u32 = 1_048_576;
/// Number of columns in a worksheet.
const MAX_COL: u32 = 16_384;

/// One change to one cell.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CellEdit {
    /// Writes a value; `style: Some` replaces the cell format, `None` keeps it.
    /// `CellValue::Empty` behaves like `Clear` plus the style.
    Set {
        value: CellValue,
        style: Option<u32>,
    },
    /// Writes a formula (a leading `=` is optional) without a cached value.
    Formula { text: String, style: Option<u32> },
    /// Removes the value and formula, keeping the cell format.
    Clear,
    /// Changes only the cell format.
    Style(u32),
}

/// Applies `edits` to the worksheet part `xml` and returns the new part.
/// Text values are added to `sst` (only once the patch is known to succeed).
///
/// # Errors
///
/// `InvalidInput` for a non-finite number or an empty formula; `Unsupported`
/// when overwriting a shared-formula master; `Corrupt` for malformed XML, a
/// root other than `<worksheet>`, a missing `<sheetData>` or bad row/cell
/// positions; `LimitExceeded` past `limits.max_xml_depth`. Cell-level errors
/// carry the cell as context.
pub(crate) fn apply(
    xml: &[u8],
    edits: &BTreeMap<CellRef, CellEdit>,
    sst: &mut SharedStrings,
    limits: &Limits,
) -> Result<Vec<u8>> {
    let mut plan = BTreeMap::new();
    for (&at, edit) in edits {
        CellRef::new(at.row, at.col)?;
        let p = prepare(edit).map_err(|e| e.context(format!("cell {at}")))?;
        plan.insert(at, p);
    }
    let mut scan = Patcher::new(xml, &plan, limits, None);
    scan.run()?;
    for (at, p) in &plan {
        let content = !matches!(p.content, Content::KeepChildren);
        if content && scan.arrays.iter().any(|r| in_range(r, *at)) {
            return Err(Error::unsupported(
                "editing a cell of an array formula is not supported yet",
            )
            .context(format!("cell {at}")));
        }
    }
    let mut write = Patcher::new(xml, &plan, limits, Some(sst));
    write.start_writing(scan.existing_rows, scan.existing_cells);
    write.run()?;
    Ok(write.out.unwrap_or_default())
}

/// What an edited cell's content becomes.
enum Content {
    /// A `<v>` with this text, and this `t` (none for numbers).
    Value { t: Option<&'static str>, v: String },
    /// Text, interned as a shared string when written.
    Text(String),
    /// Formula text without the leading `=`.
    Formula(String),
    /// No value.
    Nothing,
    /// Style-only edit: the children stay as they are.
    KeepChildren,
}

struct Prepared {
    content: Content,
    style: Option<u32>,
    /// Clearing an unstyled cell must not create it.
    creates: bool,
}

fn prepare(edit: &CellEdit) -> Result<Prepared> {
    let number = |n: f64| {
        if n.is_finite() {
            Ok(Content::Value {
                t: None,
                v: format!("{n}"),
            })
        } else {
            Err(Error::invalid_input(format!("{n} is not a finite number")))
        }
    };
    let (content, style) = match edit {
        CellEdit::Set { value, style } => {
            let content = match value {
                CellValue::Empty => Content::Nothing,
                CellValue::Number(n) | CellValue::DateTime(n) => number(*n)?,
                CellValue::Text(s) => Content::Text(s.clone()),
                CellValue::Bool(b) => Content::Value {
                    t: Some("b"),
                    v: if *b { "1" } else { "0" }.to_owned(),
                },
                CellValue::Error(e) => Content::Value {
                    t: Some("e"),
                    v: e.as_str().to_owned(),
                },
            };
            (content, *style)
        }
        CellEdit::Formula { text, style } => {
            let f = text.strip_prefix('=').unwrap_or(text);
            if f.trim().is_empty() {
                return Err(Error::invalid_input("empty formula"));
            }
            (Content::Formula(f.to_owned()), *style)
        }
        CellEdit::Clear => (Content::Nothing, None),
        CellEdit::Style(s) => (Content::KeepChildren, Some(*s)),
    };
    Ok(Prepared {
        content,
        style,
        creates: !matches!(
            edit,
            CellEdit::Clear
                | CellEdit::Set {
                    value: CellValue::Empty,
                    style: None
                }
        ),
    })
}

/// A child element of a cell: its local name and absolute byte range.
type Child<'a> = (&'a [u8], Range<usize>);

/// The original `<c>` being replaced.
struct Existing<'t, 'a> {
    tag: &'t Tag<'a>,
    attrs: &'t [RawAttr<'a>],
    children: &'t [Child<'a>],
    empty: bool,
    /// Offset just past the cell's end.
    end: usize,
}

/// One pass over the part. Without `out` it only scans: it records which
/// edited rows and cells exist and performs every check.
struct Patcher<'a, 'p, 's> {
    src: &'a [u8],
    xml: XmlReader<'a>,
    plan: &'p BTreeMap<CellRef, Prepared>,
    out: Option<Vec<u8>>,
    sst: Option<&'s mut SharedStrings>,
    /// Source bytes before this offset have been dealt with.
    copied: usize,
    /// 0-based rows and cells with edits that exist in the source.
    existing_rows: HashSet<u32>,
    existing_cells: HashSet<CellRef>,
    /// Edited rows and cells met so far in this pass (first occurrence wins).
    seen_rows: HashSet<u32>,
    seen_cells: HashSet<CellRef>,
    /// New rows not written yet, ascending.
    pending_rows: VecDeque<u32>,
    /// New cells of the current row not written yet, ascending.
    pending_cells: VecDeque<CellRef>,
    /// Prefix of `<sheetData>` including the colon, or empty.
    prefix: Vec<u8>,
    /// Range covering every edit that creates a cell.
    dims: Option<(CellRef, CellRef)>,
    /// 1-based number of the current row.
    row: u32,
    /// 0-based column of the next cell without an `r` attribute.
    next_col: u32,
    /// Ranges of the array formulas met (scan only).
    arrays: Vec<(CellRef, CellRef)>,
}

impl<'a, 'p, 's> Patcher<'a, 'p, 's> {
    fn new(
        src: &'a [u8],
        plan: &'p BTreeMap<CellRef, Prepared>,
        limits: &Limits,
        sst: Option<&'s mut SharedStrings>,
    ) -> Self {
        let dims = plan
            .iter()
            .filter(|(_, p)| p.creates)
            .map(|(&at, _)| (at, at))
            .reduce(union);
        Patcher {
            src,
            xml: XmlReader::new(src, limits),
            plan,
            out: None,
            sst,
            copied: 0,
            existing_rows: HashSet::new(),
            existing_cells: HashSet::new(),
            seen_rows: HashSet::new(),
            seen_cells: HashSet::new(),
            pending_rows: VecDeque::new(),
            pending_cells: VecDeque::new(),
            prefix: Vec::new(),
            dims,
            row: 0,
            next_col: 0,
            arrays: Vec::new(),
        }
    }

    /// Turns this pass into the writing pass, given what the scan found.
    fn start_writing(&mut self, rows: HashSet<u32>, cells: HashSet<CellRef>) {
        let mut pending: Vec<u32> = Vec::new();
        for (at, _) in self.plan.iter().filter(|(_, p)| p.creates) {
            if !rows.contains(&at.row) && pending.last() != Some(&at.row) {
                pending.push(at.row);
            }
        }
        self.pending_rows = pending.into();
        self.existing_rows = rows;
        self.existing_cells = cells;
        self.out = Some(Vec::with_capacity(self.src.len() + 256));
    }

    fn writing(&self) -> bool {
        self.out.is_some()
    }

    fn emit(&mut self, bytes: &[u8]) {
        if let Some(out) = &mut self.out {
            out.extend_from_slice(bytes);
        }
    }

    /// Copies the source up to `pos`.
    fn copy_to(&mut self, pos: usize) {
        if pos > self.copied {
            if let Some(out) = &mut self.out {
                out.extend_from_slice(&self.src[self.copied..pos]);
            }
            self.copied = pos;
        }
    }

    fn run(&mut self) -> Result<()> {
        let mut depth = 0usize;
        let mut found = false;
        let mut dimension_seen = false;
        while let Some(ev) = self.xml.next()? {
            let (tag, empty) = match ev {
                Event::Start(t) => (t, false),
                Event::Empty(t) => (t, true),
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                _ => continue,
            };
            if depth == 0 && local_name(tag.name) != b"worksheet" {
                return Err(Error::corrupt("the root element is not <worksheet>"));
            }
            if depth == 1 {
                match local_name(tag.name) {
                    b"sheetData" if !found => {
                        found = true;
                        let prefix_len = tag.name.len() - b"sheetData".len();
                        self.prefix = tag.name[..prefix_len].to_vec();
                        self.sheet_data(&tag, empty)?;
                        continue;
                    }
                    b"dimension" if !dimension_seen => {
                        dimension_seen = true;
                        self.dimension(&tag)?;
                    }
                    _ => {}
                }
            }
            if !empty {
                depth += 1;
            }
        }
        if !found {
            return Err(Error::corrupt("the worksheet has no <sheetData>"));
        }
        self.copy_to(self.src.len());
        Ok(())
    }

    /// Widens `<dimension ref>` to cover the edits.
    fn dimension(&mut self, tag: &Tag<'a>) -> Result<()> {
        let Some(edits) = self.dims.filter(|_| self.writing()) else {
            return Ok(());
        };
        let attrs = raw_attrs(tag)?;
        let Some(a) = attrs.iter().find(|a| a.name == b"ref") else {
            return Ok(());
        };
        let value = unescape_xml(&self.src[a.value.clone()])?;
        let Some(old) = parse_range(&value) else {
            return Ok(());
        };
        let new = union(old, edits);
        if new == old {
            return Ok(());
        }
        let text = if new.0 == new.1 {
            new.0.to_string()
        } else {
            format!("{}:{}", new.0, new.1)
        };
        self.copy_to(a.value.start);
        self.emit(text.as_bytes());
        self.copied = a.value.end;
        Ok(())
    }

    /// Handles `<sheetData>` through its end tag.
    fn sheet_data(&mut self, tag: &Tag<'a>, empty: bool) -> Result<()> {
        if empty {
            if self.writing() && !self.pending_rows.is_empty() {
                self.copy_to(tag.start);
                self.emit(&self.src[tag.start..tag.end.saturating_sub(2)]);
                self.emit(b">");
                self.flush_rows(None)?;
                self.emit(b"</");
                self.emit(tag.name);
                self.emit(b">");
                self.copied = tag.end;
            }
            return Ok(());
        }
        loop {
            let before = self.xml.position();
            match self.xml.next()? {
                Some(Event::Start(t)) if local_name(t.name) == b"row" => self.row(&t, false)?,
                Some(Event::Empty(t)) if local_name(t.name) == b"row" => self.row(&t, true)?,
                Some(Event::Start(_)) => self.skip()?,
                Some(Event::End(_)) => {
                    self.copy_to(before);
                    self.flush_rows(None)?;
                    return Ok(());
                }
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
    }

    /// The edits of a 0-based row, by column.
    fn row_edits(&self, row0: u32) -> std::collections::btree_map::Range<'p, CellRef, Prepared> {
        let plan: &'p BTreeMap<CellRef, Prepared> = self.plan;
        plan.range(
            CellRef { row: row0, col: 0 }..=CellRef {
                row: row0,
                col: u16::MAX,
            },
        )
    }

    /// Handles one `<row>` (through its end tag unless `empty`).
    fn row(&mut self, tag: &Tag<'a>, empty: bool) -> Result<()> {
        let attrs = raw_attrs(tag)?;
        let n = match attrs.iter().find(|a| a.name == b"r") {
            Some(a) => {
                let v = unescape_xml(&self.src[a.value.clone()])?;
                v.trim().parse::<u32>().map_err(|_| {
                    Error::corrupt(format!("row number '{}' is not a number", shown(&v)))
                })?
            }
            None => self.row.saturating_add(1),
        };
        if n == 0 || n > MAX_ROW {
            return Err(Error::corrupt(format!(
                "row {n} is outside the worksheet (rows 1 to {MAX_ROW})"
            )));
        }
        self.row = n;
        self.next_col = 0;
        let row0 = n - 1;
        self.copy_to(tag.start);
        self.flush_rows(Some(row0))?;
        if self.row_edits(row0).next().is_none() || !self.seen_rows.insert(row0) {
            return if empty { Ok(()) } else { self.skip() };
        }
        self.existing_rows.insert(row0);
        if self.writing() {
            self.pending_cells = self
                .row_edits(row0)
                .filter(|(at, p)| p.creates && !self.existing_cells.contains(at))
                .map(|(at, _)| *at)
                .collect();
        }
        let spans = self.widened_spans(&attrs, row0)?;
        if empty {
            if self.pending_cells.is_empty() {
                return Ok(());
            }
            let open_end = tag.end.saturating_sub(2);
            match spans {
                Some((range, text)) => {
                    self.emit(&self.src[tag.start..range.start]);
                    self.emit(text.as_bytes());
                    self.emit(&self.src[range.end..open_end]);
                }
                None => self.emit(&self.src[tag.start..open_end]),
            }
            self.emit(b">");
            self.flush_cells(None);
            self.emit(b"</");
            self.emit(tag.name);
            self.emit(b">");
            self.copied = tag.end;
            return Ok(());
        }
        if let Some((range, text)) = spans {
            self.copy_to(range.start);
            self.emit(text.as_bytes());
            self.copied = range.end;
        }
        self.row_cells()
    }

    /// The `spans` value range and its widened text, when it must change.
    fn widened_spans(
        &self,
        attrs: &[RawAttr<'a>],
        row0: u32,
    ) -> Result<Option<(Range<usize>, String)>> {
        if !self.writing() {
            return Ok(None);
        }
        let Some(a) = attrs.iter().find(|a| a.name == b"spans") else {
            return Ok(None);
        };
        let Some((lo, hi)) = self
            .row_edits(row0)
            .filter(|(_, p)| p.creates)
            .map(|(at, _)| u32::from(at.col) + 1)
            .fold(None, |acc: Option<(u32, u32)>, c| {
                Some(acc.map_or((c, c), |(lo, hi)| (lo.min(c), hi.max(c))))
            })
        else {
            return Ok(None);
        };
        let v = unescape_xml(&self.src[a.value.clone()])?;
        let Some((a0, b0)) = v
            .trim()
            .split_once(':')
            .and_then(|(x, y)| Some((x.parse::<u32>().ok()?, y.parse::<u32>().ok()?)))
        else {
            return Ok(None);
        };
        let (a1, b1) = (a0.min(lo), b0.max(hi));
        if (a1, b1) == (a0, b0) {
            return Ok(None);
        }
        Ok(Some((a.value.clone(), format!("{a1}:{b1}"))))
    }

    /// Handles the cells of an edited row through `</row>`.
    fn row_cells(&mut self) -> Result<()> {
        loop {
            let before = self.xml.position();
            match self.xml.next()? {
                Some(Event::Start(t)) if local_name(t.name) == b"c" => self.cell(&t, false)?,
                Some(Event::Empty(t)) if local_name(t.name) == b"c" => self.cell(&t, true)?,
                Some(Event::Start(t)) if local_name(t.name) == b"extLst" => {
                    self.copy_to(t.start);
                    self.flush_cells(None);
                    self.skip()?;
                }
                Some(Event::Empty(t)) if local_name(t.name) == b"extLst" => {
                    self.copy_to(t.start);
                    self.flush_cells(None);
                }
                Some(Event::Start(_)) => self.skip()?,
                Some(Event::End(_)) => {
                    self.copy_to(before);
                    self.flush_cells(None);
                    return Ok(());
                }
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
    }

    /// The position of a cell in the current row.
    fn locate(&mut self, attrs: &[RawAttr<'a>]) -> Result<CellRef> {
        let row0 = self.row - 1;
        let at = match attrs.iter().find(|a| a.name == b"r") {
            Some(a) => {
                let r = unescape_xml(&self.src[a.value.clone()])?;
                let at: CellRef = r.trim().parse().map_err(|_| {
                    Error::corrupt(format!(
                        "cell reference '{}' in row {} is invalid",
                        shown(&r),
                        self.row
                    ))
                })?;
                if at.row != row0 {
                    return Err(Error::corrupt(format!(
                        "cell {at} is inside row {}",
                        self.row
                    )));
                }
                at
            }
            None => {
                let col = u16::try_from(self.next_col)
                    .ok()
                    .filter(|&c| u32::from(c) < MAX_COL)
                    .ok_or_else(|| {
                        Error::corrupt(format!(
                            "a cell in row {} is beyond the last column (XFD)",
                            self.row
                        ))
                    })?;
                CellRef { row: row0, col }
            }
        };
        self.next_col = u32::from(at.col) + 1;
        Ok(at)
    }

    /// Handles one `<c>` of an edited row (through its end tag unless `empty`).
    fn cell(&mut self, tag: &Tag<'a>, empty: bool) -> Result<()> {
        let attrs = raw_attrs(tag)?;
        let at = self.locate(&attrs)?;
        self.copy_to(tag.start);
        self.flush_cells(Some(at.col));
        let plan: &'p BTreeMap<CellRef, Prepared> = self.plan;
        let Some(p) = plan.get(&at) else {
            return if empty { Ok(()) } else { self.skip() };
        };
        if !self.seen_cells.insert(at) {
            return if empty { Ok(()) } else { self.skip() };
        }
        self.existing_cells.insert(at);
        let in_cell = |e: Error| e.context(format!("cell {at}"));
        let mut children: Vec<Child<'a>> = Vec::new();
        let mut master = false;
        let end = if empty {
            tag.end
        } else {
            loop {
                match self.xml.next()? {
                    Some(Event::Start(t)) => {
                        master |= self.formula_child(&t, at).map_err(in_cell)?;
                        self.skip()?;
                        children.push((local_name(t.name), t.start..self.xml.position()));
                    }
                    Some(Event::Empty(t)) => {
                        master |= self.formula_child(&t, at).map_err(in_cell)?;
                        children.push((local_name(t.name), t.start..t.end));
                    }
                    Some(Event::End(_)) => break self.xml.position(),
                    Some(_) => {}
                    None => return Err(unexpected_end()),
                }
            }
        };
        if master && !matches!(p.content, Content::KeepChildren) {
            return Err(in_cell(Error::unsupported(
                "overwriting shared formula master",
            )));
        }
        if !matches!(p.content, Content::KeepChildren)
            && let Some(sst) = self.sst.as_deref_mut()
            && let Some(t) = attrs.iter().find(|a| a.name == b"t")
            && unescape_xml(&self.src[t.value.clone()])?.trim() == "s"
        {
            sst.remove_reference();
        }
        let existing = Existing {
            tag,
            attrs: &attrs,
            children: &children,
            empty,
            end,
        };
        self.write_cell(at, Some(existing), p);
        if self.writing() {
            self.copied = end;
        }
        Ok(())
    }

    /// Writes the new rows numbered below `limit` (all when `None`).
    fn flush_rows(&mut self, limit: Option<u32>) -> Result<()> {
        while let Some(&row0) = self.pending_rows.front() {
            if limit.is_some_and(|l| row0 >= l) {
                break;
            }
            self.pending_rows.pop_front();
            let p = self.prefix.clone();
            self.emit(b"<");
            self.emit(&p);
            let row = row0
                .checked_add(1)
                .ok_or_else(|| Error::invalid_input("row number overflow"))?;
            self.emit(format!("row r=\"{row}\">").as_bytes());
            for (at, prep) in self.row_edits(row0).filter(|(_, p)| p.creates) {
                self.write_cell(*at, None, prep);
            }
            self.emit(b"</");
            self.emit(&p);
            self.emit(b"row>");
        }
        Ok(())
    }

    /// Writes the new cells of the current row left of `limit` (all when `None`).
    fn flush_cells(&mut self, limit: Option<u16>) {
        while let Some(&at) = self.pending_cells.front() {
            if limit.is_some_and(|l| at.col >= l) {
                break;
            }
            self.pending_cells.pop_front();
            let plan: &'p BTreeMap<CellRef, Prepared> = self.plan;
            if let Some(p) = plan.get(&at) {
                self.write_cell(at, None, p);
            }
        }
    }

    /// `<{prefix}name>text</{prefix}name>`; `text` is already escaped.
    fn element(&self, name: &str, text: &str) -> Vec<u8> {
        let mut b = Vec::with_capacity(text.len() + 2 * (name.len() + self.prefix.len()) + 5);
        b.push(b'<');
        b.extend_from_slice(&self.prefix);
        b.extend_from_slice(name.as_bytes());
        b.push(b'>');
        b.extend_from_slice(text.as_bytes());
        b.extend_from_slice(b"</");
        b.extend_from_slice(&self.prefix);
        b.extend_from_slice(name.as_bytes());
        b.push(b'>');
        b
    }

    /// Writes a cell: a replacement for `existing`, or a new one.
    fn write_cell(&mut self, at: CellRef, existing: Option<Existing<'_, 'a>>, p: &Prepared) {
        if !self.writing() {
            return;
        }
        let keep = matches!(p.content, Content::KeepChildren);
        let (t, body): (Option<&str>, Vec<u8>) = match &p.content {
            Content::Value { t, v } => (*t, self.element("v", &escape_text(v))),
            Content::Text(s) => {
                let i = self.sst.as_deref_mut().map_or(0, |sst| sst.intern(s));
                (Some("s"), self.element("v", &i.to_string()))
            }
            // Excel decodes `_xHHHH_` in formula text too (and writes a literal
            // `_x0041_` as `_x005F_x0041_`), so the text is encoded like values.
            Content::Formula(f) => (None, self.element("f", &escape_text(&encode_ooxml_x(f)))),
            Content::Nothing | Content::KeepChildren => (None, Vec::new()),
        };
        let name: Cow<'_, [u8]> = match &existing {
            Some(e) => Cow::Borrowed(e.tag.name),
            None => Cow::Owned([self.prefix.as_slice(), b"c"].concat()),
        };
        let mut b = Vec::with_capacity(64 + body.len());
        b.push(b'<');
        b.extend_from_slice(&name);
        let attrs = existing.as_ref().map_or(&[][..], |e| e.attrs);
        if !attrs.iter().any(|a| a.name == b"r") {
            b.extend_from_slice(format!(" r=\"{at}\"").as_bytes());
        }
        let (mut s_done, mut t_done) = (false, false);
        for a in attrs {
            let replacement = match a.name {
                b"s" if p.style.is_some() => {
                    s_done = true;
                    p.style.map(|s| s.to_string())
                }
                b"cm" | b"vm" if !keep => continue,
                b"t" if !keep => {
                    t_done = true;
                    match t {
                        Some(t) => Some(t.to_owned()),
                        None => continue,
                    }
                }
                _ => None,
            };
            b.push(b' ');
            b.extend_from_slice(a.name);
            b.push(b'=');
            match replacement {
                Some(v) => {
                    b.push(b'"');
                    b.extend_from_slice(v.as_bytes());
                    b.push(b'"');
                }
                None => {
                    b.push(a.quote);
                    b.extend_from_slice(&self.src[a.value.clone()]);
                    b.push(a.quote);
                }
            }
        }
        if let Some(s) = p.style.filter(|_| !s_done) {
            b.extend_from_slice(format!(" s=\"{s}\"").as_bytes());
        }
        if let Some(t) = t.filter(|_| !t_done) {
            b.extend_from_slice(format!(" t=\"{t}\"").as_bytes());
        }
        match &existing {
            Some(e) if keep => {
                if e.empty {
                    b.extend_from_slice(b"/>");
                } else {
                    b.push(b'>');
                    b.extend_from_slice(&self.src[e.tag.end..e.end]);
                }
            }
            _ => {
                let mut inner = body;
                for (local, range) in existing.as_ref().map_or(&[][..], |e| e.children) {
                    if !matches!(*local, b"v" | b"f" | b"is") {
                        inner.extend_from_slice(&self.src[range.clone()]);
                    }
                }
                if inner.is_empty() {
                    b.extend_from_slice(b"/>");
                } else {
                    b.push(b'>');
                    b.extend_from_slice(&inner);
                    b.extend_from_slice(b"</");
                    b.extend_from_slice(&name);
                    b.push(b'>');
                }
            }
        }
        self.emit(&b);
    }

    /// Looks at a child of the cell at `at`: records an array formula's
    /// range (while scanning) and tells whether it is a shared formula's
    /// master `<f t="shared" ref="...">`.
    fn formula_child(&mut self, tag: &Tag<'_>, at: CellRef) -> Result<bool> {
        if local_name(tag.name) != b"f" {
            return Ok(false);
        }
        Ok(match formula_kind(tag, at)? {
            FormulaKind::SharedMaster => true,
            FormulaKind::Array(a, b) => {
                if !self.writing() {
                    self.arrays.push((a, b));
                }
                false
            }
            FormulaKind::None | FormulaKind::Plain => false,
        })
    }

    /// Discards the rest of the element whose start tag was just read.
    /// While scanning, notes the array formulas inside (in rows and cells
    /// that are not edited).
    fn skip(&mut self) -> Result<()> {
        let scanning = !self.writing();
        let mut depth = 1usize;
        while depth > 0 {
            match self.xml.next()? {
                Some(Event::Start(t)) => {
                    if scanning {
                        self.note_array(&t)?;
                    }
                    depth += 1;
                }
                Some(Event::Empty(t)) if scanning => self.note_array(&t)?,
                Some(Event::End(_)) => depth -= 1,
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
        Ok(())
    }

    /// Records the range of `<f t="array" ref="...">`. An array formula
    /// without a readable `ref` covers only its own cell, which is not
    /// edited when it is skipped.
    fn note_array(&mut self, tag: &Tag<'_>) -> Result<()> {
        if local_name(tag.name) != b"f" {
            return Ok(());
        }
        let (mut array, mut range) = (false, None);
        for a in tag.attrs() {
            let (k, v) = a?;
            match k {
                b"t" => array = v.trim() == "array",
                b"ref" => range = parse_range(&v),
                _ => {}
            }
        }
        if let (true, Some(r)) = (array, range) {
            self.arrays.push(r);
        }
        Ok(())
    }
}

fn in_range(r: &(CellRef, CellRef), at: CellRef) -> bool {
    (r.0.row..=r.1.row).contains(&at.row) && (r.0.col..=r.1.col).contains(&at.col)
}

/// Parses `A1` or `A1:C3` into (top-left, bottom-right).
fn parse_range(s: &str) -> Option<(CellRef, CellRef)> {
    let s = s.trim();
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let a: CellRef = a.parse().ok()?;
    let b: CellRef = b.parse().ok()?;
    Some(union((a, a), (b, b)))
}

/// The smallest range covering both.
fn union(x: (CellRef, CellRef), y: (CellRef, CellRef)) -> (CellRef, CellRef) {
    let rows = [x.0.row, x.1.row, y.0.row, y.1.row];
    let cols = [x.0.col, x.1.col, y.0.col, y.1.col];
    let lo = CellRef {
        row: rows.iter().copied().min().unwrap_or(0),
        col: cols.iter().copied().min().unwrap_or(0),
    };
    let hi = CellRef {
        row: rows.iter().copied().max().unwrap_or(0),
        col: cols.iter().copied().max().unwrap_or(0),
    };
    (lo, hi)
}

fn unexpected_end() -> Error {
    Error::corrupt("unexpected end of the worksheet")
}

/// At most 32 characters of `s`, for messages.
fn shown(s: &str) -> String {
    s.chars().take(32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Styles;
    use crate::sheet::{Cell, SheetReader};
    use crate::test_support::fixture_part;
    use crate::{CellError, ErrorKind};

    const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;

    fn sheet(rows: &str) -> String {
        format!(r#"<?xml version="1.0"?><worksheet {NS}><sheetData>{rows}</sheetData></worksheet>"#)
    }

    fn at(s: &str) -> CellRef {
        s.parse().unwrap()
    }

    fn edits(list: Vec<(&str, CellEdit)>) -> BTreeMap<CellRef, CellEdit> {
        list.into_iter().map(|(r, e)| (at(r), e)).collect()
    }

    fn num(n: f64) -> CellEdit {
        CellEdit::Set {
            value: CellValue::Number(n),
            style: None,
        }
    }

    fn empty_sst() -> SharedStrings {
        SharedStrings::parse(format!("<sst {NS}/>").as_bytes(), &Limits::default()).unwrap()
    }

    fn patch(xml: &str, e: Vec<(&str, CellEdit)>) -> Result<String> {
        let out = apply(
            xml.as_bytes(),
            &edits(e),
            &mut empty_sst(),
            &Limits::default(),
        )?;
        Ok(String::from_utf8(out).unwrap())
    }

    fn reread(xml: &[u8], sst: &SharedStrings, styles: &Styles) -> Vec<Cell> {
        SheetReader::new(xml, sst, styles, &Limits::default())
            .map(|c| c.unwrap())
            .collect()
    }

    fn refs(xml: &str) -> Vec<String> {
        reread(xml.as_bytes(), &empty_sst(), &Styles::new_default())
            .iter()
            .map(|c| c.at.to_string())
            .collect()
    }

    fn fixture(file: &str) -> (Vec<u8>, SharedStrings, Styles) {
        let xml = fixture_part(file, "xl/worksheets/sheet1.xml");
        let sst = SharedStrings::parse(
            &fixture_part(file, "xl/sharedStrings.xml"),
            &Limits::default(),
        )
        .unwrap();
        let styles =
            Styles::parse(&fixture_part(file, "xl/styles.xml"), &Limits::default()).unwrap();
        (xml, sst, styles)
    }

    /// Byte range of the first occurrence of `needle` from `start` to the end
    /// of the following `end`.
    fn span(hay: &[u8], needle: &str, end: &str) -> std::ops::Range<usize> {
        let find = |from: usize, n: &str| {
            hay[from..]
                .windows(n.len())
                .position(|w| w == n.as_bytes())
                .map(|i| from + i)
                .unwrap()
        };
        let s = find(0, needle);
        s..find(s, end) + end.len()
    }

    #[test]
    fn patch_preserves_untouched_bytes() {
        let (xml, mut sst, _) = fixture("styled.xlsx");
        let e = edits(vec![("B5", num(7.0))]);
        let out = apply(&xml, &e, &mut sst, &Limits::default()).unwrap();
        let row5 = span(&xml, "<row r=\"5\"", "</row>");
        let new5 = span(&out, "<row r=\"5\"", "</row>");
        assert_eq!(out[..new5.start], xml[..row5.start]);
        assert_eq!(out[new5.end..], xml[row5.end..]);
        let new_row = String::from_utf8(out[new5].to_vec()).unwrap();
        assert_eq!(
            new_row,
            r#"<row r="5" spans="1:4" x14ac:dyDescent="0.25"><c r="A5" s="5" t="s"><v>2</v></c><c r="B5" s="5"><v>7</v></c><c r="C5" s="5"/></row>"#
        );
    }

    #[test]
    fn patch_keeps_unknown_attributes() {
        let xml =
            sheet(r#"<row r="2"><c r="B2" s="3" cm="1" x14ac:foo="1" t="s"><v>0</v></c></row>"#);
        let out = patch(&xml, vec![("B2", num(5.0))]).unwrap();
        assert!(
            out.contains(r#"<c r="B2" s="3" x14ac:foo="1"><v>5</v></c>"#),
            "{out}"
        );
        let out = patch(
            &xml,
            vec![(
                "B2",
                CellEdit::Set {
                    value: CellValue::Bool(true),
                    style: Some(8),
                },
            )],
        )
        .unwrap();
        assert!(
            out.contains(r#"<c r="B2" s="8" x14ac:foo="1" t="b"><v>1</v></c>"#),
            "{out}"
        );
    }

    #[test]
    fn patch_inserts_row_in_order() {
        let xml = sheet(
            r#"<row r="2"><c r="A2"><v>1</v></c><c r="C2"><v>1</v></c></row><row r="5"><c r="A5"><v>1</v></c></row>"#,
        );
        let out = patch(
            &xml,
            vec![
                ("D3", num(1.0)),
                ("B3", num(1.0)),
                ("B2", num(1.0)),
                ("E2", num(1.0)),
                ("A1", num(1.0)),
                ("A9", num(1.0)),
            ],
        )
        .unwrap();
        assert_eq!(
            refs(&out),
            ["A1", "A2", "B2", "C2", "E2", "B3", "D3", "A5", "A9"]
        );
        assert!(
            out.contains(r#"<row r="3"><c r="B3"><v>1</v></c><c r="D3"><v>1</v></c></row>"#),
            "{out}"
        );
    }

    #[test]
    fn unsorted_rows_insert_before_first_greater_row() {
        // Documented rule: a new row goes before the first existing row, in
        // document order, whose number is greater; existing rows are edited
        // where they are.
        let xml = sheet(
            r#"<row r="5"><c r="C5"><v>1</v></c><c r="A5"><v>1</v></c></row><row r="2"><c r="A2"><v>1</v></c></row>"#,
        );
        let out = patch(
            &xml,
            vec![
                ("A3", num(2.0)),
                ("A2", num(3.0)),
                ("B5", num(4.0)),
                ("D5", num(4.0)),
            ],
        )
        .unwrap();
        assert_eq!(refs(&out), ["A3", "B5", "C5", "A5", "D5", "A2"]);
        assert_eq!(out.matches("<row r=\"2\"").count(), 1, "{out}");
        assert!(
            out.contains(r#"<row r="2"><c r="A2"><v>3</v></c></row>"#),
            "{out}"
        );
    }

    #[test]
    fn formula_write_drops_cached_value() {
        let (xml, mut sst, styles) = fixture("basic.xlsx");
        let e = edits(vec![
            (
                "D1",
                CellEdit::Formula {
                    text: "=B1*3".into(),
                    style: None,
                },
            ),
            (
                "F1",
                CellEdit::Formula {
                    text: "A1&\"<x>\"".into(),
                    style: None,
                },
            ),
        ]);
        let out = apply(&xml, &e, &mut sst, &Limits::default()).unwrap();
        let s = String::from_utf8(out.clone()).unwrap();
        assert!(s.contains(r#"<c r="D1"><f>B1*3</f></c>"#), "{s}");
        assert!(
            s.contains(r#"<c r="F1"><f>A1&amp;"&lt;x&gt;"</f></c>"#),
            "{s}"
        );
        assert!(!s.contains("<v>85</v>"));
        let cells = reread(&out, &sst, &styles);
        let d1 = cells.iter().find(|c| c.at == at("D1")).unwrap();
        assert_eq!(d1.formula.as_deref(), Some("B1*3"));
        assert_eq!(d1.value, CellValue::Empty);
    }

    #[test]
    fn dimension_is_extended() {
        let doc = |dim: &str| {
            format!(
                r#"<worksheet {NS}><dimension ref="{dim}"/><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#
            )
        };
        let out = patch(&doc("A1:C3"), vec![("E7", num(1.0))]).unwrap();
        assert!(out.contains(r#"<dimension ref="A1:E7"/>"#), "{out}");
        let out = patch(&doc("A1"), vec![("C2", num(1.0))]).unwrap();
        assert!(out.contains(r#"<dimension ref="A1:C2"/>"#), "{out}");
        let out = patch(&doc("B2:C3"), vec![("A1", num(1.0))]).unwrap();
        assert!(out.contains(r#"<dimension ref="A1:C3"/>"#), "{out}");
        let out = patch(&doc("A1:C3"), vec![("B2", num(1.0))]).unwrap();
        assert!(out.contains(r#"<dimension ref="A1:C3"/>"#), "{out}");
        // Clearing never shrinks nor grows it.
        let out = patch(&doc("A1:C3"), vec![("A1", CellEdit::Clear)]).unwrap();
        assert!(out.contains(r#"<dimension ref="A1:C3"/>"#), "{out}");
        // No dimension: none is added.
        let out = patch(&sheet(""), vec![("A1", num(1.0))]).unwrap();
        assert!(!out.contains("dimension"), "{out}");
    }

    #[test]
    fn refuses_shared_formula_master() {
        let xml = sheet(
            r#"<row r="1"><c r="A1"><f t="shared" ref="A1:A2" si="0">B1</f><v>1</v></c></row><row r="2"><c r="A2"><f t="shared" si="0"/><v>2</v></c></row>"#,
        );
        for edit in [
            num(1.0),
            CellEdit::Clear,
            CellEdit::Formula {
                text: "C1".into(),
                style: None,
            },
        ] {
            let err = patch(&xml, vec![("A1", edit)]).unwrap_err();
            assert!(
                matches!(err.kind(), ErrorKind::Unsupported(m) if m == "overwriting shared formula master"),
                "{err}"
            );
            assert!(err.to_string().contains("cell A1"), "{err}");
        }
        // Style-only on the master and any edit on a dependent are allowed.
        let out = patch(&xml, vec![("A1", CellEdit::Style(2))]).unwrap();
        assert!(
            out.contains(r#"<c r="A1" s="2"><f t="shared" ref="A1:A2" si="0">B1</f><v>1</v></c>"#),
            "{out}"
        );
        let out = patch(&xml, vec![("A2", num(9.0))]).unwrap();
        assert!(out.contains(r#"<c r="A2"><v>9</v></c>"#), "{out}");
    }

    #[test]
    fn refuses_cells_of_array_formulas() {
        let xml = sheet(concat!(
            r#"<row r="1"><c r="A1"><v>0</v></c></row>"#,
            r#"<row r="2"><c r="B2"><f t="array" ref="B2:C3">A1:B2</f><v>1</v></c><c r="C2"><v>2</v></c></row>"#,
            r#"<row r="3"><c r="B3"><v>3</v></c></row>"#,
            r#"<row r="9"><c r="A9"><f t="array" aca="1" ref="A9">1</f><v>1</v></c></row>"#,
        ));
        for cell in ["B2", "C2", "B3", "C3", "A9"] {
            for edit in [
                num(1.0),
                CellEdit::Clear,
                CellEdit::Formula {
                    text: "1".into(),
                    style: None,
                },
            ] {
                let err = patch(&xml, vec![(cell, edit), ("A1", num(5.0))]).unwrap_err();
                assert!(matches!(err.kind(), ErrorKind::Unsupported(_)), "{err}");
                assert!(
                    err.to_string().starts_with(&format!("cell {cell}: ")),
                    "{err}"
                );
            }
            patch(&xml, vec![(cell, CellEdit::Style(1))]).unwrap();
        }
        for cell in ["A1", "D2", "B4", "A8"] {
            patch(&xml, vec![(cell, num(1.0))]).unwrap();
        }
    }

    #[test]
    fn content_edits_drop_cell_and_value_metadata() {
        let xml = sheet(
            r#"<row r="1"><c r="A1" cm="1" s="3" vm="2" x="y"><f>SEQUENCE(2)</f><v>1</v></c></row>"#,
        );
        let out = patch(&xml, vec![("A1", num(4.0))]).unwrap();
        assert!(
            out.contains(r#"<c r="A1" s="3" x="y"><v>4</v></c>"#),
            "{out}"
        );
        let out = patch(&xml, vec![("A1", CellEdit::Clear)]).unwrap();
        assert!(out.contains(r#"<c r="A1" s="3" x="y"/>"#), "{out}");
        let out = patch(
            &xml,
            vec![(
                "A1",
                CellEdit::Formula {
                    text: "2".into(),
                    style: None,
                },
            )],
        )
        .unwrap();
        assert!(
            out.contains(r#"<c r="A1" s="3" x="y"><f>2</f></c>"#),
            "{out}"
        );
        // a style-only edit keeps them
        let out = patch(&xml, vec![("A1", CellEdit::Style(5))]).unwrap();
        assert!(
            out.contains(r#"<c r="A1" cm="1" s="5" vm="2" x="y"><f>SEQUENCE(2)</f><v>1</v></c>"#),
            "{out}"
        );
    }

    #[test]
    fn written_values_read_back() {
        let (xml, mut sst, styles) = fixture("basic.xlsx");
        let set = |value, style| CellEdit::Set { value, style };
        let e = edits(vec![
            ("A1", set(CellValue::Text("Merhaba <dünya>".into()), None)),
            ("B1", set(CellValue::Number(-0.1), None)),
            ("C1", set(CellValue::DateTime(46000.5), None)),
            ("E1", set(CellValue::Bool(false), None)),
            ("F1", set(CellValue::Error(CellError::NA), None)),
            ("G1", set(CellValue::Text("Hello".into()), None)),
            ("A3", set(CellValue::DateTime(45000.0), Some(1))),
            ("B3", set(CellValue::Bool(true), Some(1))),
            (
                "C3",
                CellEdit::Formula {
                    text: "SUM(B1:B2)".into(),
                    style: None,
                },
            ),
            ("D3", set(CellValue::Empty, Some(1))),
        ]);
        let out = apply(&xml, &e, &mut sst, &Limits::default()).unwrap();
        let cells = reread(&out, &sst, &styles);
        let get = |r: &str| cells.iter().find(|c| c.at == at(r)).unwrap();
        assert_eq!(get("A1").value, CellValue::Text("Merhaba <dünya>".into()));
        assert_eq!(get("B1").value, CellValue::Number(-0.1));
        // C1 keeps its date format (s="1"), so it reads back as a date.
        assert_eq!(get("C1").value, CellValue::DateTime(46000.5));
        assert_eq!(get("C1").style, 1);
        assert_eq!(get("E1").value, CellValue::Bool(false));
        assert_eq!(get("F1").value, CellValue::Error(CellError::NA));
        assert_eq!(get("F1").formula, None);
        assert_eq!(get("G1").value, CellValue::Text("Hello".into()));
        assert_eq!(get("A3").value, CellValue::DateTime(45000.0));
        assert_eq!(get("B3").value, CellValue::Bool(true));
        assert_eq!(get("B3").style, 1);
        assert_eq!(get("C3").formula.as_deref(), Some("SUM(B1:B2)"));
        assert_eq!(get("D3").value, CellValue::Empty);
        assert_eq!(get("D3").style, 1);
        // "Hello" was already in the table: no duplicate entry.
        assert_eq!(sst.get(0), Some("Hello"));
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains(r#"<c r="G1" t="s"><v>0</v></c>"#), "{s}");
    }

    #[test]
    fn prefixed_document_uses_the_sheet_data_prefix() {
        let xml = r#"<x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:sheetData><x:row r="1"><x:c r="A1" t="s"><x:v>0</x:v></x:c></x:row></x:sheetData></x:worksheet>"#;
        let out = patch(
            xml,
            vec![
                ("A1", num(1.0)),
                ("B1", num(2.0)),
                (
                    "A3",
                    CellEdit::Formula {
                        text: "A1".into(),
                        style: None,
                    },
                ),
            ],
        )
        .unwrap();
        assert!(
            out.contains(r#"<x:row r="1"><x:c r="A1"><x:v>1</x:v></x:c><x:c r="B1"><x:v>2</x:v></x:c></x:row><x:row r="3"><x:c r="A3"><x:f>A1</x:f></x:c></x:row></x:sheetData>"#),
            "{out}"
        );
        assert_eq!(refs(&out), ["A1", "B1", "A3"]);
    }

    #[test]
    fn non_finite_numbers_are_rejected() {
        let xml = sheet("");
        for v in [
            CellValue::Number(f64::NAN),
            CellValue::Number(f64::INFINITY),
            CellValue::DateTime(f64::NEG_INFINITY),
        ] {
            let err = patch(
                &xml,
                vec![(
                    "C4",
                    CellEdit::Set {
                        value: v,
                        style: None,
                    },
                )],
            )
            .unwrap_err();
            assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
            assert!(err.to_string().contains("cell C4"), "{err}");
        }
        let err = patch(
            &xml,
            vec![(
                "A1",
                CellEdit::Formula {
                    text: "=".into(),
                    style: None,
                },
            )],
        )
        .unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    }

    #[test]
    fn clear_keeps_style_and_drops_type() {
        let xml = sheet(
            r#"<row r="2"><c r="A2" s="3" t="s"><v>1</v></c><c r="B2" s="4"><v>1234.5</v></c></row>"#,
        );
        let out = patch(
            &xml,
            vec![
                ("A2", CellEdit::Clear),
                ("B2", CellEdit::Clear),
                ("C2", CellEdit::Clear),
            ],
        )
        .unwrap();
        assert!(
            out.contains(r#"<row r="2"><c r="A2" s="3"/><c r="B2" s="4"/></row>"#),
            "{out}"
        );
        // Setting Empty with a style is a clear that also sets the style.
        let out = patch(
            &xml,
            vec![(
                "B2",
                CellEdit::Set {
                    value: CellValue::Empty,
                    style: Some(6),
                },
            )],
        )
        .unwrap();
        assert!(out.contains(r#"<c r="B2" s="6"/>"#), "{out}");
    }

    #[test]
    fn style_only_edit_keeps_value_bytes() {
        let xml = sheet(
            r#"<row r="1"><c r="A1" s="1" t="s"><v>0</v></c><c r="B1"  t="str"><f>"a"</f><v>a</v></c></row>"#,
        );
        let out = patch(
            &xml,
            vec![
                ("A1", CellEdit::Style(9)),
                ("B1", CellEdit::Style(4)),
                ("C1", CellEdit::Style(5)),
            ],
        )
        .unwrap();
        assert!(
            out.contains(r#"<c r="A1" s="9" t="s"><v>0</v></c><c r="B1" t="str" s="4"><f>"a"</f><v>a</v></c><c r="C1" s="5"/>"#),
            "{out}"
        );
    }

    #[test]
    fn self_closing_sheet_data_is_expanded() {
        let xml = format!(r#"<worksheet {NS}><sheetData/><pageMargins left="0.7"/></worksheet>"#);
        let out = patch(&xml, vec![("A1", num(1.0)), ("A2", CellEdit::Clear)]).unwrap();
        assert_eq!(
            out,
            format!(
                r#"<worksheet {NS}><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><pageMargins left="0.7"/></worksheet>"#
            )
        );
        let empty = crate::sheet::empty_sheet_xml();
        let out = apply(
            &empty,
            &edits(vec![("B2", num(3.0))]),
            &mut empty_sst(),
            &Limits::default(),
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.contains(r#"<dimension ref="A1:B2"/>"#), "{s}");
        assert_eq!(refs(&s), ["B2"]);
    }

    #[test]
    fn missing_sheet_data_is_corrupt() {
        let err = patch(&format!("<worksheet {NS}/>"), vec![("A1", num(1.0))]).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
        let err = patch(
            &format!("<chartsheet {NS}><sheetData/></chartsheet>"),
            vec![("A1", num(1.0))],
        )
        .unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }

    #[test]
    fn spans_are_widened_and_unknown_children_kept() {
        let xml = sheet(
            r#"<row r="2" spans="2:4" customHeight="1"><c r="C2"><v>1</v><extLst><ext uri="u"/></extLst></c></row><row r="3" spans="1:2 5:6"><c r="A3"><v>1</v></c></row><row r="4" spans="1:9"/>"#,
        );
        let out = patch(
            &xml,
            vec![
                ("F2", num(1.0)),
                ("C2", num(2.0)),
                ("H3", num(1.0)),
                ("B4", num(1.0)),
            ],
        )
        .unwrap();
        assert!(
            out.contains(r#"<row r="2" spans="2:6" customHeight="1"><c r="C2"><v>2</v><extLst><ext uri="u"/></extLst></c><c r="F2"><v>1</v></c></row>"#),
            "{out}"
        );
        assert!(out.contains(r#"<row r="3" spans="1:2 5:6">"#), "{out}");
        assert!(
            out.contains(r#"<row r="4" spans="1:9"><c r="B4"><v>1</v></c></row>"#),
            "{out}"
        );
    }

    #[test]
    fn cells_without_ref_are_located_like_the_reader() {
        let xml = sheet(r#"<row><c><v>1</v></c><c><v>2</v></c></row><row><c><v>3</v></c></row>"#);
        let out = patch(&xml, vec![("B1", num(5.0)), ("B2", num(6.0))]).unwrap();
        assert!(
            out.contains(r#"<row><c><v>1</v></c><c r="B1"><v>5</v></c></row><row><c><v>3</v></c><c r="B2"><v>6</v></c></row>"#),
            "{out}"
        );
    }

    #[test]
    fn duplicate_rows_edit_the_first_occurrence() {
        let xml = sheet(
            r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1"><c r="A1"><v>2</v></c></row>"#,
        );
        let out = patch(&xml, vec![("A1", num(9.0)), ("B1", num(8.0))]).unwrap();
        assert!(
            out.contains(r#"<row r="1"><c r="A1"><v>9</v></c><c r="B1"><v>8</v></c></row><row r="1"><c r="A1"><v>2</v></c></row>"#),
            "{out}"
        );
    }

    #[test]
    fn hostile_input_never_panics() {
        let (xml, mut sst, _) = fixture("styled.xlsx");
        let e = edits(vec![
            ("B5", num(1.0)),
            ("A1", CellEdit::Clear),
            ("B2", CellEdit::Style(1)),
            ("D4", num(2.0)),
            (
                "Z9",
                CellEdit::Set {
                    value: CellValue::Text("x".into()),
                    style: None,
                },
            ),
            (
                "C7",
                CellEdit::Formula {
                    text: "B7".into(),
                    style: Some(2),
                },
            ),
        ]);
        for n in 0..xml.len() {
            let _ = apply(&xml[..n], &e, &mut sst, &Limits::default());
        }
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..1000 {
            let mut m = xml.clone();
            for _ in 0..(1 + next() % 4) {
                let i = (next() % m.len() as u64) as usize;
                m[i] = (next() & 0xFF) as u8;
            }
            let _ = apply(&m, &e, &mut sst, &Limits::default());
        }
    }

    #[test]
    #[ignore = "needs Excel; run with EXCEL_ACCEPT=1 cargo test -- --ignored"]
    fn excel_accepts_patched_sheet() {
        use crate::package::Package;
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/styled.xlsx");
        let mut pkg = Package::from_bytes(std::fs::read(path).unwrap(), Limits::default()).unwrap();
        let sheet = pkg
            .part("xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap()
            .into_owned();
        let sst_xml = pkg
            .part("xl/sharedStrings.xml")
            .unwrap()
            .unwrap()
            .into_owned();
        let mut sst = SharedStrings::parse(&sst_xml, &Limits::default()).unwrap();
        let set = |value, style| CellEdit::Set { value, style };
        let e = edits(vec![
            (
                "A1",
                set(CellValue::Text("Yama \u{15f}\u{131}\u{11f}".into()), None),
            ),
            ("B2", set(CellValue::Number(99.25), None)),
            ("C3", CellEdit::Clear),
            ("A4", set(CellValue::Bool(true), None)),
            ("B4", set(CellValue::Error(CellError::Div0), None)),
            ("B5", CellEdit::Style(1)),
            (
                "D7",
                CellEdit::Formula {
                    text: "=B7*2".into(),
                    style: None,
                },
            ),
            ("F9", set(CellValue::Text("yeni satır".into()), Some(2))),
        ]);
        let out = apply(&sheet, &e, &mut sst, &Limits::default()).unwrap();
        pkg.set_part("xl/worksheets/sheet1.xml", out, None).unwrap();
        pkg.set_part("xl/sharedStrings.xml", sst.to_xml(), None)
            .unwrap();
        crate::test_support::assert_excel_accepts(&pkg.to_bytes().unwrap(), "task9-patch");
    }
}
