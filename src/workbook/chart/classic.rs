use super::*;
use ChartKind::*;
pub(super) fn reference(tag: &str, d: &Data, numeric: bool) -> String {
    let ty = if numeric { "num" } else { "str" };
    let mut xml = format!(
        r#"<c:{tag} xmlns:c="{C}"><c:{ty}Ref><c:f>{}</c:f><c:{ty}Cache>"#,
        d.reference
    );
    if numeric {
        xml.push_str("<c:formatCode>General</c:formatCode>")
    }
    let _ = write!(xml, r#"<c:ptCount val="{}"/>"#, d.count);
    for (i, v) in &d.values {
        let _ = write!(xml, r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#);
    }
    let _ = write!(xml, "</c:{ty}Cache></c:{ty}Ref></c:{tag}>");
    xml
}
pub(super) fn title(t: &str) -> String {
    if t.is_empty() {
        return String::new();
    }
    format!(
        r#"<c:title xmlns:c="{C}" xmlns:a="{A}"><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>{}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title>"#,
        escape_text(t)
    )
}
fn axis(ty: &str, id: u8, cross: u8, pos: &str, caption: &str, hide: bool) -> String {
    let grid = if id == 2 { "<c:majorGridlines/>" } else { "" };
    let crosses = if id == 4 { "max" } else { "autoZero" };
    let extra = if ty == "valAx" {
        r#"<c:crossBetween val="between"/>"#
    } else {
        ""
    };
    format!(
        r#"<c:{ty}><c:axId val="{id}"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="{}"/><c:axPos val="{pos}"/>{grid}{}<c:tickLblPos val="nextTo"/><c:crossAx val="{cross}"/><c:crosses val="{crosses}"/>{extra}</c:{ty}>"#,
        u8::from(hide),
        title(caption)
    )
}
fn plot(chart: &Chart, kind: ChartKind, start: usize, series: &[Series<'_>]) -> String {
    let tag = match kind {
        Bar | Column => "barChart",
        Bar3D | Column3D => "bar3DChart",
        Line => "lineChart",
        Line3D => "line3DChart",
        Area => "areaChart",
        Area3D => "area3DChart",
        Pie => "pieChart",
        Pie3D => "pie3DChart",
        Doughnut => "doughnutChart",
        PieOfPie | BarOfPie => "ofPieChart",
        Scatter => "scatterChart",
        Bubble => "bubbleChart",
        Radar => "radarChart",
        Stock => "stockChart",
        Surface => "surface3DChart",
        Contour => "surfaceChart",
        _ => unreachable!(),
    };
    let bars = matches!(kind, Bar | Bar3D | Column | Column3D);
    let circle = matches!(kind, Pie | Pie3D | Doughnut | BarOfPie | PieOfPie);
    let xy = matches!(kind, Scatter | Bubble);
    let mut xml = format!("<c:{tag}>");
    if bars {
        let dir = if matches!(kind, Bar | Bar3D) {
            "bar"
        } else {
            "col"
        };
        let _ = write!(xml, r#"<c:barDir val="{dir}"/>"#);
    }
    if bars || matches!(kind, Line | Line3D | Area | Area3D) {
        let grouping = match chart.grouping {
            Grouping::Standard if bars => "clustered",
            Grouping::Standard | Grouping::Depth => "standard",
            Grouping::Stacked => "stacked",
            Grouping::PercentStacked => "percentStacked",
        };
        let _ = write!(xml, r#"<c:grouping val="{grouping}"/>"#);
    }
    match kind {
        Radar => {
            let _ = write!(
                xml,
                r#"<c:radarStyle val="{}"/>"#,
                if chart.filled {
                    "filled"
                } else if chart.markers {
                    "marker"
                } else {
                    "standard"
                }
            );
        }
        Scatter => {
            let _ = write!(
                xml,
                r#"<c:scatterStyle val="{}"/>"#,
                match (chart.smooth, chart.connect, chart.markers) {
                    (true, _, true) => "smoothMarker",
                    (true, _, false) => "smooth",
                    (_, true, true) => "lineMarker",
                    (_, true, false) => "line",
                    _ => "marker",
                }
            );
        }
        PieOfPie | BarOfPie => {
            let _ = write!(
                xml,
                r#"<c:ofPieType val="{}"/>"#,
                if kind == PieOfPie { "pie" } else { "bar" }
            );
        }
        Surface | Contour => {
            let _ = write!(xml, r#"<c:wireframe val="{}"/>"#, u8::from(chart.wireframe));
        }
        _ => (),
    }
    if circle {
        xml.push_str(r#"<c:varyColors val="1"/>"#)
    }
    for (index, s) in series.iter().enumerate() {
        let i = index + start;
        let _ = write!(
            xml,
            r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/><c:tx><c:v>{}</c:v></c:tx>"#,
            escape_text(&s.spec.name)
        );
        let dots = kind == Scatter && !chart.connect && !chart.smooth;
        if dots {
            xml.push_str("<c:spPr><a:ln><a:noFill/></a:ln></c:spPr>")
        } else if let Some(c) = s.spec.color {
            let fill = format!(
                r#"<a:solidFill><a:srgbClr val="{}"/></a:solidFill>"#,
                hex(c)
            );
            let fill = if matches!(kind, Line | Line3D | Scatter | Radar) && !chart.filled {
                format!("<a:ln>{fill}</a:ln>")
            } else {
                fill
            };
            let _ = write!(xml, "<c:spPr>{fill}</c:spPr>");
        }
        if matches!(kind, Line | Line3D | Radar | Scatter | Stock) {
            let marker = if chart.markers { "circle" } else { "none" };
            let _ = write!(xml, r#"<c:marker><c:symbol val="{marker}"/>"#);
            if dots && let Some(rgb) = s.spec.color {
                let _ = write!(
                    xml,
                    r#"<c:spPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill></c:spPr>"#,
                    hex(rgb)
                );
            }
            xml.push_str("</c:marker>");
        }
        if circle && chart.explosion > 0 {
            let _ = write!(xml, r#"<c:explosion val="{}"/>"#, chart.explosion);
        }
        if let Some(cat) = &s.cat {
            xml.push_str(&reference(if xy { "xVal" } else { "cat" }, cat, xy))
        }
        xml.push_str(&reference(if xy { "yVal" } else { "val" }, &s.val, true));
        if let Some(size) = &s.size {
            xml.push_str(&reference("bubbleSize", size, true))
        }
        if kind == Bubble && chart.bubble_3d {
            xml.push_str(r#"<c:bubble3D val="1"/>"#)
        }
        if matches!(kind, Line | Scatter) {
            let _ = write!(xml, r#"<c:smooth val="{}"/>"#, u8::from(chart.smooth));
        }
        xml.push_str("</c:ser>");
    }
    if chart.labels && !matches!(kind, Surface | Contour) {
        xml.push_str(r#"<c:dLbls><c:showLegendKey val="0"/><c:showVal val="1"/><c:showCatName val="0"/><c:showSerName val="0"/></c:dLbls>"#)
    }
    if matches!(kind, Column | Bar) && chart.grouping != Grouping::Standard {
        xml.push_str(r#"<c:overlap val="100"/>"#)
    }
    if matches!(kind, Column3D | Bar3D) {
        let shape = match chart.bar_shape {
            BarShape::Box => "box",
            BarShape::Cone => "cone",
            BarShape::Cylinder => "cylinder",
            BarShape::Pyramid => "pyramid",
        };
        let _ = write!(xml, r#"<c:shape val="{shape}"/>"#);
    }
    if kind == Doughnut {
        xml.push_str(r#"<c:holeSize val="50"/>"#)
    }
    if kind == Stock {
        xml.push_str("<c:hiLowLines/>");
        if series.len() == 4 {
            xml.push_str("<c:upDownBars><c:upBars/><c:downBars/></c:upDownBars>")
        }
    }
    if !circle {
        let ids: &[u8] = if start != 0 {
            &[3, 4]
        } else if chart.grouping == Grouping::Depth
            || matches!(kind, Surface | Contour | Line3D | Area3D)
        {
            &[1, 2, 5]
        } else {
            &[1, 2]
        };
        for id in ids {
            let _ = write!(xml, r#"<c:axId val="{id}"/>"#);
        }
    }
    let _ = write!(xml, "</c:{tag}>");
    xml
}
pub(super) fn write(chart: &Chart, s: &[Series<'_>], date1904: bool) -> Result<String> {
    let k = chart.kind;
    if matches!(k, Surface | Contour | Stock | Combo)
        && s.iter().any(|v| v.val.count != s[0].val.count)
    {
        return Err(Error::invalid_input("unequal series lengths"));
    }
    let mut xml = format!(
        r#"<c:chartSpace xmlns:c="{C}" xmlns:a="{A}"><c:date1904 val="{}"/><c:chart>{}<c:autoTitleDeleted val="{}"/>"#,
        u8::from(date1904),
        title(&chart.title),
        u8::from(chart.title.is_empty())
    );
    if matches!(
        k,
        Column3D | Bar3D | Pie3D | Line3D | Area3D | Surface | Contour
    ) {
        let (x, y) = if k == Contour { (90, 0) } else { (15, 20) };
        let _ = write!(
            xml,
            r#"<c:view3D><c:rotX val="{x}"/><c:rotY val="{y}"/><c:rAngAx val="1"/></c:view3D>"#
        );
    }
    xml.push_str("<c:plotArea><c:layout/>");
    if chart.volume {
        xml.push_str(&plot(chart, Column, 0, &s[..1]));
        xml.push_str(&plot(chart, Stock, 1, &s[1..]));
    } else if k == Combo {
        let n = s.len() - 1;
        xml.push_str(&plot(chart, Column, 0, &s[..n]));
        xml.push_str(&plot(chart, Line, n, &s[n..]));
    } else {
        xml.push_str(&plot(chart, k, 0, s))
    }
    if !matches!(k, Pie | Pie3D | Doughnut | BarOfPie | PieOfPie) {
        let bar = matches!(k, Bar | Bar3D);
        let x = if matches!(k, Scatter | Bubble) {
            "valAx"
        } else {
            "catAx"
        };
        xml.push_str(&axis(
            x,
            1,
            2,
            if bar { "l" } else { "b" },
            &chart.x_title,
            false,
        ));
        xml.push_str(&axis(
            "valAx",
            2,
            1,
            if bar { "b" } else { "l" },
            &chart.y_title,
            false,
        ));
        if k == Combo || chart.volume {
            xml.push_str(&axis("catAx", 3, 4, "b", "", true));
            xml.push_str(&axis("valAx", 4, 3, "r", "", false));
        }
        if chart.grouping == Grouping::Depth || matches!(k, Surface | Contour | Line3D | Area3D) {
            xml.push_str(&axis("serAx", 5, 2, "b", "", k == Contour))
        }
    }
    xml.push_str("</c:plotArea>");
    if chart.legend {
        xml.push_str(r#"<c:legend><c:legendPos val="r"/><c:overlay val="0"/></c:legend>"#)
    }
    xml.push_str(r#"<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart></c:chartSpace>"#);
    Ok(xml)
}
