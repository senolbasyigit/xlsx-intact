//! [`Worksheet`] (reading) and [`WorksheetMut`] (editing).

use super::{Workbook, sheet_context};
use crate::model::span::range_text;
use crate::model::{CellRef, CellValue, Color, Fill, IntoCellRef, SharedStrings, Style, Styles};
use crate::sheet::{Cell, CellEdit, DATE1904_OFFSET, SheetReader, merged_ranges};
use crate::xml::{Event, XmlReader, local_name};
use crate::{Error, Result};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Number format given to dates written into a cell that has none.
const DATE_FORMAT: &str = "yyyy-mm-dd";

/// `at` as a cell reference; errors carry the sheet (and the text given).
fn cell_ref(sheet: &str, at: impl IntoCellRef) -> Result<CellRef> {
    at.into_cell_ref()
        .and_then(|r| CellRef::new(r.row, r.col))
        .map_err(|e| e.context(sheet_context(sheet)))
}

/// A read-only view of one worksheet, from [`Workbook::sheet`].
///
/// It shows the sheet with the workbook's pending (unsaved) edits applied.
/// Cells are read by streaming the sheet's XML; nothing is cached, so
/// [`cell`](Self::cell) scans the sheet each time it is called. For many
/// cells, iterate [`cells`](Self::cells) once.
pub struct Worksheet<'a> {
    /// Index of the sheet in the workbook.
    pub(super) i: usize,
    pub(super) name: &'a str,
    pub(super) xml: Cow<'a, [u8]>,
    sst: Cow<'a, SharedStrings>,
    styles: &'a Styles,
    pub(super) wb: &'a Workbook,
    pending_edits: bool,
}

impl std::fmt::Debug for Worksheet<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worksheet")
            .field("name", &self.name)
            .field("xml_len", &self.xml.len())
            .field("pending_edits", &self.pending_edits)
            .finish_non_exhaustive()
    }
}

impl<'a> Worksheet<'a> {
    pub(super) fn new(wb: &'a Workbook, i: usize) -> Result<Self> {
        let mut sheet = Self::stored(wb, i)?;
        if wb.is_edited(i)
            && let Some(xml) = wb.patched_xml(i, sheet.sst.to_mut())?
        {
            sheet.xml = Cow::Owned(xml);
            sheet.pending_edits = true;
        }
        Ok(sheet)
    }

    /// The stored sheet, before any edits are applied.
    pub(super) fn stored(wb: &'a Workbook, i: usize) -> Result<Self> {
        Ok(Worksheet {
            i,
            name: &wb.sheets[i].name,
            xml: wb.sheet_xml(i)?,
            sst: Cow::Borrowed(wb.sst()?),
            styles: wb.styles()?,
            wb,
            pending_edits: false,
        })
    }

