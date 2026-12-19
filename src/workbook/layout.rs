//! Sheet layout: merged cells, column widths, row heights, panes and other
//! view settings, page setup and sheet protection.

use super::{Worksheet, WorksheetMut, sheet_context};
use crate::model::span::{self, Merges};
use crate::model::span::{covers, overlap, range_text};
use crate::model::{
    CellRef, Color, IntoCellRange, IntoCellRef, IntoColumns, IntoRows, MAX_COLS, Style, color_xml,
};
use crate::package::Relationships;
use crate::sheet::shell::{RowEdit, Shell, is_filled, row_infos};
use crate::sheet::{CellEdit, merged_ranges, parse_range};
use crate::xml::tree::{Elem, insert_child, set_attrs, splice, without};
use crate::xml::{decode_ooxml_x, encode_ooxml_x, escape_attr, escape_text, is_xml_char};
use crate::{Error, Limits, Result};
use std::collections::BTreeSet;

type Range = (CellRef, CellRef);

/// Widest column Excel allows, in characters.
const MAX_WIDTH: f64 = 255.0;
/// Tallest row Excel allows, in points.
const MAX_HEIGHT: f64 = 409.5;
/// Width of a digit of the default font (Calibri 11) and of the padding of
/// a cell, in pixels: the file stores widths with the padding included.
const DIGIT: f64 = 7.0;
const PADDING: f64 = 5.0;

/// A width as Excel shows it to the one the file stores (§18.3.1.13).
fn stored_width(chars: f64) -> f64 {
    let pixels = if chars < 1.0 {
        chars * (DIGIT + PADDING)
    } else {
        chars * DIGIT + PADDING
    };
    (pixels / DIGIT * 256.0).trunc() / 256.0
}

fn shown_width(stored: f64) -> f64 {
    let pixels = stored * DIGIT;
    let chars = if pixels < DIGIT + PADDING {
        pixels / (DIGIT + PADDING)
    } else {
        (pixels - PADDING) / DIGIT
    };
    (chars * 100.0).round() / 100.0
}

/// Column settings of a [`Worksheet`], from
/// [`column_properties`](Worksheet::column_properties).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ColumnProperties {
    /// First column, 0-based.
    pub first: u16,
    /// Last column, 0-based.
    pub last: u16,
    /// Width in characters as Excel shows it; `None` when not stored.
    pub width: Option<f64>,
    /// Whether the columns are hidden.
    pub hidden: bool,
    /// The cell format of cells the sheet does not store (see
    /// [`Workbook::style`](crate::Workbook::style)).
    pub style: u32,
}

/// Settings of one row of a [`Worksheet`], from
/// [`row_properties`](Worksheet::row_properties).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RowProperties {
    /// The row, 0-based.
    pub row: u32,
    /// Height in points when set by hand; `None` when Excel fits it to the
    /// content.
    pub height: Option<f64>,
    /// Whether the row is hidden.
    pub hidden: bool,
}

/// Page orientation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Orientation {
    /// Taller than wide.
    Portrait,
    /// Wider than tall.
    Landscape,
}

/// Paper size.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Paper {
    /// A3, 297 × 420 mm.
    A3,
    /// A4, 210 × 297 mm.
    A4,
    /// A5, 148 × 210 mm.
    A5,
    /// US Letter.
    Letter,
    /// US Legal.
    Legal,
    /// Any other size by its code (ST_PaperSize, the same as Windows'
    /// `DMPAPER` codes).
    Code(u16),
}

impl Paper {
    fn code(self) -> u16 {
        match self {
            Paper::Letter => 1,
            Paper::Legal => 5,
            Paper::A3 => 8,
            Paper::A4 => 9,
            Paper::A5 => 11,
            Paper::Code(c) => c,
        }
    }

    fn from_code(c: u16) -> Self {
        [Paper::Letter, Paper::Legal, Paper::A3, Paper::A4, Paper::A5]
            .into_iter()
            .find(|p| p.code() == c)
            .unwrap_or(Paper::Code(c))
    }
}

/// Page margins in inches.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Margins {
    /// Left margin.
    pub left: f64,
    /// Right margin.
    pub right: f64,
    /// Top margin.
    pub top: f64,
    /// Bottom margin.
    pub bottom: f64,
    /// Distance of the header from the top edge.
    pub header: f64,
    /// Distance of the footer from the bottom edge.
    pub footer: f64,
}

impl Default for Margins {
    /// Excel's "Normal" margins.
    fn default() -> Self {
        Margins {
            left: 0.7,
            right: 0.7,
            top: 0.75,
            bottom: 0.75,
            header: 0.3,
            footer: 0.3,
        }
    }
}

/// How a sheet prints. Read it with [`Worksheet::page_setup`], change it and
/// write it with [`WorksheetMut::set_page_setup`]; or start from
/// `PageSetup::default()`, Excel's defaults.
///
/// ```
/// use xlsx_intact::{Orientation, PageSetup, Paper, Workbook};
///
/// let mut wb = Workbook::new();
/// let mut page = PageSetup::default();
/// page.paper = Some(Paper::A4);
/// page.orientation = Some(Orientation::Landscape);
/// page.fit_to = Some((1, 0)); // one page wide, as many tall as needed
/// page.footer = Some("&CSayfa &P / &N".into());
/// wb.sheet_mut("Sheet1")?.set_page_setup(&page)?;
/// assert_eq!(wb.sheet("Sheet1")?.page_setup()?, page);
/// # Ok::<(), xlsx_intact::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct PageSetup {
    /// Orientation; `None` leaves it to the printer (portrait).
    pub orientation: Option<Orientation>,
    /// Paper size; `None` is the printer's default.
    pub paper: Option<Paper>,
    /// Scale in percent, 10 to 400. Ignored by Excel while `fit_to` is set.
    pub scale: Option<u16>,
    /// Shrink to this many pages (wide, tall); 0 means as many as needed.
    pub fit_to: Option<(u16, u16)>,
    /// Margins; `None` is Excel's default.
    pub margins: Option<Margins>,
    /// Center the content horizontally.
    pub center_horizontally: bool,
    /// Center the content vertically.
    pub center_vertically: bool,
    /// Print the gridlines.
    pub gridlines: bool,
    /// Print the row numbers and column letters.
    pub headings: bool,
    /// Header text with Excel's codes: `&L`, `&C`, `&R` start the left,
    /// center and right part, `&P` is the page, `&N` the page count, `&D`
    /// the date, `&F` the file name, `&A` the sheet name, `&&` an `&`.
    pub header: Option<String>,
    /// Footer text, with the same codes.
    pub footer: Option<String>,
}

/// What users may still do on a protected sheet; see
/// [`WorksheetMut::protect`]. The default is Excel's: select cells, nothing
/// else.
///
/// Protection keeps people from changing cells by accident. It does not
/// encrypt anything: any program can read the sheet and remove it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SheetProtection {
    /// Select locked cells (default `true`).
    pub select_locked: bool,
    /// Select unlocked cells (default `true`).
    pub select_unlocked: bool,
    /// Change cell formats.
    pub format_cells: bool,
    /// Change column widths, hide columns.
    pub format_columns: bool,
    /// Change row heights, hide rows.
    pub format_rows: bool,
    /// Insert columns.
    pub insert_columns: bool,
    /// Insert rows.
    pub insert_rows: bool,
    /// Insert hyperlinks.
    pub insert_hyperlinks: bool,
    /// Delete columns whose cells are all unlocked.
    pub delete_columns: bool,
    /// Delete rows whose cells are all unlocked.
    pub delete_rows: bool,
    /// Sort unlocked cells.
    pub sort: bool,
    /// Use an existing filter.
    pub auto_filter: bool,
    /// Use pivot tables.
    pub pivot_tables: bool,
    /// Edit shapes, charts and comments.
    pub objects: bool,
    /// Edit scenarios.
    pub scenarios: bool,
}

