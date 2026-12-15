//! Read-only checks for Turkish dates, numbers and identifiers.

use super::{Table, tr};
use crate::{CellRef, CellValue, Result, Worksheet};
use std::collections::HashMap;

/// A possible data problem reported by [`Table::check_tr`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrIssue {
    /// A date is stored as text. Use [`tr::parse_date`] to convert it to a date serial.
    DateAsText,
    /// A number is stored as text. Use [`tr::parse_number`] to convert it for calculations.
    NumberAsText,
    /// A numeric ID is shorter than its peers. Check the source for missing leading zeros.
    LeadingZeroLost,
    /// An ID is stored as a number. Store it as text to preserve all digits.
    IdAsNumber,
    /// Excel may have rounded a number beyond 15 digits. Restore the original digits as text.
    IdPrecisionLost,
}

struct IdWidth {
    at: CellRef,
    digits: usize,
    numeric: bool,
}

impl Table {
    /// Checks the data [rows](Self::rows) for Turkish dates and numbers stored
    /// as text, numeric IDs and possible digit loss. Never changes the sheet.
    ///
    /// ID columns have a whole word such as `T.C.`, `Kimlik`, `Telefon` or
    /// `IBAN` in the folded title. Numeric text is expected in these columns.
    /// Results are in row-major order, then in [`TrIssue`] declaration order.
    ///
    /// # Errors
    ///
    /// Returns an error if the sheet or any cell value cannot be read.
    pub fn check_tr(&self, ws: &Worksheet<'_>) -> Result<Vec<(CellRef, TrIssue)>> {
        let mut ids: HashMap<u16, Vec<IdWidth>> = self
            .columns
            .iter()
            .filter(|(title, _)| is_id_title(title))
            .map(|(_, at)| (at.col, Vec::new()))
            .collect();
        let mut issues = Vec::new();
        let visit = |at, column, value: &CellValue| {
            let id = ids.get_mut(&column);
            match value {
                CellValue::Text(s) => {
                    if tr::parse_date(s).is_some() {
                        issues.push((at, TrIssue::DateAsText));
                    }
                    if id.is_none() && tr::parse_number(s).is_some() {
                        issues.push((at, TrIssue::NumberAsText));
                    }
                }
                CellValue::Number(n) => {
                    if id.is_some() {
                        issues.push((at, TrIssue::IdAsNumber));
                    }
                    if n.abs() >= 1e15 {
                        issues.push((at, TrIssue::IdPrecisionLost));
                    }
                }
                _ => return,
            }
            if let Some(widths) = id
                && let Some(digits) = id_digits(value)
            {
                widths.push(IdWidth {
                    at,
                    digits,
                    numeric: matches!(value, CellValue::Number(_)),
                });
            }
        };
        let scan = self
            .scan_cells(ws, self.columns[0].1.col, |_| false, visit)
            .map_err(|e| e.context(format!("Sheet '{}'", ws.name())))?;

        // Every filled row up to the last data row belongs to the table.
        // Exclude totals and later rows before comparing identifier lengths.
        let Some(&last) = scan.rows.last() else {
            return Ok(Vec::new());
        };
        issues.retain(|(at, _)| at.row <= last);
        for widths in ids.values_mut() {
            widths.retain(|w| w.at.row <= last);
            let longest = widths.iter().map(|w| w.digits).max().unwrap_or(0);
            for w in widths {
                if w.numeric && w.digits < longest {
                    issues.push((w.at, TrIssue::LeadingZeroLost));
                }
            }
        }
        issues.sort_unstable_by_key(|&(at, issue)| (at, issue as u8));
        Ok(issues)
    }
}

// Titles are already folded by Table::find, including whitespace normalization.
fn is_id_title(title: &str) -> bool {
    title
        .split([' ', '/', '-', '(', ')', ':', ','])
        .any(|word| {
            matches!(
                word.strip_suffix('.').unwrap_or(word),
                "tc" | "t.c"
                    | "tckn"
                    | "kimlik"
                    | "telefon"
                    | "tel"
                    | "gsm"
                    | "cep"
                    | "iban"
                    | "sicil"
            )
        })
}

fn id_digits(value: &CellValue) -> Option<usize> {
    match value {
        CellValue::Number(n) if n.fract() == 0.0 => Some(n.abs().to_string().len()),
        CellValue::Text(s) => {
            let mut digits = 0;
            for b in s.bytes() {
                match b {
                    b'0'..=b'9' => digits += 1,
                    b' ' => {}
                    _ => return None,
                }
            }
            (digits > 0).then_some(digits)
        }
        _ => None,
    }
}
