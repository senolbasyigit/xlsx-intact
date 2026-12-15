//! Opening, editing and saving existing workbooks keeps what was not touched.

mod common;

use common::*;
use xlsx_intact::{CellValue, ErrorKind, Style, Workbook};

#[test]
fn open_save_without_edits_is_identical() {
    let dir = TempDir::new("identical");
    for name in FIXTURES {
        let original = fixture_bytes(name);

        let mut wb = Workbook::from_bytes(original.clone()).unwrap();
        let out = wb.to_bytes().unwrap();
        assert!(changed_entries(&original, &out).is_empty(), "{name}");
        let (a, b) = (entries(&original), entries(&out));
        let names = |e: &[RawEntry]| e.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&a), names(&b), "{name}: entry order");

        let path = dir.path(name);
        std::fs::write(&path, &original).unwrap();
        let mut wb = Workbook::open(&path).unwrap();
        wb.save().unwrap();
        let saved = std::fs::read(&path).unwrap();
        assert!(changed_entries(&original, &saved).is_empty(), "{name}");
    }
}

#[test]
fn single_cell_edit_touches_only_sheet_sst_and_calc_pr() {
    let original = fixture_bytes("styled.xlsx");
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B5", "yeni").unwrap();
    let out = wb.to_bytes().unwrap();
    assert_eq!(
        changed_entries(&original, &out),
        [
            "xl/sharedStrings.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml"
        ]
    );
    let wb = Workbook::from_bytes(out).unwrap();
    let cell = wb.sheet("Sheet1").unwrap().cell("B5").unwrap();
    assert_eq!(cell.value, CellValue::Text("yeni".into()));
}

#[test]
fn macro_survives_edit() {
    let original = fixture_bytes("macro.xlsm");
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    assert!(wb.has_vba());
    wb.sheet_mut("Sheet1").unwrap().set("A2", 5.0).unwrap();
    let out = wb.to_bytes().unwrap();
    let raw = |zip: &[u8]| {
        entries(zip)
            .into_iter()
            .find(|e| e.name == "xl/vbaProject.bin")
            .unwrap()
            .raw
    };
    assert_eq!(raw(&original), raw(&out));
    assert_eq!(
        changed_entries(&original, &out),
        ["xl/workbook.xml", "xl/worksheets/sheet1.xml"]
    );
    let wb = Workbook::from_bytes(out).unwrap();
    assert!(wb.has_vba());
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("A2").unwrap().value,
        CellValue::Number(5.0)
    );
}

#[test]
fn chart_survives_edit() {
    let original = fixture_bytes("chart.xlsx");
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B3", 99.0).unwrap();
    let out = wb.to_bytes().unwrap();
    assert_eq!(
        changed_entries(&original, &out),
        ["xl/workbook.xml", "xl/worksheets/sheet1.xml"]
    );
    let wb = Workbook::from_bytes(out).unwrap();
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("B3").unwrap().value,
        CellValue::Number(99.0)
    );
}

#[test]
fn formula_edit_sets_full_calc_and_drops_calc_chain() {
    let original = fixture_bytes("basic.xlsx");
    assert!(part(&original, "xl/calcChain.xml").is_some());
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_formula("G1", "B1+1")
        .unwrap();
    let out = wb.to_bytes().unwrap();

    assert!(part(&out, "xl/calcChain.xml").is_none());
    assert!(!part_text(&out, "xl/_rels/workbook.xml.rels").contains("calcChain"));
    assert!(!part_text(&out, "[Content_Types].xml").contains("calcChain"));
    let book = part_text(&original, "xl/workbook.xml").replace(
        r#"<calcPr calcId="181029"/>"#,
        r#"<calcPr calcId="181029" fullCalcOnLoad="1"/>"#,
    );
    assert_eq!(part_text(&out, "xl/workbook.xml"), book);
    assert_eq!(
        changed_entries(&original, &out),
        [
            "[Content_Types].xml",
            "xl/_rels/workbook.xml.rels",
            "xl/calcChain.xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml"
        ]
    );

    let wb = Workbook::from_bytes(out).unwrap();
    let g1 = wb.sheet("Sheet1").unwrap().cell("G1").unwrap();
    assert_eq!(g1.formula.as_deref(), Some("B1+1"));
}

