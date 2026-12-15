//! Tables discovered by matching a column title.

#[path = "fold.rs"]
mod tr;
mod upsert;

pub(crate) use upsert::INSERT_BLOCKED;
pub use upsert::Upsert;

use crate::sheet::SheetReader;
use crate::{CellRef, CellValue, Error, Result, Worksheet};
use std::collections::{BTreeMap, HashMap};

/// An owned snapshot of the header found by [`Worksheet::find_table`](crate::Worksheet::find_table).
/// It does not borrow the workbook or track subsequent edits.
#[derive(Clone, Debug)]
pub struct Table {
    header_row: u32,
    // Always includes at least the title matched by find.
    columns: Vec<(String, CellRef)>,
    merged: Vec<(CellRef, CellRef)>,
}

/// The extent of a table for a particular key column.
#[derive(Default)]
pub(crate) struct Scan {
    /// Data row indices in ascending order.
    pub(crate) rows: Vec<u32>,
    /// The excluded total row, if encountered before the table ended.
    pub(crate) total_row: Option<u32>,
    /// Data rows whose key satisfied the optional upsert lookup.
    matches: Vec<u32>,
}

#[derive(Default)]
struct RowFacts {
    first_col: Option<u16>,
    first_is_total: bool,
    has_key: bool,
    matches: bool,
    has_formula: bool,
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

    /// The 0-based data rows below the header in ascending order. Blank
    /// rows are skipped. Three consecutive blanks or a [total row](Self::total_row)
    /// end the table.
    ///
    /// Only values and formulas under a title count, including the full
    /// width of a merged title. Missing rows and styles alone count as blank.
    ///
    /// # Errors
    ///
    /// Returns an error if the sheet or any cell value cannot be read.
    pub fn rows(&self, ws: &Worksheet<'_>) -> Result<Vec<u32>> {
        Ok(self.scan(ws, self.columns[0].1.col)?.rows)
    }

    /// The 0-based row that ends the table with a total, if any.
    /// A total has a blank leftmost table column and a formula in another
    /// table column, or its first filled table cell matches "Toplam" or
    /// "Genel Toplam" under the same rules as [header matching](Worksheet::find_table).
    ///
    /// # Errors
    ///
    /// Returns an error if the sheet or any cell value cannot be read.
    pub fn total_row(&self, ws: &Worksheet<'_>) -> Result<Option<u32>> {
        Ok(self.scan(ws, self.columns[0].1.col)?.total_row)
    }

    /// The value at 0-based worksheet `row` under `title`, matched as in
    /// [`Worksheet::find_table`]. A merged title uses its leftmost column.
    /// The row need not be one of [`rows`](Self::rows).
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown title, `InvalidInput` for a row outside
    /// the worksheet. Read errors propagate from [`Worksheet::cell`].
    pub fn get(&self, ws: &Worksheet<'_>, row: u32, title: &str) -> Result<CellValue> {
        Ok(ws.cell((row, self.column(title)?))?.value)
    }

    fn column(&self, title: &str) -> Result<u16> {
        let folded = tr::fold(title);
        self.columns
            .iter()
            .find(|(name, _)| *name == folded)
            .map(|(_, at)| at.col)
            .ok_or_else(|| Error::not_found(format!("table column '{title}'")))
    }

    /// Scans the current sheet with `key_col` as the 0-based header column
    /// used to identify a total with a blank key.
    ///
    /// # Errors
    ///
    /// Propagates read errors from [`Worksheet::cells`].
    pub(crate) fn scan(&self, ws: &Worksheet<'_>, key_col: u16) -> Result<Scan> {
        self.scan_where(ws, key_col, |_| false)
            .map_err(|e| e.context(format!("Sheet '{}'", ws.name())))
    }

