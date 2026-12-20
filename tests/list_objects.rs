mod common;
use common::*;
use xlsx_intact::{CellValue, FilterState, Result, TableOptions, TableStyle, Workbook};
const S: &str = "Aralık";
const T: &str = "Satislar";
#[test]
fn table_fixtures_roundtrip() -> Result<()> {
    for file in [
        "table-basic.xlsx",
        "table-totals.xlsx",
        "table-formulas.xlsx",
        "table-filter.xlsx",
        "table-combined.xlsx",
        "table-mixed.xlsm",
        "table-keys.xlsx",
        "table-two.xlsx",
    ] {
        let mut wb = Workbook::open(fixture(file))?;
        let t = wb.sheet(S)?.excel_table(T)?;
        assert_eq!(t.columns()[1].name, "Ürün");
        assert_eq!(t.data_range().unwrap().1.to_string(), "C4");
        if file.contains("filter") {
            assert_eq!(t.filter_state(), FilterState::Active)
        }
        if file.contains("two") {
            assert_eq!(wb.sheet("Other")?.excel_tables()?.len(), 1)
        }
        assert_eq!(
            changed_entries(&fixture_bytes(file), &wb.to_bytes()?),
            Vec::<String>::new()
        );
    }
    Ok(())
}
#[test]
fn pending_append_and_failed_save() -> Result<()> {
    let mut wb = Workbook::open(fixture("table-basic.xlsx"))?;
    let mut s = wb.sheet_mut(S)?;
    s.set_formula("C6", "IF(TRUE,\"\",0)")?;
    assert_eq!(s.append_table_row(T, &[("No", 104.into())])?.row, 4);
    assert!(s.append_table_row(T, &[("No", 105.into())]).is_err());
    assert_eq!(wb.sheet(S)?.excel_table(T)?.range().1.to_string(), "C5");
    assert!(
        wb.save_as(TempDir::new("fail-table").path("missing/book.xlsx"))
            .is_err()
    );
    assert_eq!(wb.sheet(S)?.cell("A5")?.value, 104.into());
    wb.discard_edits();
    assert_eq!(wb.sheet(S)?.excel_table(T)?.range().1.to_string(), "C4");
    assert_eq!(wb.sheet(S)?.cell("A5")?.value, CellValue::Empty);
    Ok(())
}
#[test]
fn table_style_only_changes_table() -> Result<()> {
    let mut wb = Workbook::open(fixture("table-basic.xlsx"))?;
    let style = TableStyle::new("TableStyleLight5");
    wb.sheet_mut(S)?.set_table_style(T, style.clone())?;
    let bytes = wb.to_bytes()?;
    assert_eq!(
        changed_entries(&fixture_bytes("table-basic.xlsx"), &bytes),
        vec!["xl/tables/table1.xml"]
    );
    assert_eq!(
        Workbook::from_bytes(bytes)?
            .sheet(S)?
            .excel_table(T)?
            .style(),
        Some(&style)
    );
    Ok(())
}
#[test]
fn table_controls_and_names() -> Result<()> {
    let mut wb = Workbook::new();
    wb.define_name("ReservedName", "1")?;
    let mut s = wb.sheet_mut("Sheet1")?;
    s.set("A1", "Code")?
        .set("B1", "Price & tax")?
        .set("A2", "one")?;
    assert!(
        s.create_table("A1:B2", TableOptions::new("ReservedName"))
            .is_err()
    );
    s.create_table("A1:B2", TableOptions::new("Orders").filter(false))?;
    assert!(s.set("A1", "overwrite").is_err());
    assert!(wb.define_name("orders", "1").is_err());
    let mut s = wb.sheet_mut("Sheet1")?;
    let k = s.upsert_table_by("Orders", "Code", "two", &[("Price & tax", 45.into())])?;
    assert!(k.created);
    assert!(s.merge("B3:C3").is_err());
    let k = s.upsert_table_by("Orders", "Code", "TWO", &[("Price & tax", 45.into())])?;
    assert!(!k.created && k.changed.is_empty());
    let wb = Workbook::from_bytes(wb.to_bytes()?)?;
    let t = wb.sheet("Sheet1")?.excel_table("Orders")?;
    assert_eq!(t.range().1.to_string(), "B3");
    assert_eq!(t.filter_state(), FilterState::Off);
    Ok(())
}
#[test]
fn table_mixed_part_preservation() -> Result<()> {
    let file = "table-mixed.xlsm";
    let mut wb = Workbook::open(fixture(file))?;
    let mut s = wb.sheet_mut(S)?;
    for (c, n) in [("F", "ProductList"), ("H", "CountryList")] {
        s.set(format!("{c}1"), "Name")?.set(format!("{c}2"), "A")?;
        s.create_table(format!("{c}1:{c}2"), TableOptions::new(n))?;
    }
    s.set_comment("J1", "note")?
        .set_hyperlink("J2", "https://example.org")?;
    s.append_table_row(T, &[("No", 105.into())])?;
    let first = wb.to_bytes()?;
    let again = wb.to_bytes()?;
    assert!(changed_entries(&first, &again).is_empty());
    for p in [
        "xl/vbaProject.bin",
        "xl/charts/chart1.xml",
        "xl/drawings/drawing1.xml",
    ] {
        assert!(part(&first, p).is_some());
        assert_eq!(part(&first, p), part(&fixture_bytes(file), p));
    }
    let w = Workbook::from_bytes(first)?;
    assert_eq!(w.sheet(S)?.excel_tables()?.len(), 3);
    assert_eq!(w.sheet(S)?.comments()?.len(), 2);
    Ok(())
}