#[test]
fn value_edit_drops_calc_chain_and_sets_full_calc() {
    // D1 is B1*2: after B1 changes, Excel must recalculate it on open.
    let original = fixture_bytes("basic.xlsx");
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B1", 1.0).unwrap();
    let out = wb.to_bytes().unwrap();
    assert!(part(&out, "xl/calcChain.xml").is_none());
    let book = part_text(&original, "xl/workbook.xml").replace(
        r#"<calcPr calcId="181029"/>"#,
        r#"<calcPr calcId="181029" fullCalcOnLoad="1"/>"#,
    );
    assert_eq!(part_text(&out, "xl/workbook.xml"), book);

    // a style-only edit is an edit too
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_style("A1", &xlsx_intact::Style::default())
        .unwrap();
    let out = wb.to_bytes().unwrap();
    assert_eq!(part_text(&out, "xl/workbook.xml"), book);

    // no edit: the workbook part is untouched
    let mut wb = Workbook::from_bytes(original.clone()).unwrap();
    let out = wb.to_bytes().unwrap();
    assert_eq!(
        part(&out, "xl/workbook.xml"),
        part(&original, "xl/workbook.xml")
    );
}

#[test]
fn reads_values_formulas_and_dates() {
    let wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    assert_eq!(wb.sheet_names(), ["Sheet1"]);
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.name(), "Sheet1");
    assert_eq!(s.cell("A1").unwrap().value, CellValue::Text("Hello".into()));
    assert_eq!(s.cell("C1").unwrap().value, CellValue::DateTime(46371.0));
    assert_eq!(s.cell("D1").unwrap().formula.as_deref(), Some("B1*2"));
    let missing = s.cell("Z99").unwrap();
    assert_eq!(missing.value, CellValue::Empty);
    assert_eq!((missing.formula, missing.style), (None, 0));
    assert_eq!(s.cells().count(), 7);
    let (a, b) = s.used_range().unwrap();
    assert_eq!((a.to_string(), b.to_string()), ("A1".into(), "F2".into()));
    // sheet names are matched without regard to case
    assert!(wb.sheet("sheet1").is_ok());
    let err = wb.sheet("Nope").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::NotFound(_)), "{err}");
}

#[test]
fn sheet_reflects_pending_edits() {
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", "changed")
        .unwrap()
        .set("H9", 7.0)
        .unwrap()
        .clear("B1")
        .unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(
        s.cell("A1").unwrap().value,
        CellValue::Text("changed".into())
    );
    assert_eq!(s.cell("H9").unwrap().value, CellValue::Number(7.0));
    assert_eq!(s.cell("B1").unwrap().value, CellValue::Empty);
    let (_, last) = s.used_range().unwrap();
    assert_eq!(last.to_string(), "H9");
}

#[test]
fn later_edits_merge_with_earlier_ones() {
    let mut wb = Workbook::from_bytes(fixture_bytes("basic.xlsx")).unwrap();
    let bold = Style {
        bold: true,
        ..Style::default()
    };
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A5", "x")
        .unwrap()
        .set_style("A5", &bold)
        .unwrap()
        .set_style("A6", &bold)
        .unwrap()
        .set("A6", 3.0)
        .unwrap();
    let out = wb.to_bytes().unwrap();
    let wb = Workbook::from_bytes(out).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    for (at, v) in [
        ("A5", CellValue::Text("x".into())),
        ("A6", CellValue::Number(3.0)),
    ] {
        let c = s.cell(at).unwrap();
        assert_eq!(c.value, v, "{at}");
        assert_eq!(wb.style(c.style), Some(bold.clone()), "{at}");
    }
}

#[test]
fn date_value_gets_a_date_format() {
    let mut wb = Workbook::from_bytes(fixture_bytes("styled.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("F1", CellValue::DateTime(46372.0))
        .unwrap();
    let before = Workbook::from_bytes(fixture_bytes("styled.xlsx")).unwrap();
    let a1_style = before.style(before.sheet("Sheet1").unwrap().cell("A1").unwrap().style);
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    for at in ["A1", "F1"] {
        assert!(
            matches!(s.cell(at).unwrap().value, CellValue::DateTime(_)),
            "{at}"
        );
    }
    // A1 keeps its bold font and border, only the number format is added
    let a1 = wb.style(s.cell("A1").unwrap().style).unwrap();
    let mut expected = a1_style.unwrap();
    expected.number_format = Some("yyyy-mm-dd".into());
    assert_eq!(a1, expected);
}

#[test]
fn second_save_without_edits_is_identical() {
    let dir = TempDir::new("second-save");
    let path = dir.path("basic.xlsx");
    std::fs::write(&path, fixture_bytes("basic.xlsx")).unwrap();
    let mut wb = Workbook::open(&path).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", "first")
        .unwrap()
        .set_formula("G2", "=A2&\"!\"")
        .unwrap()
        .set_style(
            "A1",
            &Style {
                italic: true,
                ..Style::default()
            },
        )
        .unwrap();
    wb.save().unwrap();
    let first = std::fs::read(&path).unwrap();
    wb.save().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), first);
    assert_eq!(wb.to_bytes().unwrap(), first);
}