    fn scan_where(
        &self,
        ws: &Worksheet<'_>,
        key_col: u16,
        matches: impl Fn(&CellValue) -> bool,
    ) -> Result<Scan> {
        // Neither rows nor cells within a row need to be in coordinate order.
        let mut facts = BTreeMap::<u32, RowFacts>::new();
        for cell in ws.table_cells() {
            let (cell, has_formula) = cell?;
            let CellRef { row, col } = cell.at;
            if row <= self.header_row || (cell.value == CellValue::Empty && !has_formula) {
                continue;
            }
            let Some(column) = self.table_column(col) else {
                continue;
            };
            let data = facts.entry(row).or_default();
            data.has_key |= column == key_col;
            data.matches |= col == key_col && matches(&cell.value);
            data.has_formula |= has_formula;
            if data.first_col.is_none_or(|first| col < first) {
                data.first_col = Some(col);
                data.first_is_total = match cell.value {
                    CellValue::Text(s) => {
                        matches!(tr::fold(&s).as_str(), "toplam" | "genel toplam")
                    }
                    _ => false,
                };
            }
        }

        // Only filled rows have entries, so gaps include stored blanks as
        // well as rows omitted from the XML.
        let mut scan = Scan::default();
        let mut previous = self.header_row;
        for (row, data) in facts {
            if row - previous > 3 {
                break;
            }
            if data.first_is_total || (!data.has_key && data.has_formula) {
                scan.total_row = Some(row);
                break;
            }
            scan.rows.push(row);
            if data.matches {
                scan.matches.push(row);
            }
            previous = row;
        }
        Ok(scan)
    }

    /// Map a worksheet column to its title, excluding untitled merges and gaps.
    fn table_column(&self, col: u16) -> Option<u16> {
        let at = CellRef {
            row: self.header_row,
            col,
        };
        let header = anchor(&self.merged, at);
        self.columns
            .binary_search_by_key(&header, |(_, at)| *at)
            .ok()?;
        Some(header.col)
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
            if title.is_empty() || anchor(&merged, at) != at {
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
/// before this cell can cover it. Return its left cell, or the cell itself.
fn anchor(merged: &[(CellRef, CellRef)], at: CellRef) -> CellRef {
    let i = merged.partition_point(|&(start, _)| start < at);
    match merged[..i].last() {
        Some(&(start, end)) if at <= end => start,
        _ => at,
    }
}

#[cfg(test)]
mod tests {
    use crate::package::Package;
    use crate::{CellRef, CellValue, ErrorKind, Limits, Result, Table, Workbook};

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

    #[test]
    fn rows_skip_single_blank() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c></row>
                <row r="2"><c><v>1</v></c></row>
                <row r="3"/>
                <row r="4"><c><v>2</v></c></row>
                <row r="5"/>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        assert_eq!(ws.find_table("No")?.rows(&ws)?, [1, 3]);
        Ok(())
    }

    #[test]
    fn rows_tolerate_two_blanks() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c></row>
                <row r="4"><c><v>0</v></c></row>
                <row r="7"><c><v>2</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("No")?;
        assert_eq!(table.rows(&ws)?, [3, 6]);
        assert_eq!(table.total_row(&ws)?, None);
        Ok(())
    }

    #[test]
    fn rows_stop_after_three_blanks() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c></row>
                <row r="2"><c><v>1</v></c></row>
                <row r="6"><c><v>2</v></c></row>
                <row r="7"><c t="str"><v>Toplam</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("No")?;
        assert_eq!(table.rows(&ws)?, [1]);
        assert_eq!(table.total_row(&ws)?, None);
        Ok(())
    }

