//! Regression tests: odd but well-formed sheets, hostile sizes and custom
//! trait implementations must not lose data, panic or exhaust memory.

use crate::sheet::shell::REL_NAMESPACES;
use crate::{
    CellRef, CellValue, Color, ErrorKind, IntoCellRange, IntoColumns, IntoRows, Limits, Link,
    Result, Row, RowCells, RowColumn, Style, Validation, Workbook,
};

const SHEET: &str = "xl/worksheets/sheet1.xml";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

/// A workbook whose sheet is `body` inside `<worksheet>`.
fn book(body: &str) -> Workbook {
    book_with(body, Limits::default())
}

fn book_with(body: &str, limits: Limits) -> Workbook {
    let xml = format!(
        "<worksheet xmlns=\"{MAIN}\" xmlns:r=\"{}\" xmlns:q=\"urn:vendor\" \
         xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\" \
         mc:Ignorable=\"q\">{body}</worksheet>",
        REL_NAMESPACES[0]
    );
    let bytes = Workbook::new().to_bytes().unwrap();
    let mut wb = Workbook::from_bytes_with(bytes, limits).unwrap();
    wb.pkg.set_part(SHEET, xml.into(), None).unwrap();
    wb
}

fn add_rel(wb: &mut Workbook, sheet: &str, id: &str, kind: &str, target: &str, external: bool) {
    let mut rels = wb.pkg.rels(sheet).unwrap();
    rels.items.push(crate::package::Relationship {
        id: id.into(),
        rel_type: format!("{}/{kind}", REL_NAMESPACES[0]),
        target: target.into(),
        external,
    });
    wb.pkg.set_rels(sheet, &rels).unwrap();
}

fn saved(wb: &mut Workbook) -> String {
    let back = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    String::from_utf8(back.sheet_xml(0).unwrap().into_owned()).unwrap()
}

fn unsupported<T>(r: Result<T>) -> bool {
    matches!(r.map(drop).unwrap_err().kind(), ErrorKind::Unsupported(_))
}

fn invalid<T>(r: Result<T>) -> bool {
    matches!(r.map(drop).unwrap_err().kind(), ErrorKind::InvalidInput(_))
}

#[test]
fn a_drawing_that_is_the_sheet_itself_is_refused() {
    let vml = "xmlns:v=\"urn:schemas-microsoft-com:vml\" \
        xmlns:o=\"urn:schemas-microsoft-com:office:office\" \
        xmlns:x=\"urn:schemas-microsoft-com:office:excel\"";
    for kind in ["worksheet", "vmlDrawing"] {
        let mut wb = book("<sheetData/><legacyDrawing r:id=\"d\"/>");
        let xml = String::from_utf8(wb.sheet_xml(0).unwrap().into_owned()).unwrap();
        let xml = xml.replacen("<worksheet", &format!("<worksheet {vml}"), 1);
        wb.pkg.set_part(SHEET, xml.into(), None).unwrap();
        add_rel(&mut wb, SHEET, "d", kind, "sheet1.xml", false);
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.set("A1", 42.0).unwrap();
        assert!(s.set_comment("B1", "not").is_err(), "{kind}");
        assert!(saved(&mut wb).contains("42"));
    }
}

#[test]
fn parts_shared_by_two_sheets_are_refused() {
    let mut wb = Workbook::new();
    wb.add_sheet("B").unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_comment("A1", "bir")
        .unwrap();
    let mut wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let second = wb.worksheet_part(1).unwrap().to_owned();
    for (id, kind, target) in [
        ("rId1", "comments", "../comments1.xml"),
        ("rId2", "vmlDrawing", "../drawings/vmlDrawing1.vml"),
    ] {
        add_rel(&mut wb, &second, id, kind, target, false);
    }
    for sheet in ["Sheet1", "B"] {
        let mut s = wb.sheet_mut(sheet).unwrap();
        assert!(unsupported(s.set_comment("A2", "iki")), "{sheet}");
    }
}

