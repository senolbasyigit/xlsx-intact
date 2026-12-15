//! Opens workbooks written by the public API in desktop Excel and fails on
//! any repair prompt, error dialog or repair log (`tools/excel-accept.ps1`).
//!
//! Development machine only: `EXCEL_ACCEPT=1 cargo test -- --ignored`.

mod common;

use common::*;
use xlsx_intact::{BorderStyle, CellValue, HAlign, Rgb, Style, Workbook};

fn accept(bytes: &[u8], file: &str) {
    accept_reading(bytes, file, None);
}

/// Opens the file in Excel as [`accept`] does and, when `cell` is given
/// (`"Sheet1!D1"`), returns its value as Excel shows it after opening.
fn accept_reading(bytes: &[u8], file: &str, cell: Option<&str>) -> Option<String> {
    if std::env::var("EXCEL_ACCEPT").as_deref() != Ok("1") {
        eprintln!("skipped: set EXCEL_ACCEPT=1");
        return None;
    }
    let dir = TempDir::new("excel");
    let path = dir.path(file);
    std::fs::write(&path, bytes).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/excel-accept.ps1");
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        .arg("-Path")
        .arg(&path);
    if let Some(cell) = cell {
        cmd.arg("-ReadCells").arg(cell);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    println!("{file}: {}", stdout.trim());
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "{file}: excel-accept failed: {:?}",
        out.status
    );
    let prefix = format!("VALUE {}=", cell?);
    stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix(prefix.as_str()).map(str::to_owned))
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_recalculates_after_a_value_edit() {
    // D1 is =B1*2 with a cached 85; after B1 = 10 Excel must show 20.
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B1", 10.0).unwrap();
    let bytes = wb.to_bytes().unwrap();
    let d1 = accept_reading(&bytes, "value-edit.xlsx", Some("Sheet1!D1"));
    if let Some(d1) = d1 {
        assert_eq!(d1, "20");
    }
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_turkish_dotted_i_sheet() {
    let mut wb = Workbook::new();
    wb.add_sheet("İzin").unwrap().set("A1", "izin").unwrap();
    assert!(wb.add_sheet("izin").is_err());
    wb.sheet_mut("IZIN").unwrap().set("B1", 2.0).unwrap();
    let bytes = wb.to_bytes().unwrap();
    let b1 = accept_reading(&bytes, "izin.xlsx", Some("İzin!B1"));
    if let Some(b1) = b1 {
        assert_eq!(b1, "2");
    }
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_dates_written_into_styled_cells() {
    let mut wb = Workbook::open(fixture("styled.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("A2", CellValue::DateTime(46371.5))
        .unwrap()
        .set("B2", CellValue::DateTime(46000.0))
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "styled-dates.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_formula_edit_without_calc_chain() {
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_formula("G1", "B1+1")
        .unwrap()
        .set("A1", "düzenlendi")
        .unwrap()
        .set("B1", 10.0)
        .unwrap();
    let bytes = wb.to_bytes().unwrap();
    assert!(part(&bytes, "xl/calcChain.xml").is_none());
    accept(&bytes, "formula-edit.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_new_workbook() {
    let mut wb = Workbook::new();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", "Merhaba")
        .unwrap()
        .set("B1", 42.5)
        .unwrap()
        .set_formula("C1", "B1*2")
        .unwrap()
        .set("D1", "styled")
        .unwrap()
        .set_style(
            "D1",
            &Style {
                bold: true,
                fill: Some(Rgb(255, 255, 0)),
                ..Style::default()
            },
        )
        .unwrap()
        .set("E1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("F1", true)
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "new.xlsx");
    accept(&Workbook::new().to_bytes().unwrap(), "new-empty.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_added_turkish_sheet() {
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.add_sheet("Personel İzin")
        .unwrap()
        .set("A1", "Şenol")
        .unwrap()
        .set_formula("B1", "Sheet1!B1*3")
        .unwrap();
    wb.add_sheet("Ali'nin").unwrap();
    accept(&wb.to_bytes().unwrap(), "added-sheet.xlsx");

    let mut wb = Workbook::new();
    wb.add_sheet("Personel İzin")
        .unwrap()
        .set("A1", 1.0)
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "new-added-sheet.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_styled_edits() {
    let mut wb = Workbook::open(fixture("styled.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("B5", "yeni")
        .unwrap()
        .set("B7", 50.0)
        .unwrap()
        .set_style(
            "A2",
            &Style {
                italic: true,
                font_color: Some(Rgb(0, 0, 255)),
                border: Some(BorderStyle::Medium),
                h_align: Some(HAlign::Center),
                wrap: true,
                number_format: Some("0.000".into()),
                ..Style::default()
            },
        )
        .unwrap()
        .set("E3", CellValue::DateTime(46000.25))
        .unwrap()
        .clear("D1")
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "styled-edit.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_macro_and_chart_edits() {
    let mut wb = Workbook::open(fixture("macro.xlsm")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A2", "makro").unwrap();
    accept(&wb.to_bytes().unwrap(), "macro-edit.xlsm");

    let mut wb = Workbook::open(fixture("chart.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B3", 99.0).unwrap();
    accept(&wb.to_bytes().unwrap(), "chart-edit.xlsx");

    let mut wb = Workbook::open(fixture("rich.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A3", "rich").unwrap();
    accept(&wb.to_bytes().unwrap(), "rich-edit.xlsx");
}