impl Default for SheetProtection {
    fn default() -> Self {
        SheetProtection {
            select_locked: true,
            select_unlocked: true,
            format_cells: false,
            format_columns: false,
            format_rows: false,
            insert_columns: false,
            insert_rows: false,
            insert_hyperlinks: false,
            delete_columns: false,
            delete_rows: false,
            sort: false,
            auto_filter: false,
            pivot_tables: false,
            objects: false,
            scenarios: false,
        }
    }
}

impl SheetProtection {
    /// The attributes in schema order: name, whether the action is locked
    /// when the attribute is absent, and the field (allowed, not locked).
    fn fields(&mut self) -> [(&'static str, bool, &mut bool); 15] {
        [
            ("objects", false, &mut self.objects),
            ("scenarios", false, &mut self.scenarios),
            ("formatCells", true, &mut self.format_cells),
            ("formatColumns", true, &mut self.format_columns),
            ("formatRows", true, &mut self.format_rows),
            ("insertColumns", true, &mut self.insert_columns),
            ("insertRows", true, &mut self.insert_rows),
            ("insertHyperlinks", true, &mut self.insert_hyperlinks),
            ("deleteColumns", true, &mut self.delete_columns),
            ("deleteRows", true, &mut self.delete_rows),
            ("selectLockedCells", false, &mut self.select_locked),
            ("sort", true, &mut self.sort),
            ("autoFilter", true, &mut self.auto_filter),
            ("pivotTables", true, &mut self.pivot_tables),
            ("selectUnlockedCells", false, &mut self.select_unlocked),
        ]
    }
}

/// Excel's 16-bit password verifier (ST_UnsignedShortHex, §18.3.1.85).
fn password_hash(password: &str) -> u16 {
    let rotate = |h: u16| ((h >> 14) & 1) | ((h << 1) & 0x7fff);
    let hash = password
        .bytes()
        .rev()
        .fold(0u16, |h, b| rotate(h) ^ u16::from(b));
    // At most 15 characters, checked by the caller.
    rotate(hash) ^ password.len() as u16 ^ 0xce4b
}

/// Children of `<sheetPr>` and `<headerFooter>` in schema order.
const SHEET_PR: [&str; 3] = ["tabColor", "outlinePr", "pageSetUpPr"];
const HEADER_FOOTER: [&str; 6] = [
    "oddHeader",
    "oddFooter",
    "evenHeader",
    "evenFooter",
    "firstHeader",
    "firstFooter",
];

fn set(on: bool) -> Option<String> {
    on.then(|| "1".to_owned())
}

/// One `<col>`: its 0-based span and all other attributes.
struct Col {
    first: u16,
    last: u16,
    attrs: Vec<(String, String)>,
}

impl Col {
    fn set(&mut self, name: &str, value: Option<String>) {
        match (self.attrs.iter().position(|(k, _)| k == name), value) {
            (Some(i), Some(v)) => self.attrs[i].1 = v,
            (Some(i), None) => {
                self.attrs.remove(i);
            }
            (None, Some(v)) => self.attrs.push((name.to_owned(), v)),
            (None, None) => {}
        }
    }

    fn get(&self, name: &str) -> Option<&str> {
        let (_, v) = self.attrs.iter().find(|(k, _)| k == name)?;
        Some(v.trim())
    }
}

/// The `<col>` elements, sorted and checked not to overlap.
fn read_cols(shell: &Shell, limits: &Limits) -> Result<Vec<Col>> {
    let Some(e) = shell.elem("cols", limits)? else {
        return Ok(Vec::new());
    };
    let mut cols = Vec::new();
    for c in e.all("col") {
        let span = c.num::<u16>("min").zip(c.num::<u16>("max"));
        let (first, last) = span
            .filter(|(a, b)| *a > 0 && a <= b && *b <= MAX_COLS)
            .ok_or_else(|| Error::corrupt("a <col> has no valid min and max"))?;
        cols.push(Col {
            first: first - 1,
            last: last - 1,
            attrs: c
                .attrs
                .iter()
                .filter(|(k, _)| k != "min" && k != "max")
                .cloned()
                .collect(),
        });
    }
    cols.sort_by_key(|c| c.first);
    if cols.windows(2).any(|w| w[1].first <= w[0].last) {
        return Err(Error::corrupt("the column settings overlap"));
    }
    Ok(cols)
}

/// Applies `change` to the settings of columns `first..=last`, splitting
/// the spans that reach outside and adding the ones that are missing.
fn edit_cols(
    shell: &mut Shell,
    (first, last): (u16, u16),
    limits: &Limits,
    change: impl Fn(&mut Col),
) -> Result<()> {
    let fresh = |a, b| {
        let mut c = Col {
            first: a,
            last: b,
            attrs: vec![("width".into(), "9.140625".into())],
        };
        change(&mut c);
        c
    };
    shell.guard("cols")?;
    check_cols(shell, limits)?;
    let mut out: Vec<Col> = Vec::new();
    // The first column of the span not settled yet; past `last` when done.
    let mut next = first;
    for c in read_cols(shell, limits)? {
        if c.last < first || c.first > last {
            out.push(c);
            continue;
        }
        if c.first > next {
            out.push(fresh(next, c.first - 1));
        }
        let part = |a, b| Col {
            first: a,
            last: b,
            attrs: c.attrs.clone(),
        };
        if c.first < first {
            out.push(part(c.first, first - 1));
        }
        let mut mid = part(c.first.max(first), c.last.min(last));
        change(&mut mid);
        next = mid.last + 1;
        out.push(mid);
        if c.last > last {
            out.push(part(last + 1, c.last));
        }
    }
    if next <= last {
        out.push(fresh(next, last));
    }
    out.sort_by_key(|c| c.first);
    let p = &shell.prefix;
    let mut xml = String::new();
    for c in &out {
        xml.push_str(&format!(
            r#"<{p}col min="{}" max="{}""#,
            u32::from(c.first) + 1,
            u32::from(c.last) + 1
        ));
        for (k, v) in &c.attrs {
            xml.push_str(&format!(" {k}=\"{}\"", escape_attr(v)));
        }
        xml.push_str("/>");
    }
    let raw = shell
        .raw("cols")
        .map_or_else(|| format!("<{p}cols/>").into_bytes(), <[u8]>::to_vec);
    let e = Elem::parse(&raw, limits)?;
    let raw = if e.empty {
        insert_child(&raw, &e, xml.as_bytes(), |_| false)
    } else {
        splice(&raw, e.open_end, e.close_start, xml.as_bytes())
    };
    shell.put("cols", Some(raw));
    Ok(())
}

/// Refuses column settings with content that rewriting them would lose.
fn check_cols(shell: &Shell, limits: &Limits) -> Result<()> {
    let lost = || Error::unsupported("the sheet's column settings have unusual content");
    if shell.raws("cols").count() > 1 {
        return Err(lost());
    }
    let Some(raw) = shell.raw("cols") else {
        return Ok(());
    };
    let e = Elem::parse(raw, limits)?;
    let blank = |from: usize, to: usize| {
        let between = raw.get(from..to).unwrap_or_default();
        between.iter().all(u8::is_ascii_whitespace)
    };
    let mut at = e.open_end;
    for c in &e.children {
        if c.name != format!("{}col", e.prefix()) || !blank(at, c.start) {
            return Err(lost());
        }
        if !blank(c.open_end, c.close_start) {
            return Err(lost());
        }
        at = c.end;
    }
    if blank(at, e.close_start) {
        Ok(())
    } else {
        Err(lost())
    }
}

impl Worksheet<'_> {
    /// The sheet-level elements, for reading.
    pub(super) fn shell(&self) -> Result<Shell> {
        Shell::parse(&self.xml, Relationships::default(), &self.wb.limits)
            .map_err(|e| self.context(e))
    }