#[test]
fn reading_does_not_multiply_small_files() {
    let limits = Limits {
        max_part_size: 3_000_000,
        ..Limits::default()
    };
    let limited = |r: Result<()>| {
        matches!(
            r.unwrap_err().kind(),
            ErrorKind::LimitExceeded("max_part_size")
        )
    };

    let ranges: Vec<_> = (1..=2000).map(|n| format!("A{n}")).collect();
    let rule = "<cfRule type=\"duplicateValues\" priority=\"1\"/>";
    let body = format!(
        "<sheetData/><conditionalFormatting sqref=\"{}\">{}</conditionalFormatting>",
        ranges.join(" "),
        rule.repeat(1000)
    );
    let wb = book_with(&body, limits.clone());
    let s = wb.sheet("Sheet1").unwrap();
    assert!(limited(s.conditional_formats().map(drop)));

    let links = "<hyperlink ref=\"A1\" r:id=\"h\"/>".repeat(1000);
    let body = format!("<sheetData/><hyperlinks>{links}</hyperlinks>");
    let mut wb = book_with(&body, limits.clone());
    let long = format!("https://a.b/{}", "x".repeat(100_000));
    add_rel(&mut wb, SHEET, "h", "hyperlink", &long, true);
    assert!(limited(wb.sheet("Sheet1").unwrap().hyperlinks().map(drop)));
}

#[test]
fn links_are_matched_by_their_decoded_id() {
    let mut wb = book(
        "<sheetData/><hyperlinks><hyperlink ref=\"A1\" r:id=\"rId1\"/>\
         <hyperlink ref=\"B1\" r:id=\"rId&#49;\"/></hyperlinks>",
    );
    add_rel(
        &mut wb,
        SHEET,
        "rId1",
        "hyperlink",
        "https://old.example/",
        true,
    );
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set_hyperlink("A1", "https://new.example/").unwrap();
    let links = wb.sheet("Sheet1").unwrap().hyperlinks().unwrap();
    assert_eq!(links[0].1, Link::url("https://old.example/"));
    assert_eq!(links[1].1, Link::url("https://new.example/"));
}

/// Found by fuzzing: an attribute that cannot be read made every id look
/// taken, and the search for a free one never ended.
#[test]
fn an_unreadable_attribute_does_not_hang_new_links() {
    let mut wb = book(
        "<sheetData/><hyperlinks><hyperlink ref=\"A1\" location=\"x\"/></hyperlinks>\
         <pageSetup a=\"&bad;\" r:id=\"rId1\"/>",
    );
    let before = wb.sheet_xml(0).unwrap().into_owned();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    assert!(s.set_hyperlink("A1", "https://a.b").is_err());
    assert!(s.set_comment("A1", "not").is_err());
    assert_eq!(saved(&mut wb).as_bytes(), before);
}

#[test]
fn ipv6_hosts_keep_their_brackets() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set_hyperlink("A1", "http://[2001:db8::1]:8080/a[1]?b=[2]")
        .unwrap();
    let links = wb.sheet("Sheet1").unwrap().hyperlinks().unwrap();
    assert_eq!(
        links[0].1.url.as_deref(),
        Some("http://[2001:db8::1]:8080/a%5B1%5D?b=%5B2%5D")
    );
}

#[test]
fn column_edits_keep_the_container() {
    let mut wb = book(
        "<cols xmlns:z=\"urn:z\" z:a=\"1\"><col min=\"1\" max=\"1\" width=\"5\" z:tag=\"keep\"/></cols><sheetData/>",
    );
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_columns_hidden("B", true)
        .unwrap();
    let xml = saved(&mut wb);
    assert!(
        xml.contains("<cols xmlns:z=\"urn:z\" z:a=\"1\"><col min=\"1\" max=\"1\" width=\"5\" z:tag=\"keep\"/><col min=\"2\""),
        "{xml}"
    );
    for cols in [
        "<cols><col min=\"1\" max=\"1\"/><!--keep--></cols>",
        "<cols><col min=\"1\" max=\"1\"/><q:x/></cols>",
        "<cols><col min=\"1\" max=\"1\"><q:x/></col></cols>",
        "<cols><col min=\"1\" max=\"1\"/></cols><cols><col min=\"2\" max=\"2\"/></cols>",
    ] {
        let mut wb = book(&format!("{cols}<sheetData/>"));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        assert!(unsupported(s.set_column_width("B", 9.0)), "{cols}");
    }
}

#[test]
fn foreign_elements_are_not_taken_for_sheet_elements() {
    let mut wb = book(
        "<sheetData/><q:sheetProtection a=\"1\"/><sheetProtection sheet=\"1\"/>\
         <sheetProtection xmlns=\"urn:other\"/><q:conditionalFormatting/>\
         <conditionalFormatting sqref=\"A1\"/>",
    );
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.unprotect().unwrap().clear_conditional_formats().unwrap();
    let xml = saved(&mut wb);
    assert!(
        xml.contains(
            "<sheetData/><q:sheetProtection a=\"1\"/><sheetProtection xmlns=\"urn:other\"/><q:conditionalFormatting/></worksheet>"
        ),
        "{xml}"
    );
}

