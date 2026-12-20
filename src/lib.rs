//! Read, create and edit Excel workbooks without losing what you did not touch.
//!
//! `xlsx-intact` edits `.xlsx` and `.xlsm` files at the cell level: the
//! worksheets you change are patched in place, and every other part of the
//! file (VBA projects, charts, pivot tables, comments, features this crate
//! does not know about) is copied byte for byte. It has no third-party
//! dependency besides a deflate implementation and no `unsafe` code, and
//! treats every file as untrusted input: malformed files produce errors that
//! name the part, sheet and cell, never panics.
//!
//! ```
//! use xlsx_intact::{CellValue, Style, Workbook};
//!
//! # fn main() -> xlsx_intact::Result<()> {
//! // Create a workbook (or open one with `Workbook::open("file.xlsx")`).
//! let mut wb = Workbook::new();
//! wb.sheet_mut("Sheet1")?
//!     .set("A1", "Total")?
//!     .set("B1", 42.5)?
//!     .set_formula("C1", "B1*2")?
//!     .set_style("A1", &Style::new().bold())?;
//! let bytes = wb.to_bytes()?; // or `wb.save_as("out.xlsx")?`
//!
//! let wb = Workbook::from_bytes(bytes)?;
//! let sheet = wb.sheet("Sheet1")?;
//! assert_eq!(sheet.cell("B1")?.value, CellValue::Number(42.5));
//! assert_eq!(sheet.cell("C1")?.formula.as_deref(), Some("B1*2"));
//! assert!(wb.style(sheet.cell("A1")?.style).unwrap().font.bold);
//! # Ok(())
//! # }
//! ```
//!
//! Formulas are stored, not calculated: an edited workbook is
//! marked so that Excel recalculates it when it opens the file.
//!
//! The [README on GitHub](https://github.com/senolbasyigit/xlsx-intact#readme)
//! has a feature tour with examples for reading, writing, formatting,
//! in-memory use, error handling and macros, and a comparison with other
//! Excel crates.
#![forbid(unsafe_code)]

pub(crate) mod codec;
mod error;
mod limits;
pub(crate) mod model;
pub(crate) mod package;
pub(crate) mod sheet;
mod table;
#[cfg(test)]
mod test_support;
mod workbook;
pub(crate) mod xml;
pub(crate) mod zip;

pub use error::{Error, ErrorKind, Result};
pub use limits::Limits;
pub use model::{
    Align, Border, BorderStyle, Borders, CellError, CellRef, CellValue, Color, Fill, Font, HAlign,
    IntoCellRange, IntoCellRef, IntoColumns, IntoRows, PatternKind, Protection, Rgb, Style,
    Underline, VAlign,
};
pub use sheet::Cell;
pub use table::{CellField, ExcelDate, Row, RowCells, RowColumn, Table, TrIssue, Upsert, tr};
pub use workbook::{
    Accept, Anchor, Chart, ChartInfo, ChartKind, ChartSeries, ColumnProperties, Comment, Compare,
    ConditionalFormat, ConditionalFormatInfo, DefinedName, DrawingInfo, EmptyCells, ExcelTable,
    ExcelTableColumn, FilterState, Grouping, IconSet, Link, Margins, OnInvalid, Operand,
    Orientation, PageSetup, Paper, RowProperties, SeriesInfo, Shape, ShapeKind, SheetProtection,
    SparklineGroup, SparklineInfo, SparklineKind, TableOptions, TableStyle, ThemePalette,
    Validation, Workbook, Worksheet, WorksheetMut,
};

/// Implements [`trait@Row`] for a struct with named fields; the attributes are
/// described there.
#[cfg(feature = "derive")]
pub use xlsx_intact_derive::Row;

/// Compiles the README example as a doc-test (`no_run`: it uses files).
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
