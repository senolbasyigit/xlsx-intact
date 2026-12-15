//! Cell values and error codes.

use crate::{Error, Result};
use std::str::FromStr;

/// What a cell holds.
///
/// Non-exhaustive: later versions may add kinds of value (such as rich
/// text), so a `match` needs a `_` arm.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum CellValue {
    /// No value.
    Empty,
    /// A number.
    Number(f64),
    /// Text.
    Text(String),
    /// `TRUE` or `FALSE`.
    Bool(bool),
    /// An error such as `#DIV/0!`.
    Error(CellError),
    /// A number whose number format is a date or time: the Excel serial day
    /// number in the 1900 date system (1.0 is 1900-01-01, 46371.0 is
    /// 2026-12-15; the fraction is the time of day). Workbooks that use the
    /// 1904 date system are converted when read and written, so the same
    /// date always has the same serial; see `Workbook::is_date1904`.
    DateTime(f64),
}

/// An Excel error value.
///
/// Non-exhaustive: Excel keeps adding error codes, and so will this type.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CellError {
    /// `#NULL!`
    Null,
    /// `#DIV/0!`
    Div0,
    /// `#VALUE!`
    Value,
    /// `#REF!`
    Ref,
    /// `#NAME?`
    Name,
    /// `#NUM!`
    Num,
    /// `#N/A`
    NA,
    /// `#GETTING_DATA`
    GettingData,
    /// `#SPILL!`
    Spill,
    /// `#CALC!`
    Calc,
    /// `#FIELD!`
    Field,
    /// `#BLOCKED!`
    Blocked,
    /// `#CONNECT!`
    Connect,
    /// `#BUSY!`
    Busy,
    /// `#UNKNOWN!`
    Unknown,
    /// `#PYTHON!`
    Python,
    /// `#EXTERNAL!`
    External,
}

/// Every variant with its stored text.
const ERRORS: [(CellError, &str); 17] = [
    (CellError::Null, "#NULL!"),
    (CellError::Div0, "#DIV/0!"),
    (CellError::Value, "#VALUE!"),
    (CellError::Ref, "#REF!"),
    (CellError::Name, "#NAME?"),
    (CellError::Num, "#NUM!"),
    (CellError::NA, "#N/A"),
    (CellError::GettingData, "#GETTING_DATA"),
    (CellError::Spill, "#SPILL!"),
    (CellError::Calc, "#CALC!"),
    (CellError::Field, "#FIELD!"),
    (CellError::Blocked, "#BLOCKED!"),
    (CellError::Connect, "#CONNECT!"),
    (CellError::Busy, "#BUSY!"),
    (CellError::Unknown, "#UNKNOWN!"),
    (CellError::Python, "#PYTHON!"),
    (CellError::External, "#EXTERNAL!"),
];

impl CellError {
    /// The text Excel shows and stores, such as `"#DIV/0!"`.
    pub fn as_str(self) -> &'static str {
        match self {
            CellError::Null => "#NULL!",
            CellError::Div0 => "#DIV/0!",
            CellError::Value => "#VALUE!",
            CellError::Ref => "#REF!",
            CellError::Name => "#NAME?",
            CellError::Num => "#NUM!",
            CellError::NA => "#N/A",
            CellError::GettingData => "#GETTING_DATA",
            CellError::Spill => "#SPILL!",
            CellError::Calc => "#CALC!",
            CellError::Field => "#FIELD!",
            CellError::Blocked => "#BLOCKED!",
            CellError::Connect => "#CONNECT!",
            CellError::Busy => "#BUSY!",
            CellError::Unknown => "#UNKNOWN!",
            CellError::Python => "#PYTHON!",
            CellError::External => "#EXTERNAL!",
        }
    }
}

impl FromStr for CellError {
    type Err = Error;

    /// Parses the stored text exactly as [`as_str`](Self::as_str) writes it.
    fn from_str(s: &str) -> Result<Self> {
        ERRORS
            .iter()
            .find(|(_, t)| *t == s)
            .map(|(e, _)| *e)
            .ok_or_else(|| {
                let shown: String = s.chars().take(32).collect();
                Error::invalid_input(format!("'{shown}' is not an Excel error value"))
            })
    }
}

impl From<&str> for CellValue {
    fn from(s: &str) -> Self {
        CellValue::Text(s.to_owned())
    }
}

impl From<String> for CellValue {
    fn from(s: String) -> Self {
        CellValue::Text(s)
    }
}

impl From<f64> for CellValue {
    fn from(n: f64) -> Self {
        CellValue::Number(n)
    }
}

impl From<i64> for CellValue {
    /// Excel stores every number as `f64`; magnitudes above 2^53 lose precision.
    fn from(n: i64) -> Self {
        CellValue::Number(n as f64)
    }
}

impl From<bool> for CellValue {
    fn from(b: bool) -> Self {
        CellValue::Bool(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_error_round_trips_all_strings() {
        let all = [
            (CellError::Null, "#NULL!"),
            (CellError::Div0, "#DIV/0!"),
            (CellError::Value, "#VALUE!"),
            (CellError::Ref, "#REF!"),
            (CellError::Name, "#NAME?"),
            (CellError::Num, "#NUM!"),
            (CellError::NA, "#N/A"),
            (CellError::GettingData, "#GETTING_DATA"),
            (CellError::Spill, "#SPILL!"),
            (CellError::Calc, "#CALC!"),
            (CellError::Field, "#FIELD!"),
            (CellError::Blocked, "#BLOCKED!"),
            (CellError::Connect, "#CONNECT!"),
            (CellError::Busy, "#BUSY!"),
            (CellError::Unknown, "#UNKNOWN!"),
            (CellError::Python, "#PYTHON!"),
            (CellError::External, "#EXTERNAL!"),
        ];
        assert_eq!(all.len(), ERRORS.len());
        for (e, s) in all {
            assert_eq!(e.as_str(), s);
            assert_eq!(s.parse::<CellError>().unwrap(), e);
        }
        assert!("#nope".parse::<CellError>().is_err());
        assert!("".parse::<CellError>().is_err());
    }

    #[test]
    fn conversions_into_cell_value() {
        assert_eq!(CellValue::from("a"), CellValue::Text("a".into()));
        assert_eq!(
            CellValue::from(String::from("b")),
            CellValue::Text("b".into())
        );
        assert_eq!(CellValue::from(1.5), CellValue::Number(1.5));
        assert_eq!(CellValue::from(7i64), CellValue::Number(7.0));
        assert_eq!(CellValue::from(true), CellValue::Bool(true));
    }
}
