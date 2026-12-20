use xlsx_intact::{Anchor, Chart, ChartKind::*, ChartSeries, Result, Workbook};
pub fn data() -> Result<Workbook> {
    let mut w = Workbook::new();
    let mut s = w.sheet_mut("Sheet1")?;
    for i in 0..6u32 {
        s.set(
            (i, 0u16),
            ["France", "Italy", "Canada", "Spain", "Poland", "Germany"][i as usize],
        )?
        .set((i, 1u16), f64::from(i) + 10.)?
        .set((i, 2u16), f64::from(i) + 2.)?
        .set((i, 3u16), f64::from(i) + 5.)?;
    }
    Ok(w)
}
pub fn charts(modern: bool) -> Result<(Vec<u8>, Vec<i32>, Vec<u8>)> {
    let mut w = data()?;
    let mut s = w.sheet_mut("Sheet1")?;
    let cases: &[_] = if modern {
        &[
            (Treemap, 117),
            (Histogram, 118),
            (Waterfall, 119),
            (Sunburst, 120),
            (BoxWhisker, 121),
            (Pareto, 122),
            (Funnel, 123),
            (RegionMap, 140),
        ]
    } else {
        &[
            (Column, 51),
            (Line, 4),
            (Pie, 5),
            (Bar, 57),
            (Area, 1),
            (Doughnut, -4120),
            (Radar, -4151),
            (Scatter, -4169),
            (Bubble, 15),
            (Combo, -4111),
            (Stock, 88),
            (Surface, 83),
            (Contour, 85),
            (Column3D, 54),
            (Bar3D, 60),
            (Area3D, -4098),
            (Line3D, -4101),
            (Pie3D, -4102),
            (PieOfPie, 68),
            (BarOfPie, 71),
        ]
    };
    let mut expected = vec![];
    for (i, &(kind, num)) in cases.iter().enumerate() {
        let mut spec = ChartSeries::new("Amount", "B1:B6")?;
        if !matches!(kind, Histogram | BoxWhisker) {
            spec = spec.categories(if matches!(kind, Scatter | Bubble) {
                "D1:D6"
            } else {
                "A1:A6"
            })?
        }
        if kind == Bubble {
            spec = spec.sizes("C1:C6")?;
        }
        let mut c = Chart::new(kind).title(&format!("{kind:?}")).series(spec);
        if matches!(kind, Combo | Stock | Surface | Contour) {
            c = c.series(ChartSeries::new("Low", "C1:C6")?.categories("A1:A6")?);
        }
        if matches!(kind, Stock | Surface | Contour) {
            c = c.series(ChartSeries::new("Close", "D1:D6")?.categories("A1:A6")?);
        }
        s.add_chart(Anchor::new((i as u32 * 14, 5u16), 360, 230)?, &c)?;
        expected.push(num);
    }
    let saved = w.to_bytes()?;
    let w = Workbook::from_bytes(saved.clone())?;
    assert_eq!(w.sheet("Sheet1")?.drawings()?.len(), cases.len());
    let mut w = w;
    let charts = w.sheet("Sheet1")?.charts()?;
    assert_eq!(charts.len(), cases.len());
    for (info, (kind, _)) in charts.iter().zip(cases) {
        assert_eq!(info.kind, Some(*kind));
        assert_eq!(info.title, format!("{kind:?}"));
        assert_eq!(info.series[0].name, "Amount");
        let mut spec = ChartSeries::new("Amount", "B1:B5")?;
        if info.series[0].categories.is_some() {
            spec = spec.categories(if matches!(kind, Scatter | Bubble) {
                "D1:D5"
            } else {
                "A1:A5"
            })?
        }
        if *kind == Bubble {
            spec = spec.sizes("C1:C5")?
        }
        let mut s = w.sheet_mut("Sheet1")?;
        s.set_chart_title(info.id, "Updated")?;
        for (j, series) in info.series.iter().enumerate() {
            if j == 0 {
                s.set_chart_series_ranges(info.id, 0, &spec)?;
            } else {
                let data = if j == 1 { "C1:C5" } else { "D1:D5" };
                s.set_chart_series_ranges(
                    info.id,
                    j,
                    &ChartSeries::new(&series.name, data)?.categories("A1:A5")?,
                )?;
            }
        }
    }
    let edited = w.to_bytes()?;
    let changed = Workbook::from_bytes(edited.clone())?;
    for c in changed.sheet("Sheet1")?.charts()? {
        assert_eq!(c.title, "Updated");
        assert!(c.series[0].values.as_ref().unwrap().ends_with("$B$5"));
    }
    Ok((saved, expected, edited))
}
