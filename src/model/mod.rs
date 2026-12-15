//! Workbook-level model: cell references, values, shared strings and styles.

mod cell_ref;
pub(crate) mod color;
mod shared_strings;
mod styles;
mod value;

pub use cell_ref::{CellRef, IntoCellRef};
pub(crate) use shared_strings::SharedStrings;
pub(crate) use styles::Styles;
pub use styles::{
    Align, Border, BorderStyle, Borders, Color, Fill, Font, HAlign, PatternKind, Protection, Rgb,
    Style, Underline, VAlign,
};
pub use value::{CellError, CellValue};