#[test]
fn a_second_prefix_for_the_main_namespace_works() {
    let xml = format!(
        "<x:worksheet xmlns:x=\"{MAIN}\" xmlns=\"{MAIN}\"><sheetData/><mergeCells count=\"1\"><mergeCell ref=\"A1:B1\"/></mergeCells></x:worksheet>"
    );
    let mut wb = Workbook::new();
    wb.pkg.set_part(SHEET, xml.into(), None).unwrap();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.unmerge("A1").unwrap().set_zoom(90).unwrap();
    assert!(saved(&mut wb).contains("<x:sheetView "));
}

#[test]
fn compatibility_branches_keep_their_place() {
    let wrap = |x: &str| {
        format!(
            "<mc:AlternateContent><mc:Choice Requires=\"q\">{x}</mc:Choice>\
             <mc:Fallback>{x}</mc:Fallback></mc:AlternateContent>"
        )
    };
    let views = wrap("<sheetViews><sheetView workbookViewId=\"0\"/></sheetViews>");
    let mut wb = book(&format!("{views}<sheetData/>"));
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    assert!(unsupported(s.set_zoom(90)));
    assert!(unsupported(s.freeze("B2")));
    s.protect(&Default::default(), None).unwrap();
    let xml = saved(&mut wb);
    assert!(xml.contains("<sheetData/><sheetProtection"), "{xml}");

    let links = wrap("<hyperlinks><hyperlink ref=\"A1\" location=\"x\"/></hyperlinks>");
    let mut wb = book(&format!("<sheetData/>{links}"));
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    assert!(unsupported(s.set_hyperlink("B1", "https://a.b")));
    assert!(unsupported(s.remove_hyperlink("A1")));
    assert!(wb.pkg.rels(SHEET).unwrap().items.is_empty());
    assert!(wb.shells[0].as_ref().unwrap().rels.items.is_empty());
}

#[test]
fn values_do_not_go_into_hidden_merged_cells() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.merge("A1:C3").unwrap().merge("E1:E9").unwrap();
    s.set("A1", "x").unwrap().set("D1", "y").unwrap();
    assert!(invalid(s.set("B2", "z")));
    assert!(invalid(s.set_formula("E5", "1+1")));
    s.set("B2", CellValue::Empty).unwrap().clear("C3").unwrap();
    s.set_style("B2", &Style::new().bold()).unwrap();
    let mut wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    assert!(invalid(s.set("E9", 1.0)));
    s.unmerge("E1").unwrap().set("E9", 1.0).unwrap();
    assert!(invalid(s.set("C3", 1.0)));
}

struct Short;
impl Row for Short {
    const COLUMNS: &'static [RowColumn] = &[
        RowColumn {
            title: "a",
            optional: false,
            read_only: false,
        },
        RowColumn {
            title: "b",
            optional: false,
            read_only: false,
        },
    ];
    const KEY: Option<usize> = None;
    fn from_cells(_: &RowCells<'_>) -> Result<Self> {
        Ok(Short)
    }
    fn to_cells(&self) -> Result<Vec<CellValue>> {
        Ok(vec![1.0.into()])
    }
}

#[test]
fn custom_rows_need_a_value_for_each_column() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set("B1", "keep").unwrap();
    assert!(invalid(s.write_rows("A1", &[Short])));
    assert_eq!(s.cell("B1").unwrap().value, "keep".into());
}

/// Returns whatever it holds, checked by nobody.
struct Raw<T>(T);
impl IntoCellRange for Raw<(CellRef, CellRef)> {
    fn into_cell_range(self) -> Result<(CellRef, CellRef)> {
        Ok(self.0)
    }
}
impl IntoRows for Raw<(u32, u32)> {
    fn into_rows(self) -> Result<(u32, u32)> {
        Ok(self.0)
    }
}
impl IntoColumns for Raw<(u16, u16)> {
    fn into_columns(self) -> Result<(u16, u16)> {
        Ok(self.0)
    }
}

