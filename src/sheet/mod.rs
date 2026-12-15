//! Worksheet parts: streaming cell reader, cell-level patcher, new sheets.

mod new;
mod patch;
mod read;
pub(crate) mod shell;

pub(crate) use new::empty_sheet_xml;
pub(crate) use patch::{CellEdit, apply};
pub use read::Cell;
pub(crate) use read::{
    DATE1904_OFFSET, FormulaKind, SheetReader, excel_day, merged_ranges, parse_range,
};
