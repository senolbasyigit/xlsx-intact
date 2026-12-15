//! Workbook-level model: cell references, values, shared strings and styles.

mod cell_ref;
pub(crate) mod color;
mod shared_strings;
pub(crate) mod span;
mod styles;
mod value;

pub use cell_ref::{CellRef, IntoCellRef};
pub(crate) use cell_ref::{MAX_COLS, MAX_ROWS};
pub(crate) use shared_strings::SharedStrings;
pub use span::{IntoCellRange, IntoColumns, IntoRows};
pub use styles::{
    Align, Border, BorderStyle, Borders, Color, Fill, Font, HAlign, PatternKind, Protection, Rgb,
    Style, Underline, VAlign,
};
pub(crate) use styles::{Styles, color_xml};
pub use value::{CellError, CellValue};