    /// The sheet's name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name
    }

    pub(crate) fn limits(&self) -> &crate::Limits {
        &self.wb.limits
    }

    /// The cell at `at` (such as `"B7"`, a [`CellRef`] or a 0-based
    /// `(row, column)` pair; see [`IntoCellRef`]). A cell that is not stored in the
    /// sheet is returned as empty: `CellValue::Empty`, no formula, style 0.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when `at` is not a cell reference; `Corrupt` when the
    /// cell's own value cannot be read, or the sheet cannot be read up to the
    /// cell. A bad value in another cell does not matter.
    pub fn cell(&self, at: impl IntoCellRef) -> Result<Cell> {
        let at = cell_ref(self.name, at)?;
        let mut reader = self.reader();
        while let Some(cell) = reader.next() {
            match cell {
                Ok(cell) if cell.at == at => return Ok(cell),
                Ok(_) => {}
                Err(e) if reader.is_fused() || reader.last_at() == Some(at) => {
                    return Err(e.context(sheet_context(self.name)));
                }
                Err(_) => {}
            }
        }
        Ok(Cell {
            at,
            value: CellValue::Empty,
            formula: None,
            style: 0,
        })
    }

    /// Every stored cell, in document order (row by row as Excel writes
    /// them). Styled cells without a value are included with
    /// `CellValue::Empty`.
    ///
    /// A cell whose value cannot be read (such as an unknown error code or
    /// a shared string index past the table) yields an error naming the
    /// cell, and the iteration goes on with the next cell. Malformed XML or
    /// a bad row or cell position yields one error and ends the iteration.
    pub fn cells(&self) -> impl Iterator<Item = Result<Cell>> + '_ {
        self.reader()
            .map(|c| c.map_err(|e| e.context(sheet_context(self.name))))
    }

    fn reader(&self) -> SheetReader<'_> {
        SheetReader::new(&self.xml, &self.sst, self.styles, &self.wb.limits)
            .date1904(self.wb.date1904)
    }

    /// Merged ranges in document order, each as its top-left and bottom-right
    /// cells. The list is empty when the sheet has no merges.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML or a missing or invalid merge reference;
    /// `LimitExceeded` past the XML depth limit.
    pub fn merged_ranges(&self) -> Result<Vec<(CellRef, CellRef)>> {
        merged_ranges(&self.xml, &self.wb.limits).map_err(|e| e.context(sheet_context(self.name)))
    }

    /// The first and last cell of the used area: the sheet's own
    /// `<dimension>` when present, else the bounding box of the stored cells.
    /// `None` for a sheet without cells, and for a sheet whose structure
    /// cannot be read (use [`cells`](Self::cells) to see the error); cells
    /// with unreadable values still count.
    #[must_use]
    pub fn used_range(&self) -> Option<(CellRef, CellRef)> {
        let mut range: Option<(CellRef, CellRef)> = None;
        let mut reader = self.reader().without_values();
        while let Some(cell) = reader.next() {
            let at = match cell {
                Ok(c) => c.at,
                Err(_) if reader.is_fused() => return None,
                Err(_) => reader.last_at()?,
            };
            range = Some(match range {
                None => (at, at),
                Some((a, b)) => (
                    CellRef {
                        row: a.row.min(at.row),
                        col: a.col.min(at.col),
                    },
                    CellRef {
                        row: b.row.max(at.row),
                        col: b.col.max(at.col),
                    },
                ),
            });
        }
        range.map(|bounds| self.dimension().unwrap_or(bounds))
    }

    /// The `ref` of `<dimension>`, a child of the root before `<sheetData>`.
    fn dimension(&self) -> Option<(CellRef, CellRef)> {
        let mut r = XmlReader::new(&self.xml, &self.wb.limits);
        let mut depth = 0usize;
        while let Some(ev) = r.next().ok()? {
            let (tag, empty) = match ev {
                Event::Start(t) => (t, false),
                Event::Empty(t) => (t, true),
                Event::End(_) => {
                    depth = depth.saturating_sub(1);
                    continue;
                }
                _ => continue,
            };
            if depth == 1 {
                match local_name(tag.name) {
                    b"dimension" => {
                        let value = tag
                            .attrs()
                            .filter_map(|a| a.ok())
                            .find(|(k, _)| *k == b"ref")?
                            .1;
                        let (a, b) = value.split_once(':').unwrap_or((&value, &value));
                        let (a, b) = (a.parse::<CellRef>().ok()?, b.parse::<CellRef>().ok()?);
                        return Some((a.min(b), a.max(b)));
                    }
                    b"sheetData" => return None,
                    _ => {}
                }
            }
            if !empty {
                depth += 1;
            }
        }
        None
    }
}

impl Worksheet<'_> {
    /// A shared-formula dependent has an `<f/>` but no formula text. Table
    /// scans need its presence both for totals and for overwrite checks.
    pub(crate) fn table_cells(&self) -> impl Iterator<Item = Result<(Cell, bool)>> + '_ {
        let mut reader = self.reader();
        std::iter::from_fn(move || {
            let cell = reader.next()?;
            let has_formula = reader.last_formula() != crate::sheet::FormulaKind::None;
            Some(cell.map(|cell| (cell, has_formula)))
        })
    }

    /// Finds the first cell in row-major order whose title matches `header`.
    /// Matching ignores case, treats dotted and dotless i alike, trims the
    /// ends and collapses runs of whitespace. The entire title must match.
    ///
    /// # Errors
    ///
    /// `NotFound` if no match occurs within the first
    /// [`max_table_header_rows`](crate::Limits::max_table_header_rows) rows,
    /// `InvalidInput` for duplicate folded titles on the matching row.
    /// Reading cells or merged ranges can also fail.
    pub fn find_table(&self, header: &str) -> Result<crate::Table> {
        let mut cells = self.reader();
        cells.limit_rows(u32::try_from(self.wb.limits.max_table_header_rows).unwrap_or(u32::MAX));
        crate::Table::find(cells, self.merged_ranges()?, header)
            .map_err(|e| e.context(sheet_context(self.name)))
    }
}