#[test]
fn keys_and_totals_do_not_use_header_search_heuristics() -> Result<()> {
    let mut wb = Workbook::open(fixture("table-keys.xlsx"))?;
    let mut s = wb.sheet_mut(S)?;
    assert_eq!(
        s.upsert_table_by(T, "No", "İSTANBUL", &[("Tutar", 80.into())])?
            .row,
        1
    );
    assert_eq!(
        s.upsert_table_by(T, "No", 103, &[("Tutar", 99.into())])?
            .row,
        3
    );
    s.set("A3", "Istanbul")?;
    assert!(
        s.upsert_table_by(T, "No", "istanbul", &[("Tutar", 40.into())])
            .is_err()
    );
    assert_eq!(s.cell("C2")?.value, 80.into());
    Ok(())
}
#[test]
fn filter_rejects_side_effects_and_bad_fields_are_atomic() -> Result<()> {
    let mut wb = Workbook::open(fixture("table-filter.xlsx"))?;
    let mut s = wb.sheet_mut(S)?;
    assert!(s.append_table_row(T, &[("Tutar", 10.into())]).is_err());
    s.clear("D5")?;
    assert!(
        s.append_table_row(T, &[("No", 105.into()), ("Tutar", f64::NAN.into())])
            .is_err()
    );
    assert_eq!(s.cell("A5")?.value, CellValue::Empty);
    assert_eq!(wb.sheet(S)?.excel_table(T)?.range().1.to_string(), "C4");
    Ok(())
}
#[test]
#[ignore = "release-mode benchmark"]
fn table_timings() -> Result<()> {
    use std::time::Instant;
    for size in [1000u32, 100000] {
        let mut wb = Workbook::new();
        let mut s = wb.sheet_mut("Sheet1")?;
        s.set("A1", "No")?.set("B1", "Cost")?;
        for i in 1..=size {
            s.set((i, 0u16), i64::from(i))?.set((i, 1u16), 50)?;
        }
        s.create_table(format!("A1:B{}", size + 1), TableOptions::new("Sales"))?;
        let bytes = wb.to_bytes()?;
        drop(wb);
        let start = Instant::now();
        let mut w = Workbook::from_bytes(bytes)?;
        let open = start.elapsed();
        let mut s = w.sheet_mut("Sheet1")?;
        let now = Instant::now();
        s.append_table_row("Sales", &[("No", 0.into())])?;
        let append = now.elapsed();
        let now = Instant::now();
        for i in 1..=100_i64 {
            s.append_table_row("Sales", &[("No", (-i).into())])?;
        }
        let hundred = now.elapsed();
        let values = (1..=100i64)
            .map(|i| [CellValue::from(i + 200000)])
            .collect::<Vec<_>>();
        let now = Instant::now();
        s.append_table_rows("Sales", &["No"], &values)?;
        println!("batch {:?}", now.elapsed());
        let now = Instant::now();
        assert!(
            !s.upsert_table_by("Sales", "No", i64::from(size), &[("Cost", 20.into())])?
                .created
        );
        let lookup = now.elapsed();
        let now = Instant::now();
        w.to_bytes()?;
        println!(
            "rows {size} open {open:?}, append {append:?}, 100 appends {hundred:?}, upsert {lookup:?}, save {:?}",
            now.elapsed()
        );
    }
    Ok(())
}

#[test]
fn batch_append_is_atomic() -> Result<()> {
    let mut wb = Workbook::open(fixture("table-basic.xlsx"))?;
    let mut s = wb.sheet_mut(S)?;
    let data = [
        [104.into(), 2.into()],
        [105.into(), 3.into()],
        [106.into(), 4.into()],
    ];
    s.set_formula("B7", "1+1")?;
    assert!(s.append_table_rows(T, &["No", "Tutar"], &data).is_err());
    assert_eq!(s.cell("A5")?.value, CellValue::Empty);
    s.clear("B7")?;
    let mut broken = data.clone();
    broken[2][1] = f64::INFINITY.into();
    assert!(s.append_table_rows(T, &["No", "Tutar"], &broken).is_err());
    assert_eq!(s.cell("A5")?.value, CellValue::Empty);
    assert_eq!(s.append_table_rows(T, &["No", "Tutar"], &data)?, (4, 6));
    let w = Workbook::from_bytes(wb.to_bytes()?)?;
    assert_eq!(w.sheet(S)?.cell("C7")?.value, 4.into());
    assert_eq!(
        w.sheet(S)?
            .excel_table(T)?
            .filter_range()
            .unwrap()
            .1
            .to_string(),
        "C7"
    );
    Ok(())
}
