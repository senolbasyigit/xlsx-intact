//! Creating workbooks and adding sheets.

mod common;

use common::*;
use xlsx_intact::{CellValue, Color, ErrorKind, Rgb, Style, Workbook};

fn bold_yellow() -> Style {
    Style::new().bold().fill(Color::Rgb(Rgb(255, 255, 0)))
}

pub fn new_workbook_bytes() -> Vec<u8> {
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
        .set_style("D1", &bold_yellow())
        .unwrap();
    wb.to_bytes().unwrap()
}

#[test]
fn new_workbook_roundtrip() {
    let wb = Workbook::from_bytes(new_workbook_bytes()).unwrap();
    assert_eq!(wb.sheet_names(), ["Sheet1"]);
    assert!(!wb.has_vba());
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(
        s.cell("A1").unwrap().value,
        CellValue::Text("Merhaba".into())
    );
    assert_eq!(s.cell("B1").unwrap().value, CellValue::Number(42.5));
    let c1 = s.cell("C1").unwrap();
    assert_eq!(c1.formula.as_deref(), Some("B1*2"));
    assert_eq!(c1.value, CellValue::Empty);
    let d1 = s.cell("D1").unwrap();
    assert_eq!(d1.value, CellValue::Text("styled".into()));
    // Reading gives the real font of a new workbook, Calibri 11.
    let calibri = |st: Style| Some(st.font_name("Calibri").size(11.0));
    assert_eq!(wb.style(d1.style), calibri(bold_yellow()));
    assert_eq!(
        wb.style(s.cell("A1").unwrap().style),
        calibri(Style::default())
    );
    let book = part_text(&new_workbook_bytes(), "xl/workbook.xml");
    assert!(book.contains(r#"fullCalcOnLoad="1""#), "{book}");
}

#[test]
fn empty_new_workbook_reads_back() {
    let mut wb = Workbook::new();
    assert!(wb.sheet("Sheet1").unwrap().used_range().is_none());
    assert_eq!(wb.sheet("Sheet1").unwrap().cells().count(), 0);
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    assert_eq!(wb.sheet_names(), ["Sheet1"]);
    assert!(wb.sheet("Sheet1").unwrap().used_range().is_none());
}

#[test]
fn save_without_path_errors() {
    let mut wb = Workbook::new();
    let err = wb.save().unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    let dir = TempDir::new("new-save");
    let path = dir.path("new.xlsx");
    wb.save_as(&path).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A1", true).unwrap();
    wb.save().unwrap();
    let wb = Workbook::open(&path).unwrap();
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("A1").unwrap().value,
        CellValue::Bool(true)
    );
}

#[test]
fn sheet_name_with_turkish_and_quote() {
    let mut wb = Workbook::new();
    wb.add_sheet("Personel İzin").unwrap();
    wb.add_sheet("Ali'nin").unwrap();
    wb.add_sheet(&"x".repeat(31)).unwrap();
    for bad in [
        "a/b",
        "",
        &"y".repeat(32),
        "sheet1",
        "PERSONEL İZIN",
        "'quoted",
        "end'",
        "a:b",
        "a\\b",
        "a?b",
        "a*b",
        "[x]",
        "a\u{1}b",
        "a\tb",
        "a\nb",
        "a\u{FFFF}",
    ] {
        let err = wb.add_sheet(bad).unwrap_err();
        assert!(
            matches!(err.kind(), ErrorKind::InvalidInput(_)),
            "{bad:?}: {err}"
        );
    }
    assert_eq!(
        wb.sheet_names(),
        ["Sheet1", "Personel İzin", "Ali'nin", &"x".repeat(31)]
    );
}

#[test]
fn add_sheet_roundtrip() {
    let original = fixture_bytes("basic.xlsx");
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.add_sheet("Personel İzin")
        .unwrap()
        .set("A1", "izin")
        .unwrap();
    wb.add_sheet("Ali'nin & <Co>").unwrap();
    let out = wb.to_bytes().unwrap();
    let wb = Workbook::from_bytes(out.clone()).unwrap();
    assert_eq!(
        wb.sheet_names(),
        ["Sheet1", "Personel İzin", "Ali'nin & <Co>"]
    );
    assert_eq!(
        wb.sheet("Personel İzin").unwrap().cell("A1").unwrap().value,
        CellValue::Text("izin".into())
    );
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("A1").unwrap().value,
        CellValue::Text("Hello".into())
    );
    let book = part_text(&out, "xl/workbook.xml");
    assert!(
        book.contains(r#"<sheet name="Personel İzin" sheetId="2" r:id="rId6"/><sheet name="Ali'nin &amp; &lt;Co&gt;" sheetId="3" r:id="rId7"/></sheets>"#),
        "{book}"
    );
    assert!(part(&out, "xl/worksheets/sheet2.xml").is_some());
    assert!(part(&out, "xl/worksheets/sheet3.xml").is_some());
    // the original sheet and the untouched parts are copied as they were
    let changed = changed_entries(&original, &out);
    assert!(
        !changed.contains(&"xl/worksheets/sheet1.xml".to_string()),
        "{changed:?}"
    );
    assert!(
        !changed.contains(&"xl/styles.xml".to_string()),
        "{changed:?}"
    );
}