/// An editable view of one worksheet, from [`Workbook::sheet_mut`] or
/// [`Workbook::add_sheet`].
///
/// Edits are checked when made and kept in the workbook until it is saved;
/// [`Workbook::sheet`] already shows them. A later edit of the same cell
/// replaces the earlier one, except that a style and a value combine: after
/// `set` then `set_style` (or the other way round) the cell has both.
/// Methods return `&mut Self` so edits can be chained. Cells are named by
/// anything [`IntoCellRef`]: `"B7"`, a [`CellRef`] or a 0-based
/// `(row, column)` pair.
#[derive(Debug)]
pub struct WorksheetMut<'a> {
    pub(super) wb: &'a mut Workbook,
    pub(super) i: usize,
}

impl<'a> WorksheetMut<'a> {
    pub(super) fn new(wb: &'a mut Workbook, i: usize) -> Self {
        WorksheetMut { wb, i }
    }

    pub(super) fn name(&self) -> &str {
        &self.wb.sheets[self.i].name
    }

    pub(super) fn at(&self, at: impl IntoCellRef) -> Result<CellRef> {
        cell_ref(self.name(), at)
    }

    pub(super) fn cell_error(&self, at: CellRef, e: Error) -> Error {
        e.context(format!("cell {at}"))
            .context(sheet_context(self.name()))
    }

    fn edits(&mut self) -> &mut BTreeMap<CellRef, CellEdit> {
        &mut self.wb.edits[self.i]
    }

    /// The cell format a pending edit gives the cell, if it sets one.
    fn pending_style(&self, at: CellRef) -> Option<u32> {
        match self.wb.edits[self.i].get(&at)? {
            CellEdit::Set { style, .. } | CellEdit::Formula { style, .. } => *style,
            CellEdit::Style(xf) => Some(*xf),
            CellEdit::Clear => None,
        }
    }

    /// Checks that the value or formula of the cell at `at` may change:
    /// not a shared-formula master, not part of an array formula, not in a
    /// table's header row.
    fn check_content_edit(&mut self, at: CellRef) -> Result<()> {
        let i = self.i;
        if self.wb.pending.tables.iter().any(|((sheet, _), (a, b))| {
            *sheet == i && a.row == at.row && (a.col..=b.col).contains(&at.col)
        }) {
            return Err(self.cell_error(
                at,
                Error::unsupported("editing a table header cell is not supported yet"),
            ));
        }
        let refused = self.wb.facts(i)?.content_edit_refused(at);
        match refused {
            Some(why) => Err(self.cell_error(at, Error::unsupported(why))),
            None => Ok(()),
        }
    }

    /// Refuses content in a cell that a merge hides: nobody would see it.
    fn check_visible(&mut self, at: CellRef) -> Result<()> {
        match self.hiding_merge(at)? {
            Some(m) => {
                let e = Error::invalid_input(format!(
                    "the merged range {} hides this cell; write to {}",
                    range_text(m),
                    m.0
                ));
                Err(self.cell_error(at, e))
            }
            None => Ok(()),
        }
    }

    /// The cell format stored in the sheet (0 for a missing cell).
    fn stored_style(&mut self, at: CellRef) -> Result<u32> {
        let i = self.i;
        let style = self.wb.facts(i)?.style(at);
        style.map_err(|e| self.cell_error(at, e))
    }

