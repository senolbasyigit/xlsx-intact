use super::*;
use ChartKind::*;
pub(super) fn title(v: &str) -> String {
    if v.is_empty() {
        return String::new();
    }
    format!(
        r#"<cx:title xmlns:cx="{CX}" pos="t" align="ctr" overlay="0"><cx:tx><cx:txData><cx:v>{}</cx:v></cx:txData></cx:tx></cx:title>"#,
        escape_text(v)
    )
}
pub(super) fn dim(d: &Data, numeric: bool, kind: &str) -> String {
    let tag = if numeric { "numDim" } else { "strDim" };
    let mut s = format!(
        r#"<cx:{tag} xmlns:cx="{CX}" type="{kind}"><cx:f>{}</cx:f>"#,
        d.reference
    );
    for level in std::iter::once(&d.values).chain(&d.parents) {
        let _ = write!(s, r#"<cx:lvl ptCount="{}">"#, d.count);
        for (i, v) in level {
            let _ = write!(s, r#"<cx:pt idx="{i}">{v}</cx:pt>"#);
        }
        s.push_str("</cx:lvl>");
    }
    let _ = write!(s, "</cx:{tag}>");
    s
}
pub(super) fn write(c: &Chart, series: &[Series<'_>]) -> Result<String> {
    let layout = match c.kind {
        Treemap => "treemap",
        Sunburst => "sunburst",
        BoxWhisker => "boxWhisker",
        Waterfall => "waterfall",
        Histogram | Pareto => "clusteredColumn",
        Funnel => "funnel",
        RegionMap => "regionMap",
        _ => unreachable!(),
    };
    let tree = matches!(c.kind, Treemap | Sunburst);
    let mut x = format!(r#"<cx:chartSpace xmlns:cx="{CX}" xmlns:a="{A}"><cx:chartData>"#);
    for (i, s) in series.iter().enumerate() {
        let _ = write!(x, r#"<cx:data id="{i}">"#);
        if let Some(cat) = &s.cat {
            x.push_str(&dim(cat, false, "cat"));
        } else if matches!(c.kind, Treemap | Sunburst | Funnel | RegionMap | Pareto) {
            return Err(Error::invalid_input("categories required for this chart"));
        }
        x.push_str(&dim(
            &s.val,
            true,
            if tree {
                "size"
            } else if c.kind == RegionMap {
                "colorVal"
            } else {
                "val"
            },
        ));
        x.push_str("</cx:data>");
    }
    x.push_str("</cx:chartData><cx:chart>");
    x.push_str(&title(&c.title));
    x.push_str("<cx:plotArea><cx:plotAreaRegion>");
    for (i, s) in series.iter().enumerate() {
        let _ = write!(
            x,
            r#"<cx:series layoutId="{layout}"><cx:tx><cx:txData><cx:v>{}</cx:v></cx:txData></cx:tx>"#,
            escape_text(&s.spec.name)
        );
        if let Some(rgb) = s.spec.color {
            let _ = write!(
                x,
                r#"<cx:spPr><a:solidFill><a:srgbClr val="{}"/></a:solidFill></cx:spPr>"#,
                hex(rgb)
            );
        }
        if c.labels || tree {
            let _ = write!(
                x,
                r#"<cx:dataLabels><cx:visibility seriesName="0" categoryName="{}" value="{}"/></cx:dataLabels>"#,
                u8::from(tree),
                u8::from(c.labels)
            );
        }
        let _ = write!(x, r#"<cx:dataId val="{i}"/><cx:layoutPr>"#);
        match c.kind {
            RegionMap => x.push_str(r#"<cx:regionLabelLayout val="bestFitOnly"/><cx:geography cultureLanguage="en-US" cultureRegion="US" attribution=""/>"#),
            Treemap => x.push_str(r#"<cx:parentLabelLayout val="overlapping"/>"#),
            Histogram => x.push_str(r#"<cx:binning intervalClosed="r"/>"#),
            Pareto => x.push_str("<cx:aggregation/>"),
            BoxWhisker => x.push_str(r#"<cx:visibility meanLine="0" meanMarker="1" nonoutliers="0" outliers="1"/><cx:statistics quartileMethod="exclusive"/>"#),
            Waterfall => {
                x.push_str("<cx:subtotals>");
                for n in &c.totals {
                    if *n >= s.val.count {
                        return Err(Error::invalid_input("subtotal outside series"));
                    }
                    let _ = write!(x, r#"<cx:idx val="{n}"/>"#);
                }
                x.push_str("</cx:subtotals>");
            }
            _ => ()
        }
        x.push_str("</cx:layoutPr>");
        if c.kind == Pareto {
            x.push_str(r#"</cx:series><cx:series layoutId="paretoLine" ownerIdx="0">"#)
        }
        x.push_str("</cx:series>");
    }
    x.push_str("</cx:plotAreaRegion>");
    if !matches!(c.kind, Treemap | Sunburst | RegionMap | Funnel) {
        let gap = if c.kind == Histogram { "0" } else { "0.5" };
        let _ = write!(
            x,
            r#"<cx:axis id="0"><cx:catScaling gapWidth="{gap}"/><cx:tickLabels/></cx:axis><cx:axis id="1"><cx:valScaling/><cx:majorGridlines/><cx:tickLabels/></cx:axis>"#
        );
        if c.kind == Pareto {
            x.push_str(r#"<cx:axis id="2"><cx:valScaling max="1" min="0"/><cx:units unit="percentage"/><cx:tickLabels/></cx:axis>"#)
        }
    }
    x.push_str("</cx:plotArea>");
    if c.legend {
        x.push_str(r#"<cx:legend pos="t" align="ctr" overlay="0"/>"#)
    }
    x.push_str("</cx:chart></cx:chartSpace>");
    Ok(x)
}

/// ChartEx requires both a style and a color cycle even when the sheet
/// already has a theme. Build the parts before publishing any edits.
pub(in crate::workbook) fn stage_styles(w: &mut Workbook, path: &str) -> Result<()> {
    use crate::package::{Relationship, Relationships};
    if w.limits.max_relationships < 2 {
        return Err(Error::limit("max_relationships"));
    }
    let (style, style_target) = w.allocate_part(path, "style", ".xml")?;
    let (palette, palette_target) = w.allocate_part(path, "colors", ".xml")?;
    const NS: &str = "http://schemas.microsoft.com/office/drawing/2012/chartStyle";
    let mut xml = format!(r#"<cs:chartStyle xmlns:cs="{NS}" xmlns:a="{A}" id="410">"#);
    for name in [
        "axisTitle",
        "categoryAxis",
        "chartArea",
        "dataLabel",
        "dataLabelCallout",
        "dataPoint",
        "dataPoint3D",
        "dataPointLine",
        "dataPointMarker",
        "dataPointMarkerLayout",
        "dataPointWireframe",
        "dataTable",
        "downBar",
        "dropLine",
        "errorBar",
        "floor",
        "gridlineMajor",
        "gridlineMinor",
        "hiLoLine",
        "leaderLine",
        "legend",
        "plotArea",
        "plotArea3D",
        "seriesAxis",
        "seriesLine",
        "title",
        "trendline",
        "trendlineLabel",
        "upBar",
        "valueAxis",
        "wall",
    ] {
        if name == "dataPointMarkerLayout" {
            xml.push_str(r#"<cs:dataPointMarkerLayout symbol="circle" size="5"/>"#);
            continue;
        }
        let text = if name == "title" { 1400 } else { 1000 };
        let _ = write!(
            xml,
            r#"<cs:{name}><cs:lnRef idx="0"/><cs:fillRef idx="0"/><cs:effectRef idx="0"/><cs:fontRef idx="minor"><a:schemeClr val="tx1"/></cs:fontRef>"#
        );
        if name == "dataPoint" {
            xml.push_str(
                r#"<cs:spPr><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></cs:spPr>"#,
            )
        }
        let _ = write!(xml, r#"<cs:defRPr sz="{text}"/></cs:{name}>"#);
    }
    xml.push_str("</cs:chartStyle>");
    let mut colors =
        format!(r#"<cs:colorStyle xmlns:cs="{NS}" xmlns:a="{A}" meth="cycle" id="10">"#);
    for i in 1..=6 {
        let _ = write!(colors, r#"<a:schemeClr val="accent{i}"/>"#);
    }
    colors.push_str(
        r#"<cs:variation/><cs:variation><a:lumMod val="75000"/></cs:variation></cs:colorStyle>"#,
    );
    w.check_part_size(&style, xml.len())?;
    w.check_part_size(&palette, colors.len())?;
    let mut rels = Relationships::default();
    for (id, ty, target) in [
        ("rId1", "chartStyle", style_target),
        ("rId2", "chartColorStyle", palette_target),
    ] {
        rels.items.push(Relationship {
            id: id.into(),
            rel_type: format!("http://schemas.microsoft.com/office/2011/relationships/{ty}"),
            target,
            external: false,
        });
    }
    w.pending.rels.insert(path.into(), rels);
    w.pending.put(
        style,
        xml.into_bytes(),
        "application/vnd.ms-office.chartstyle+xml",
    );
    w.pending.put(
        palette,
        colors.into_bytes(),
        "application/vnd.ms-office.chartcolorstyle+xml",
    );
    Ok(())
}
