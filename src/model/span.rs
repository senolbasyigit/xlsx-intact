//! Cell ranges, column spans and row spans as method arguments.

use super::cell_ref::{MAX_COLS, MAX_ROWS};
use super::{CellRef, IntoCellRef};
use crate::{Error, Result};

/// Anything that names a rectangle of cells: `"A1:C3"` or `"A1"` (as
/// `&str`, `&String` or `String`), a [`CellRef`], or a pair of opposite
/// corners.
pub trait IntoCellRange {
    /// The top-left and bottom-right cells.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for text that is not a range like `A1:C3`, or a cell
    /// outside the worksheet.
    fn into_cell_range(self) -> Result<(CellRef, CellRef)>;
}

impl IntoCellRange for &str {
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        crate::sheet::parse_range(self).ok_or_else(|| {
            let shown: String = self.chars().take(32).collect();
            Error::invalid_input(format!("'{shown}' is not a cell range like A1:C3"))
        })
    }
}

impl IntoCellRange for &String {
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        self.as_str().into_cell_range()
    }
}

impl IntoCellRange for String {
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        self.as_str().into_cell_range()
    }
}

impl IntoCellRange for CellRef {
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        (self, self).into_cell_range()
    }
}

impl IntoCellRange for (CellRef, CellRef) {
    /// The corners may come in any order.
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        let (a, b) = (self.0.into_cell_ref()?, self.1.into_cell_ref()?);
        Ok((
            CellRef {
                row: a.row.min(b.row),
                col: a.col.min(b.col),
            },
            CellRef {
                row: a.row.max(b.row),
                col: a.col.max(b.col),
            },
        ))
    }
}

/// Anything that names one or more adjacent columns: letters as Excel shows
/// them (`"B"`, `"B:D"`), a 0-based column number, or a 0-based inclusive
/// `(first, last)` pair.
pub trait IntoColumns {
    /// The first and last column, 0-based.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for text that does not name columns, or a column past
    /// `XFD`.
    fn into_columns(self) -> Result<(u16, u16)>;
}

impl IntoColumns for &str {
    fn into_columns(self) -> Result<(u16, u16)> {
        let one = |s: &str| {
            let s = s.trim();
            let s = s.strip_prefix('$').unwrap_or(s);
            // `B7` must not pass for a column.
            if s.bytes().all(|b| b.is_ascii_alphabetic()) {
                format!("{s}1").parse::<CellRef>().ok().map(|r| r.col)
            } else {
                None
            }
        };
        let (a, b) = self.split_once(':').unwrap_or((self, self));
        match (one(a), one(b)) {
            (Some(a), Some(b)) => Ok((a.min(b), a.max(b))),
            _ => {
                let shown: String = self.chars().take(32).collect();
                Err(Error::invalid_input(format!(
                    "'{shown}' does not name columns like B or B:D"
                )))
            }
        }
    }
}

impl IntoColumns for u16 {
    fn into_columns(self) -> Result<(u16, u16)> {
        (self, self).into_columns()
    }
}

impl IntoColumns for (u16, u16) {
    fn into_columns(self) -> Result<(u16, u16)> {
        let (a, b) = (self.0.min(self.1), self.0.max(self.1));
        if b >= MAX_COLS {
            return Err(Error::invalid_input(format!(
                "column {b} is outside the worksheet"
            )));
        }
        Ok((a, b))
    }
}

/// Anything that names one or more adjacent rows: numbers as Excel shows
/// them in text (`"3"`, `"3:5"`, from 1), a 0-based row number, or a 0-based
/// inclusive `(first, last)` pair.
pub trait IntoRows {
    /// The first and last row, 0-based.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for text that does not name rows, or a row past
    /// 1 048 576.
    fn into_rows(self) -> Result<(u32, u32)>;
}

impl IntoRows for &str {
    fn into_rows(self) -> Result<(u32, u32)> {
        let one = |s: &str| {
            let s = s.trim();
            let s = s.strip_prefix('$').unwrap_or(s);
            // `A1` must not pass for a row.
            if !s.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            format!("A{s}").parse::<CellRef>().ok().map(|r| r.row)
        };
        let (a, b) = self.split_once(':').unwrap_or((self, self));
        match (one(a), one(b)) {
            (Some(a), Some(b)) => Ok((a.min(b), a.max(b))),
            _ => {
                let shown: String = self.chars().take(32).collect();
                Err(Error::invalid_input(format!(
                    "'{shown}' does not name rows like 3 or 3:5"
                )))
            }
        }
    }
}

impl IntoRows for u32 {
    fn into_rows(self) -> Result<(u32, u32)> {
        (self, self).into_rows()
    }
}

