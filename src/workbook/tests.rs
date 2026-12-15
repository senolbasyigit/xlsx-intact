use super::*;
use crate::ErrorKind;
use crate::model::CellValue;
use crate::package::Relationships;
use crate::{Color, Rgb};

const BASIC: &[u8] = include_bytes!("../../tests/fixtures/basic.xlsx");

fn rel(id: &str, kind: &str, target: &str) -> Relationship {
    Relationship {
        id: id.into(),
        rel_type: format!(
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}"
        ),
        target: target.into(),
        external: false,
    }
}

/// A package with a workbook at `book/wb.xml` (not the usual folder), a
/// worksheet, a chartsheet, and neither shared strings nor styles.
fn bare() -> Package {
    let mut pkg = Package::new_empty();
    pkg.set_rels(
        "",
        &Relationships {
            items: vec![rel("rId1", "officeDocument", "book/wb.xml")],
        },
    )
    .unwrap();
    let book = format!(
        r#"<workbook xmlns="{MAIN_NS}" xmlns:rr="{REL_NS}"><sheets><sheet name="Data" sheetId="3" rr:id="rId1"/><sheet name="Chart" sheetId="7" rr:id="rId2"/><sheet name="Lost" sheetId="8" rr:id="rId9"/></sheets></workbook>"#
    );
    pkg.set_part("book/wb.xml", book.into_bytes(), Some(WORKBOOK_CT))
        .unwrap();
    pkg.set_rels(
        "book/wb.xml",
        &Relationships {
            items: vec![
                rel("rId1", "worksheet", "s/data.xml"),
                rel("rId2", "chartsheet", "c/chart.xml"),
            ],
        },
    )
    .unwrap();
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN_NS}"><sheetData><row r="2"><c r="B2" s="0"><v>1</v></c></row></sheetData></worksheet>"#
    );
    pkg.set_part("book/s/data.xml", sheet.into_bytes(), Some(WORKSHEET_CT))
        .unwrap();
    pkg
}

fn bare_workbook() -> Workbook {
    Workbook::load(bare(), Limits::default(), None).unwrap()
}

#[test]
fn mut_cell_sees_pending_edit() {
    let mut wb = bare_workbook();
    let mut sheet = wb.sheet_mut("Data").unwrap();
    sheet.set("A1", "new").unwrap();
    assert_eq!(
        sheet.cell("A1").unwrap().value,
        CellValue::Text("new".into())
    );
    assert_eq!(sheet.cell("B2").unwrap().value, CellValue::Number(1.0));
    assert_eq!(
        sheet.used_range(),
        Some(("A1".parse().unwrap(), "B2".parse().unwrap()))
    );
}

#[test]
fn mut_reads_match_the_pending_worksheet() {
    let mut wb = basic_1904();
    let mut sheet = wb.sheet_mut("Sheet1").unwrap();
    let date_style = sheet.cell("C1").unwrap().style;
    sheet
        .set_style_id("B1", date_style)
        .unwrap()
        .set("C1", 2.0)
        .unwrap()
        .set_formula("D7", "=B1+C1")
        .unwrap()
        .set("E3", CellValue::DateTime(46371.0))
        .unwrap()
        .clear("A1")
        .unwrap()
        .clear("Z99")
        .unwrap();
    let cells = ["A1", "B1", "C1", "D7", "E3", "Z99"].map(|at| sheet.cell(at).unwrap());
    let range = sheet.used_range();
    let view = wb.sheet("Sheet1").unwrap();
    for cell in cells {
        assert_eq!(cell, view.cell(cell.at).unwrap());
    }
    assert_eq!(range, view.used_range());
}

fn with_merges(merges: &str) -> Workbook {
    let mut wb = bare_workbook();
    let xml = format!(r#"<worksheet xmlns="{MAIN_NS}"><sheetData/>{merges}</worksheet>"#);
    wb.pkg
        .set_part("book/s/data.xml", xml.into_bytes(), None)
        .unwrap();
    wb
}

#[test]
fn merged_ranges_parsed() {
    let wb = with_merges(r#"<mergeCells count="1"><mergeCell ref="B2:C2"/></mergeCells>"#);
    assert_eq!(
        wb.sheet("Data").unwrap().merged_ranges().unwrap(),
        [("B2".parse().unwrap(), "C2".parse().unwrap())]
    );
}

#[test]
fn merged_ranges_empty_when_absent() {
    let wb = bare_workbook();
    assert!(
        wb.sheet("Data")
            .unwrap()
            .merged_ranges()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn merged_ranges_only_reads_direct_children_in_order() {
    let wb = with_merges(
        r#"<x:mergeCells xmlns:x="m" count="4294967295">
            <x:mergeCell ref="D5:C4"></x:mergeCell><x:mergeCell ref="A1:B1"/>
            <ext><mergeCell ref="bad"/></ext>
        </x:mergeCells><extLst><mergeCells><mergeCell ref="bad"/></mergeCells></extLst>"#,
    );
    assert_eq!(
        wb.sheet("Data").unwrap().merged_ranges().unwrap(),
        [
            ("C4".parse().unwrap(), "D5".parse().unwrap()),
            ("A1".parse().unwrap(), "B1".parse().unwrap())
        ]
    );
}

#[test]
fn merged_ranges_checks_refs_and_depth() {
    for tag in [r#"<mergeCell ref="A0:B1"/>"#, "<mergeCell/>"] {
        let wb = with_merges(&format!("<mergeCells>{tag}</mergeCells>"));
        let err = wb.sheet("Data").unwrap().merged_ranges().unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
        assert!(err.to_string().starts_with("Sheet 'Data': "), "{err}");
    }
    let mut wb = with_merges(r#"<mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#);
    wb.limits.max_xml_depth = 2;
    let err = wb.sheet("Data").unwrap().merged_ranges().unwrap_err();
    assert!(matches!(
        err.kind(),
        ErrorKind::LimitExceeded("max_xml_depth")
    ));
}

#[test]
fn non_worksheets_are_listed_but_not_opened() {
    let mut wb = bare_workbook();
    assert_eq!(wb.sheet_names(), ["Data", "Chart", "Lost"]);
    let err = wb.sheet("Chart").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)), "{err}");
    assert!(err.to_string().starts_with("Sheet 'Chart': "), "{err}");
    let err = wb.sheet_mut("chart").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)), "{err}");
    let err = wb.sheet("Lost").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    // no dimension: the range comes from the cells
    let s = wb.sheet("Data").unwrap();
    let (a, b) = s.used_range().unwrap();
    assert_eq!((a.to_string(), b.to_string()), ("B2".into(), "B2".into()));
}

