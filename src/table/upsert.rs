//! Resolve a row and its changes against one view of the current sheet.

use super::{Table, tr};
use crate::{CellRef, CellValue, Error, Result, Worksheet};
use std::collections::{BTreeMap, HashMap};

/// Result of [`WorksheetMut::upsert_by`](crate::WorksheetMut::upsert_by).
#[derive(Clone, Debug, PartialEq)]
pub struct Upsert {
    /// The 0-based worksheet row that matched or was inserted.
    pub row: u32,
    /// Whether a new row was written.
    pub created: bool,
    /// Cells written, in column order. Empty for an unchanged match.
    pub changed: Vec<CellRef>,
}

pub(crate) const INSERT_BLOCKED: &str =
    "inserting here needs row shifting (0.5) or adding rows to an Excel table (0.3)";

pub(crate) struct Plan {
    pub(crate) row: u32,
    pub(crate) created: bool,
    pub(crate) writes: Vec<(CellRef, CellValue, Option<u32>)>,
}

/// Whether writing `new` over `old` would change nothing. An empty text, such
/// as a formula returns, shows the same as no value.
fn same(old: &CellValue, new: &CellValue) -> bool {
    let blank = |v: &CellValue| match v {
        CellValue::Empty => true,
        CellValue::Text(t) => t.is_empty(),
        _ => false,
    };
    old == new || (blank(old) && blank(new))
}

impl Table {
    /// A range may start inside a merged title. Gaps between titles do
    /// not belong to the table.
    pub(crate) fn overlaps_columns(&self, first: u16, last: u16) -> bool {
        let i = self.columns.partition_point(|(_, at)| at.col < first);
        self.columns.get(i).is_some_and(|(_, at)| at.col <= last)
            || self.table_column(first).is_some()
    }

    pub(crate) fn upsert_plan(
        &self,
        ws: &Worksheet<'_>,
        key_col: &str,
        key: CellValue,
        fields: &[(&str, CellValue)],
    ) -> Result<Plan> {
        let key_col = self.column(key_col)?;
        let mut values = BTreeMap::new();
        for (title, value) in fields {
            let col = self.column(title)?;
            if col == key_col && *value != key {
                return Err(Error::invalid_input("cannot change the key column"));
            }
            if let Some(previous) = values.insert(col, value.clone())
                && previous != *value
            {
                return Err(Error::invalid_input(format!(
                    "conflicting values for '{title}'"
                )));
            }
        }

        let folded = match &key {
            CellValue::Empty => return Err(Error::invalid_input("empty table key")),
            CellValue::Text(s) => {
                let text = tr::fold(s);
                if text.is_empty() {
                    return Err(Error::invalid_input("empty table key"));
                }
                Some(text)
            }
            _ => None,
        };
        // A date column reads as DateTime; a key given as a plain number
        // with the same serial is the same key, and the other way round.
        let serial = |v: &CellValue| match v {
            CellValue::Number(n) | CellValue::DateTime(n) => Some(*n),
            _ => None,
        };
        let scan = self.scan_where(ws, key_col, |value| match (&folded, value) {
            (Some(text), CellValue::Text(s)) => tr::fold(s) == *text,
            _ => match (serial(value), serial(&key)) {
                (Some(a), Some(b)) => a == b,
                _ => *value == key,
            },
        })?;
        let last = scan.rows.last().copied();
        let (row, created) = match scan.matches.as_slice() {
            [row] => (*row, false),
            [] => {
                let row = last.unwrap_or(self.header_row) + 1;
                if scan.total_row == Some(row) {
                    return Err(Error::unsupported(INSERT_BLOCKED));
                }
                values.insert(key_col, key);
                (row, true)
            }
            rows => {
                let numbers: Vec<_> = rows.iter().map(|r| r + 1).collect();
                return Err(Error::invalid_input(format!(
                    "duplicate key in rows {numbers:?}"
                )));
            }
        };

        // One more pass for all the values or source styles. Calling cell()
        // for each field would stream the entire sheet once per column.
        let source = if created { last.unwrap_or(row) } else { row };
        let mut cells = HashMap::new();
        for cell in ws.table_cells() {
            let (cell, has_formula) = cell?;
            let at = cell.at;
            if created
                && at.row == row
                && self.table_column(at.col).is_some()
                && (cell.value != CellValue::Empty || has_formula)
            {
                return Err(Error::unsupported(INSERT_BLOCKED));
            }
            if at.row == source && values.contains_key(&at.col) {
                cells.insert(at.col, (cell, has_formula));
            }
        }
        let mut writes = Vec::new();
        for (col, value) in values {
            let at = CellRef::new(row, col)?;
            let cell = cells.get(&col);
            if !created {
                if same(cell.map_or(&CellValue::Empty, |(c, _)| &c.value), &value) {
                    continue;
                }
                if matches!(cell, Some((_, true))) {
                    return Err(Error::unsupported("cannot overwrite a formula")
                        .context(format!("cell {at}")));
                }
            }
            let style = created.then(|| cell.map_or(0, |(c, _)| c.style));
            writes.push((at, value, style));
        }
        Ok(Plan {
            row,
            created,
            writes,
        })
    }
}