    pub(super) fn context(&self, e: Error) -> Error {
        e.context(sheet_context(self.name))
    }

    /// The columns with settings of their own, from left to right.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn column_properties(&self) -> Result<Vec<ColumnProperties>> {
        let cols = read_cols(&self.shell()?, &self.wb.limits).map_err(|e| self.context(e))?;
        Ok(cols
            .into_iter()
            .map(|c| ColumnProperties {
                first: c.first,
                last: c.last,
                width: c
                    .get("width")
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|w| w.is_finite())
                    .map(shown_width),
                hidden: matches!(c.get("hidden"), Some("1" | "true")),
                style: c.get("style").and_then(|v| v.parse().ok()).unwrap_or(0),
            })
            .collect())
    }

    /// The rows with a height set by hand or that are hidden, in document
    /// order.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn row_properties(&self) -> Result<Vec<RowProperties>> {
        let rows = row_infos(&self.xml, &self.wb.limits).map_err(|e| self.context(e))?;
        Ok(rows
            .into_iter()
            .map(|(row, height, hidden)| RowProperties {
                row,
                height,
                hidden,
            })
            .collect())
    }

    /// The first cell that scrolls when panes are frozen (`B2` when row 1
    /// and column A stay in place), or `None`.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn frozen_at(&self) -> Result<Option<CellRef>> {
        let read = || {
            let views = self.shell()?.elem("sheetViews", &self.wb.limits)?;
            let pane = views
                .as_ref()
                .and_then(|v| v.child("sheetView"))
                .and_then(|v| v.child("pane"))
                .filter(|p| matches!(p.attr("state"), Some("frozen" | "frozenSplit")));
            let Some(p) = pane else { return Ok(None) };
            // Frozen splits count columns and rows.
            let split = |name| p.num::<f64>(name).unwrap_or(0.0);
            CellRef::new(split("ySplit") as u32, split("xSplit") as u16)
                .map(Some)
                .map_err(|_| Error::corrupt("the frozen pane is outside the sheet"))
        };
        read().map_err(|e: Error| self.context(e))
    }

    /// How the sheet prints. (For the print area and repeated rows see
    /// [`Workbook::defined_names`](crate::Workbook::defined_names).)
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn page_setup(&self) -> Result<PageSetup> {
        read_page_setup(&self.shell()?, &self.wb.limits).map_err(|e| self.context(e))
    }

    /// What the sheet's protection allows, or `None` when it is not
    /// protected.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn protection(&self) -> Result<Option<SheetProtection>> {
        let e = self
            .shell()?
            .elem("sheetProtection", &self.wb.limits)
            .map_err(|e| self.context(e))?;
        let Some(e) = e.filter(|e| e.flag("sheet") == Some(true)) else {
            return Ok(None);
        };
        let mut p = SheetProtection::default();
        for (name, absent, allowed) in p.fields() {
            *allowed = !e.flag(name).unwrap_or(absent);
        }
        Ok(Some(p))
    }

    /// The cells with a value or formula.
    fn filled_cells(&self) -> Result<BTreeSet<CellRef>> {
        let mut out = BTreeSet::new();
        for cell in self.table_cells() {
            let (c, has_formula) = cell.map_err(|e| self.context(e))?;
            if is_filled(&c.value, has_formula) {
                out.insert(c.at);
            }
        }
        Ok(out)
    }
}

fn read_page_setup(shell: &Shell, limits: &Limits) -> Result<PageSetup> {
    let mut p = PageSetup::default();
    let fit = shell
        .elem("sheetPr", limits)?
        .is_some_and(|e| e.child("pageSetUpPr").and_then(|c| c.flag("fitToPage")) == Some(true));
    let setup = shell.elem("pageSetup", limits)?;
    if let Some(e) = &setup {
        p.orientation = match e.attr("orientation") {
            Some("portrait") => Some(Orientation::Portrait),
            Some("landscape") => Some(Orientation::Landscape),
            _ => None,
        };
        p.paper = e.num("paperSize").map(Paper::from_code);
        p.scale = e.num("scale");
    }
    if fit {
        let n = |name| setup.as_ref().and_then(|e| e.num(name)).unwrap_or(1);
        p.fit_to = Some((n("fitToWidth"), n("fitToHeight")));
    }
    if let Some(e) = shell.elem("pageMargins", limits)? {
        let d = Margins::default();
        let n = |name, default| {
            e.num(name)
                .filter(|v: &f64| v.is_finite())
                .unwrap_or(default)
        };
        let m = Margins {
            left: n("left", d.left),
            right: n("right", d.right),
            top: n("top", d.top),
            bottom: n("bottom", d.bottom),
            header: n("header", d.header),
            footer: n("footer", d.footer),
        };
        p.margins = (m != d).then_some(m);
    }
    if let Some(e) = shell.elem("printOptions", limits)? {
        let on = |name| e.flag(name) == Some(true);
        p.center_horizontally = on("horizontalCentered");
        p.center_vertically = on("verticalCentered");
        p.gridlines = on("gridLines");
        p.headings = on("headings");
    }
    if let Some(e) = shell.elem("headerFooter", limits)? {
        let text = |name| {
            let t = decode_ooxml_x(&e.child(name)?.text).into_owned();
            (!t.is_empty()).then_some(t)
        };
        p.header = text("oddHeader");
        p.footer = text("oddFooter");
    }
    Ok(p)
}