#[test]
fn custom_conversions_are_checked() {
    let at = |row, col| CellRef { row, col };
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set("D4", 1.0).unwrap();
    s.merge(Raw((at(1, 1), at(0, 0)))).unwrap();
    for far in [at(u32::MAX, 0), at(0, u16::MAX)] {
        assert!(invalid(s.set_print_area(Raw((at(0, 0), far)))));
        assert!(invalid(s.merge(Raw((at(0, 0), far)))));
    }
    for rows in [(0, u32::MAX), (5, 1)] {
        assert!(invalid(s.repeat_rows(Raw(rows))));
        assert!(invalid(s.set_rows_hidden(Raw(rows), true)));
    }
    for cols in [(0, u16::MAX), (5, 1)] {
        assert!(invalid(s.set_columns_hidden(Raw(cols), true)));
        assert!(invalid(s.set_column_style(Raw(cols), &Style::new())));
        assert!(invalid(s.repeat_rows_and_columns("1", Raw(cols))));
    }
}

#[test]
fn styles_and_colors_are_checked() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let tint = |tint| Color::Theme { index: 1, tint };
    let mut turned = Style::new();
    turned.align.rotation = 200;
    for bad in [
        Style::new().font_name("a\0b"),
        Style::new().font_name(&"x".repeat(32)),
        Style::new().size(f64::NAN),
        Style::new().size(0.0),
        Style::new().size(410.0),
        Style::new().color(tint(f64::INFINITY)),
        Style::new().fill(tint(2.0)),
        turned,
    ] {
        assert!(invalid(s.set_column_style("A", &bad)), "{bad:?}");
        assert!(invalid(s.set_style("A1", &bad)), "{bad:?}");
        let cf = crate::ConditionalFormat::blank(&bad);
        assert!(invalid(s.add_conditional_format("A1", &cf)), "{bad:?}");
    }
    assert!(invalid(s.set_tab_color(tint(f64::INFINITY))));
    let bar = crate::ConditionalFormat::data_bar(tint(-1.5));
    assert!(invalid(s.add_conditional_format("A1", &bar)));
    s.set_tab_color(tint(-1.0)).unwrap();
}

#[test]
fn cutting_a_rule_does_not_move_its_formulas() {
    let rule = |f: &str| {
        format!(
            "<sheetData/><dataValidations count=\"1\"><dataValidation type=\"custom\" \
             sqref=\"A1 C5:C9\"><formula1>{f}</formula1></dataValidation></dataValidations>"
        )
    };
    // Relative references count from the first cell, which would change.
    for f in [
        "A1&gt;0",
        "SUM($A1:B$2)",
        "ISNUMBER(Sayfa!B2)",
        "COUNTA(A:A)=1",
        "SUM(1:1)",
    ] {
        let mut wb = book(&rule(f));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        assert!(unsupported(s.remove_validations("A1")), "{f}");
        s.remove_validations("C5:C9").unwrap();
    }
    for f in [
        "$A$1&gt;0",
        "\"A1\"=\"x\"",
        "LOG10(5)&gt;0",
        "Sayfa1!$B$2=Kdv",
    ] {
        let mut wb = book(&rule(f));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.add_validation("A1", &Validation::list(["a"])).unwrap();
        assert!(saved(&mut wb).contains("sqref=\"C5:C9\""), "{f}");
    }
}

#[test]
fn rows_past_the_table_are_not_collected() {
    // One long shared string in many rows that are not part of the table.
    let long = "x".repeat(30_000);
    let mut rows =
        String::from("<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>no</t></is></c></row>");
    for r in 10..1000 {
        rows.push_str(&format!(
            "<row r=\"{r}\"><c r=\"A{r}\" t=\"s\"><v>0</v></c></row>"
        ));
    }
    let limits = Limits {
        max_part_size: 1_000_000,
        ..Limits::default()
    };
    let mut wb = book_with(&format!("<sheetData>{rows}</sheetData>"), limits);
    wb.sst = std::sync::OnceLock::from(
        crate::model::SharedStrings::parse(
            format!("<sst xmlns=\"{MAIN}\"><si><t>{long}</t></si></sst>").as_bytes(),
            &Limits::default(),
        )
        .unwrap(),
    );
    struct One(String);
    impl Row for One {
        const COLUMNS: &'static [RowColumn] = &[RowColumn {
            title: "no",
            optional: false,
            read_only: false,
        }];
        const KEY: Option<usize> = Some(0);
        fn from_cells(c: &RowCells<'_>) -> Result<Self> {
            c.get(0).map(One)
        }
        fn to_cells(&self) -> Result<Vec<CellValue>> {
            Ok(vec![self.0.as_str().into()])
        }
    }
    let ws = wb.sheet("Sheet1").unwrap();
    assert_eq!(ws.read_rows::<One>().unwrap().len(), 0);
}