#[test]
fn save_as_moves_the_stored_path() {
    let dir = TempDir::new("save-as");
    let (a, b) = (dir.path("a.xlsx"), dir.path("b.xlsx"));
    std::fs::write(&a, fixture_bytes("basic.xlsx")).unwrap();
    let mut wb = Workbook::open(&a).unwrap();
    wb.save_as(&b).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A1", 1.0).unwrap();
    wb.save().unwrap();
    assert_eq!(std::fs::read(&a).unwrap(), fixture_bytes("basic.xlsx"));
    let wb = Workbook::open(&b).unwrap();
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("A1").unwrap().value,
        CellValue::Number(1.0)
    );
}

#[test]
fn save_as_refuses_an_extension_of_the_other_kind() {
    let dir = TempDir::new("save-as-ext");
    let mut wb = Workbook::from_bytes(fixture_bytes("macro.xlsm")).unwrap();
    for name in ["out.xlsx", "OUT.XLTX"] {
        let path = dir.path(name);
        let err = wb.save_as(&path).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
        assert!(err.to_string().contains(".xlsm"), "{err}");
        assert!(!path.exists());
    }
    for name in ["out.XLSM", "out.xltm", "out.bin", "noext"] {
        wb.save_as(dir.path(name)).unwrap();
    }
    let mut wb = Workbook::new();
    for name in ["new.xlsm", "new.Xltm"] {
        let err = wb.save_as(dir.path(name)).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
        assert!(!dir.path(name).exists());
    }
    for name in ["new.xlsx", "new.xltx", "new"] {
        wb.save_as(dir.path(name)).unwrap();
    }
}

#[test]
fn bad_edits_name_the_sheet_and_cell() {
    let mut wb = Workbook::from_bytes(fixture_bytes("basic.xlsx")).unwrap();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let err = s.set("A0", 1.0).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
    assert!(
        err.to_string().starts_with("Sheet 'Sheet1' > cell A0: "),
        "{err}"
    );
    let err = s.set("C7", f64::NAN).unwrap_err();
    assert!(
        err.to_string().starts_with("Sheet 'Sheet1' > cell C7: "),
        "{err}"
    );
    let err = s.set_formula("C7", "=").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    for bad in [
        "=\"abc",
        "=SUM('Sayfa 1!A1:A3)",
        "=T[Ad",
        "=(1+2",
        "=1+2)",
        "=CONCAT(\"a\"\"b\", \")\"",
    ] {
        let err = s.set_formula("C7", bad).unwrap_err();
        assert!(
            matches!(err.kind(), ErrorKind::InvalidInput(_)),
            "{bad}: {err}"
        );
    }
    for good in [
        "=\"a\"\"b\"",
        "=SUM('Sayfa 1'!A1:A3)",
        "=SUM(T[[#Data],[Yaş]])",
        "=T['[x']]",
        "=IF(A1=\")\",1,2)",
    ] {
        s.set_formula("C7", good).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn save_to_locked_file_reports_locked() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TempDir::new("locked");
    let path = dir.path("locked.xlsx");
    std::fs::write(&path, fixture_bytes("basic.xlsx")).unwrap();
    let mut wb = Workbook::open(&path).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A1", 2.0).unwrap();
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let err = wb.save().unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Locked(_)), "{err}");
    drop(handle);
    assert_eq!(std::fs::read(&path).unwrap(), fixture_bytes("basic.xlsx"));
    // the edit is not lost: saving again once the file is free writes it
    wb.save().unwrap();
    let wb = Workbook::open(&path).unwrap();
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("A1").unwrap().value,
        CellValue::Number(2.0)
    );
}