    /// Writes a value: text, a number, a boolean, an error, a date or
    /// `CellValue::Empty` (which clears the value). The cell keeps its
    /// format, except that a `CellValue::DateTime` written into a cell whose
    /// format is not a date format gets the number format `yyyy-mm-dd`
    /// added to its format (a copy of the format with only the number format
    /// changed: font, fill, borders, alignment and protection are kept), so
    /// Excel shows a date rather than a serial number. Any formula in the
    /// cell is removed.
    ///
    /// A `DateTime` is a 1900-system serial; in a workbook using the 1904
    /// date system ([`Workbook::is_date1904`]) it is stored as the matching
    /// 1904 serial (1462 less). A plain `Number` is stored as given, so a
    /// `Number(x)` written into a date-formatted cell of a 1904 workbook
    /// reads back as `DateTime(x + 1462)`; write dates as `DateTime`.
    ///
    /// Text is limited to 32 767 characters (UTF-16 units, as Excel counts).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference, a number that is NaN or
    /// infinite, text longer than 32 767 characters, a date before
    /// 1904-01-01 in a 1904 workbook, or a value for a cell that a merged
    /// range hides. `Unsupported` (until a later version)
    /// for the master cell of a shared formula, any cell of an array formula
    /// and a cell in a table's header row; their format can still be set.
    /// `Corrupt` when the sheet or style sheet cannot be read. Errors name
    /// the sheet and cell; a refused edit is not recorded.
    pub fn set(&mut self, at: impl IntoCellRef, v: impl Into<CellValue>) -> Result<&mut Self> {
        let at = self.at(at)?;
        let mut value = v.into();
        let date_base = self.check_set(at, &value)?;
        if let CellValue::DateTime(n) = &mut value
            && self.wb.date1904
        {
            *n -= DATE1904_OFFSET;
        }
        let style = match date_base {
            Some(xf) => Some(self.wb.styles_mut()?.with_num_fmt(xf, DATE_FORMAT)),
            None => self.pending_style(at),
        };
        self.edits().insert(at, CellEdit::Set { value, style });
        Ok(self)
    }

    /// All fallible checks for set, without recording an edit or adding a
    /// style. Returns the base format if a date format needs to be added.
    pub(super) fn check_set(&mut self, at: CellRef, value: &CellValue) -> Result<Option<u32>> {
        if let CellValue::Number(n) | CellValue::DateTime(n) = value
            && !n.is_finite()
        {
            let e = Error::invalid_input(format!("{n} is not a finite number"));
            return Err(self.cell_error(at, e));
        }
        if let CellValue::Text(t) = value {
            let units = t.encode_utf16().count();
            if units > MAX_TEXT {
                let e = Error::invalid_input(format!(
                    "text of {units} characters is longer than Excel's limit of {MAX_TEXT}"
                ));
                return Err(self.cell_error(at, e));
            }
        }
        if let CellValue::DateTime(n) = value
            && self.wb.date1904
            && *n < DATE1904_OFFSET
        {
            let e = Error::invalid_input(format!(
                "serial {n} is before 1904-01-01, the first date of this workbook's 1904 date system"
            ));
            return Err(self.cell_error(at, e));
        }
        self.check_content_edit(at)?;
        if *value != CellValue::Empty {
            self.check_visible(at)?;
        }
        if matches!(value, CellValue::DateTime(_)) {
            let xf = match self.pending_style(at) {
                Some(xf) => xf,
                None => self.stored_style(at)?,
            };
            if !self.wb.styles()?.is_date(xf) {
                return Ok(Some(xf));
            }
        }
        Ok(None)
    }

    /// Writes a formula such as `"SUM(A1:A3)"`, keeping the cell's format.
    /// A leading `=` is optional. No value is cached: when the workbook is
    /// saved, it is marked so Excel recalculates on open.
    ///
    /// The formula is stored as given, in the form Excel uses in its files,
    /// which is the en-US one: English function names (`SUM`, not `TOPLA`),
    /// `,` between arguments and `.` as the decimal point, whatever the
    /// language Excel shows. Checks cover XML characters, length (at most
    /// 8 192 characters), quotes, brackets and parentheses. Other mistakes
    /// show in Excel as `#NAME?` or a repair prompt.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference, an empty formula, a character
    /// outside XML 1.0, more than 8 192 characters, a string literal, quoted sheet name or
    /// structured reference that is not closed, parentheses that do not
    /// balance (outside those), or a cell that a merged range hides;
    /// `Unsupported` and `Corrupt` as for [`set`](Self::set).
    pub fn set_formula(&mut self, at: impl IntoCellRef, f: &str) -> Result<&mut Self> {
        let at = self.at(at)?;
        if let Err(e) = check_formula(f.strip_prefix('=').unwrap_or(f)) {
            return Err(self.cell_error(at, e));
        }
        self.check_content_edit(at)?;
        self.check_visible(at)?;
        let style = self.pending_style(at);
        self.edits().insert(
            at,
            CellEdit::Formula {
                text: f.to_owned(),
                style,
            },
        );
        Ok(self)
    }