#[test]
fn shared_media_has_independent_anchors() -> Result<()> {
    use crate::Anchor;
    let mut wb = Workbook::new();
    let a = Anchor::new("B2", 80, 40)?;
    let png = include_bytes!("../../tests/fixtures/tile.png");
    let id = wb.sheet_mut("Sheet1")?.add_image(a, png, "First")?;
    let other = wb.add_sheet("Other")?.add_image(a, png, "Other")?;
    let mut wb = Workbook::from_bytes(wb.to_bytes()?)?;
    let first = "xl/drawings/drawing1.xml";
    let second = "xl/drawings/drawing2.xml";
    let mut rels = wb.pkg.rels(second)?;
    rels.items[0].target = wb.pkg.rels(first)?.items[0].target.clone();
    wb.pkg.set_rels(second, &rels)?;
    let original = wb.current_part(second)?.into_owned();
    wb.sheet_mut("Sheet1")?
        .set_drawing_anchor(id, Anchor::new("D3", 120, 60)?)?;
    let mut wb = Workbook::from_bytes(wb.to_bytes()?)?;
    assert_eq!(wb.current_part(second)?.as_ref(), original);
    assert_eq!(wb.sheet("Other")?.image_bytes(other)?, png);
    assert_eq!(
        wb.sheet("Other")?.drawings()?[0].at.unwrap().to_string(),
        "B2"
    );
    assert_eq!(
        wb.sheet("Sheet1")?.drawings()?[0].at.unwrap().to_string(),
        "D3"
    );
    let saved = wb.to_bytes()?;
    assert_eq!(wb.to_bytes()?, saved);
    Ok(())
}

#[test]
fn generated_relationships_count_against_package_limits() -> Result<()> {
    use crate::Anchor;
    let bytes = Workbook::new().to_bytes()?;
    let reopened = Workbook::from_bytes(bytes.clone())?;
    let limits = Limits {
        max_parts: reopened.pkg.part_names().count() + 3,
        ..Limits::default()
    };
    let mut wb = Workbook::from_bytes_with(bytes.clone(), limits)?;
    let png = include_bytes!("../../tests/fixtures/tile.png");
    let id = wb
        .sheet_mut("Sheet1")?
        .add_image(Anchor::new("A1", 50, 50)?, png, "First")?;
    assert!(wb.to_bytes().is_err());
    assert_eq!(wb.sheet("Sheet1")?.image_bytes(id)?, png);
    wb.discard_edits();
    assert_eq!(wb.to_bytes()?, bytes);
    Ok(())
}

#[test]
fn mutated_workbook_objects_do_not_panic() -> Result<()> {
    use crate::{Anchor, Chart, ChartKind, ChartSeries, SparklineKind, TableOptions};
    let mut base = Workbook::new();
    let mut s = base.sheet_mut("Sheet1")?;
    s.set("A1", "Amount")?.set("A2", 4)?.set("A3", 7)?;
    s.create_table("A1:A3", TableOptions::new("Items"))?;
    s.add_sparkline("B1", "A2:A3", SparklineKind::Column)?;
    for k in [ChartKind::Histogram, ChartKind::Column] {
        s.add_chart(
            Anchor::new("C1", 320, 180)?,
            &Chart::new(k).series(ChartSeries::new("Values", "A2:A3")?),
        )?;
    }
    let mut base = Workbook::from_bytes(base.to_bytes()?)?;
    let mut state = 789u32;
    for path in [
        SHEET,
        "xl/tables/table1.xml",
        "xl/drawings/drawing1.xml",
        "xl/charts/chart1.xml",
        "xl/charts/chartEx1.xml",
        "xl/drawings/_rels/drawing1.xml.rels",
    ] {
        let original = base.current_part(path)?.into_owned();
        for i in 0..500 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let mut data = original.clone();
            let at = state as usize % data.len();
            match i % 4 {
                0 => data.truncate(at),
                1 => data[at] ^= 0x80,
                2 => data[at] = b'<',
                _ => data[at] = b'9',
            }
            base.pkg.set_part(path, data, None)?;
            if let Ok(ws) = base.sheet("Sheet1") {
                match path {
                    SHEET => {
                        let _ = ws.sparklines();
                    }
                    "xl/tables/table1.xml" => {
                        let _ = ws.excel_tables();
                    }
                    _ => {
                        let _ = ws.charts();
                    }
                }
            }
        }
        base.pkg.set_part(path, original, None)?;
    }
    Ok(())
}