impl IntoRows for (u32, u32) {
    fn into_rows(self) -> Result<(u32, u32)> {
        let (a, b) = (self.0.min(self.1), self.0.max(self.1));
        if b >= MAX_ROWS {
            return Err(Error::invalid_input(format!(
                "row {b} is outside the worksheet"
            )));
        }
        Ok((a, b))
    }
}

/// Whether two ranges share a cell.
pub(crate) fn overlap(a: (CellRef, CellRef), b: (CellRef, CellRef)) -> bool {
    a.0.row <= b.1.row && b.0.row <= a.1.row && a.0.col <= b.1.col && b.0.col <= a.1.col
}

/// Whether `outer` covers all of `inner`.
pub(crate) fn covers(outer: (CellRef, CellRef), inner: (CellRef, CellRef)) -> bool {
    outer.0.row <= inner.0.row
        && outer.1.row >= inner.1.row
        && outer.0.col <= inner.0.col
        && outer.1.col >= inner.1.col
}

/// `A1:C3`, or `A1` for a single cell.
pub(crate) fn range_text((a, b): (CellRef, CellRef)) -> String {
    if a == b {
        a.to_string()
    } else {
        format!("{a}:{b}")
    }
}

/// Checks what a custom [`IntoCellRange`] returned.
pub(crate) fn cell_range(r: impl IntoCellRange) -> Result<(CellRef, CellRef)> {
    let (a, b) = r.into_cell_range()?;
    let a = CellRef::new(a.row, a.col)?;
    (a, CellRef::new(b.row, b.col)?).into_cell_range()
}

/// Checks what a custom [`IntoColumns`] returned.
pub(crate) fn columns(c: impl IntoColumns) -> Result<(u16, u16)> {
    match c.into_columns()? {
        (a, b) if a <= b && b < MAX_COLS => Ok((a, b)),
        (a, b) => Err(Error::invalid_input(format!("columns {a} to {b}"))),
    }
}

/// Checks what a custom [`IntoRows`] returned.
pub(crate) fn rows(r: impl IntoRows) -> Result<(u32, u32)> {
    match r.into_rows()? {
        (a, b) if a <= b && b < MAX_ROWS => Ok((a, b)),
        (a, b) => Err(Error::invalid_input(format!("rows {a} to {b}"))),
    }
}

/// Merged ranges, ready to say which one hides a cell.
#[derive(Debug, Clone, Default)]
pub(crate) struct Merges {
    /// By their first row, with the last row any range so far reaches.
    ranges: Vec<((CellRef, CellRef), u32)>,
}

impl Merges {
    pub(crate) fn new(mut ranges: Vec<(CellRef, CellRef)>) -> Self {
        ranges.sort_unstable();
        let mut reach = 0;
        let with_reach = ranges.into_iter().map(|r| {
            reach = reach.max(r.1.row);
            (r, reach)
        });
        Merges {
            ranges: with_reach.collect(),
        }
    }

    /// The merge that covers `at` without `at` being its first cell.
    pub(crate) fn hiding(&self, at: CellRef) -> Option<(CellRef, CellRef)> {
        let end = self.ranges.partition_point(|(r, _)| r.0.row <= at.row);
        self.ranges[..end]
            .iter()
            .rev()
            .take_while(|(_, reach)| *reach >= at.row)
            .map(|(r, _)| *r)
            .find(|r| r.0 != at && overlap(*r, (at, at)))
    }
}

/// A space-separated range list (`sqref`).
pub(crate) fn parse_sqref(s: &str) -> Option<Vec<(CellRef, CellRef)>> {
    s.split_ascii_whitespace()
        .map(crate::sheet::parse_range)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_parse() {
        let at = |s: &str| s.parse::<CellRef>().unwrap();
        assert_eq!("C3:A1".into_cell_range().unwrap(), (at("A1"), at("C3")));
        assert_eq!("b2".into_cell_range().unwrap(), (at("B2"), at("B2")));
        assert_eq!(
            (at("A3"), at("C1")).into_cell_range().unwrap(),
            (at("A1"), at("C3"))
        );
        for bad in ["", "A1:", "A:B", "A1:B2:C3"] {
            assert!(bad.into_cell_range().is_err(), "{bad}");
        }
        assert_eq!("B".into_columns().unwrap(), (1, 1));
        assert_eq!("$D:b".into_columns().unwrap(), (1, 3));
        assert_eq!(3u16.into_columns().unwrap(), (3, 3));
        for bad in ["", "B2", "XFE", "B:", "1"] {
            assert!(bad.into_columns().is_err(), "{bad}");
        }
        assert!(MAX_COLS.into_columns().is_err());
        assert_eq!("3:5".into_rows().unwrap(), (2, 4));
        assert_eq!(0u32.into_rows().unwrap(), (0, 0));
        for bad in ["", "0", "A1", "1048577", "-1"] {
            assert!(bad.into_rows().is_err(), "{bad}");
        }
        assert!((0, MAX_ROWS).into_rows().is_err());
    }
}
