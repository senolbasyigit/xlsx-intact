//! Table headers discovered by matching a column title.

#[path = "fold.rs"]
mod tr;

use crate::sheet::SheetReader;
use crate::{CellRef, CellValue, Error, Result};
use std::collections::HashMap;

/// An owned snapshot of the header found by [`Worksheet::find_table`](crate::Worksheet::find_table).
/// It does not borrow the workbook or track subsequent edits.
#[derive(Clone, Debug)]
pub struct Table {
    header_row: u32,
    columns: Vec<(String, CellRef)>,
    merged: Vec<(CellRef, CellRef)>,
}

impl Table {
    /// The 0-based header row, as in [`CellRef::row`].
    #[must_use]
    pub fn header_row(&self) -> u32 {
        self.header_row
    }

    /// Folded titles and their header cells, from left to right. Empty
    /// titles are skipped. A horizontal merge contributes its left cell only.
    /// Numbers and dates use their serial values without display formatting.
    #[must_use]
    pub fn columns(&self) -> &[(String, CellRef)] {
        &self.columns
    }

    pub(crate) fn find(
        mut cells: SheetReader<'_>,
        mut merged: Vec<(CellRef, CellRef)>,
        header: &str,
    ) -> Result<Self> {
        let target = tr::fold(header);
        merged.retain(|(a, b)| a.row == b.row && a.col < b.col);
        merged.sort_unstable();

        // XML rows need not be sorted. Keep just the best match and the
        // columns seen so far on a potential earlier header row.
        let mut best: Option<Table> = None;
        let mut pending = Vec::new();
        let mut row = None;
        while let Some(cell) = cells.next() {
            let cell = cell?;
            let at = cell.at;
            let title = match cell.value {
                CellValue::Empty => continue,
                CellValue::Text(s) => tr::fold(&s),
                CellValue::Number(n) | CellValue::DateTime(n) => n.to_string(),
                CellValue::Bool(b) => b.to_string(),
                CellValue::Error(e) => tr::fold(e.as_str()),
            };
            if title.is_empty() || covered(&merged, at) {
                continue;
            }
            if let Some(table) = &mut best
                && at.row == table.header_row
            {
                table.columns.push((title, at));
                continue;
            }
            if row != Some(at.row) {
                pending.clear();
                row = Some(at.row);
            }
            let matches = title == target;
            pending.push((title, at));
            if matches {
                cells.limit_rows(at.row + 1);
                best = Some(Table {
                    header_row: at.row,
                    columns: std::mem::take(&mut pending),
                    merged: Vec::new(),
                });
            }
        }
        let mut table = best.ok_or_else(|| Error::not_found(format!("table header '{header}'")))?;
        table.merged = merged
            .iter()
            .copied()
            .filter(|(a, _)| a.row == table.header_row)
            .collect();
        table.columns.sort_unstable_by_key(|(_, at)| *at);
        let mut seen = HashMap::new();
        for (title, at) in &table.columns {
            if let Some(first) = seen.insert(title, at) {
                return Err(Error::invalid_input(format!(
                    "duplicate table header '{title}' at {first} and {at}"
                )));
            }
        }
        Ok(table)
    }
}

/// In sorted, disjoint horizontal merges, only the last range starting
/// before this cell can cover it. The leftmost cell stays visible.
fn covered(merged: &[(CellRef, CellRef)], at: CellRef) -> bool {
    let i = merged.partition_point(|&(start, _)| start < at);
    merged[..i].last().is_some_and(|&(_, end)| at <= end)
}

#[cfg(test)]
mod tests {
    use crate::package::Package;
    use crate::{CellRef, ErrorKind, Limits, Result, Table, Workbook};

    fn with_sheet(xml: &str) -> Result<Workbook> {
        let mut pkg = Package::from_bytes(Workbook::new().to_bytes()?, Limits::default())?;
        pkg.set_part("xl/worksheets/sheet1.xml", xml.as_bytes().to_vec(), None)?;
        Workbook::from_bytes(pkg.to_bytes()?)
    }

    #[test]
    fn find_table_locates_header_row() -> Result<()> {
        let table: Table = {
            let mut wb = Workbook::new();
            wb.sheet_mut("Sheet1")?
                .set("A1", "ASM No listesi")?
                .set("B4", "İL")?
                .set("C4", "  ")?
                .set("E4", " ASM\nNo ")?
                .set("F4", 2026)?;
            wb.sheet("Sheet1")?.find_table("asm  no")?
        };
        assert_eq!(table.header_row(), 3);
        assert_eq!(
            table.columns(),
            &[
                ("il".into(), "B4".parse::<CellRef>()?),
                ("asm no".into(), "E4".parse()?),
                ("2026".into(), "F4".parse()?),
            ]
        );
        Ok(())
    }

    #[test]
    fn find_table_first_match_wins() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="201"><c t="s"><v>999</v></c></row>
                <row r="8"><c r="A8" t="str"><v>Ad</v></c></row>
                <row r="2"><c r="D2" t="str"><v>AD</v></c><c r="B2" t="str"><v>No</v></c></row>
                <row r="3"><c r="A3" t="str"><v>Ad</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        // The invalid shared string outside the search window is never decoded.
        let table = wb.sheet("Sheet1")?.find_table("ad")?;
        assert_eq!(table.header_row(), 1);
        assert_eq!(
            table.columns(),
            &[("no".into(), "B2".parse()?), ("ad".into(), "D2".parse()?)]
        );
        Ok(())
    }

    #[test]
    fn find_table_merged_header_one_column() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData><row r="2">
                <c r="B2" t="str"><v>Ad</v></c><c r="C2" t="str"><v>Hidden</v></c>
                <c r="D2" t="str"><v>İl</v></c>
            </row></sheetData><mergeCells>
                <mergeCell ref="B2:C2"/><mergeCell ref="A5:B5"/>
            </mergeCells></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("Ad")?;
        assert_eq!(
            table.columns(),
            &[("ad".into(), "B2".parse()?), ("il".into(), "D2".parse()?)]
        );
        assert_eq!(table.merged, [("B2".parse()?, "C2".parse()?)]);
        assert!(matches!(
            ws.find_table("Hidden").unwrap_err().kind(),
            ErrorKind::NotFound(_)
        ));
        Ok(())
    }

    #[test]
    fn find_table_duplicate_title_errors() -> Result<()> {
        let mut wb = Workbook::new();
        wb.sheet_mut("Sheet1")?
            .set("A2", "No")?
            .set("B2", "İL")?
            .set("D2", " ıl ")?;
        let err = wb.sheet("Sheet1")?.find_table("No").unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
        let err = wb.sheet("Sheet1")?.find_table("il").unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
        Ok(())
    }

    #[test]
    fn find_table_not_found_past_limit() -> Result<()> {
        assert_eq!(Limits::default().max_table_header_rows, 200);
        let mut wb = Workbook::new();
        wb.sheet_mut("Sheet1")?.set("A3", "Ad")?.set("B4", "No")?;
        let limits = Limits {
            max_table_header_rows: 3,
            ..Limits::default()
        };
        let wb = Workbook::from_bytes_with(wb.to_bytes()?, limits)?;
        let ws = wb.sheet("Sheet1")?;
        assert_eq!(ws.find_table("ad")?.header_row(), 2);
        let err = ws.find_table("No").unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::NotFound(_)));
        Ok(())
    }
}