    /// Gives the cell the format `s`, keeping its value and formula.
    ///
    /// `s` becomes the cell's whole format. Font fields left at `None`, and
    /// an automatic font color, take the workbook's default font; other
    /// font features of the default font (its family, for instance) carry
    /// over. An identical existing font, fill, border or format is reused;
    /// otherwise one is appended. A [`Fill::Other`](crate::Fill::Other)
    /// (a gradient, say) cannot be written this way and gives no fill.
    ///
    /// A style read with [`Workbook::style`] from this workbook remembers
    /// its format: written back unchanged it is that format; changed, it
    /// becomes a copy of that format with only the changed parts replaced,
    /// so what `Style` does not describe (a gradient fill, a superscript
    /// font, unknown attributes) is kept. To copy a format exactly, use
    /// [`set_style_id`](Self::set_style_id) with another cell's
    /// [`Cell::style`].
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference, or a number format longer than
    /// 255 characters or holding control characters or U+FFFE/U+FFFF; `Corrupt` when the
    /// style sheet cannot be read.
    pub fn set_style(&mut self, at: impl IntoCellRef, s: &Style) -> Result<&mut Self> {
        let at = self.at(at)?;
        check_style(s).map_err(|e| self.cell_error(at, e))?;
        let xf = self.wb.styles_mut()?.add(s);
        self.put_style(at, xf);
        Ok(self)
    }

    /// Gives the cell the existing cell format `xf`, such as the
    /// [`Cell::style`] of another cell, keeping its value and formula. This
    /// copies a format exactly, including what [`Style`] cannot express.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference or an `xf` the style sheet does
    /// not have; `Corrupt` when the style sheet cannot be read.
    pub fn set_style_id(&mut self, at: impl IntoCellRef, xf: u32) -> Result<&mut Self> {
        let at = self.at(at)?;
        self.check_style_id(at, xf)?;
        self.put_style(at, xf);
        Ok(self)
    }

    pub(super) fn check_style_id(&self, at: CellRef, xf: u32) -> Result<()> {
        let count = self.wb.styles()?.cell_format_count();
        if usize::try_from(xf).map_or(true, |i| i >= count) {
            let e = Error::invalid_input(format!(
                "cell format {xf} does not exist (the workbook has {count})"
            ));
            return Err(self.cell_error(at, e));
        }
        Ok(())
    }

    /// Records format `xf` for the cell, combined with a pending edit.
    fn put_style(&mut self, at: CellRef, xf: u32) {
        let edit = match self.edits().remove(&at) {
            Some(CellEdit::Set { value, .. }) => CellEdit::Set {
                value,
                style: Some(xf),
            },
            Some(CellEdit::Formula { text, .. }) => CellEdit::Formula {
                text,
                style: Some(xf),
            },
            Some(CellEdit::Clear) => CellEdit::Set {
                value: CellValue::Empty,
                style: Some(xf),
            },
            Some(CellEdit::Style(_)) | None => CellEdit::Style(xf),
        };
        self.edits().insert(at, edit);
    }

    /// Removes the cell's value and formula, keeping its format (including
    /// one given by a pending [`set_style`](Self::set_style)).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference; `Unsupported` and `Corrupt` as
    /// for [`set`](Self::set).
    pub fn clear(&mut self, at: impl IntoCellRef) -> Result<&mut Self> {
        let at = self.at(at)?;
        self.check_content_edit(at)?;
        let edit = match self.pending_style(at) {
            Some(xf) => CellEdit::Set {
                value: CellValue::Empty,
                style: Some(xf),
            },
            None => CellEdit::Clear,
        };
        self.edits().insert(at, edit);
        Ok(self)
    }
}

