//! Table rows as Rust structs: the [`Row`] and [`CellField`] traits.

use super::{Table, tr};
use crate::limits::Budget;
use crate::{CellRef, CellValue, Error, Result, Worksheet};
use std::collections::{HashMap, HashSet};

/// A struct that stands for one row of a table, each field for a column.
///
/// Derive it:
///
/// ```
/// # #[cfg(feature = "derive")]
/// # fn main() -> xlsx_intact::Result<()> {
/// use xlsx_intact::{ExcelDate, Row, Workbook};
///
/// #[derive(Row, Debug, PartialEq)]
/// struct Payment {
///     #[row(rename = "ASM No", key)]
///     no: u32,
///     #[row(rename = "Ad Soyad")]
///     name: String,
///     #[row(rename = "Tutar")]
///     amount: Option<f64>,
///     #[row(rename = "Tarih")]
///     date: Option<ExcelDate>,
/// }
///
/// let mut wb = Workbook::new();
/// wb.sheet_mut("Sheet1")?.write_rows("A1", &[
///     Payment { no: 101, name: "Ayşe".into(), amount: Some(1250.0), date: None },
///     Payment { no: 102, name: "İsmail".into(), amount: None, date: Some(ExcelDate(46371.0)) },
/// ])?;
///
/// let mut rows: Vec<Payment> = wb.sheet("Sheet1")?.read_rows()?;
/// rows[1].amount = Some(980.5);
/// // Finds the row by its key and writes only what differs.
/// let done = wb.sheet_mut("Sheet1")?.upsert_row(&rows[1])?;
/// assert_eq!(done.changed, ["C3".parse()?]);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "derive"))]
/// # fn main() {}
/// ```
///
/// A field's column has the field's name as its title, matched as in
/// [`Worksheet::find_table`]. Attributes change that:
///
/// - `#[row(rename = "ASM No")]`: the title;
/// - `#[row(key)]`: the column [`upsert_row`](crate::WorksheetMut::upsert_row)
///   finds the row by (one field at most);
/// - `#[row(default)]`: the table may lack the column; the field is then
///   `Default::default()`;
/// - `#[row(read_only)]`: `upsert_row` never writes the column, for one
///   that holds formulas;
/// - `#[row(skip)]`: no column; the field is `Default::default()` when read.
///
/// Types have to match: text in a number column is an error that names the
/// cell, not a zero. Field types are those that implement [`CellField`].
/// Structs with type parameters or lifetimes cannot be derived.
pub trait Row: Sized {
    /// The columns, in the order of the fields.
    const COLUMNS: &'static [RowColumn];
    /// The index in [`COLUMNS`](Self::COLUMNS) of the key column.
    const KEY: Option<usize>;

    /// Builds the struct from the cells of a row.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a cell that a field cannot hold.
    fn from_cells(cells: &RowCells<'_>) -> Result<Self>;

    /// The cells of the struct, one for each of [`COLUMNS`](Self::COLUMNS).
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a value that a cell cannot hold.
    fn to_cells(&self) -> Result<Vec<CellValue>>;
}

/// A column of a [`Row`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RowColumn {
    /// The title in the header row.
    pub title: &'static str,
    /// Whether a table may lack the column.
    pub optional: bool,
    /// Whether [`upsert_row`](crate::WorksheetMut::upsert_row) leaves the
    /// column alone.
    pub read_only: bool,
}

impl RowColumn {
    /// Converts a field for [`Row::to_cells`], naming the column on error.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when a cell cannot hold the value.
    pub fn write(&self, field: &impl CellField) -> Result<CellValue> {
        field
            .to_cell()
            .map_err(|m| Error::invalid_input(m).context(format!("column '{}'", self.title)))
    }
}

/// The cells of one row, as [`Row::from_cells`] gets them.
#[derive(Debug)]
pub struct RowCells<'a> {
    row: u32,
    columns: &'a [RowColumn],
    /// Where each column is on the sheet; `None` for one the table lacks.
    at: &'a [Option<u16>],
    values: &'a [CellValue],
}

impl RowCells<'_> {
    /// The 0-based row on the sheet.
    #[must_use]
    pub fn row(&self) -> u32 {
        self.row
    }

    /// The field in column `i` of [`Row::COLUMNS`].
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the cell does not hold such a value, `NotFound`
    /// when there is no such column.
    pub fn get<T: CellField>(&self, i: usize) -> Result<T> {
        let (Some(c), Some(Some(col)), Some(v)) =
            (self.columns.get(i), self.at.get(i), self.values.get(i))
        else {
            return Err(Error::not_found(format!("row column {i}")));
        };
        T::from_cell(v).map_err(|m| {
            let at = CellRef {
                row: self.row,
                col: *col,
            };
            Error::invalid_input(m)
                .context(format!("column '{}'", c.title))
                .context(format!("cell {at}"))
        })
    }

    /// As [`get`](Self::get), but the default when the table lacks the
    /// column.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the cell does not hold such a value.
    pub fn get_or_default<T: CellField + Default>(&self, i: usize) -> Result<T> {
        match self.at.get(i) {
            Some(Some(_)) => self.get(i),
            _ => Ok(T::default()),
        }
    }
}

