//! Cell references such as `B7` or `$XFD$1048576`.

use crate::{Error, Result};
use std::fmt;
use std::str::FromStr;

/// Number of rows in a worksheet.
pub(crate) const MAX_ROWS: u32 = 1_048_576;
/// Number of columns in a worksheet.
pub(crate) const MAX_COLS: u16 = 16_384;

/// The position of one cell, 0-based: `A1` is `row 0, col 0`.
///
/// Ordering is row-major (by row, then by column), which is the order cells
/// appear in a worksheet part. Parse with [`str::parse`] (`"B7"`, `"$B$7"`,
/// lowercase accepted); [`Display`](fmt::Display) prints `"B7"`.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CellRef {
    /// 0-based row, below 1 048 576. Declared first so that `Ord` is row-major.
    pub row: u32,
    /// 0-based column, below 16 384 (`XFD`).
    pub col: u16,
}

impl CellRef {
    /// Creates a reference.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when `row` or `col` is outside the worksheet.
    pub fn new(row: u32, col: u16) -> Result<Self> {
        if row >= MAX_ROWS || col >= MAX_COLS {
            return Err(Error::invalid_input(format!(
                "cell position row {row}, column {col} is outside the worksheet"
            )));
        }
        Ok(CellRef { row, col })
    }

    /// The column letters of a 0-based column: `0` → `"A"`, `26` → `"AA"`.
    pub fn col_name(col: u16) -> String {
        let mut n = u32::from(col) + 1;
        let mut rev = Vec::with_capacity(4);
        while n > 0 {
            n -= 1;
            rev.push(b'A' + (n % 26) as u8);
            n /= 26;
        }
        rev.iter().rev().map(|&b| b as char).collect()
    }
}

impl FromStr for CellRef {
    type Err = Error;

    /// Parses `A1`-style references; `$` anchors are accepted and ignored.
    fn from_str(s: &str) -> Result<Self> {
        let bad = || {
            let shown: String = s.chars().take(32).collect();
            Error::invalid_input(format!("'{shown}' is not a cell reference like B7"))
        };
        let b = s.as_bytes();
        let mut i = usize::from(b.first() == Some(&b'$'));
        let letters = i;
        let mut col: u32 = 0;
        while let Some(c) = b.get(i).filter(|c| c.is_ascii_alphabetic()) {
            if i - letters == 3 {
                return Err(bad());
            }
            col = col * 26 + u32::from(c.to_ascii_uppercase() - b'A' + 1);
            i += 1;
        }
        if i == letters {
            return Err(bad());
        }
        if b.get(i) == Some(&b'$') {
            i += 1;
        }
        let digits = &b[i..];
        if digits.is_empty()
            || digits.len() > 7
            || digits[0] == b'0'
            || !digits.iter().all(u8::is_ascii_digit)
        {
            return Err(bad());
        }
        let row: u32 = digits.iter().fold(0, |n, d| n * 10 + u32::from(d - b'0'));
        if row > MAX_ROWS || col > u32::from(MAX_COLS) {
            return Err(bad());
        }
        // Both are at least 1 here and within range.
        Ok(CellRef {
            row: row - 1,
            col: (col - 1) as u16,
        })
    }
}

impl fmt::Display for CellRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", Self::col_name(self.col), u64::from(self.row) + 1)
    }
}

/// Anything that names one cell: `"B7"` (as `&str`, `&String` or
/// `String`), a [`CellRef`], or a 0-based `(row, column)` pair such as
/// `(6u32, 1u16)` for `B7`.
///
/// Every cell-addressing method of [`Worksheet`](crate::Worksheet) and
/// [`WorksheetMut`](crate::WorksheetMut) takes it, so `sheet.cell("B7")`
/// and `sheet.cell((row, col))` both work.
pub trait IntoCellRef {
    /// The cell reference.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for text that is not a reference like `B7`, or a
    /// position outside the worksheet.
    fn into_cell_ref(self) -> Result<CellRef>;
}

impl IntoCellRef for &str {
    fn into_cell_ref(self) -> Result<CellRef> {
        self.parse::<CellRef>().map_err(|e| {
            let shown: String = self.chars().take(32).collect();
            e.context(format!("cell {shown}"))
        })
    }
}

impl IntoCellRef for &String {
    fn into_cell_ref(self) -> Result<CellRef> {
        self.as_str().into_cell_ref()
    }
}

impl IntoCellRef for String {
    fn into_cell_ref(self) -> Result<CellRef> {
        self.as_str().into_cell_ref()
    }
}

impl IntoCellRef for CellRef {
    /// Checks the position, since the fields are public.
    fn into_cell_ref(self) -> Result<CellRef> {
        CellRef::new(self.row, self.col)
    }
}

impl IntoCellRef for (u32, u16) {
    /// `(row, column)`, both 0-based.
    fn into_cell_ref(self) -> Result<CellRef> {
        CellRef::new(self.0, self.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn cell_ref_parse_and_format() {
        for (s, row, col) in [
            ("A1", 0, 0),
            ("Z1", 0, 25),
            ("AA1", 0, 26),
            ("XFD1048576", 1_048_575, 16_383),
        ] {
            let r: CellRef = s.parse().unwrap();
            assert_eq!((r.row, r.col), (row, col), "{s}");
            assert_eq!(r.to_string(), s);
        }
        assert_eq!(
            "$B$2".parse::<CellRef>().unwrap(),
            CellRef::new(1, 1).unwrap()
        );
        assert_eq!(
            "b$2".parse::<CellRef>().unwrap(),
            CellRef::new(1, 1).unwrap()
        );
        assert_eq!(
            "xfd1048576".parse::<CellRef>().unwrap(),
            CellRef::new(1_048_575, 16_383).unwrap()
        );
        assert_eq!(CellRef::col_name(0), "A");
        assert_eq!(CellRef::col_name(25), "Z");
        assert_eq!(CellRef::col_name(701), "ZZ");
        assert_eq!(CellRef::col_name(702), "AAA");
        assert_eq!(CellRef::col_name(16_383), "XFD");
    }

    #[test]
    fn cell_ref_rejects_out_of_range() {
        for s in [
            "XFE1",
            "A1048577",
            "A0",
            "1A",
            "",
            "A",
            "1",
            "$",
            "A$",
            "$$A1",
            "A01",
            "AAAA1",
            "A1x",
            "A 1",
            "A99999999999999999999",
            "Ç1",
            "A-1",
        ] {
            let e = s.parse::<CellRef>().unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::InvalidInput(_)), "{s}: {e}");
        }
        assert!(CellRef::new(1_048_576, 0).is_err());
        assert!(CellRef::new(0, 16_384).is_err());
        let long = "Z".repeat(1000);
        let msg = long.parse::<CellRef>().unwrap_err().to_string();
        assert!(msg.len() < 100, "{msg}");
    }

    #[test]
    fn cell_ref_orders_row_major() {
        let b1: CellRef = "B1".parse().unwrap();
        let a2: CellRef = "A2".parse().unwrap();
        let c1: CellRef = "C1".parse().unwrap();
        assert!(b1 < a2);
        assert!(b1 < c1);
    }
}