impl WorksheetMut<'_> {
    /// The cell at `at`, including pending edits, as in [`Worksheet::cell`].
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference; `Corrupt` when the cell or
    /// the parts needed to read it cannot be read.
    pub fn cell(&self, at: impl IntoCellRef) -> Result<Cell> {
        let at = self.at(at)?;
        let (mut value, formula, style) = match self.wb.edits[self.i].get(&at) {
            None => return Worksheet::stored(self.wb, self.i)?.cell(at),
            // Decode the stored value with its new format, which may change
            // whether a number is a date.
            Some(CellEdit::Style(_)) => return Worksheet::new(self.wb, self.i)?.cell(at),
            Some(CellEdit::Set { value, style }) => (value.clone(), None, *style),
            Some(CellEdit::Formula { text, style }) => (
                CellValue::Empty,
                Some(text.strip_prefix('=').unwrap_or(text).to_owned()),
                *style,
            ),
            // Clear is rare; defer to the canonical applied read so this
            // never disagrees with `Worksheet::cell` on a cleared cell's style.
            Some(CellEdit::Clear) => return Worksheet::new(self.wb, self.i)?.cell(at),
        };
        // The content edit check already gathered the stored formats.
        let style = match style {
            Some(xf) => xf,
            None => self.wb.facts[self.i]
                .as_ref()
                .ok_or_else(|| Error::corrupt("sheet facts not gathered"))?
                .style(at)
                .map_err(|e| self.cell_error(at, e))?,
        };
        if let CellValue::Number(n) | CellValue::DateTime(n) = value {
            value = if self.wb.styles()?.is_date(style) {
                let offset = if self.wb.date1904 {
                    DATE1904_OFFSET
                } else {
                    0.0
                };
                CellValue::DateTime(n + offset)
            } else {
                CellValue::Number(n)
            };
        }
        Ok(Cell {
            at,
            value,
            formula,
            style,
        })
    }

    /// The used area including pending edits, as in [`Worksheet::used_range`].
    /// Returns `None` for an empty or unreadable sheet.
    #[must_use]
    pub fn used_range(&self) -> Option<(CellRef, CellRef)> {
        Worksheet::new(self.wb, self.i).ok()?.used_range()
    }
}

impl WorksheetMut<'_> {
    /// Updates the row matching `key`, or appends one below the last data
    /// row. Titles and text keys use [`Worksheet::find_table`] matching.
    /// Other keys are compared by value and type. Pending edits are visible.
    ///
    /// Updates write only fields whose values differ, including case.
    /// Inserts write the key and fields, copying each format from the last
    /// data row or keeping the target format when there are no data rows.
    /// All checks run before the first edit.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown column, `InvalidInput` for an empty or
    /// ambiguous key, conflicting fields or a change to the key. `Unsupported`
    /// for overwriting a formula or inserting into a total, filter or Excel
    /// table, directly below a filter or Excel table, or when a table part
    /// cannot be resolved. Read errors and [`set`](Self::set) checks apply.
    pub fn upsert_by(
        &mut self,
        table: &crate::Table,
        key_col: &str,
        key: impl Into<CellValue>,
        fields: &[(&str, CellValue)],
    ) -> Result<crate::Upsert> {
        let ws = Worksheet::new(self.wb, self.i)?;
        let plan = table
            .upsert_plan(&ws, key_col, key.into(), fields)
            .map_err(|e| e.context(sheet_context(self.name())))?;
        if plan.created {
            let mut staged;
            let pkg = if self.wb.pending.tables.keys().any(|(i, _)| *i == self.i) {
                staged = self.wb.pkg.clone();
                self.wb.pending.apply(&mut staged)?;
                self.wb.write_sheet_parts(&mut staged, self.i)?;
                &staged
            } else {
                &self.wb.pkg
            };
            super::facts::check_insert(
                pkg,
                self.wb.worksheet_part(self.i)?,
                &ws.xml,
                &self.wb.limits,
                table,
                plan.row,
            )
            .map_err(|e| e.context(sheet_context(self.name())))?;
        }
        for (at, value, style) in &plan.writes {
            self.check_set(*at, value)?;
            if let Some(xf) = style {
                self.check_style_id(*at, *xf)?;
            }
        }
        let mut changed = Vec::with_capacity(plan.writes.len());
        for (at, value, style) in plan.writes {
            // The format first: a date then gets a date format added to it
            // where the copied one has none.
            if let Some(xf) = style {
                self.set_style_id(at, xf)?;
            }
            self.set(at, value)?;
            changed.push(at);
        }
        Ok(crate::Upsert {
            row: plan.row,
            created: plan.created,
            changed,
        })
    }
}

/// Longest text a cell holds, in UTF-16 units.
const MAX_TEXT: usize = 32_767;
/// Longest formula Excel accepts, in characters.
const MAX_FORMULA: usize = 8_192;
/// Longest number format code Excel accepts, in characters.
const MAX_NUMBER_FORMAT: usize = 255;