/// A type that a cell can hold, for the fields of a [`Row`].
///
/// Implemented for `String` (an empty cell is an empty string), `f64`, the
/// integer types, `bool`, [`ExcelDate`], [`CellValue`] (anything) and
/// `Option` of these (an empty cell is `None`). Conversions are strict: the
/// text `"1.250,00"` in a number column is an error, and an integer needs a
/// whole number.
///
/// Implement it for your own types; the error is a message that says what
/// was expected.
///
/// ```
/// use xlsx_intact::{CellField, CellValue};
///
/// #[derive(Debug, PartialEq)]
/// enum Status { Paid, Open }
///
/// impl CellField for Status {
///     fn from_cell(v: &CellValue) -> Result<Self, String> {
///         match String::from_cell(v)?.as_str() {
///             "Ödendi" => Ok(Status::Paid),
///             "Bekliyor" => Ok(Status::Open),
///             other => Err(format!("unknown status '{other}'")),
///         }
///     }
///     fn to_cell(&self) -> Result<CellValue, String> {
///         Ok(match self { Status::Paid => "Ödendi", Status::Open => "Bekliyor" }.into())
///     }
/// }
/// assert_eq!(Status::from_cell(&"Ödendi".into()), Ok(Status::Paid));
/// ```
pub trait CellField: Sized {
    /// Reads the value of a cell.
    ///
    /// # Errors
    ///
    /// A message when the cell holds something else.
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String>;

    /// The value as a cell holds it.
    ///
    /// # Errors
    ///
    /// A message when a cell cannot hold it.
    fn to_cell(&self) -> std::result::Result<CellValue, String>;
}

/// A date or time for a field of a [`Row`]: the serial day number of
/// [`CellValue::DateTime`], such as `46371.0` for 2026-12-15.
#[derive(Copy, Clone, Debug, Default, PartialEq, PartialOrd)]
pub struct ExcelDate(pub f64);

fn expected<T>(what: &str, v: &CellValue) -> std::result::Result<T, String> {
    let found = match v {
        CellValue::Empty => "an empty cell".to_owned(),
        CellValue::Number(n) => format!("the number {n}"),
        CellValue::Text(t) => {
            let shown: String = t.chars().take(32).collect();
            format!("the text '{shown}'")
        }
        CellValue::Bool(b) => format!("the boolean {b}"),
        CellValue::Error(e) => e.as_str().to_owned(),
        CellValue::DateTime(n) => format!("a date (serial {n})"),
    };
    Err(format!("expected {what}, found {found}"))
}

impl CellField for CellValue {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        Ok(value.clone())
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        Ok(self.clone())
    }
}

impl CellField for String {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        match value {
            CellValue::Text(t) => Ok(t.clone()),
            CellValue::Empty => Ok(String::new()),
            v => expected("text", v),
        }
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        Ok(if self.is_empty() {
            CellValue::Empty
        } else {
            CellValue::Text(self.clone())
        })
    }
}

impl CellField for f64 {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        match value {
            CellValue::Number(n) => Ok(*n),
            v => expected("a number", v),
        }
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        Ok(CellValue::Number(*self))
    }
}

impl CellField for bool {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        match value {
            CellValue::Bool(b) => Ok(*b),
            v => expected("TRUE or FALSE", v),
        }
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        Ok(CellValue::Bool(*self))
    }
}

impl CellField for ExcelDate {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        match value {
            CellValue::DateTime(n) => Ok(ExcelDate(*n)),
            v => expected("a date", v),
        }
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        Ok(CellValue::DateTime(self.0))
    }
}

impl<T: CellField> CellField for Option<T> {
    fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
        match value {
            CellValue::Empty => Ok(None),
            v => T::from_cell(v).map(Some),
        }
    }

    fn to_cell(&self) -> std::result::Result<CellValue, String> {
        self.as_ref().map_or(Ok(CellValue::Empty), T::to_cell)
    }
}

/// Excel's numbers are `f64`: whole numbers are exact up to here.
const MAX_WHOLE: f64 = 9_007_199_254_740_992.0;

macro_rules! whole_fields {
    ($($t:ty)*) => {$(
        impl CellField for $t {
            fn from_cell(value: &CellValue) -> std::result::Result<Self, String> {
                let what = concat!("a whole number (", stringify!($t), ")");
                match value {
                    CellValue::Number(n) if n.fract() == 0.0 && n.abs() <= MAX_WHOLE => {
                        (*n as i64).try_into().or_else(|_| expected(what, value))
                    }
                    v => expected(what, v),
                }
            }

            fn to_cell(&self) -> std::result::Result<CellValue, String> {
                let n = *self as f64;
                if n.abs() > MAX_WHOLE || n as i128 != *self as i128 {
                    return Err(format!("{self} has more digits than an Excel number keeps"));
                }
                Ok(CellValue::Number(n))
            }
        }
    )*};
}
whole_fields!(i8 i16 i32 i64 isize u8 u16 u32 u64 usize);

