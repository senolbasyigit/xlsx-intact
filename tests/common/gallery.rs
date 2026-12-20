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
        .set((i, 3u16), f64::from(i) + 5.)?
        .set((i, 4u16), if i < 3 { "North" } else { "South" })?
        .set((i, 5u16), format!("Region {i}"))?;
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
            } else if matches!(kind, Treemap | Sunburst) {
                "E1:F6"
            } else {
                "A1:A6"
            })?
        }
        if kind == Bubble {
            spec = spec.sizes("C1:C6")?;
        }
        let mut c = Chart::new(kind).title(&format!("{kind:?}")).series(spec);
        if kind == Waterfall {
            c.totals = vec![0, 4];
        }
        if matches!(kind, Combo | Stock | Surface | Contour) {
            c = c.series(ChartSeries::new("Low", "C1:C6")?.categories("A1:A6")?);
        }
        if matches!(kind, Stock | Surface | Contour) {
            c = c.series(ChartSeries::new("Close", "D1:D6")?.categories("A1:A6")?);
        }
        s.add_chart(Anchor::new((i as u32 * 14, 7u16), 360, 230)?, &c)?;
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
            } else if matches!(kind, Treemap | Sunburst) {
                "E1:F5"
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

pub fn variants() -> Result<(Vec<u8>, Vec<i32>, Vec<u8>)> {
    use xlsx_intact::{BarShape, Grouping::*};
    let mut w = data()?;
    let mut sheet = w.sheet_mut("Sheet1")?;
    let mut cases = vec![];
    for (k, base) in [
        (Column, 51),
        (Bar, 57),
        (Line, 62),
        (Area, 75),
        (Column3D, 54),
        (Bar3D, 60),
        (Area3D, 77),
    ] {
        for (offset, g) in [(1, Stacked), (2, PercentStacked)] {
            let mut c = Chart::new(k);
            c.grouping = g;
            cases.push((c, base + offset));
        }
    }
    for (k, num) in [
        (Line, 65),
        (Line, 66),
        (Line, 67),
        (Radar, 81),
        (Radar, 82),
        (Scatter, 72),
        (Scatter, 73),
        (Scatter, 74),
        (Scatter, 75),
        (Bubble, 87),
        (Surface, 84),
        (Contour, 86),
        (Pie, 69),
        (Pie3D, 70),
        (Doughnut, 80),
        (Stock, 89),
        (Stock, 90),
        (Stock, 91),
        (Column3D, -4100),
    ] {
        let mut c = Chart::new(k);
        c.markers = matches!(num, 65..=67 | 81 | 72 | 74);
        c.smooth = matches!(num, 72 | 73);
        c.connect = matches!(num, 74 | 75);
        c.filled = num == 82;
        c.volume = matches!(num, 90 | 91);
        c.bubble_3d = num == 87;
        c.wireframe = matches!(num, 84 | 86);
        if matches!(num, 69 | 70 | 80) {
            c.explosion = 20
        }
        c.grouping = match num {
            66 => Stacked,
            67 => PercentStacked,
            -4100 => Depth,
            _ => Standard,
        };
        cases.push((c, num));
    }
    for (base, shape) in [
        (92, BarShape::Cylinder),
        (99, BarShape::Cone),
        (106, BarShape::Pyramid),
    ] {
        for (i, g) in [
            Standard,
            Stacked,
            PercentStacked,
            Standard,
            Stacked,
            PercentStacked,
            Depth,
        ]
        .into_iter()
        .enumerate()
        {
            let mut c = Chart::new(if (3..=5).contains(&i) {
                Bar3D
            } else {
                Column3D
            });
            c.bar_shape = shape;
            c.grouping = g;
            cases.push((c, base + i as i32));
        }
    }
    let mut expected = vec![];
    let mut specs = vec![];
    for (i, (mut c, num)) in cases.into_iter().enumerate() {
        let k = c.kind;
        let n = match num {
            89 | 90 => 4,
            91 => 5,
            84 | 86 => 3,
            _ if matches!(k, Column | Column3D | Bar | Bar3D | Line | Area | Area3D) => 2,
            _ => 1,
        };
        for col in ["B", "C", "D", "C", "D"].into_iter().take(n) {
            let mut s = ChartSeries::new(col, format!("{col}1:{col}6").as_str())?.categories(
                if matches!(k, Bubble | Scatter) {
                    "D1:D6"
                } else {
                    "A1:A6"
                },
            )?;
            if k == Bubble {
                s = s.sizes("C1:C6")?;
            }
            c = c.series(s);
        }
        if num == 52 {
            c.labels = true;
            c.x_title = "Market".into();
            c.y_title = "Amount".into();
        }
        c.title = format!("Variant {num}");
        sheet.add_chart(Anchor::new((i as u32 * 14, 5u16), 360, 230)?, &c)?;
        expected.push(num);
        specs.push(c);
    }
    let before = w.to_bytes()?;
    let mut wb = Workbook::from_bytes(before.clone())?;
    let info = wb.sheet("Sheet1")?.charts()?;
    assert_eq!(info.len(), expected.len());
    let mut sheet = wb.sheet_mut("Sheet1")?;
    for (x, c) in info.into_iter().zip(specs) {
        assert_eq!(x.kind, Some(c.kind));
        assert_eq!(x.title, c.title);
        sheet.set_chart_title(x.id, "Updated")?;
        for (j, mut spec) in c.series.into_iter().enumerate() {
            spec.values.1.row -= 1;
            spec.categories.as_mut().unwrap().1.row -= 1;
            if let Some(s) = &mut spec.sizes {
                s.1.row -= 1;
            }
            sheet.set_chart_series_ranges(x.id, j, &spec)?;
        }
    }
    let after = wb.to_bytes()?;
    let mut wb = Workbook::from_bytes(after.clone())?;
    assert!(
        wb.sheet("Sheet1")?
            .charts()?
            .iter()
            .all(|x| x.title == "Updated")
    );
    wb.sheet_mut("Sheet1")?.set("Z1", 1)?;
    assert_eq!(
        super::changed_entries(&after, &wb.to_bytes()?),
        vec!["xl/worksheets/sheet1.xml"]
    );
    Ok((before, expected, after))
}