/// Checks a formula (without its `=`): not empty, not too long, every
/// literal, quoted name and bracket closed, and parentheses balanced outside `"..."` literals, `'...'` sheet names and
/// `[...]` structured references (where `'` escapes the next character).
pub(super) fn check_formula(f: &str) -> Result<()> {
    if !f.chars().all(crate::xml::is_xml_char) {
        return Err(Error::invalid_input(
            "formula contains an invalid XML character",
        ));
    }
    if f.trim().is_empty() {
        return Err(Error::invalid_input("empty formula"));
    }
    let len = f.chars().count();
    if len > MAX_FORMULA {
        return Err(Error::invalid_input(format!(
            "formula of {len} characters is longer than Excel's limit of {MAX_FORMULA}"
        )));
    }
    let unbalanced = || Error::invalid_input("the formula's parentheses do not balance");
    let (mut depth, mut brackets) = (0usize, 0usize);
    let mut chars = f.chars();
    while let Some(c) = chars.next() {
        if brackets > 0 {
            match c {
                '\'' => {
                    chars.next();
                }
                '[' => brackets += 1,
                ']' => brackets -= 1,
                _ => {}
            }
            continue;
        }
        match c {
            // A doubled quote inside a literal ends and reopens it, which
            // leaves the state as it was.
            '"' | '\'' => {
                if !chars.by_ref().any(|d| d == c) {
                    return Err(Error::invalid_input(if c == '"' {
                        "the formula has a text literal (\"...\") that is not closed"
                    } else {
                        "the formula has a quoted sheet name ('...') that is not closed"
                    }));
                }
            }
            '[' => brackets = 1,
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1).ok_or_else(unbalanced)?,
            _ => {}
        }
    }
    if brackets > 0 {
        return Err(Error::invalid_input(
            "the formula has a structured reference ([...]) that is not closed",
        ));
    }
    if depth != 0 {
        return Err(unbalanced());
    }
    Ok(())
}

/// Checks what of a style Excel could refuse.
pub(super) fn check_style(s: &Style) -> Result<()> {
    let bad = |m: String| Err(Error::invalid_input(m));
    if let Some(name) = &s.font.name {
        let len = name.encode_utf16().count();
        if !(1..=31).contains(&len) || name.chars().any(|c| !crate::xml::is_xml_char(c)) {
            return bad("a font name needs 1 to 31 characters that XML can hold".into());
        }
    }
    if let Some(size) = s.font.size.filter(|n| !(1.0..=409.0).contains(n)) {
        return bad(format!("font size {size} is outside 1 to 409"));
    }
    if !matches!(s.align.rotation, 0..=180 | 255) {
        return bad(format!(
            "text rotation {} is neither 0 to 180 nor 255",
            s.align.rotation
        ));
    }
    check_color(s.font.color)?;
    match s.fill {
        Fill::Solid(c) => check_color(c)?,
        Fill::Pattern { fg, bg, .. } => {
            check_color(fg)?;
            check_color(bg)?;
        }
        Fill::None | Fill::Other => {}
    }
    let b = &s.borders;
    for line in [b.left, b.right, b.top, b.bottom, b.diagonal]
        .into_iter()
        .flatten()
    {
        check_color(line.color)?;
    }
    s.number_format
        .as_deref()
        .map_or(Ok(()), check_number_format)
}

/// Checks the tint of a theme color.
pub(super) fn check_color(c: Color) -> Result<()> {
    match c {
        Color::Theme { tint, .. } if !(-1.0..=1.0).contains(&tint) => Err(Error::invalid_input(
            format!("color tint {tint} is outside -1 to 1"),
        )),
        _ => Ok(()),
    }
}

/// Checks a number format code: at most 255 characters, no control
/// characters.
fn check_number_format(code: &str) -> Result<()> {
    let len = code.encode_utf16().count();
    if len > MAX_NUMBER_FORMAT {
        return Err(Error::invalid_input(format!(
            "number format of {len} characters is longer than Excel's limit of {MAX_NUMBER_FORMAT}"
        )));
    }
    if let Some(c) = code
        .chars()
        .find(|&c| c.is_control() || !crate::xml::is_xml_char(c))
    {
        return Err(Error::invalid_input(format!(
            "number format contains a control or invalid XML character U+{:04X}",
            u32::from(c)
        )));
    }
    Ok(())
}