    #[test]
    fn rows_exclude_total_row() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c><c t="str"><v>Ad</v></c></row>
                <row r="2"><c r="B2" t="str"><v>Toplam</v></c><c r="A2"><v>1</v></c></row>
                <row r="3"><c r="B3" t="str"><v>Genel  TOPLAM</v></c></row>
                <row r="4"><c><v>2</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("Ad")?;
        assert_eq!(table.rows(&ws)?, [1]);
        assert_eq!(table.total_row(&ws)?, Some(2));

        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c><c t="str"><v>Tutar</v></c></row>
                <row r="2"><c><v>1</v></c><c><f>2*3</f></c></row>
                <row r="3"><c r="B3"><f>SUM(B2:B2)</f></c></row>
                <row r="4"><c><v>2</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("Tutar")?;
        assert_eq!(table.rows(&ws)?, [1]);
        assert_eq!(table.total_row(&ws)?, Some(2));
        let scan = table.scan(&ws, 1)?;
        assert_eq!(scan.rows, [1, 2, 3]);
        assert_eq!(scan.total_row, None);
        Ok(())
    }

    #[test]
    fn rows_styled_only_row_is_blank() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c></row>
                <row r="2"><c s="1"/></row>
                <row r="3"><c><f>1+1</f></c></row>
                <row r="4"><c s="2"/></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        assert_eq!(ws.find_table("No")?.rows(&ws)?, [2]);
        Ok(())
    }

    #[test]
    fn rows_unsorted_xml_rows() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="7"><c><v>2</v></c></row>
                <row r="1"><c><v>0</v></c></row>
                <row r="2"><c t="str"><v>No</v></c></row>
                <row r="4"><c><v>1</v></c></row>
                <row r="1048576"><c><v>3</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        assert_eq!(ws.find_table("No")?.rows(&ws)?, [3, 6]);
        Ok(())
    }

    #[test]
    fn rows_count_only_titled_columns_and_their_merges() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c r="B1" t="str"><v>No</v></c><c r="E1" t="str"><v>Ad</v></c></row>
                <row r="2"><c r="A2" t="str"><v>Toplam</v></c><c r="C2"><v>1</v></c><c r="E2"><f>C2</f></c></row>
                <row r="3"><c r="D3"><f>1+1</f></c></row>
                <row r="4"><c r="G4"><v>2</v></c></row>
                <row r="5"><c r="E5" t="str"><v>Ay</v></c></row>
            </sheetData><mergeCells>
                <mergeCell ref="B1:C1"/><mergeCell ref="F1:G1"/>
            </mergeCells></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        assert_eq!(ws.find_table("No")?.rows(&ws)?, [1, 4]);
        Ok(())
    }

    #[test]
    fn total_row_reported() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="2"><c t="str"><v>No</v></c></row>
                <row r="5"><c t="str"><v>TOPLAM</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("No")?;
        assert_eq!(table.total_row(&ws)?, Some(4));
        assert!(table.rows(&ws)?.is_empty());
        Ok(())
    }

    #[test]
    fn rows_propagate_cell_errors_with_sheet_context() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c t="str"><v>No</v></c></row>
                <row r="2"><c t="s"><v>999</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let err = ws.find_table("No")?.rows(&ws).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)));
        assert!(err.to_string().contains("Sheet 'Sheet1' > cell A2"));
        Ok(())
    }

    #[test]
    fn get_by_title() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData>
                <row r="1"><c r="B1" t="str"><v>İL Adı</v></c></row>
                <row r="2"><c r="B2" t="str"><v>İzmir</v></c></row>
            </sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let table = ws.find_table("İL Adı")?;
        assert_eq!(
            table.get(&ws, 1, "  il   ADI ")?,
            CellValue::Text("İzmir".into())
        );
        assert_eq!(table.get(&ws, 2, "il adı")?, CellValue::Empty);
        Ok(())
    }

    #[test]
    fn get_unknown_title_errors() -> Result<()> {
        let wb = with_sheet(
            r#"<worksheet><sheetData><row r="1"><c t="str"><v>No</v></c></row></sheetData></worksheet>"#,
        )?;
        let ws = wb.sheet("Sheet1")?;
        let err = ws.find_table("No")?.get(&ws, 1, "Ad").unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::NotFound(_)));
        Ok(())
    }
}
