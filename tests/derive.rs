//! `#[derive(Row)]` through the public API.
#![cfg(feature = "derive")]

use xlsx_intact::{CellValue, ErrorKind, ExcelDate, Row, RowColumn, Workbook};

#[derive(Row, Clone, Debug, Default, PartialEq)]
pub struct Person {
    /// Doc comments are attributes too.
    #[row(rename = "ASM No", key)]
    pub no: u32,
    #[row(rename = "Ad Soyad")]
    pub(crate) name: String,
    #[row(rename = "Tutar")]
    amount: Option<f64>,
    #[row(rename = r"Tarih")]
    date: Option<ExcelDate>,
    aktif: bool,
    #[row(default)]
    r#type: Option<CellValue>,
    #[row(skip)]
    cache: std::collections::HashMap<String, Vec<(u8, u8)>>,
}

fn people() -> Vec<Person> {
    vec![
        Person {
            no: 101,
            name: "Ayşe Yılmaz".into(),
            amount: Some(1250.5),
            aktif: true,
            r#type: Some("A".into()),
            ..Person::default()
        },
        Person {
            no: 102,
            name: "İsmail Işık".into(),
            date: Some(ExcelDate(46371.0)),
            ..Person::default()
        },
    ]
}

fn kind(e: &xlsx_intact::Error) -> &'static str {
    match e.kind() {
        ErrorKind::InvalidInput(_) => "input",
        ErrorKind::NotFound(_) => "missing",
        ErrorKind::Unsupported(_) => "unsupported",
        _ => "other",
    }
}

#[test]
fn columns_come_from_names_and_attributes() {
    let column = |title, optional| RowColumn {
        title,
        optional,
        read_only: false,
    };
    assert_eq!(
        Person::COLUMNS,
        [
            column("ASM No", false),
            column("Ad Soyad", false),
            column("Tutar", false),
            column("Tarih", false),
            column("aktif", false),
            column("type", true),
        ]
    );
    assert_eq!(Person::KEY, Some(0));
}

#[test]
fn rows_round_trip_through_a_file() {
    let mut wb = Workbook::new();
    let range = wb
        .sheet_mut("Sheet1")
        .unwrap()
        .write_rows("B3", &people())
        .unwrap();
    assert_eq!(range, ("B3".parse().unwrap(), "G5".parse().unwrap()));
    let mut wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let ws = wb.sheet("Sheet1").unwrap();
    assert_eq!(ws.read_rows::<Person>().unwrap(), people());
    let table = ws.find_table("ASM No").unwrap();
    let rows: Vec<(u32, Person)> = table.read_rows(&ws).unwrap();
    assert_eq!(rows[1].0, 4);

    // Nothing differs, then one cell does, then a new row.
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    for p in &people() {
        assert_eq!(s.upsert_row(p).unwrap().changed, []);
    }
    let mut p = people().remove(1);
    p.amount = Some(-1.0);
    let done = s.upsert_row(&p).unwrap();
    assert_eq!(done.changed, ["D5".parse().unwrap()]);
    p.no = 103;
    let done = s.upsert_row(&p).unwrap();
    assert!(done.created);
    assert_eq!(done.row, 5);
    let rows: Vec<Person> = wb.sheet("Sheet1").unwrap().read_rows().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2], p);
}

#[test]
fn writing_does_not_overwrite() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set("C3", 1.0).unwrap();
    assert_eq!(kind(&s.write_rows("A1", &people()).unwrap_err()), "input");
    s.clear("C3").unwrap().merge("F3:G9").unwrap();
    assert_eq!(kind(&s.write_rows("A1", &people()).unwrap_err()), "input");
    for at in ["A1048575", "XFC1"] {
        let e = s.write_rows(at, &people()).unwrap_err();
        assert_eq!(kind(&e), "input", "{e}");
    }
    let sheet = wb.sheet("Sheet1").unwrap();
    let filled = sheet
        .cells()
        .filter(|c| c.as_ref().unwrap().value != CellValue::Empty);
    assert_eq!(filled.count(), 0);
}

#[test]
fn errors_name_the_cell_and_column() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.write_rows("A1", &people()).unwrap();
    s.set("C3", "980,50").unwrap();
    let sheet = wb.sheet("Sheet1").unwrap();
    assert_eq!(
        sheet.read_rows::<Person>().unwrap_err().to_string(),
        "Sheet 'Sheet1' > cell C3 > column 'Tutar': \
         invalid input: expected a number, found the text '980,50'"
    );
}

#[test]
fn missing_columns_are_noticed() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    for (at, title) in [("A1", "asm no"), ("B1", "AD  SOYAD"), ("C1", "Tutar")] {
        s.set(at, title).unwrap();
    }
    let p = people().remove(1);
    assert_eq!(kind(&s.upsert_row(&p).unwrap_err()), "missing");
    s.set("D1", "Tarih").unwrap().set("E1", "AKTİF").unwrap();
    // `type` may be missing while there is nothing to write into it.
    s.upsert_row(&p).unwrap();
    let full = people().remove(0);
    assert_eq!(kind(&s.upsert_row(&full).unwrap_err()), "missing");
    let rows: Vec<Person> = wb.sheet("Sheet1").unwrap().read_rows().unwrap();
    assert_eq!(rows, [p]);
}

#[derive(Row, Debug, PartialEq)]
struct Line {
    #[row(key)]
    item: String,
    count: i64,
    #[row(read_only)]
    total: Option<f64>,
}

#[test]
fn read_only_columns_keep_their_formulas() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let mut line = Line {
        item: "kalem".into(),
        count: 2,
        total: None,
    };
    s.write_rows("A1", [&line]).unwrap();
    s.set_formula("C2", "B2*5").unwrap();
    line.count = 3;
    line.total = Some(1.0);
    let done = s.upsert_row(&line).unwrap();
    assert_eq!(done.changed, ["B2".parse().unwrap()]);
    assert_eq!(s.cell("C2").unwrap().formula.as_deref(), Some("B2*5"));

    line.count = i64::MAX;
    let e = s.upsert_row(&line).unwrap_err().to_string();
    assert!(e.contains("Sheet 'Sheet1' > column 'count'"), "{e}");
}

#[derive(Row)]
struct Same {
    #[row(rename = "Ad")]
    a: String,
    #[row(rename = " AD ")]
    b: String,
}

#[test]
fn bad_row_types_are_refused() {
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let same = Same {
        a: "x".into(),
        b: "y".into(),
    };
    assert_eq!(kind(&s.write_rows("A1", [&same]).unwrap_err()), "input");
    assert_eq!(kind(&s.upsert_row(&same).unwrap_err()), "input");
}

#[test]
fn inserted_dates_stay_dates() {
    // The row to copy formats from has no date format in that column.
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.write_rows("A1", &people()[..1]).unwrap();
    let bold = xlsx_intact::Style::new().bold();
    s.set_style("D2", &bold).unwrap();
    s.upsert_row(&people()[1]).unwrap();
    let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
    let cell = wb.sheet("Sheet1").unwrap().cell("D3").unwrap();
    assert_eq!(cell.value, CellValue::DateTime(46371.0));
    assert!(wb.style(cell.style).unwrap().font.bold);
}