/// The title a [`Row`]'s table is found by: the key, else the first one
/// that has to be there.
pub(crate) fn anchor_title<T: Row>() -> Result<&'static str> {
    let key = T::KEY.and_then(|k| T::COLUMNS.get(k));
    key.or_else(|| T::COLUMNS.iter().find(|c| !c.optional))
        .or(T::COLUMNS.first())
        .map(|c| c.title)
        .ok_or_else(|| Error::invalid_input("the row type has no columns"))
}

/// Refuses titles that match each other.
pub(crate) fn check_titles<T: Row>() -> Result<()> {
    let mut seen = HashSet::new();
    for c in T::COLUMNS {
        if !seen.insert(tr::fold(c.title)) {
            return Err(Error::invalid_input(format!(
                "the row type has two columns titled '{}'",
                c.title
            )));
        }
    }
    Ok(())
}

impl Table {
    /// Where the columns of `T` are on the sheet.
    pub(crate) fn row_columns<T: Row>(&self) -> Result<Vec<Option<u16>>> {
        check_titles::<T>()?;
        T::COLUMNS
            .iter()
            .map(|c| match self.column(c.title) {
                Ok(col) => Ok(Some(col)),
                Err(_) if c.optional => Ok(None),
                Err(e) => Err(e),
            })
            .collect()
    }

    /// The data rows as structs, with their 0-based rows on the sheet. Data
    /// rows are those of [`rows`](Self::rows).
    ///
    /// # Errors
    ///
    /// `NotFound` when the table lacks a column of `T`; `InvalidInput` for
    /// a cell that its field cannot hold. Read errors propagate from
    /// [`Worksheet::cells`].
    pub fn read_rows<T: Row>(&self, ws: &Worksheet<'_>) -> Result<Vec<(u32, T)>> {
        let read = || {
            let at = self.row_columns::<T>()?;
            let fields: HashMap<u16, usize> = at
                .iter()
                .enumerate()
                .filter_map(|(i, col)| Some(((*col)?, i)))
                .collect();
            let blank = vec![CellValue::Empty; T::COLUMNS.len()];
            // Where the table ends is known only after all of the sheet is
            // read, so its values are copied in a second pass.
            let scan = self.scan_cells(ws, self.columns[0].1.col, |_| false, |_, _, _| {})?;
            let mut budget = Budget::new(ws.limits());
            let mut rows: HashMap<u32, Vec<CellValue>> = HashMap::new();
            for cell in ws.table_cells() {
                let (cell, _) = cell?;
                let Some(&i) = fields.get(&cell.at.col) else {
                    continue;
                };
                if scan.rows.binary_search(&cell.at.row).is_ok() {
                    if let CellValue::Text(t) = &cell.value {
                        budget.take(t.len())?;
                    }
                    rows.entry(cell.at.row).or_insert_with(|| blank.clone())[i] = cell.value;
                }
            }
            scan.rows
                .into_iter()
                .map(|row| {
                    let cells = RowCells {
                        row,
                        columns: T::COLUMNS,
                        at: &at,
                        values: rows.get(&row).unwrap_or(&blank),
                    };
                    Ok((row, T::from_cells(&cells)?))
                })
                .collect::<Result<Vec<_>>>()
        };
        read().map_err(|e: Error| e.context(format!("Sheet '{}'", ws.name())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_numbers_are_exact_or_refused() {
        let n = CellValue::Number;
        assert_eq!(u8::from_cell(&n(255.0)), Ok(255));
        assert_eq!(i64::from_cell(&n(-3.0)), Ok(-3));
        assert_eq!(u64::from_cell(&n(12_345_678_901.0)), Ok(12_345_678_901));
        for bad in [256.0, -1.0, 1.5, f64::NAN, 1e300] {
            assert!(u8::from_cell(&n(bad)).is_err(), "{bad}");
        }
        assert!(i64::from_cell(&n(1e17)).is_err());
        assert!(i64::MIN.to_cell().is_err());
        assert!(u64::MAX.to_cell().is_err());
        assert!(((1_u64 << 53) + 1).to_cell().is_err());
        assert_eq!((1_u64 << 53).to_cell(), Ok(n(MAX_WHOLE)));
    }

    #[test]
    fn types_are_not_mixed() {
        let text = CellValue::Text("1.250,00".into());
        assert_eq!(
            f64::from_cell(&text),
            Err("expected a number, found the text '1.250,00'".into())
        );
        assert!(String::from_cell(&CellValue::Number(101.0)).is_err());
        assert!(f64::from_cell(&CellValue::DateTime(1.0)).is_err());
        assert!(ExcelDate::from_cell(&CellValue::Number(1.0)).is_err());
        assert!(bool::from_cell(&CellValue::Empty).is_err());
        assert_eq!(Option::<f64>::from_cell(&CellValue::Empty), Ok(None));
        assert_eq!(String::new().to_cell(), Ok(CellValue::Empty));
    }
}