#[test]
fn missing_shared_strings_and_styles_are_created_on_first_use() {
    let mut wb = bare_workbook();
    // reading works without either part
    assert_eq!(
        wb.sheet("Data").unwrap().cell("B2").unwrap().value,
        CellValue::Number(1.0)
    );
    // a number edit creates neither
    wb.sheet_mut("Data").unwrap().set("B3", 2.0).unwrap();
    let out = wb.to_bytes().unwrap();
    let pkg = Package::from_bytes(out, Limits::default()).unwrap();
    assert!(pkg.part("book/sharedStrings.xml").unwrap().is_none());
    assert!(pkg.part("book/styles.xml").unwrap().is_none());

    let mut wb = Workbook::load(pkg, Limits::default(), None).unwrap();
    wb.sheet_mut("Data")
        .unwrap()
        .set("A1", "text")
        .unwrap()
        .set_style("A1", &Style::new().bold())
        .unwrap();
    let out = wb.to_bytes().unwrap();
    let pkg = Package::from_bytes(out.clone(), Limits::default()).unwrap();
    assert_eq!(pkg.content_type("book/sharedStrings.xml"), Some(SST_CT));
    assert_eq!(pkg.content_type("book/styles.xml"), Some(STYLES_CT));
    let rels = pkg.rels("book/wb.xml").unwrap();
    let targets: Vec<_> = rels
        .items
        .iter()
        .map(|r| (r.id.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(
        targets,
        [
            ("rId1", "s/data.xml"),
            ("rId2", "c/chart.xml"),
            ("rId3", "sharedStrings.xml"),
            ("rId4", "styles.xml")
        ]
    );
    let wb = Workbook::from_bytes(out).unwrap();
    let a1 = wb.sheet("Data").unwrap().cell("A1").unwrap();
    assert_eq!(a1.value, CellValue::Text("text".into()));
    assert!(wb.style(a1.style).unwrap().font.bold);
}

#[test]
fn add_sheet_uses_the_documents_prefix_and_free_names() {
    let mut wb = bare_workbook();
    // a part with the next name exists already, in another case
    wb.pkg
        .set_part(
            "book/WORKSHEETS/Sheet1.xml",
            b"<x/>".to_vec(),
            Some("application/xml"),
        )
        .unwrap();
    wb.add_sheet("Yeni").unwrap().set("A1", 1.0).unwrap();
    let out = wb.to_bytes().unwrap();
    let pkg = Package::from_bytes(out, Limits::default()).unwrap();
    let book = String::from_utf8(pkg.part("book/wb.xml").unwrap().unwrap().into_owned()).unwrap();
    assert!(
        book.contains(r#"<sheet name="Yeni" sheetId="9" rr:id="rId3"/></sheets>"#),
        "{book}"
    );
    assert_eq!(
        pkg.content_type("book/worksheets/sheet2.xml"),
        Some(WORKSHEET_CT)
    );
    let wb = Workbook::load(pkg, Limits::default(), None).unwrap();
    assert_eq!(
        wb.sheet("YENI").unwrap().cell("A1").unwrap().value,
        CellValue::Number(1.0)
    );
}

#[test]
fn failed_patch_changes_nothing() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    wb.add_sheet("Two").unwrap().set("A1", "two").unwrap();
    // a broken second sheet: the first sheet's patch must not be kept
    wb.pkg
        .set_part("xl/worksheets/sheet2.xml", b"<worksheet>".to_vec(), None)
        .unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A1", "one").unwrap();
    let before = wb
        .pkg
        .part("xl/worksheets/sheet1.xml")
        .unwrap()
        .unwrap()
        .into_owned();
    let err = wb.to_bytes().unwrap_err();
    assert!(err.to_string().starts_with("Sheet 'Two': "), "{err}");
    assert_eq!(
        wb.pkg
            .part("xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap()
            .into_owned(),
        before
    );
    assert!(!wb.sst().unwrap().is_dirty());
}

#[test]
fn missing_office_document_is_corrupt() {
    let mut pkg = Package::new_empty();
    pkg.set_part("x.xml", b"<a/>".to_vec(), None).unwrap();
    let err = Workbook::load(pkg, Limits::default(), None).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
}

#[test]
fn hostile_workbook_parts_never_panic() {
    let cases: &[&[u8]] = &[
        b"",
        b"<workbook>",
        b"<workbook><sheets><sheet/></sheets></workbook>",
        b"<workbook><sheets><sheet name='a' r:id='x'/></sheets></workbook>",
        b"<x:workbook xmlns:x='m'><x:sheets/><x:calcPr fullCalcOnLoad=\"0\"/></x:workbook>",
    ];
    for xml in cases {
        let mut pkg = bare();
        pkg.set_part("book/wb.xml", xml.to_vec(), None).unwrap();
        if let Ok(mut wb) = Workbook::load(pkg, Limits::default(), None) {
            let _ = wb.add_sheet("N");
            let _ = wb.to_bytes();
        }
    }
}

/// basic.xlsx switched to the 1904 date system (C1 stores serial 46371 with
/// a date format).
fn basic_1904() -> Workbook {
    let mut pkg = Package::from_bytes(BASIC.to_vec(), Limits::default()).unwrap();
    let book = String::from_utf8(pkg.part("xl/workbook.xml").unwrap().unwrap().into_owned())
        .unwrap()
        .replace("<workbookPr ", r#"<workbookPr date1904="1" "#);
    assert!(book.contains(r#"date1904="1""#));
    pkg.set_part("xl/workbook.xml", book.into_bytes(), None)
        .unwrap();
    Workbook::load(pkg, Limits::default(), None).unwrap()
}

fn sheet1_xml(wb: &Workbook) -> String {
    String::from_utf8(
        wb.pkg
            .part("xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap()
            .into_owned(),
    )
    .unwrap()
}

#[test]
fn date1904_serials_are_reported_in_the_1900_system() {
    let wb = basic_1904();
    assert!(wb.is_date1904());
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(
        s.cell("C1").unwrap().value,
        CellValue::DateTime(46371.0 + 1462.0)
    );
    // plain numbers are not dates and stay as stored
    assert_eq!(s.cell("B1").unwrap().value, CellValue::Number(42.5));
    // the 1900 workbook is unchanged
    let wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    assert!(!wb.is_date1904());
    assert!(!Workbook::new().is_date1904());
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("C1").unwrap().value,
        CellValue::DateTime(46371.0)
    );
}

#[test]
fn date1904_writes_store_1904_serials() {
    let mut wb = basic_1904();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("C1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("G1", CellValue::DateTime(1462.0))
        .unwrap()
        .set("H1", 7.0)
        .unwrap();
    // pending edits read back in the 1900 system too
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("C1").unwrap().value,
        CellValue::DateTime(46371.0)
    );
    let out = wb.to_bytes().unwrap();
    let xml = sheet1_xml(&wb);
    assert!(xml.contains(r#"<c r="C1" s="1"><v>44909</v></c>"#), "{xml}");
    assert!(xml.contains("<v>0</v>"), "{xml}");
    assert!(xml.contains("<v>7</v>"), "{xml}");
    let wb = Workbook::from_bytes(out).unwrap();
    assert!(wb.is_date1904());
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.cell("C1").unwrap().value, CellValue::DateTime(46371.0));
    assert_eq!(s.cell("G1").unwrap().value, CellValue::DateTime(1462.0));
    assert_eq!(s.cell("H1").unwrap().value, CellValue::Number(7.0));
}

#[test]
fn date1904_rejects_dates_before_1904() {
    let mut wb = basic_1904();
    let err = wb
        .sheet_mut("Sheet1")
        .unwrap()
        .set("C1", CellValue::DateTime(1461.5))
        .unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    assert!(
        err.to_string().starts_with("Sheet 'Sheet1' > cell C1: "),
        "{err}"
    );
    assert!(wb.edits[0].is_empty());
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_date1904_workbook() {
    let mut wb = basic_1904();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("C1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("G1", CellValue::DateTime(46000.5))
        .unwrap();
    crate::test_support::assert_excel_accepts(&wb.to_bytes().unwrap(), "date1904");
}

/// A new workbook whose style sheet is `RICH_STYLES` and whose Sheet1 has
/// A1 with the rich format 1 and B1 with the default one.
fn rich_workbook() -> Workbook {
    let mut wb = Workbook::new();
    wb.pkg
        .set_part(
            "xl/styles.xml",
            crate::test_support::RICH_STYLES.as_bytes().to_vec(),
            None,
        )
        .unwrap();
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN_NS}"><sheetData><row r="1"><c r="A1" s="1"/><c r="B1"/></row></sheetData></worksheet>"#
    );
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", sheet.into_bytes(), None)
        .unwrap();
    wb
}

#[test]
fn date_into_rich_cell_keeps_every_format_property() {
    use crate::test_support::RICH_XF;
    let mut wb = rich_workbook();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", CellValue::DateTime(46371.0))
        .unwrap();
    let out = wb.to_bytes().unwrap();
    let pkg = Package::from_bytes(out.clone(), Limits::default()).unwrap();
    let styles =
        String::from_utf8(pkg.part("xl/styles.xml").unwrap().unwrap().into_owned()).unwrap();
    let want = RICH_XF
        .replace(r#"numFmtId="0" fontId="1""#, r#"numFmtId="164" fontId="1""#)
        .replace(
            r#"applyProtection="1">"#,
            r#"applyProtection="1" applyNumberFormat="1">"#,
        );
    assert!(
        styles.contains(&format!("{RICH_XF}{want}</cellXfs>")),
        "{styles}"
    );
    let wb = Workbook::from_bytes(out).unwrap();
    let a1 = wb.sheet("Sheet1").unwrap().cell("A1").unwrap();
    assert_eq!(a1.style, 2);
    assert_eq!(a1.value, CellValue::DateTime(46371.0));
}

#[test]
fn one_bad_cell_does_not_hide_the_others() {
    let mut wb = Workbook::new();
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN_NS}"><sheetData><row r="1"><c r="A1" t="e"><v>#NEW_ERROR!</v></c><c r="B1"><v>2</v></c></row><row r="3"><c r="C3" t="b"><v>1</v></c></row></sheetData></worksheet>"#
    );
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", sheet.into_bytes(), None)
        .unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    let err = s.cell("A1").unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    assert!(
        err.to_string().starts_with("Sheet 'Sheet1' > cell A1: "),
        "{err}"
    );
    assert_eq!(s.cell("B1").unwrap().value, CellValue::Number(2.0));
    assert_eq!(s.cell("C3").unwrap().value, CellValue::Bool(true));
    assert_eq!(s.cell("D9").unwrap().value, CellValue::Empty);
    let all: Vec<_> = s.cells().collect();
    assert_eq!(all.len(), 3);
    assert!(all[0].is_err() && all[1].is_ok() && all[2].is_ok());
    let (a, b) = s.used_range().unwrap();
    assert_eq!((a.to_string(), b.to_string()), ("A1".into(), "C3".into()));
}

/// A new workbook whose Sheet1 holds `rows` and, when `table` is given, a
/// table part with that root element.
pub(super) fn workbook_with(rows: &str, table: Option<&str>) -> Workbook {
    let mut wb = Workbook::new();
    let sheet = format!(
        r#"<worksheet xmlns="{MAIN_NS}" xmlns:r="{REL_NS}"><sheetData>{rows}</sheetData></worksheet>"#
    );
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", sheet.into_bytes(), None)
        .unwrap();
    if let Some(table) = table {
        wb.pkg
            .set_part(
                "xl/tables/table1.xml",
                table.as_bytes().to_vec(),
                Some("application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"),
            )
            .unwrap();
        wb.pkg
            .set_rels(
                "xl/worksheets/sheet1.xml",
                &Relationships {
                    items: vec![rel("rId1", "table", "../tables/table1.xml")],
                },
            )
            .unwrap();
    }
    wb
}

/// Asserts that a content edit is refused as `Unsupported` naming the cell
/// and records nothing.
fn assert_refused(wb: &mut Workbook, cell: &str, why: &str) {
    let edits: [fn(&mut WorksheetMut<'_>, &str) -> Result<()>; 4] = [
        |s, c| s.set(c, 1.0).map(|_| ()),
        |s, c| s.set(c, CellValue::Empty).map(|_| ()),
        |s, c| s.set_formula(c, "1+1").map(|_| ()),
        |s, c| s.clear(c).map(|_| ()),
    ];
    for edit in edits {
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        let err = edit(&mut s, cell).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Unsupported(_)), "{err}");
        let msg = err.to_string();
        assert!(
            msg.starts_with(&format!("Sheet 'Sheet1' > cell {cell}: ")),
            "{msg}"
        );
        assert!(msg.contains(why), "{msg}");
        assert!(wb.edits[0].is_empty());
    }
    // formatting stays possible
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_style(cell, &Style::default())
        .unwrap();
    wb.discard_edits();
}

#[test]
fn shared_formula_master_is_refused_when_edited() {
    let mut wb = workbook_with(
        concat!(
            r#"<row r="1"><c r="A1"><f t="shared" ref="A1:A3" si="0">B1*2</f><v>2</v></c></row>"#,
            r#"<row r="2"><c r="A2"><f t="shared" si="0"/><v>4</v></c></row>"#,
        ),
        None,
    );
    assert_refused(&mut wb, "A1", "shared formula");
    // a dependent can be overwritten, and the workbook still saves
    wb.sheet_mut("Sheet1").unwrap().set("A2", 5.0).unwrap();
    let out = wb.to_bytes().unwrap();
    let wb = Workbook::from_bytes(out).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.cell("A2").unwrap().value, CellValue::Number(5.0));
    assert_eq!(s.cell("A1").unwrap().formula.as_deref(), Some("B1*2"));
}

#[test]
fn array_formula_cells_are_refused_when_edited() {
    let mut wb = workbook_with(
        concat!(
            r#"<row r="1"><c r="D1"><f t="array" ref="D1:E2">A1:B2*2</f><v>2</v></c><c r="E1"><v>4</v></c></row>"#,
            r#"<row r="2"><c r="D2"><v>6</v></c></row>"#,
            r#"<row r="5"><c r="A5"><f t="array" ref="A5">SUM(A1:A2*1)</f><v>1</v></c></row>"#,
        ),
        None,
    );
    for cell in ["D1", "E1", "D2", "E2", "A5"] {
        assert_refused(&mut wb, cell, "array formula");
    }
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("F1", 1.0)
        .unwrap()
        .set("D3", 1.0)
        .unwrap();
    wb.to_bytes().unwrap();
}

#[test]
fn table_header_cells_are_refused_when_edited() {
    let table = format!(
        r#"<table xmlns="{MAIN_NS}" id="1" name="T" displayName="T" ref="B2:C4"><tableColumns count="2"><tableColumn id="1" name="Ad"/><tableColumn id="2" name="Yaş"/></tableColumns></table>"#
    );
    let mut wb = workbook_with(
        r#"<row r="2"><c r="B2" t="inlineStr"><is><t>Ad</t></is></c></row>"#,
        Some(&table),
    );
    for cell in ["B2", "C2"] {
        assert_refused(&mut wb, cell, "table header");
    }
    // body cells and cells beside the table are fine
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("B3", "Ali")
        .unwrap()
        .set("C4", 30.0)
        .unwrap()
        .set("D2", "yan")
        .unwrap()
        .set("B1", "üst")
        .unwrap();
    wb.to_bytes().unwrap();

    // an unreadable table part blocks no edit
    let mut wb = workbook_with(
        "",
        Some(&format!(r#"<table xmlns="{MAIN_NS}" ref="nope"/>"#)),
    );
    wb.sheet_mut("Sheet1").unwrap().set("B2", "x").unwrap();
    wb.to_bytes().unwrap();

    // without a header row every cell is body
    let table = table.replace(r#"ref="B2:C4""#, r#"ref="B2:C4" headerRowCount="0""#);
    let mut wb = workbook_with("", Some(&table));
    wb.sheet_mut("Sheet1").unwrap().set("B2", "x").unwrap();
}

#[test]
fn discard_edits_drops_pending_edits() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    let before = wb.to_bytes().unwrap();
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("B1", 7.0)
        .unwrap()
        .clear("A1")
        .unwrap();
    wb.discard_edits();
    assert_eq!(
        wb.sheet("Sheet1").unwrap().cell("B1").unwrap().value,
        CellValue::Number(42.5)
    );
    assert_eq!(wb.to_bytes().unwrap(), before);
}

#[test]
fn clear_after_set_style_keeps_the_style() {
    let mut wb = Workbook::new();
    let bold = Style::new().bold();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", 1.0)
        .unwrap()
        .set_style("A1", &bold)
        .unwrap()
        .clear("A1")
        .unwrap()
        .set_style("B1", &bold)
        .unwrap()
        .clear("B1")
        .unwrap();
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    for at in ["A1", "B1"] {
        let c = s.cell(at).unwrap();
        assert_eq!(c.value, CellValue::Empty, "{at}");
        assert!(wb.style(c.style).unwrap().font.bold, "{at}");
    }
}

#[test]
fn turkish_sheet_names_fold_for_uniqueness_and_lookup() {
    let mut wb = Workbook::new();
    wb.add_sheet("İzin").unwrap().set("A1", 1.0).unwrap();
    for clash in ["izin", "IZIN", "ızın", "İZİN"] {
        let err = wb.add_sheet(clash).err().unwrap();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    }
    for name in ["izin", "İZİN", "IZIN", "İzin"] {
        assert_eq!(wb.sheet(name).unwrap().name(), "İzin", "{name}");
    }
}

#[test]
fn ambiguous_folded_lookup_names_both_sheets() {
    // Two names that fold alike can only come from elsewhere: build them.
    let mut pkg = bare();
    let book = format!(
        r#"<workbook xmlns="{MAIN_NS}" xmlns:rr="{REL_NS}"><sheets><sheet name="Izin" sheetId="1" rr:id="rId1"/><sheet name="İzin" sheetId="2" rr:id="rId3"/></sheets></workbook>"#
    );
    let mut rels = pkg.rels("book/wb.xml").unwrap();
    rels.items.push(rel("rId3", "worksheet", "s/second.xml"));
    pkg.set_rels("book/wb.xml", &rels).unwrap();
    pkg.set_part("book/s/second.xml", empty_sheet_xml(), Some(WORKSHEET_CT))
        .unwrap();
    pkg.set_part("book/wb.xml", book.into_bytes(), None)
        .unwrap();
    let wb = Workbook::load(pkg, Limits::default(), None).unwrap();
    // exact names work
    assert_eq!(wb.sheet("Izin").unwrap().name(), "Izin");
    assert_eq!(wb.sheet("İzin").unwrap().name(), "İzin");
    let err = wb.sheet("izin").err().unwrap();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    let msg = err.to_string();
    assert!(msg.contains("'Izin'") && msg.contains("'İzin'"), "{msg}");
}

#[test]
fn debug_output_is_a_summary_without_part_bytes() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A1", "x").unwrap();
    let text = format!("{wb:?}");
    assert!(text.contains("Sheet1"), "{text}");
    assert!(text.contains("edited_sheets"), "{text}");
    assert!(
        !text.contains("<worksheet") && !text.contains("[80,"),
        "{text}"
    );
    assert!(text.len() < 400, "{text}");
    let s = wb.sheet("Sheet1").unwrap();
    let text = format!("{s:?}");
    assert!(
        text.contains("Sheet1") && !text.contains("<worksheet"),
        "{text}"
    );
    assert!(text.len() < 200, "{text}");
    let mut wb = Workbook::new();
    let text = format!("{:?}", wb.sheet_mut("Sheet1").unwrap());
    assert!(text.len() < 400, "{text}");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_date_into_rich_format_and_table_body_edit() {
    let mut wb = rich_workbook();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", CellValue::DateTime(46371.25))
        .unwrap();
    crate::test_support::assert_excel_accepts(&wb.to_bytes().unwrap(), "rich-date");

    let table = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><table xmlns="{MAIN_NS}" id="1" name="Tablo1" displayName="Tablo1" ref="A1:B3" totalsRowShown="0"><autoFilter ref="A1:B3"/><tableColumns count="2"><tableColumn id="1" name="Ad"/><tableColumn id="2" name="Yaş"/></tableColumns><tableStyleInfo name="TableStyleMedium2" showFirstColumn="0" showLastColumn="0" showRowStripes="1" showColumnStripes="0"/></table>"#
    );
    let mut wb = workbook_with(
        concat!(
            r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Ad</t></is></c><c r="B1" t="inlineStr"><is><t>Yaş</t></is></c></row>"#,
            r#"<row r="2"><c r="A2" t="inlineStr"><is><t>Ali</t></is></c><c r="B2"><v>30</v></c></row>"#,
        ),
        Some(&table),
    );
    let sheet = String::from_utf8(
        wb.pkg
            .part("xl/worksheets/sheet1.xml")
            .unwrap()
            .unwrap()
            .into_owned(),
    )
    .unwrap()
    .replace(
        "</sheetData>",
        r#"</sheetData><tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#,
    );
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", sheet.into_bytes(), None)
        .unwrap();
    assert!(wb.sheet_mut("Sheet1").unwrap().set("A1", "x").is_err());
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A3", "Ayşe")
        .unwrap()
        .set("B3", 41.0)
        .unwrap()
        .set("B2", 31.0)
        .unwrap();
    crate::test_support::assert_excel_accepts(&wb.to_bytes().unwrap(), "table-body");
}

// Review finding K1
#[test]
fn rejects_unchecked_cell_refs() {
    struct Bad;
    impl crate::IntoCellRef for Bad {
        fn into_cell_ref(self) -> Result<CellRef> {
            Ok(CellRef {
                row: u32::MAX,
                col: 0,
            })
        }
    }
    let mut wb = Workbook::new();
    let result = wb.sheet_mut("Sheet1").unwrap().set(Bad, 1.0).map(|_| ());
    wb.to_bytes().unwrap();
    assert!(matches!(
        result.unwrap_err().kind(),
        ErrorKind::InvalidInput(_)
    ));
    assert!(wb.sheet("Sheet1").unwrap().cell(Bad).is_err());
}

// Review finding K2
#[test]
fn custom_calc_chain_keeps_theme() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    let mut rels = wb.pkg.rels(&wb.book_part).unwrap();
    let mut custom = rel("custom", "calcChain", "theme/theme1.xml");
    custom.rel_type = "https://example.org/custom/calcChain".into();
    rels.items.push(custom.clone());
    wb.pkg.set_rels(&wb.book_part, &rels).unwrap();
    let theme = wb
        .pkg
        .part("xl/theme/theme1.xml")
        .unwrap()
        .unwrap()
        .into_owned();
    wb.sheet_mut("Sheet1").unwrap().set("H1", 1.0).unwrap();
    let saved = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    assert_eq!(
        saved.pkg.part("xl/theme/theme1.xml").unwrap().unwrap(),
        theme
    );
    assert!(
        saved
            .pkg
            .rels(&wb.book_part)
            .unwrap()
            .items
            .contains(&custom)
    );
}

// Review finding K2
#[test]
fn conflicting_chain_is_corrupt() {
    for shared in [false, true] {
        let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
        let source = if shared {
            "xl/worksheets/sheet1.xml"
        } else {
            &wb.book_part
        };
        let mut rels = wb.pkg.rels(source).unwrap();
        rels.items.push(if shared {
            rel("extra", "theme", "../calcChain.xml")
        } else {
            rel("extra", "calcChain", "theme/theme1.xml")
        });
        wb.pkg.set_rels(source, &rels).unwrap();
        wb.sheet_mut("Sheet1").unwrap().set("H1", 1.0).unwrap();
        assert!(matches!(
            wb.to_bytes().err().unwrap().kind(),
            ErrorKind::Corrupt(_)
        ));
        assert!(!wb.edits[0].is_empty());
    }
}

// Review finding K3
#[test]
fn bounds_repeated_long_target() {
    let mut pkg = bare();
    let mut rels = pkg.rels("book/wb.xml").unwrap();
    rels.items[0].target = "a".repeat(65536);
    pkg.set_rels("book/wb.xml", &rels).unwrap();
    let sheet = r#"<sheet name="Data" sheetId="1" rr:id="rId1"/>"#;
    let book = format!(
        r#"<workbook xmlns:rr="{REL_NS}"><sheets>{}</sheets></workbook>"#,
        sheet.repeat(32)
    );
    pkg.set_part("book/wb.xml", book.into_bytes(), None)
        .unwrap();
    let err = Workbook::load(pkg, Limits::default(), None).expect_err("unbounded target");
    assert!(matches!(err.kind(), ErrorKind::LimitExceeded(_)), "{err}");
    for (max_sheets, max_relationships, expected) in
        [(1, 10, "max_sheets"), (10, 1, "max_relationships")]
    {
        let limits = Limits {
            max_sheets,
            max_relationships,
            ..Limits::default()
        };
        let err = Workbook::from_bytes_with(bare().to_bytes().unwrap(), limits).unwrap_err();
        assert!(
            matches!(err.kind(),ErrorKind::LimitExceeded(name) if *name == expected),
            "{err}"
        );
    }
}

// Review finding K4
#[test]
fn late_part_failure_is_atomic() {
    let mut original = Workbook::new();
    original.add_sheet("Two").unwrap();
    let mut zip = crate::zip::ZipWriter::new();
    for name in std::iter::once("[Content_Types].xml").chain(original.pkg.part_names()) {
        let data = original.pkg.part(name).unwrap().unwrap();
        let data = String::from_utf8(data.into_owned())
            .unwrap()
            .replace(
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                "",
            )
            .replace(r#"/xl/worksheets/sheet2.xml"#, "/xl/unused.xml");
        zip.add(name, data.as_bytes(), crate::codec::deflate::Level::Default);
    }
    let mut wb = Workbook::from_bytes(zip.finish()).unwrap();
    let before = sheet1_xml(&wb);
    wb.sheet_mut("Sheet1").unwrap().set("A1", "new").unwrap();
    wb.sheet_mut("Two").unwrap().set("B2", 2.0).unwrap();
    assert!(
        wb.to_bytes()
            .unwrap_err()
            .to_string()
            .contains("sheet2.xml")
    );
    assert_eq!(sheet1_xml(&wb), before);
    assert!(wb.sst.get().is_none());
    assert!(wb.edits.iter().all(|e| !e.is_empty()));
    wb.discard_edits();
    assert_eq!(
        Workbook::from_bytes(wb.to_bytes().unwrap())
            .unwrap()
            .sheet("Sheet1")
            .unwrap()
            .cell("A1")
            .unwrap()
            .value,
        CellValue::Empty
    );
}

// Review finding K4
#[test]
fn failed_io_keeps_edits_pending() {
    let mut wb = bare_workbook();
    let before = wb.pkg.to_bytes().unwrap();
    wb.sheet_mut("Data").unwrap().set("A1", "new").unwrap();
    assert!(wb.save_as("").is_err());
    assert!(!wb.edits[0].is_empty());
    assert!(wb.sst_part.is_none() && wb.sst.get().is_none() && wb.facts[0].is_some());
    assert!(wb.pkg.to_bytes().unwrap() == before);
    wb.discard_edits();
    assert!(wb.to_bytes().unwrap() == before);
}

// Review finding K5
#[test]
fn duplicate_worksheet_is_corrupt() {
    for rid in ["rId1", "alias"] {
        let mut pkg = bare();
        let book = format!(
            r#"<workbook xmlns:rr="{REL_NS}"><sheets><sheet name="Data2" sheetId="1" rr:id="{rid}"/><sheet name="Sheet1" sheetId="2" rr:id="rId1"/></sheets></workbook>"#
        );
        pkg.set_part("book/wb.xml", book.into_bytes(), None)
            .unwrap();
        let mut rels = pkg.rels("book/wb.xml").unwrap();
        rels.items.push(rel("alias", "worksheet", "./S/%64ata.xml"));
        pkg.set_rels("book/wb.xml", &rels).unwrap();
        assert!(matches!(
            Workbook::load(pkg, Limits::default(), None)
                .err()
                .unwrap()
                .kind(),
            ErrorKind::Corrupt(_)
        ));
    }
}

fn part_text(wb: &Workbook, name: &str) -> String {
    String::from_utf8(wb.pkg.part(name).unwrap().unwrap().into_owned()).unwrap()
}

// Review finding Ö3
#[test]
fn sst_counts_live_references() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    for (address, value, count) in [
        ("A1", CellValue::Text("Veli".into()), 2),
        ("H1", CellValue::Text("Veli".into()), 3),
        ("H1", CellValue::Empty, 2),
        ("A1", CellValue::Number(1.0), 1),
    ] {
        wb.sheet_mut("Sheet1").unwrap().set(address, value).unwrap();
        wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
        let xml = part_text(&wb, "xl/sharedStrings.xml");
        assert!(xml.contains(&format!(r#"count="{count}""#)), "{xml}");
    }
}

// Review finding Ö3
#[test]
fn sst_count_after_consecutive_saves() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("H1", "Hello").unwrap();
    wb.to_bytes().unwrap();
    assert!(part_text(&wb, "xl/sharedStrings.xml").contains(r#"count="3""#));
    wb.sheet_mut("Sheet1").unwrap().clear("H1").unwrap();
    wb.to_bytes().unwrap();
    assert!(part_text(&wb, "xl/sharedStrings.xml").contains(r#"count="2""#));
}

// Review finding Ö4
#[test]
fn sst_preserves_interleaved_xml() {
    let xml = br#"<?xml version='1.0'?><sst xmlns='urn:x' count='1' uniqueCount='2'><si/><!----><?vendor ok?> <si><t>a</t></si><extLst/></sst>"#;
    let mut s = SharedStrings::parse(xml, &Limits::default()).unwrap();
    s.intern("b");
    let out = String::from_utf8(s.to_xml()).unwrap();
    assert!(
        out.starts_with("<?xml version='1.0'?><sst xmlns='urn:x'"),
        "{out}"
    );
    assert!(
        out.ends_with(
            "<si/><!----><?vendor ok?> <si><t>a</t></si><si><t>b</t></si><extLst/></sst>"
        ),
        "{out}"
    );
}

// Review finding Ö5
#[test]
fn literal_formula_roundtrip() {
    let mut wb = Workbook::new();
    assert!(
        wb.sheet_mut("Sheet1")
            .unwrap()
            .set_formula("A1", "\"\u{FFFF}\"")
            .is_err()
    );
    let formula = r#""_x0041_&<""#;
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_formula("A1", formula)
        .unwrap();
    let check = |wb: &Workbook| {
        assert_eq!(
            wb.sheet("Sheet1")
                .unwrap()
                .cell("A1")
                .unwrap()
                .formula
                .as_deref(),
            Some(formula)
        )
    };
    check(&wb);
    let bytes = wb.to_bytes().unwrap();
    check(&Workbook::from_bytes(bytes.clone()).unwrap());
    // Stored as Excel stores it (checked in Excel: a bare `_x0041_` in <f>
    // shows as "A"; Excel writes the literal as `_x005F_x0041_`).
    let wb = Workbook::from_bytes(bytes).unwrap();
    let xml = wb.pkg.part("xl/worksheets/sheet1.xml").unwrap().unwrap();
    let xml = String::from_utf8_lossy(&xml);
    assert!(xml.contains("<f>\"_x005F_x0041_&amp;&lt;\"</f>"), "{xml}");
}

// Review finding Ö6
#[test]
fn rejects_non_xml_formats() {
    let mut wb = Workbook::new();
    for c in ['\u{fffe}', '\u{ffff}'] {
        let style = Style {
            number_format: Some(format!("0{c}")),
            ..Style::default()
        };
        let mut sheet = wb.sheet_mut("Sheet1").unwrap();
        assert!(matches!(
            sheet.set_style("A1", &style).unwrap_err().kind(),
            ErrorKind::InvalidInput(_)
        ));
    }
}

// Review finding Ö7
#[test]
fn cells_precede_row_extensions() {
    for ext in ["<extLst/>", r#"<extLst><ext uri="vendor"/></extLst>"#] {
        let mut wb = workbook_with(&format!(r#"<row r="1"><c r="A1"/>{ext}</row>"#), None);
        wb.sheet_mut("Sheet1").unwrap().set("B1", 2.0).unwrap();
        wb.to_bytes().unwrap();
        assert!(sheet1_xml(&wb).contains(&format!("</c>{ext}</row>")));
    }
}

// Review finding Ö8
#[test]
fn derived_font_keeps_namespace() {
    let mut wb = Workbook::new();
    // `family` is not modeled, so new fonts copy it from font 0, with the
    // binding its prefix needs.
    let styles = crate::test_support::RICH_STYLES.replacen(
        r#"<font><sz val="11"/><name val="Calibri"/><family val="2"/>"#,
        &format!(
            r#"<font xmlns:x="{MAIN_NS}"><sz val="11"/><name val="Calibri"/><x:family val="2"/>"#
        ),
        1,
    );
    wb.pkg
        .set_part("xl/styles.xml", styles.into_bytes(), None)
        .unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_style("A1", &Style::new().bold())
        .unwrap();
    wb.to_bytes().unwrap();
    let out = part_text(&wb, "xl/styles.xml");
    assert_eq!(out.matches("<x:family").count(), 2);
    assert_eq!(out.matches("xmlns:x=").count(), 2);
}

// Review finding Ö9
#[test]
fn empty_does_not_create_cell() {
    let mut wb = Workbook::new();
    let before = sheet1_xml(&wb);
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("XFD1048576", CellValue::Empty)
        .unwrap();
    wb.to_bytes().unwrap();
    assert_eq!(sheet1_xml(&wb), before);
}

// Review finding Ö10
#[test]
fn max_sheet_id_finds_gap() {
    let mut wb = Workbook::new();
    let xml = part_text(&wb, &wb.book_part).replace("sheetId=\"1\"", "sheetId=\"4294967295\"");
    wb.pkg
        .set_part(&wb.book_part, xml.into_bytes(), None)
        .unwrap();
    wb.add_sheet("Two").unwrap();
    let book = Workbook::read_book(&wb.pkg, &wb.book_part, &wb.limits).unwrap();
    assert_ne!(book.sheets[0].sheet_id, book.sheets[1].sheet_id);
    assert_ne!(book.sheets[1].sheet_id, 0);
}

// Review finding Ö11
#[test]
fn depth_counts_empty_elements() {
    for (depth, xml) in [(0, "<a/>"), (2, "<a><b><c/></b></a>")] {
        let limits = Limits {
            max_xml_depth: depth,
            ..Limits::default()
        };
        let mut reader = crate::xml::XmlReader::new(xml.as_bytes(), &limits);
        for _ in 0..depth {
            reader.next().unwrap();
        }
        assert!(matches!(
            reader.next().unwrap_err().kind(),
            ErrorKind::LimitExceeded("max_xml_depth")
        ));
    }
}

// Review finding B1
#[test]
fn debug_reports_actual_edits() {
    let mut wb = Workbook::from_bytes(BASIC.to_vec()).unwrap();
    assert!(format!("{:?}", wb.sheet("Sheet1").unwrap()).contains("pending_edits: false"));
    wb.sheet_mut("Sheet1").unwrap().set("B1", 1.0).unwrap();
    assert!(format!("{:?}", wb.sheet("Sheet1").unwrap()).contains("pending_edits: true"));
}

// Review finding B2
#[test]
fn readme_qualifies_locked() {
    let readme = include_str!("../../README.md");
    // the bullet that documents `Locked` says it is Windows-only
    assert!(
        readme
            .split("\n- ")
            .any(|item| item.contains("ErrorKind::Locked") && item.contains("Windows"))
    );
}

// Review finding B3
#[test]
fn malformed_tail_has_no_used_range() {
    let mut wb = Workbook::new();
    let xml = br#"<worksheet><dimension ref="A1"/><sheetData><row r="1"><c r="A1"/></row><row r="0"/></sheetData></worksheet>"#;
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", xml.to_vec(), None)
        .unwrap();
    let sheet = wb.sheet("Sheet1").unwrap();
    assert!(sheet.cells().any(|c| c.is_err()));
    assert_eq!(sheet.used_range(), None);
}

/// A sheet whose relationship or part is missing keeps its claim: a sheet
/// added next to it gets a new relationship id and a new part name, so the
/// saved workbook opens again and the old sheet does not show the new one.
#[test]
fn added_sheet_avoids_ids_and_parts_of_broken_sheets() {
    let book = "xl/workbook.xml";
    let breakages: [fn(&mut Package); 2] = [
        // the workbook's relationships are gone: Sheet1 names rId1 for nothing
        |pkg| {
            pkg.set_rels("xl/workbook.xml", &Relationships::default())
                .unwrap();
        },
        // Sheet1's part is gone: its relationship still names sheet1.xml
        |pkg| pkg.remove_part("xl/worksheets/sheet1.xml"),
    ];
    for brk in breakages {
        let mut pkg = Workbook::from_bytes(BASIC.to_vec()).unwrap().pkg;
        brk(&mut pkg);
        let mut wb = Workbook::load(pkg, Limits::default(), None).unwrap();
        wb.add_sheet("Yeni").unwrap().set("A1", "yeni").unwrap();
        let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
        assert_eq!(
            wb.sheet("Yeni").unwrap().cell("A1").unwrap().value,
            CellValue::Text("yeni".into())
        );
        if let Ok(old) = wb.sheet("Sheet1") {
            assert_ne!(
                old.cell("A1").unwrap().value,
                CellValue::Text("yeni".into())
            );
        }
        let rels = wb.pkg.rels(book).unwrap();
        let targets: HashSet<_> = rels.items.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets.len(), rels.items.len());
    }
}

/// A workbook whose calculation chain relationship points at a missing part
/// still saves after an edit: the dangling relationship is dropped.
#[test]
fn dangling_calc_chain_relationship_is_dropped() {
    let mut pkg = Workbook::from_bytes(BASIC.to_vec()).unwrap().pkg;
    pkg.remove_part("xl/calcChain.xml");
    let mut wb = Workbook::load(pkg, Limits::default(), None).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B1", 1.0).unwrap();
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let rels = wb.pkg.rels("xl/workbook.xml").unwrap();
    assert!(
        !rels
            .items
            .iter()
            .any(|r| r.rel_type.ends_with("/calcChain"))
    );
}

#[test]
fn read_modify_write_bold_keeps_format() {
    let mut wb = Workbook::new();
    let styles = crate::test_support::RICH_STYLES.replacen(
        r#"<alignment vertical="center" indent="2"/>"#,
        r#"<alignment vertical="center" indent="2" readingOrder="2"/>"#,
        1,
    );
    wb.pkg
        .set_part("xl/styles.xml", styles.into_bytes(), None)
        .unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", "kaynak")
        .unwrap()
        .set_style_id("A1", 1)
        .unwrap();
    let read = wb
        .style(wb.sheet("Sheet1").unwrap().cell("A1").unwrap().style)
        .unwrap();
    assert_eq!(read.font.name.as_deref(), Some("Arial"));
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("B1", "kalın")
        .unwrap()
        .set_style("B1", &read.clone().bold())
        .unwrap()
        .set("C1", "aynı")
        .unwrap()
        .set_style("C1", &read)
        .unwrap();
    let out = wb.to_bytes().unwrap();
    let wb = Workbook::from_bytes(out).unwrap();
    let s = wb.sheet("Sheet1").unwrap();
    assert_eq!(s.cell("A1").unwrap().style, 1);
    assert_eq!(
        s.cell("C1").unwrap().style,
        1,
        "unchanged style reuses xf 1"
    );
    let b1 = s.cell("B1").unwrap().style;
    assert_eq!(b1, 2);
    let st = wb.style(b1).unwrap();
    assert!(st.font.bold);
    assert_eq!(st.font.size, Some(16.0));
    assert_eq!(st, read.bold());
    let styles = part_text(&wb, "xl/styles.xml");
    assert!(
        styles.contains(r#"<xf numFmtId="0" fontId="2" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1" applyProtection="1"><alignment vertical="center" indent="2" readingOrder="2"/><protection locked="0"/></xf>"#),
        "{styles}"
    );
}

#[test]
fn resolve_theme_color_applies_tint() {
    let wb = Workbook::from_bytes(crate::test_support::fixture_bytes("styled.xlsx")).unwrap();
    let accent1 = |tint| Color::Theme { index: 4, tint };
    assert_eq!(wb.resolve_color(accent1(0.0)), Some(Rgb(0x44, 0x72, 0xC4)));
    // Excel shows 8EA9DB for "Accent 1, lighter 40%".
    let Rgb(r, g, b) = wb.resolve_color(accent1(0.4)).unwrap();
    assert!(r.abs_diff(0x8E) <= 2 && g.abs_diff(0xA9) <= 2 && b.abs_diff(0xDB) <= 2);
    // theme="1" is dk1 (black text), theme="0" lt1.
    assert_eq!(
        wb.resolve_color(Color::Theme {
            index: 1,
            tint: 0.0
        }),
        Some(Rgb(0, 0, 0))
    );
    assert_eq!(
        wb.resolve_color(Color::Theme {
            index: 0,
            tint: 0.0
        }),
        Some(Rgb(255, 255, 255))
    );
}

#[test]
fn resolve_rgb_passthrough() {
    let wb = Workbook::new();
    assert_eq!(
        wb.resolve_color(Color::Rgb(Rgb(1, 2, 3))),
        Some(Rgb(1, 2, 3))
    );
    assert_eq!(wb.resolve_color(Color::Auto), None);
    assert_eq!(wb.resolve_color(Color::Indexed(2)), Some(Rgb(255, 0, 0)));
    // No theme part: the Office theme.
    assert_eq!(
        wb.resolve_color(Color::Theme {
            index: 5,
            tint: 0.0
        }),
        Some(Rgb(0xED, 0x7D, 0x31))
    );
}

#[test]
fn unreadable_theme_resolves_no_theme_color() {
    let mut pkg = Package::from_bytes(
        crate::test_support::fixture_bytes("styled.xlsx"),
        Limits::default(),
    )
    .unwrap();
    pkg.set_part("xl/theme/theme1.xml", b"<a:theme".to_vec(), None)
        .unwrap();
    let wb = Workbook::from_bytes(pkg.to_bytes().unwrap()).unwrap();
    assert_eq!(
        wb.resolve_color(Color::Theme {
            index: 4,
            tint: 0.0
        }),
        None
    );
    assert_eq!(wb.resolve_color(Color::Indexed(2)), Some(Rgb(255, 0, 0)));
}

const HEAD: &str = r#"<row r="1"><c r="A1" t="str"><v>No</v></c>
    <c r="B1" t="str"><v>Ad</v></c><c r="D1" t="str"><v>İl</v></c></row>"#;
const DATA: &str = r#"<row r="2"><c r="A2"><v>1</v></c>
    <c r="B2" t="str"><v>Ayşe Yılmaz</v></c><c r="D2" t="str"><v>Van</v></c></row>"#;
const PARTS: &str = r#"<tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#;

fn upsert_book(rows: &str, tail: &str, part: Option<&str>) -> Result<Workbook> {
    let mut wb = workbook_with("", part);
    let xml = format!(
        r#"<worksheet xmlns="{MAIN_NS}" xmlns:r="{REL_NS}"><sheetData>{HEAD}{rows}</sheetData>{tail}</worksheet>"#
    );
    wb.pkg
        .set_part("xl/worksheets/sheet1.xml", xml.into_bytes(), None)?;
    Ok(wb)
}

fn upsert_error(
    wb: &mut Workbook,
    title: &str,
    key: impl Into<CellValue>,
    fields: &[(&str, CellValue)],
) -> Result<Error> {
    let table = wb.sheet("Sheet1")?.find_table("No")?;
    let before = wb.to_bytes()?;
    let err = wb
        .sheet_mut("Sheet1")?
        .upsert_by(&table, title, key, fields)
        .unwrap_err();
    assert_eq!(wb.to_bytes()?, before);
    Ok(err)
}

#[test]
fn upsert_updates_only_changed() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let result: crate::Upsert = wb.sheet_mut("Sheet1")?.upsert_by(
        &t,
        " NO ",
        1.0,
        &[
            ("ıl", "van".into()),
            ("No", 1.into()),
            (" AD ", "Ece".into()),
        ],
    )?;
    assert_eq!((result.row, result.created), (1, false));
    assert_eq!(result.changed, ["B2".parse::<CellRef>()?, "D2".parse()?]);
    let ws = wb.sheet("Sheet1")?;
    assert_eq!(ws.cell("B2")?.value, "Ece".into());
    assert_eq!(ws.cell("D2")?.value, "van".into());
    Ok(())
}

#[test]
fn upsert_no_change_is_byte_identical() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let before = wb.to_bytes()?;
    let result = wb
        .sheet_mut("Sheet1")?
        .upsert_by(&t, "No", 1, &[("İl", "Van".into())])?;
    assert!(!result.created && result.changed.is_empty());
    assert!(wb.edits[0].is_empty());
    assert_eq!(wb.to_bytes()?, before);
    Ok(())
}

#[test]
fn upsert_inserts_new_row_with_styles() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    let bold = Style::new().bold();
    ws.set_style("A2", &bold)?
        .set_style("D2", &bold)?
        .set_style("B3", &bold)?;
    let result = ws.upsert_by(&t, "No", 2, &[("İl", "Bolu".into()), ("Ad", "Ela".into())])?;
    assert_eq!((result.row, result.created), (2, true));
    assert_eq!(
        result.changed,
        ["A3".parse::<CellRef>()?, "B3".parse()?, "D3".parse()?]
    );
    let wb = Workbook::from_bytes(wb.to_bytes()?)?;
    let ws = wb.sheet("Sheet1")?;
    assert_ne!(ws.cell("A2")?.style, 0);
    for col in [0, 1, 3] {
        assert_eq!(ws.cell((2, col))?.style, ws.cell((1, col))?.style);
    }
    assert_eq!(ws.cell("A3")?.value, 2.into());
    assert_eq!(ws.cell("D3")?.value, "Bolu".into());
    Ok(())
}

#[test]
fn upsert_insert_into_empty_table() -> Result<()> {
    let mut wb = upsert_book(
        r#"<row r="2" ht="18"><c r="C2"><v>9</v></c></row>"#,
        "",
        None,
    )?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    ws.set_style("B2", &Style::new().bold())?;
    let style = ws.cell("B2")?.style;
    let result = ws.upsert_by(&t, "No", true, &[("Ad", "Ece".into())])?;
    assert_eq!((result.row, result.created), (1, true));
    assert_ne!(style, 0);
    assert_eq!(ws.cell("B2")?.style, style);
    assert_eq!(ws.cell("C2")?.value, 9.into());
    assert!(!ws.upsert_by(&t, "No", true, &[])?.created);
    Ok(())
}

#[test]
fn upsert_duplicate_key_errors_no_write() -> Result<()> {
    let rows = format!(r#"{DATA}<row r="4"><c r="A4"><v>1</v></c></row>"#);
    let mut wb = upsert_book(&rows, "", None)?;
    let err = upsert_error(&mut wb, "No", 1, &[("Ad", "Ece".into())])?;
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
    assert!(err.to_string().contains("2, 4"));
    Ok(())
}

#[test]
fn upsert_formula_target_refused_no_write() -> Result<()> {
    let rows = r#"<row r="2"><c r="A2"><v>1</v></c><c r="D2"><f>1+1</f><v>2</v></c></row>"#;
    let mut wb = upsert_book(rows, "", None)?;
    let err = upsert_error(&mut wb, "No", 1, &[("Ad", "Ece".into()), ("İl", 3.into())])?;
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let before = wb.to_bytes()?;
    let result = wb
        .sheet_mut("Sheet1")?
        .upsert_by(&t, "No", 1, &[("İl", 2.into())])?;
    assert!(result.changed.is_empty());
    assert_eq!(wb.to_bytes()?, before);
    Ok(())
}

#[test]
fn upsert_shared_formula_dependent_refused_no_write() -> Result<()> {
    let rows = r#"<row r="2"><c r="A2"><v>1</v></c>
        <c r="D2"><f t="shared" ref="D2:D3" si="0">A2*2</f><v>2</v></c></row>
        <row r="3"><c r="A3"><v>2</v></c>
        <c r="D3"><f t="shared" si="0"/><v>4</v></c></row>"#;
    let mut wb = upsert_book(rows, "", None)?;
    let err = upsert_error(&mut wb, "No", 2, &[("Ad", 5.into()), ("İl", 6.into())])?;
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));
    Ok(())
}

#[test]
fn upsert_preflights_array_ranges_and_style_ids() -> Result<()> {
    let rows = r#"<row r="2"><c r="A2"><v>1</v></c>
        <c r="C2"><f t="array" ref="C2:D2">A2:B2</f></c><c r="D2"><v>3</v></c></row>"#;
    let mut wb = upsert_book(rows, "", None)?;
    let err = upsert_error(&mut wb, "No", 1, &[("Ad", 5.into()), ("İl", 6.into())])?;
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));

    let rows = r#"<row r="2"><c r="A2"><v>1</v></c><c r="D2" s="99"/></row>"#;
    let mut wb = upsert_book(rows, "", None)?;
    let err = upsert_error(&mut wb, "No", 2, &[("İl", 6.into())])?;
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
    Ok(())
}

#[test]
fn upsert_key_column_change_errors() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let err = upsert_error(
        &mut wb,
        "No",
        1,
        &[("Ad", "Ece".into()), (" no ", 2.into())],
    )?;
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
    Ok(())
}

#[test]
fn upsert_unknown_field_not_found() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    for title in ["No", "Missing"] {
        let err = upsert_error(&mut wb, title, 1, &[("Ad", "Ece".into()), ("?", 2.into())])?;
        assert!(matches!(err.kind(), ErrorKind::NotFound(_)));
    }
    Ok(())
}

#[test]
fn upsert_text_key_folded() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    ws.set("B2", "AYŞE YILMAZ")?;
    let result = ws.upsert_by(&t, "Ad", "ayşe yılmaz", &[("İl", "Bolu".into())])?;
    assert_eq!(result.changed, ["D2".parse::<CellRef>()?]);
    assert_eq!(ws.cell("B2")?.value, "AYŞE YILMAZ".into());
    Ok(())
}

#[test]
fn upsert_numeric_key_not_equal_to_text() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    for text in ["001", "1"] {
        let result = ws.upsert_by(&t, "No", text, &[])?;
        assert!(result.created);
        assert_eq!(ws.cell((result.row, 0))?.value, text.into());
    }
    Ok(())
}

#[test]
fn upsert_number_key_matches_date_serial() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    let result = ws.upsert_by(&t, "No", CellValue::DateTime(1.0), &[("İl", "Muş".into())])?;
    assert_eq!((result.row, result.created), (1, false));
    Ok(())
}

fn assert_insert_blocked(wb: &mut Workbook) -> Result<()> {
    let err = upsert_error(wb, "No", 2, &[])?;
    assert!(
        matches!(err.kind(), ErrorKind::Unsupported(msg) if
        msg == "inserting here needs row shifting (0.5) or adding rows to an Excel table (0.3)"),
        "{err}"
    );
    Ok(())
}

#[test]
fn upsert_refuses_total_row_target() -> Result<()> {
    let rows = format!(r#"{DATA}<row r="3"><c r="B3"><f>SUM(A2:A2)</f></c></row>"#);
    assert_insert_blocked(&mut upsert_book(&rows, "", None)?)
}

#[test]
fn upsert_refuses_below_autofilter() -> Result<()> {
    for range in ["$D$1:$E$2", "B1:B5"] {
        let tail = format!(r#"<autoFilter ref="{range}"/>"#);
        assert_insert_blocked(&mut upsert_book(DATA, &tail, None)?)?;
    }
    Ok(())
}

#[test]
fn upsert_checks_merged_width_but_skips_gaps_and_distant_ranges() -> Result<()> {
    let tail = r#"<autoFilter ref="C1:C2"/><mergeCells><mergeCell ref="B1:C1"/></mergeCells>"#;
    assert_insert_blocked(&mut upsert_book(DATA, tail, None)?)?;

    let tail = format!(r#"<autoFilter ref="C1:C2"/>{PARTS}"#);
    for range in ["E1:F3", "A1:B1", "B4:D6"] {
        let part = format!(r#"<table ref="{range}"/>"#);
        let mut wb = upsert_book(DATA, &tail, Some(&part))?;
        let t = wb.sheet("Sheet1")?.find_table("No")?;
        assert!(wb.sheet_mut("Sheet1")?.upsert_by(&t, "No", 2, &[])?.created);
    }
    Ok(())
}

#[test]
fn upsert_refuses_next_to_table_part() -> Result<()> {
    for part in [
        r#"<table ref="D1:E2"/>"#,
        r#"<table ref="B2:C5" headerRowCount="0"/>"#,
    ] {
        assert_insert_blocked(&mut upsert_book(DATA, PARTS, Some(part))?)?;
    }
    Ok(())
}

#[test]
fn upsert_unresolved_table_part_refused() -> Result<()> {
    for part in [None, Some(r#"<table ref="bad"/>"#)] {
        let mut wb = upsert_book(DATA, PARTS, part)?;
        let err = upsert_error(&mut wb, "No", 2, &[])?;
        assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));
    }
    for tail in [
        r#"<tableParts><tablePart/></tableParts>"#,
        r#"<tableParts><tablePart r:id="other"/></tableParts>"#,
    ] {
        let mut wb = upsert_book(DATA, tail, Some(r#"<table ref="E1:F2"/>"#))?;
        let err = upsert_error(&mut wb, "No", 2, &[])?;
        assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));
    }
    Ok(())
}

#[test]
fn upsert_total_uses_selected_key_and_allows_a_gap() -> Result<()> {
    let rows = r#"<row r="2"><c r="B2" t="str"><v>Ece</v></c><c r="D2"><f>1+1</f></c></row>
        <row r="4"><c r="A4"><v>8</v></c><c r="D4"><f>SUM(D2:D3)</f></c></row>
        <row r="5"><c r="B5" t="str"><v>Ela</v></c></row>"#;
    let mut wb = upsert_book(rows, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let result = wb.sheet_mut("Sheet1")?.upsert_by(&t, "Ad", "Ela", &[])?;
    assert_eq!((result.row, result.created), (2, true));
    assert_eq!(result.changed, ["B3".parse::<CellRef>()?]);
    let err = upsert_error(&mut wb, "Ad", "Ada", &[])?;
    assert!(matches!(err.kind(), ErrorKind::Unsupported(_)));
    Ok(())
}

#[test]
fn upsert_sees_pending_edits() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    let t = wb.sheet("Sheet1")?.find_table("No")?;
    let mut ws = wb.sheet_mut("Sheet1")?;
    ws.set("A3", 2)?;
    let first = ws.upsert_by(&t, "No", 3, &[])?;
    let second = ws.upsert_by(&t, "No", 3, &[("Ad", "Ece".into())])?;
    assert_eq!((first.row, first.created), (3, true));
    assert_eq!((second.row, second.created), (3, false));
    assert_eq!(ws.cell("B4")?.value, "Ece".into());
    Ok(())
}

#[test]
fn upsert_invalid_value_no_write() -> Result<()> {
    let mut wb = upsert_book(DATA, "", None)?;
    for key in [1, 2] {
        for bad in [f64::NAN.into(), "😀".repeat(16384).into()] {
            let err = upsert_error(
                &mut wb,
                "No",
                key,
                &[("Ad", CellValue::DateTime(46000.0)), ("İl", bad)],
            )?;
            assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
        }
    }
    for key in [CellValue::Empty, "  ".into()] {
        let err = upsert_error(&mut wb, "No", key, &[])?;
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)));
    }
    Ok(())
}
