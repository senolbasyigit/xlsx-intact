mod common;
use common::*;
use xlsx_intact::{Anchor, Chart, ChartKind::*, ChartSeries, Result, Workbook};

use common::gallery::{charts, data};
#[test]
fn reject_missing_numeric_data() -> Result<()> {
    let mut w = data()?;
    let mut s = w.sheet_mut("Sheet1")?;
    let a = Anchor::new("E1", 300, 200)?;
    let bad = Chart::new(Scatter).series(ChartSeries::new("y", "B1:B5")?.categories("A1:A5")?);
    assert!(s.add_chart(a, &bad).is_err());
    s.set_formula("B5", "A5+1")?;
    assert!(
        s.add_chart(a, &Chart::new(Line).series(ChartSeries::new("y", "B1:B5")?))
            .is_err()
    );
    assert!(w.sheet("Sheet1")?.drawings()?.is_empty());
    Ok(())
}
#[test]
fn chart_families() -> Result<()> {
    for (modern, name) in [(false, "classic"), (true, "extended")] {
        let (bytes, _, edited) = charts(modern)?;
        if let Some(dir) = std::env::var_os("CHART_EXAMPLES") {
            std::fs::write(
                std::path::PathBuf::from(&dir).join(format!("{name}-edited.xlsx")),
                edited,
            )
            .unwrap();
            std::fs::write(
                std::path::PathBuf::from(dir).join(format!("{name}.xlsx")),
                &bytes,
            )
            .unwrap();
        }
        assert!(part(&bytes, "xl/drawings/drawing1.xml").is_some());
    }
    Ok(())
}

#[test]
fn chart_title_does_not_touch_the_plot() -> Result<()> {
    let before = fixture_bytes("chart.xlsx");
    let mut wb = Workbook::from_bytes(before.clone())?;
    let chart = wb.sheet("Sheet1")?.charts()?.remove(0);
    assert_eq!(chart.kind, Some(Column));
    assert_eq!(chart.series[0].name, "Value");
    wb.sheet_mut("Sheet1")?
        .set_chart_title(chart.id, "Revenue & cost")?;
    let bytes = wb.to_bytes()?;
    let path = "xl/charts/chart1.xml";
    assert_eq!(changed_entries(&before, &bytes), vec![path]);
    let original = part_text(&before, path);
    assert!(part_text(&bytes, path).ends_with(&original[original.find("<c:plotArea>").unwrap()..]));
    let mut s = wb.sheet_mut("Sheet1")?;
    s.set("A6", "Q5")?.set("B6", 987)?;
    let spec = ChartSeries::new("Value", "B2:B6")?.categories("A2:A6")?;
    s.set_chart_series_ranges(chart.id, 0, &spec)?;
    let xml = part_text(&wb.to_bytes()?, path);
    assert!(xml.contains("<c:v>987</c:v>") && xml.contains("$B$2:$B$6"));
    Ok(())
}
