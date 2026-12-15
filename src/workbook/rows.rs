//! Reading and writing rows as structs ([`Row`]).

use super::{Worksheet, WorksheetMut, sheet_context};
use crate::model::span::{overlap, range_text};
use crate::table::{anchor_title, check_titles};
use crate::{CellRef, CellValue, Error, IntoCellRef, Result, Row, Upsert};

/// Cells to write, with the range they and the empty ones between cover.
type RowPlan = ((CellRef, CellRef), Vec<(CellRef, CellValue)>);

impl Worksheet<'_> {
    /// Finds the table that has the columns of `T` and reads its data rows.
    /// See [`Row`]; [`Table::read_rows`](crate::Table::read_rows) also says
    /// where each row is.
    ///
    /// The table is the first one with the key column's title, or with that
    /// of the first field when `T` has no key.
    ///
    /// # Errors
    ///
    /// As for [`find_table`](Self::find_table) and
    /// [`Table::read_rows`](crate::Table::read_rows).
    pub fn read_rows<T: Row>(&self) -> Result<Vec<T>> {
        let title = anchor_title::<T>().map_err(|e| e.context(sheet_context(self.name())))?;
        let rows = self.find_table(title)?.read_rows::<T>(self)?;
        Ok(rows.into_iter().map(|(_, row)| row).collect())
    }
}

impl WorksheetMut<'_> {
    /// Writes a new table: the titles of `T` in a row that starts at `at`,
    /// and one row for each struct below. Returns the range it covers, to
    /// style it for example. All checks run before the first cell is
    /// written.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when a cell of the range holds something or belongs to
    /// a merge, the rows do not fit on the sheet, or a value does not fit in
    /// a cell; otherwise as for [`set`](Self::set).
    pub fn write_rows<'r, T: Row + 'r>(
        &mut self,
        at: impl IntoCellRef,
        rows: impl IntoIterator<Item = &'r T>,
    ) -> Result<(CellRef, CellRef)> {
        let first = self.at(at)?;
        let (range, writes) = self
            .plan_rows(first, rows)
            .map_err(|e| e.context(sheet_context(self.name())))?;
        for (at, value) in &writes {
            self.check_set(*at, value)?;
        }
        for (at, value) in writes {
            self.set(at, value)?;
        }
        Ok(range)
    }

    fn plan_rows<'r, T: Row + 'r>(
        &self,
        first: CellRef,
        rows: impl IntoIterator<Item = &'r T>,
    ) -> Result<RowPlan> {
        check_titles::<T>()?;
        if T::COLUMNS.is_empty() {
            return Err(Error::invalid_input("the row type has no columns"));
        }
        let mut writes = Vec::new();
        let mut last = first;
        let mut put = |row: usize, values: Vec<CellValue>| {
            for (i, value) in values.into_iter().enumerate() {
                let out = || Error::invalid_input("the rows do not fit on the sheet");
                let row = u32::try_from(row)
                    .ok()
                    .and_then(|r| first.row.checked_add(r));
                let col = u16::try_from(i).ok().and_then(|c| first.col.checked_add(c));
                let (Some(row), Some(col)) = (row, col) else {
                    return Err(out());
                };
                last = CellRef::new(row, col).map_err(|_| out())?;
                if value != CellValue::Empty {
                    writes.push((last, value));
                }
            }
            Ok(())
        };
        put(0, T::COLUMNS.iter().map(|c| c.title.into()).collect())?;
        for (i, row) in rows.into_iter().enumerate() {
            let cells = row
                .to_cells()
                .map_err(|e| e.context(format!("row {}", i + 1)))?;
            if cells.len() != T::COLUMNS.len() {
                return Err(Error::invalid_input(
                    "Row::to_cells does not return one value for each column",
                ));
            }
            put(i + 1, cells)?;
        }
        let range = (first, last);
        let ws = Worksheet::new(self.wb, self.i)?;
        for merged in ws.merged_ranges()? {
            if overlap(merged, range) {
                return Err(Error::invalid_input(format!(
                    "the rows would go into the merged range {}",
                    range_text(merged)
                )));
            }
        }
        for cell in ws.table_cells() {
            let (cell, has_formula) = cell?;
            let filled = has_formula || cell.value != CellValue::Empty;
            if filled && overlap((cell.at, cell.at), range) {
                return Err(Error::invalid_input(format!(
                    "cell {} is not empty; the rows need {}",
                    cell.at,
                    range_text(range)
                )));
            }
        }
        Ok((range, writes))
    }

    /// Writes a struct into the row that has its key, or into a new row
    /// below the last one, as [`upsert_by`](Self::upsert_by) does: only
    /// cells that differ are written, and all checks run first. The table is
    /// found by the key column's title.
    ///
    /// Columns marked `read_only` are left alone, so a new row has no
    /// formula there until you set one.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when `T` has no key field or a cell cannot hold a
    /// value; `NotFound` when there is no such table, or it lacks a column
    /// (one marked `default` may be missing only while its value would leave
    /// the cell empty: nothing is dropped silently). Otherwise as for
    /// [`upsert_by`](Self::upsert_by).
    pub fn upsert_row<T: Row>(&mut self, row: &T) -> Result<Upsert> {
        let plan = || {
            let key = T::KEY
                .ok_or_else(|| Error::invalid_input("the row type has no #[row(key)] field"))?;
            let title = anchor_title::<T>()?;
            check_titles::<T>()?;
            let values = row.to_cells()?;
            if values.len() != T::COLUMNS.len() {
                return Err(Error::invalid_input(
                    "Row::to_cells does not return one value for each column",
                ));
            }
            Ok((key, title, values))
        };
        let (key, title, values) =
            plan().map_err(|e: Error| e.context(sheet_context(self.name())))?;
        let table = Worksheet::new(self.wb, self.i)?.find_table(title)?;
        let columns = table
            .row_columns::<T>()
            .map_err(|e| e.context(sheet_context(self.name())))?;
        let mut fields = Vec::new();
        for ((c, col), value) in T::COLUMNS.iter().zip(columns).zip(&values) {
            if c.read_only || (col.is_none() && *value == CellValue::Empty) {
                continue;
            }
            fields.push((c.title, value.clone()));
        }
        let key = values.into_iter().nth(key).unwrap_or(CellValue::Empty);
        self.upsert_by(&table, title, key, &fields)
    }
}
