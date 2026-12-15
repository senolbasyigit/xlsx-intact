//! The public API's input handling: cell addressing, limits, copying
//! formats and the checks on formulas, text and number formats.

mod common;

use common::*;
use xlsx_intact::{CellRef, CellValue, ErrorKind, Limits, Style, Workbook};

fn invalid(r: xlsx_intact::Result<impl Sized>) -> String {
    match r {
        Ok(_) => panic!("expected InvalidInput"),
        Err(e) => {
            assert!(matches!(e.kind(), ErrorKind::InvalidInput(_)), "{e}");
            e.to_string()
        }
    }
}

#[test]
fn cells_can_be_addressed_in_several_ways() {
    let mut wb = Workbook::new();
    let owned = String::from("C1");
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", 1.0)
        .unwrap()
        .set((0u32, 1u16), 2.0)
        .unwrap()
        .set(&owned, 3.0)
        .unwrap()
        .set(String::from("D1"), 4.0)
        .unwrap()
        .set(CellRef::new(0, 4).unwrap(), 5.0)
        .unwrap()
        .set_formula((1u32, 0u16), "A1+B1")
        .unwrap()
        .set_style((2u32, 0u16), &Style::default())
        .unwrap()
        .clear((0u32, 4u16))
        .unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.cell((0u32, 1u16)).unwrap().value, CellValue::Number(2.0));
    assert_eq!(s.cell(&owned).unwrap().value, CellValue::Number(3.0));
    assert_eq!(
        s.cell(CellRef::new(0, 3).unwrap()).unwrap().value,
        CellValue::Number(4.0)
    );
    assert_eq!(s.cell("E1").unwrap().value, CellValue::Empty);
    assert_eq!(s.cell("A2").unwrap().formula.as_deref(), Some("A1+B1"));
    let msg = invalid(s.cell((1_048_576u32, 0u16)));
    assert!(msg.starts_with("Sheet 'Sheet1': "), "{msg}");
    invalid(s.cell((0u32, 16_384u16)));
    invalid(s.cell(CellRef {
        row: 2_000_000,
        col: 0,
    }));
}

#[test]
fn from_bytes_with_applies_the_limits() {
    let bytes = fixture_bytes("basic.xlsx");
    let mut limits = Limits::default();
    limits.max_parts = 2;
    let err = Workbook::from_bytes_with(bytes.clone(), limits).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::LimitExceeded(_)), "{err}");
    Workbook::from_bytes_with(bytes, Limits::default()).unwrap();
}

#[test]
fn set_style_id_copies_a_format_exactly() {
    let mut wb = Workbook::from_bytes(fixture_bytes("styled.xlsx")).unwrap();
    let xf = wb.sheet("Sheet1").unwrap().cell("A1").unwrap().style;
    assert_ne!(xf, 0);
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("H9", "copy")
        .unwrap()
        .set_style_id("H9", xf)
        .unwrap()
        .set_style_id("H10", xf)
        .unwrap();
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.cell("H9").unwrap().style, xf);
    assert_eq!(s.cell("H9").unwrap().value, CellValue::Text("copy".into()));
    assert_eq!(s.cell("H10").unwrap().style, xf);

    let mut wb = Workbook::new();
    let msg = invalid(wb.sheet_mut("Sheet1").unwrap().set_style_id("A1", 1));
    assert!(msg.starts_with("Sheet 'Sheet1' > cell A1: "), "{msg}");
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_style_id("A1", 0)
        .unwrap();
}

#[test]
fn formulas_text_and_number_formats_are_checked() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    // formulas: length and balanced parentheses outside literals
    s.set_formula("A1", &format!("={}", "1".repeat(8192)))
        .unwrap();
    invalid(s.set_formula("A1", &"1".repeat(8193)));
    for bad in ["SUM(A1:A3", "SUM(A1))", ")(", "IF(A1=\")\",1"] {
        let msg = invalid(s.set_formula("A2", bad));
        assert!(msg.starts_with("Sheet 'Sheet1' > cell A2: "), "{msg}");
    }
    for good in [
        "SUM(A1:A3)",
        "\"(\"&\")\"",
        "'Sheet (2)'!A1",
        "'it''s ('!A1+1",
        "Table1[(Total)]",
        "Table1[[#Headers],['[x]]]",
        "IF(A1=\"a\"\"(\",1,2)",
    ] {
        s.set_formula("A3", good).unwrap();
    }
    // text values: at most 32 767 UTF-16 units
    s.set("B1", "a".repeat(32_767)).unwrap();
    invalid(s.set("B1", "a".repeat(32_768)));
    invalid(s.set("B1", "𝔸".repeat(16_384)));
    // number formats: at most 255 characters, no control characters
    let fmt = |f: String| {
        let mut st = Style::new();
        st.number_format = Some(f);
        st
    };
    s.set_style("C1", &fmt("0".repeat(255))).unwrap();
    invalid(s.set_style("C1", &fmt("0".repeat(256))));
    invalid(s.set_style("C1", &fmt("0\u{1}0".into())));
    invalid(s.set_style("C1", &fmt("0\n0".into())));
    assert!(wb.sheet("Sheet1").unwrap().cell("B1").unwrap().value != CellValue::Empty);
}