impl WorksheetMut<'_> {
    pub(super) fn context(&self, e: Error) -> Error {
        e.context(sheet_context(self.name()))
    }

    pub(super) fn invalid(&self, what: impl Into<String>) -> Error {
        self.context(Error::invalid_input(what))
    }

    pub(super) fn range(&self, range: impl IntoCellRange) -> Result<Range> {
        span::cell_range(range).map_err(|e| self.context(e))
    }

    /// Runs an edit of the sheet-level content. The edit must change the
    /// shell only as its last, infallible step.
    pub(super) fn edit_shell<T>(
        &mut self,
        f: impl FnOnce(&mut Shell, &Limits) -> Result<T>,
    ) -> Result<T> {
        let limits = self.wb.limits.clone();
        let shell = self.wb.shell(self.i)?;
        f(shell, &limits).map_err(|e| self.context(e))
    }

    /// Merges a range into one cell, which shows the top-left cell. Merging
    /// a range that is merged already changes nothing.
    ///
    /// The other cells of the range must be empty: Excel would hide or drop
    /// what they hold, and this crate does not lose data on its own. Clear
    /// them first when you mean it.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range, a single cell, another cell with
    /// content, or a range that overlaps another merge; `Unsupported` when
    /// it touches an Excel table or an array formula (Excel forbids both);
    /// `Corrupt` when the sheet cannot be read.
    pub fn merge(&mut self, range: impl IntoCellRange) -> Result<&mut Self> {
        let range = self.range(range)?;
        if let Some(e) = self.merge_problem(range)? {
            return Err(self.context(e.context(format!("range {}", range_text(range)))));
        }
        self.edit_shell(|shell, limits| {
            if merges(shell, limits)?.contains(&range) {
                return Ok(());
            }
            let p = &shell.prefix;
            let item = format!(r#"<{p}mergeCell ref="{}"/>"#, range_text(range));
            append_to_list(shell, "mergeCells", "mergeCell", &item, limits)
        })?;
        Ok(self)
    }

    /// The merged range that hides the cell at `at`, pending merges
    /// included.
    pub(super) fn hiding_merge(&mut self, at: CellRef) -> Result<Option<Range>> {
        let i = self.i;
        if self.wb.shells[i].is_none() {
            return Ok(self.wb.facts(i)?.merges.hiding(at));
        }
        let limits = self.wb.limits.clone();
        let shell = self.wb.shell(i)?;
        // A list that cannot be read does not block edits of cells.
        let list = match shell.merges.take() {
            Some(m) => m,
            None => Merges::new(merges(shell, &limits).unwrap_or_default()),
        };
        Ok(shell.merges.insert(list).hiding(at))
    }

    fn merge_problem(&mut self, range: Range) -> Result<Option<Error>> {
        if range.0 == range.1 {
            return Ok(Some(Error::invalid_input(
                "a merge needs at least two cells",
            )));
        }
        let merged = self.edit_shell(|shell, limits| merges(shell, limits))?;
        if merged.contains(&range) {
            return Ok(None);
        }
        if let Some(m) = merged.iter().find(|m| overlap(**m, range)) {
            return Ok(Some(Error::invalid_input(format!(
                "it overlaps the merged range {}",
                range_text(*m)
            ))));
        }
        let i = self.i;
        if self
            .wb
            .pending
            .tables
            .iter()
            .any(|((sheet, _), r)| *sheet == i && overlap(*r, range))
        {
            return Ok(Some(Error::unsupported(
                "cells of an Excel table cannot be merged",
            )));
        }
        if let Some(why) = self.wb.facts(i)?.merge_refused(range) {
            return Ok(Some(Error::unsupported(why)));
        }
        Ok(self.filled_cell(range)?.map(|at| {
            Error::invalid_input(format!(
                "cell {at} has content that merging would hide; clear it first"
            ))
        }))
    }

    /// Splits every merged range that lies inside `range`; a single cell
    /// names the merge it belongs to.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range; `NotFound` when nothing there is
    /// merged; `Corrupt` when the sheet cannot be read.
    pub fn unmerge(&mut self, range: impl IntoCellRange) -> Result<&mut Self> {
        let range = self.range(range)?;
        let hit = |m: Range| covers(range, m) || (range.0 == range.1 && overlap(range, m));
        self.edit_shell(|shell, limits| {
            let removed = remove_from_list(shell, "mergeCells", "mergeCell", limits, |e| {
                e.attr("ref").and_then(parse_range).is_some_and(hit)
            })?;
            if removed.is_empty() {
                let e = format!("no merged cells in {}", range_text(range));
                return Err(Error::not_found(e));
            }
            Ok(())
        })?;
        Ok(self)
    }

    /// A cell of `range` other than its first that has a value or formula,
    /// pending edits included.
    fn filled_cell(&mut self, range: Range) -> Result<Option<CellRef>> {
        if self.wb.shell(self.i)?.filled.is_none() {
            let filled = Worksheet::stored(self.wb, self.i)?.filled_cells()?;
            self.wb.shell(self.i)?.filled = Some(filled);
        }
        let edits = &self.wb.edits[self.i];
        let inside = |at: CellRef| at != range.0 && overlap((at, at), range);
        let pending = edits.range(range.0..=range.1).find(|(at, e)| {
            let filled = match e {
                CellEdit::Set { value, .. } => is_filled(value, false),
                CellEdit::Formula { .. } => true,
                CellEdit::Style(_) | CellEdit::Clear => false,
            };
            filled && inside(**at)
        });
        if let Some((at, _)) = pending {
            return Ok(Some(*at));
        }
        let Some(stored) = self.wb.shells[self.i]
            .as_ref()
            .and_then(|s| s.filled.as_ref())
        else {
            return Ok(None);
        };
        // A pending edit other than a format has replaced what is stored.
        let kept = |at: &CellRef| matches!(edits.get(at), None | Some(CellEdit::Style(_)));
        Ok(stored
            .range(range.0..=range.1)
            .copied()
            .find(|at| inside(*at) && kept(at)))
    }

    /// Sets the width of columns (`"B"`, `"B:D"` or a 0-based number) in
    /// characters, the number Excel shows when you drag a column border.
    ///
    /// The conversion assumes Excel's usual default font, Calibri 11; with
    /// another one the width shown differs a little.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad columns or a width outside 0 to 255;
    /// `Corrupt` when the sheet cannot be read.
    pub fn set_column_width(&mut self, columns: impl IntoColumns, width: f64) -> Result<&mut Self> {
        if !(0.0..=MAX_WIDTH).contains(&width) {
            return Err(self.invalid(format!("column width {width} is outside 0 to {MAX_WIDTH}")));
        }
        self.edit_columns(columns, |c| {
            c.set("width", Some(stored_width(width).to_string()));
            c.set("customWidth", set(true));
            c.set("bestFit", None);
        })
    }

    /// Hides or shows columns.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad columns; `Corrupt` when the sheet cannot be
    /// read.
    pub fn set_columns_hidden(
        &mut self,
        columns: impl IntoColumns,
        hidden: bool,
    ) -> Result<&mut Self> {
        self.edit_columns(columns, |c| c.set("hidden", set(hidden)))
    }

    /// Gives whole columns a format. It shows in cells the sheet does not
    /// store and is what a user's new entries there take; cells that are
    /// stored keep their own format, and cells written later with
    /// [`set`](Self::set) do not take it (give those a format with
    /// [`set_style`](Self::set_style)).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad columns or a bad number format; `Corrupt` when
    /// the sheet or style sheet cannot be read.
    pub fn set_column_style(
        &mut self,
        columns: impl IntoColumns,
        style: &Style,
    ) -> Result<&mut Self> {
        let span = span::columns(columns).map_err(|e| self.context(e))?;
        super::sheet::check_style(style).map_err(|e| self.context(e))?;
        let xf = self.wb.styles_mut()?.add(style);
        self.edit_columns(span, |c| c.set("style", Some(xf.to_string())))
    }

    fn edit_columns(
        &mut self,
        columns: impl IntoColumns,
        change: impl Fn(&mut Col),
    ) -> Result<&mut Self> {
        let span = span::columns(columns).map_err(|e| self.context(e))?;
        self.edit_shell(|shell, limits| edit_cols(shell, span, limits, change))?;
        Ok(self)
    }

    /// Sets the height of rows (`"3"`, `"3:5"` counted as Excel shows them,
    /// or a 0-based number) in points.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad rows or a height outside 0 to 409.5;
    /// `Corrupt` when the sheet cannot be read.
    pub fn set_row_height(&mut self, rows: impl IntoRows, height: f64) -> Result<&mut Self> {
        if !(0.0..=MAX_HEIGHT).contains(&height) {
            return Err(self.invalid(format!("row height {height} is outside 0 to {MAX_HEIGHT}")));
        }
        self.edit_rows(rows, |r| r.height = Some(Some(height)))
    }

    /// Lets Excel fit the height of rows to their content again.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad rows; `Corrupt` when the sheet cannot be read.
    pub fn reset_row_height(&mut self, rows: impl IntoRows) -> Result<&mut Self> {
        self.edit_rows(rows, |r| r.height = Some(None))
    }

    /// Hides or shows rows.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad rows; `Corrupt` when the sheet cannot be read.
    pub fn set_rows_hidden(&mut self, rows: impl IntoRows, hidden: bool) -> Result<&mut Self> {
        self.edit_rows(rows, |r| r.hidden = Some(hidden))
    }

    fn edit_rows(
        &mut self,
        rows: impl IntoRows,
        change: impl Fn(&mut RowEdit),
    ) -> Result<&mut Self> {
        let (first, last) = span::rows(rows).map_err(|e| self.context(e))?;
        let shell = self.wb.shell(self.i)?;
        for row in first..=last {
            change(shell.row_mut(row));
        }
        Ok(self)
    }

    /// Freezes the rows above and the columns left of `at`: `"A2"` keeps the
    /// first row in view, `"B1"` the first column, `"B2"` both. Replaces
    /// earlier panes; `"A1"` is the same as [`unfreeze`](Self::unfreeze).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference; `Corrupt` when the sheet cannot
    /// be read.
    pub fn freeze(&mut self, at: impl IntoCellRef) -> Result<&mut Self> {
        let at = self.at(at)?;
        self.edit_view(|raw, p, limits| freeze_view(&raw, p, at, limits))
    }

    /// Removes frozen or split panes.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn unfreeze(&mut self) -> Result<&mut Self> {
        self.freeze(CellRef { row: 0, col: 0 })
    }

    /// Shows or hides the gridlines on screen (for paper see
    /// [`PageSetup::gridlines`]).
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn set_gridlines(&mut self, visible: bool) -> Result<&mut Self> {
        let value = (!visible).then(|| "0".to_owned());
        self.edit_view(|raw, _, limits| set_attrs(&raw, 0, &[("showGridLines", value)], limits))
    }

    /// Sets the zoom in percent.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a zoom outside 10 to 400; `Corrupt` when the sheet
    /// cannot be read.
    pub fn set_zoom(&mut self, percent: u16) -> Result<&mut Self> {
        if !(10..=400).contains(&percent) {
            return Err(self.invalid(format!("zoom {percent} is outside 10 to 400")));
        }
        let z = Some(percent.to_string());
        let sets = [("zoomScale", z.clone()), ("zoomScaleNormal", z)];
        self.edit_view(|raw, _, limits| set_attrs(&raw, 0, &sets, limits))
    }

    /// Changes the first `<sheetView>` (created when there is none).
    fn edit_view(
        &mut self,
        change: impl FnOnce(Vec<u8>, &str, &Limits) -> Result<Vec<u8>>,
    ) -> Result<&mut Self> {
        self.edit_shell(|shell, limits| {
            shell.guard("sheetViews")?;
            let p = shell.prefix.clone();
            let stored = shell.raw("sheetViews").map(<[u8]>::to_vec);
            let usable = match &stored {
                Some(raw) => Elem::parse(raw, limits)?.child("sheetView").is_some(),
                None => false,
            };
            let raw = stored.filter(|_| usable).unwrap_or_else(|| {
                format!(r#"<{p}sheetViews><{p}sheetView workbookViewId="0"/></{p}sheetViews>"#)
                    .into_bytes()
            });
            let views = Elem::parse(&raw, limits)?;
            let view = views
                .child("sheetView")
                .ok_or_else(|| Error::corrupt("no <sheetView>"))?;
            let new = change(raw[view.start..view.end].to_vec(), &p, limits)?;
            shell.put("sheetViews", Some(splice(&raw, view.start, view.end, &new)));
            Ok(())
        })?;
        Ok(self)
    }

    /// Colors the sheet's tab; [`Color::Auto`] removes the color.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a tint outside -1 to 1; `Corrupt` when the sheet cannot be read.
    pub fn set_tab_color(&mut self, color: Color) -> Result<&mut Self> {
        super::sheet::check_color(color).map_err(|e| self.context(e))?;
        self.edit_shell(|shell, limits| {
            let xml = (color != Color::Auto).then(|| color_xml(&shell.prefix, "tabColor", color));
            shell.set_child("sheetPr", "tabColor", xml.as_deref(), &SHEET_PR, limits)
        })?;
        Ok(self)
    }

    /// Sets how the sheet prints. Everything [`PageSetup`] describes becomes
    /// as given; the rest of the sheet's print settings (the printer's own,
    /// headers for the first or even pages, page order) is kept.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a scale outside 10 to 400, a fit above 32 767
    /// pages, a margin that is negative or not below 49 inches, or a header
    /// or footer longer than 255 characters or with characters XML cannot
    /// hold; `Corrupt` when the sheet cannot be read.
    pub fn set_page_setup(&mut self, page: &PageSetup) -> Result<&mut Self> {
        check_page_setup(page).map_err(|e| self.context(e))?;
        self.edit_shell(|shell, limits| {
            if read_page_setup(shell, limits)? == *page {
                return Ok(());
            }
            // Several elements change: all of them or none.
            let mut draft = shell.clone();
            write_page_setup(&mut draft, page, limits)?;
            *shell = draft;
            Ok(())
        })?;
        Ok(self)
    }

    /// Protects the sheet so that users can only do what `allow` lists.
    /// Cells are locked unless their style says otherwise
    /// ([`Style::locked`]`(false)`), so unlock the cells users should fill
    /// in. With a password Excel asks for it before removing the protection.
    ///
    /// This replaces earlier protection. It guards against accidents, not
    /// against intent: the password is stored as a 16-bit check value and
    /// the contents are not encrypted. This crate's own edits ignore it.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a password that is empty, longer than 15
    /// characters or not plain ASCII (for other letters the check value
    /// depends on the computer's code page, so Excel elsewhere would refuse
    /// the right password); `Corrupt` when the sheet cannot be read.
    pub fn protect(
        &mut self,
        allow: &SheetProtection,
        password: Option<&str>,
    ) -> Result<&mut Self> {
        if let Some(p) = password
            && (p.is_empty() || p.len() > 15 || !p.bytes().all(|b| (0x20..0x7f).contains(&b)))
        {
            return Err(self.invalid("a sheet password needs 1 to 15 plain ASCII characters"));
        }
        self.edit_shell(|shell, _| {
            shell.guard("sheetProtection")?;
            let mut xml = format!("<{}sheetProtection", shell.prefix);
            if let Some(p) = password {
                xml.push_str(&format!(r#" password="{:04X}""#, password_hash(p)));
            }
            xml.push_str(r#" sheet="1""#);
            for (name, absent, allowed) in allow.clone().fields() {
                let locked = !*allowed;
                if locked != absent {
                    xml.push_str(&format!(r#" {name}="{}""#, u8::from(locked)));
                }
            }
            xml.push_str("/>");
            shell.put("sheetProtection", Some(xml.into_bytes()));
            Ok(())
        })?;
        Ok(self)
    }

    /// Removes the sheet's protection.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn unprotect(&mut self) -> Result<&mut Self> {
        self.edit_shell(|shell, _| {
            shell.guard("sheetProtection")?;
            shell.put("sheetProtection", None);
            Ok(())
        })?;
        Ok(self)
    }
}

/// A `<sheetView>` with its panes replaced by frozen ones at `at` (none for
/// `A1`).
fn freeze_view(raw: &[u8], p: &str, at: CellRef, limits: &Limits) -> Result<Vec<u8>> {
    let view = Elem::parse(raw, limits)?;
    let panes: Vec<_> = view
        .children
        .iter()
        .filter(|c| c.local() == "pane" || (c.local() == "selection" && c.attr("pane").is_some()))
        .collect();
    let old = !panes.is_empty();
    let raw = without(raw, &panes);
    let (pane, splits) = match (at.row, at.col) {
        (0, 0) => return Ok(raw),
        (0, x) => ("topRight", format!(r#" xSplit="{x}""#)),
        (y, 0) => ("bottomLeft", format!(r#" ySplit="{y}""#)),
        (y, x) => ("bottomRight", format!(r#" xSplit="{x}" ySplit="{y}""#)),
    };
    let mut xml =
        format!(r#"<{p}pane{splits} topLeftCell="{at}" activePane="{pane}" state="frozen"/>"#);
    if pane == "bottomRight" {
        xml.push_str(&format!(
            r#"<{p}selection pane="topRight"/><{p}selection pane="bottomLeft"/>"#
        ));
    }
    xml.push_str(&format!(r#"<{p}selection pane="{pane}"/>"#));
    // A scrolled view would freeze the rows it is scrolled to, not the top.
    let sets = if old {
        vec![]
    } else {
        vec![("topLeftCell", None)]
    };
    let raw = set_attrs(&raw, 0, &sets, limits)?;
    let view = Elem::parse(&raw, limits)?;
    // The unnamed selection belongs to the top left pane and follows `pane`.
    let pane_end = xml.find("/>").map_or(0, |i| i + 2);
    let (pane_xml, selections) = xml.split_at(pane_end);
    let raw = insert_child(&raw, &view, selections.as_bytes(), |n| n != "selection");
    let view = Elem::parse(&raw, limits)?;
    Ok(insert_child(&raw, &view, pane_xml.as_bytes(), |_| true))
}

/// The merged ranges of the list in `shell`.
pub(super) fn merges(shell: &Shell, limits: &Limits) -> Result<Vec<Range>> {
    let Some(raw) = shell.raw("mergeCells") else {
        return Ok(Vec::new());
    };
    // The reader wants a sheet around the list.
    let doc = [b"<worksheet>".as_slice(), raw, b"</worksheet>"].concat();
    merged_ranges(&doc, limits)
}

/// Appends `item` to the list element `list` (created when missing) and
/// keeps its `count`.
pub(super) fn append_to_list(
    shell: &mut Shell,
    list: &str,
    child: &str,
    item: &str,
    limits: &Limits,
) -> Result<()> {
    shell.guard(list)?;
    let (raw, counted) = match shell.raw(list) {
        Some(raw) => (raw.to_vec(), None),
        // Excel counts every list but the links.
        None => (
            format!("<{}{list}/>", shell.prefix).into_bytes(),
            Some(list != "hyperlinks"),
        ),
    };
    let e = Elem::parse(&raw, limits)?;
    let count = e.all(child).count() + 1;
    let mut raw = insert_child(&raw, &e, item.as_bytes(), |n| n == "extLst");
    if counted.unwrap_or(e.attr("count").is_some()) {
        raw = set_attrs(&raw, 0, &[("count", Some(count.to_string()))], limits)?;
    }
    shell.put(list, Some(raw));
    Ok(())
}

/// Removes the children `child` of `list` that `doomed` accepts and returns
/// them; a list left without any goes too.
pub(super) fn remove_from_list(
    shell: &mut Shell,
    list: &str,
    child: &str,
    limits: &Limits,
    doomed: impl Fn(&Elem) -> bool,
) -> Result<Vec<Elem>> {
    shell.guard(list)?;
    let Some(raw) = shell.raw(list) else {
        return Ok(Vec::new());
    };
    let e = Elem::parse(raw, limits)?;
    let gone: Vec<_> = e.all(child).filter(|c| doomed(c)).collect();
    if gone.is_empty() {
        return Ok(Vec::new());
    }
    let left = e.all(child).count() - gone.len();
    let mut new = without(raw, &gone);
    if e.attr("count").is_some() {
        new = set_attrs(&new, 0, &[("count", Some(left.to_string()))], limits)?;
    }
    let removed = gone.into_iter().cloned().collect();
    shell.put(list, (left > 0).then_some(new));
    Ok(removed)
}

fn check_page_setup(p: &PageSetup) -> Result<()> {
    let bad = |m: String| Err(Error::invalid_input(m));
    if let Some(s) = p.scale.filter(|s| !(10..=400).contains(s)) {
        return bad(format!("print scale {s} is outside 10 to 400"));
    }
    if let Some((w, h)) = p.fit_to.filter(|(w, h)| *w > 32_767 || *h > 32_767) {
        return bad(format!("fit to {w} by {h} pages is more than 32767"));
    }
    if let Some(m) = p.margins {
        for v in [m.left, m.right, m.top, m.bottom, m.header, m.footer] {
            if !(0.0..49.0).contains(&v) {
                return bad(format!("page margin {v} is outside 0 to 49 inches"));
            }
        }
    }
    for t in [&p.header, &p.footer].into_iter().flatten() {
        let len = t.encode_utf16().count();
        if len > 255 {
            return bad(format!(
                "a header or footer of {len} characters (limit 255)"
            ));
        }
        if !t.chars().all(is_xml_char) {
            return bad("a header or footer contains an invalid XML character".into());
        }
    }
    Ok(())
}

fn write_page_setup(shell: &mut Shell, page: &PageSetup, limits: &Limits) -> Result<()> {
    let p = shell.prefix.clone();
    // Keep what else <pageSetUpPr> says (automatic page breaks).
    let sheet_pr = shell.elem("sheetPr", limits)?;
    let old = sheet_pr.as_ref().and_then(|e| e.child("pageSetUpPr"));
    let mut attrs: String = old
        .iter()
        .flat_map(|e| &e.attrs)
        .filter(|(k, _)| k != "fitToPage")
        .map(|(k, v)| format!(" {k}=\"{}\"", escape_attr(v)))
        .collect();
    if page.fit_to.is_some() {
        attrs.push_str(r#" fitToPage="1""#);
    }
    let pr = (!attrs.is_empty()).then(|| format!("<{p}pageSetUpPr{attrs}/>"));
    shell.set_child("sheetPr", "pageSetUpPr", pr.as_deref(), &SHEET_PR, limits)?;

    let pages = |n: u16| (n != 1).then(|| n.to_string());
    let fit = page.fit_to.unwrap_or((1, 1));
    let orientation = page.orientation.map(|o| match o {
        Orientation::Portrait => "portrait".to_owned(),
        Orientation::Landscape => "landscape".to_owned(),
    });
    shell.set_attrs(
        "pageSetup",
        &[
            ("paperSize", page.paper.map(|p| p.code().to_string())),
            ("scale", page.scale.map(|s| s.to_string())),
            ("fitToWidth", pages(fit.0)),
            ("fitToHeight", pages(fit.1)),
            ("orientation", orientation),
        ],
        limits,
    )?;
    let m = page.margins.unwrap_or_default();
    let n = |v: f64| Some(v.to_string());
    shell.set_attrs(
        "pageMargins",
        &[
            ("left", n(m.left)),
            ("right", n(m.right)),
            ("top", n(m.top)),
            ("bottom", n(m.bottom)),
            ("header", n(m.header)),
            ("footer", n(m.footer)),
        ],
        limits,
    )?;
    shell.set_attrs(
        "printOptions",
        &[
            ("horizontalCentered", set(page.center_horizontally)),
            ("verticalCentered", set(page.center_vertically)),
            ("headings", set(page.headings)),
            ("gridLines", set(page.gridlines)),
            // gridLinesSet="0" would switch the printed gridlines off.
            ("gridLinesSet", None),
        ],
        limits,
    )?;
    for (name, text) in [("oddHeader", &page.header), ("oddFooter", &page.footer)] {
        let xml = text.as_deref().filter(|t| !t.is_empty()).map(|t| {
            let t = encode_ooxml_x(t);
            format!(
                r#"<{p}{name} xml:space="preserve">{}</{p}{name}>"#,
                escape_text(&t)
            )
        });
        shell.set_child("headerFooter", name, xml.as_deref(), &HEADER_FOOTER, limits)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CellValue, ErrorKind, Rgb, Workbook};

    fn xml(wb: &mut Workbook) -> String {
        let bytes = wb.to_bytes().unwrap();
        let back = Workbook::from_bytes(bytes).unwrap();
        String::from_utf8(back.sheet_xml(0).unwrap().into_owned()).unwrap()
    }

    fn is_invalid<T: std::fmt::Debug>(r: Result<T>) -> bool {
        matches!(r.unwrap_err().kind(), ErrorKind::InvalidInput(_))
    }

    #[test]
    fn widths_round_trip() {
        // Excel's own numbers: 8.43 is stored as 9.140625.
        assert_eq!(stored_width(8.43), 9.140625);
        for w in [0.0, 0.5, 1.0, 8.43, 10.0, 20.5, 255.0] {
            assert!((shown_width(stored_width(w)) - w).abs() < 0.011, "{w}");
        }
    }

    #[test]
    fn known_password_hashes() {
        assert_eq!(password_hash("password"), 0x83AF);
        assert_eq!(password_hash("a"), 0xCE88);
    }

    #[test]
    fn merge_and_unmerge() {
        let mut wb = Workbook::new();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.set("A1", "Başlık").unwrap().set("A3", 1.0).unwrap();
        s.merge("A1:C1").unwrap().merge("A1:C1").unwrap();
        assert!(is_invalid(s.merge("C1:D2").map(|_| ())));
        assert!(is_invalid(s.merge("E5").map(|_| ())));
        assert!(is_invalid(s.merge("A2:B3").map(|_| ())));
        s.merge("A3:B4").unwrap();
        s.set("F2", "x").unwrap().clear("F2").unwrap();
        s.merge("E2:F2").unwrap();
        let out = xml(&mut wb);
        assert!(
            out.contains(r#"<mergeCells count="3"><mergeCell ref="A1:C1"/><mergeCell ref="A3:B4"/><mergeCell ref="E2:F2"/></mergeCells><pageMargins"#),
            "{out}"
        );
        // After saving, stored content counts.
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        assert!(is_invalid(
            s.unmerge("B4").unwrap().merge("A2:A3").map(|_| ())
        ));
        s.unmerge("A1:F2").unwrap();
        assert!(matches!(
            s.unmerge("A1").unwrap_err().kind(),
            ErrorKind::NotFound(_)
        ));
        s.clear("A3").unwrap().merge("A2:A3").unwrap();
        s.unmerge("A2").unwrap();
        assert!(!xml(&mut wb).contains("mergeCell"));
    }

    #[test]
    fn merge_refuses_tables_and_arrays() {
        let table = r#"<table ref="B2:C4"/>"#;
        let rows = r#"<row r="6"><c r="F6"><f t="array" ref="F6:G6">A1:B1</f></c></row>"#;
        let mut wb = crate::workbook::tests::workbook_with(rows, Some(table));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for bad in ["C4:D4", "A1:E9", "G6:G7"] {
            assert!(
                matches!(s.merge(bad).unwrap_err().kind(), ErrorKind::Unsupported(_)),
                "{bad}"
            );
        }
        s.merge("D4:E4").unwrap();
    }

    #[test]
    fn column_spans_split_and_fill() {
        let mut wb = Workbook::new();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.set_column_width("B:F", 20.0).unwrap();
        s.set_columns_hidden("D", true).unwrap();
        s.set_column_width("A:C", 10.0).unwrap();
        s.set_columns_hidden((7, 8), true).unwrap();
        s.set_column_style("F:H", &Style::new().number_format("@"))
            .unwrap();
        assert!(is_invalid(s.set_column_width("A", 256.0).map(|_| ())));
        assert!(is_invalid(s.set_column_width("A", f64::NAN).map(|_| ())));
        let ws = wb.sheet("Sheet1").unwrap();
        let got: Vec<_> = ws
            .column_properties()
            .unwrap()
            .into_iter()
            .map(|c| (c.first, c.last, c.width.unwrap(), c.hidden, c.style != 0))
            .collect();
        assert_eq!(
            got,
            [
                (0, 0, 10.0, false, false),
                (1, 2, 10.0, false, false),
                (3, 3, 20.0, true, false),
                (4, 4, 20.0, false, false),
                (5, 5, 20.0, false, true),
                (6, 6, 8.43, false, true),
                (7, 7, 8.43, true, true),
                (8, 8, 8.43, true, false),
            ]
        );
        let out = xml(&mut wb);
        assert!(
            out.contains("<sheetFormatPr defaultRowHeight=\"15\"/><cols>"),
            "{out}"
        );
        wb.sheet_mut("Sheet1")
            .unwrap()
            .set_columns_hidden("A:XFD", false)
            .unwrap();
        let cols = wb.sheet("Sheet1").unwrap().column_properties().unwrap();
        assert!(cols.iter().all(|c| !c.hidden));
        assert_eq!(cols.last().unwrap().last, 16_383);
    }

    #[test]
    fn rows_and_cells_combine() {
        let mut wb = Workbook::new();
        wb.sheet_mut("Sheet1")
            .unwrap()
            .set_row_height("2:3", 30.0)
            .unwrap()
            .set("B3", "x")
            .unwrap()
            .set_rows_hidden(4, true)
            .unwrap();
        let out = xml(&mut wb);
        assert!(
            out.contains(concat!(
                r#"<sheetData><row r="2" ht="30" customHeight="1"/>"#,
                r#"<row r="3" ht="30" customHeight="1"><c r="B3" t="s"><v>0</v></c></row>"#,
                r#"<row r="5" hidden="1"/></sheetData>"#
            )),
            "{out}"
        );
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.reset_row_height("3").unwrap();
        s.set_rows_hidden("5", false).unwrap();
        assert!(is_invalid(s.set_row_height("1", 500.0).map(|_| ())));
        let rows = wb.sheet("Sheet1").unwrap().row_properties().unwrap();
        assert_eq!(
            rows,
            [RowProperties {
                row: 1,
                height: Some(30.0),
                hidden: false
            }]
        );
        assert_eq!(
            wb.sheet("Sheet1").unwrap().cell("B3").unwrap().value,
            CellValue::Text("x".into())
        );
    }

    #[test]
    fn freeze_replaces_panes() {
        let mut wb = Workbook::new();
        for (at, want) in [
            (
                "B3",
                r#"<pane xSplit="1" ySplit="2" topLeftCell="B3" activePane="bottomRight" state="frozen"/><selection pane="topRight"/><selection pane="bottomLeft"/><selection pane="bottomRight"/>"#,
            ),
            (
                "A2",
                r#"<pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/><selection pane="bottomLeft"/>"#,
            ),
            (
                "C1",
                r#"<pane xSplit="2" topLeftCell="C1" activePane="topRight" state="frozen"/><selection pane="topRight"/>"#,
            ),
        ] {
            wb.sheet_mut("Sheet1").unwrap().freeze(at).unwrap();
            let out = xml(&mut wb);
            let want = format!(r#"<sheetView workbookViewId="0">{want}</sheetView>"#);
            assert!(out.contains(&want), "{out}");
            let got = wb.sheet("Sheet1").unwrap().frozen_at().unwrap();
            assert_eq!(got, Some(at.parse().unwrap()));
        }
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.unfreeze()
            .unwrap()
            .set_gridlines(false)
            .unwrap()
            .set_zoom(80)
            .unwrap();
        assert!(is_invalid(s.set_zoom(5).map(|_| ())));
        assert_eq!(wb.sheet("Sheet1").unwrap().frozen_at().unwrap(), None);
        let out = xml(&mut wb);
        assert!(!out.contains("pane"), "{out}");
        assert!(
            out.contains(r#"showGridLines="0" zoomScale="80" zoomScaleNormal="80""#),
            "{out}"
        );
    }

    #[test]
    fn freeze_resets_a_scrolled_view() {
        let l = Limits::default();
        let raw = br#"<sheetView topLeftCell="A50" workbookViewId="0"><selection activeCell="C60" sqref="C60"/><extLst/></sheetView>"#;
        let at = "A2".parse().unwrap();
        let out = String::from_utf8(freeze_view(raw, "", at, &l).unwrap()).unwrap();
        assert_eq!(
            out,
            r#"<sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/><selection activeCell="C60" sqref="C60"/><selection pane="bottomLeft"/><extLst/></sheetView>"#
        );
        let a1 = CellRef { row: 0, col: 0 };
        let back = String::from_utf8(freeze_view(out.as_bytes(), "", a1, &l).unwrap()).unwrap();
        assert!(
            back.contains(r#"C60"/><extLst/>"#) && !back.contains("pane"),
            "{back}"
        );
    }

    #[test]
    fn page_setup_round_trips_and_keeps_the_rest() {
        let mut wb = Workbook::new();
        let page = PageSetup {
            orientation: Some(Orientation::Landscape),
            paper: Some(Paper::A4),
            scale: Some(90),
            fit_to: Some((1, 0)),
            margins: Some(Margins {
                left: 0.25,
                ..Margins::default()
            }),
            center_horizontally: true,
            center_vertically: false,
            gridlines: true,
            headings: true,
            header: Some("&LŞirket & Ortakları <1>".into()),
            footer: Some(" &P / &N ".into()),
        };
        wb.sheet_mut("Sheet1")
            .unwrap()
            .set_tab_color(Color::Rgb(Rgb(255, 0, 0)))
            .unwrap()
            .set_page_setup(&page)
            .unwrap();
        assert_eq!(wb.sheet("Sheet1").unwrap().page_setup().unwrap(), page);
        let out = xml(&mut wb);
        for part in [
            r#"<sheetPr><tabColor rgb="FFFF0000"/><pageSetUpPr fitToPage="1"/></sheetPr><dimension"#,
            r#"<printOptions horizontalCentered="1" headings="1" gridLines="1"/><pageMargins left="0.25""#,
            r#"<pageSetup paperSize="9" scale="90" fitToHeight="0" orientation="landscape"/><headerFooter>"#,
        ] {
            assert!(out.contains(part), "missing {part} in {out}");
        }
        wb.sheet_mut("Sheet1")
            .unwrap()
            .set_page_setup(&PageSetup::default())
            .unwrap();
        let out = xml(&mut wb);
        for gone in ["pageSetup", "pageSetUpPr", "printOptions", "headerFooter"] {
            assert!(!out.contains(gone), "{gone} in {out}");
        }
        assert!(out.contains("tabColor"));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for bad in [
            PageSetup {
                scale: Some(9),
                ..PageSetup::default()
            },
            PageSetup {
                header: Some("x".repeat(256)),
                ..PageSetup::default()
            },
            PageSetup {
                margins: Some(Margins {
                    top: f64::NAN,
                    ..Margins::default()
                }),
                ..PageSetup::default()
            },
        ] {
            assert!(is_invalid(s.set_page_setup(&bad).map(|_| ())));
        }
    }

    #[test]
    fn protection_round_trips() {
        let mut wb = Workbook::new();
        assert_eq!(wb.sheet("Sheet1").unwrap().protection().unwrap(), None);
        let allow = SheetProtection {
            sort: true,
            select_locked: false,
            ..SheetProtection::default()
        };
        wb.sheet_mut("Sheet1")
            .unwrap()
            .protect(&allow, Some("password"))
            .unwrap();
        let out = xml(&mut wb);
        assert!(
            out.contains(r#"</sheetData><sheetProtection password="83AF" sheet="1" objects="1" scenarios="1" selectLockedCells="1" sort="0"/>"#)
                || out.contains(r#"<sheetData/><sheetProtection password="83AF" sheet="1" objects="1" scenarios="1" selectLockedCells="1" sort="0"/>"#),
            "{out}"
        );
        assert_eq!(
            wb.sheet("Sheet1").unwrap().protection().unwrap(),
            Some(allow)
        );
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for bad in ["", "şifre", "1234567890123456"] {
            assert!(is_invalid(
                s.protect(&SheetProtection::default(), Some(bad))
                    .map(|_| ())
            ));
        }
        s.unprotect().unwrap();
        assert_eq!(wb.sheet("Sheet1").unwrap().protection().unwrap(), None);
    }

    #[test]
    fn discard_drops_sheet_edits() {
        let mut wb = Workbook::new();
        let before = wb.to_bytes().unwrap();
        wb.sheet_mut("Sheet1")
            .unwrap()
            .merge("A1:B1")
            .unwrap()
            .freeze("A2")
            .unwrap();
        wb.discard_edits();
        assert_eq!(wb.to_bytes().unwrap(), before);
    }
}
