//! Work on individual chart elements, retaining unknown siblings, style
//! parts, references and the rest of the drawing.
use super::super::{Shell, drawing::object, rel_is};
use super::*;
use crate::xml::tree::{Elem, set_attrs, splice};
use ChartKind::*;
/// Source formulas of one series. Excel may use a defined name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeriesInfo {
    /// Display text, when available.
    pub name: String,
    /// Category or X range formula.
    pub categories: Option<String>,
    /// Value or Y range formula.
    pub values: Option<String>,
    /// Bubble-size formula.
    pub sizes: Option<String>,
}
/// Chart snapshot. Unknown plot types remain in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartInfo {
    /// Id on the drawing canvas.
    pub id: u32,
    /// Chart family when recognized.
    pub kind: Option<ChartKind>,
    /// Display text of the chart title.
    pub title: String,
    /// Series in plot order.
    pub series: Vec<SeriesInfo>,
}
struct Part {
    id: u32,
    path: String,
    modern: bool,
    raw: Vec<u8>,
    root: Elem,
}
fn child<'a>(e: &'a Elem, k: &str) -> Result<&'a Elem> {
    e.child(k)
        .ok_or_else(|| Error::corrupt(format!("missing chart element {k}")))
}
fn string_value(e: Option<&Elem>) -> String {
    fn collect(el: &Elem, s: &mut String) {
        if matches!(el.local(), "v" | "t") {
            s.push_str(&el.text)
        } else {
            for c in &el.children {
                collect(c, s)
            }
        }
    }
    let mut s = String::new();
    if let Some(e) = e {
        collect(e, &mut s)
    }
    s
}
fn formula(e: Option<&Elem>) -> Option<String> {
    let e = e?;
    let f = e
        .child("f")
        .or_else(|| e.children.iter().find_map(|c| c.child("f")))?;
    Some(f.text.clone())
}
fn family(e: &Elem) -> Option<ChartKind> {
    let prop = |k: &str| e.child(k).and_then(|p| p.attr("val"));
    Some(match e.local() {
        "barChart" => {
            if prop("barDir") == Some("bar") {
                Bar
            } else {
                Column
            }
        }
        "bar3DChart" => {
            if prop("barDir") == Some("bar") {
                Bar3D
            } else {
                Column3D
            }
        }
        "lineChart" => Line,
        "line3DChart" => Line3D,
        "pieChart" => Pie,
        "pie3DChart" => Pie3D,
        "doughnutChart" => Doughnut,
        "areaChart" => Area,
        "area3DChart" => Area3D,
        "surfaceChart" => Contour,
        "surface3DChart" => Surface,
        "stockChart" => Stock,
        "scatterChart" => Scatter,
        "bubbleChart" => Bubble,
        "radarChart" => Radar,
        "ofPieChart" => {
            if prop("ofPieType") == Some("bar") {
                BarOfPie
            } else {
                PieOfPie
            }
        }
        "series" => match e.attr("layoutId")? {
            "treemap" => Treemap,
            "sunburst" => Sunburst,
            "regionMap" => RegionMap,
            "funnel" => Funnel,
            "waterfall" => Waterfall,
            "boxWhisker" => BoxWhisker,
            "clusteredColumn" => Histogram,
            "paretoLine" => Pareto,
            _ => return None,
        },
        _ => return None,
    })
}
impl Workbook {
    fn chart_parts(&self, i: usize, only: Option<u32>) -> Result<Vec<Part>> {
        let Some(d) = self.drawing(i, false)? else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        let mut budget = crate::limits::Budget::new(&self.limits);
        let mut seen = std::collections::HashSet::new();
        for anchor in &d.root.children {
            let Some((frame, prop)) = object(anchor) else {
                continue;
            };
            let Some(data) = frame.child("graphic").and_then(|g| g.child("graphicData")) else {
                continue;
            };
            let modern = match data.attr("uri") {
                Some(CX) => true,
                Some(C) => false,
                _ => continue,
            };
            let id = prop
                .num("id")
                .ok_or_else(|| Error::corrupt("chart without drawing id"))?;
            if !seen.insert(id) {
                return Err(Error::corrupt("duplicate drawing id"));
            }
            if only.is_some_and(|n| n != id) {
                continue;
            }
            let rid = Shell::rel_id(child(data, "chart")?)
                .ok_or_else(|| Error::corrupt("missing chart relationship"))?;
            let path = d.target(self, rid, if modern { "chartEx" } else { "chart" })?;
            if self.pkg.stored_name(&path).is_some()
                && self.pkg.content_type(&path) != Some(if modern { XCT } else { CT })
            {
                return Err(Error::corrupt("wrong chart content type"));
            }
            let bytes = self.current_part(&path)?;
            budget.take(bytes.len())?;
            let root = Elem::parse(&bytes, &self.limits)?;
            if root.local() != "chartSpace" {
                return Err(Error::corrupt("missing chart space"));
            }
            out.push(Part {
                id,
                path,
                modern,
                root,
                raw: bytes.into_owned(),
            });
        }
        Ok(out)
    }
    fn editable_chart(&self, i: usize, id: u32) -> Result<Part> {
        let p = self
            .chart_parts(i, Some(id))?
            .pop()
            .ok_or_else(|| Error::not_found("chart id"))?;
        let mut references = 0;
        for j in 0..self.sheets.len() {
            if self.worksheet_part(j).is_err() {
                continue;
            }
            if let Some(d) = self.drawing(j, false)? {
                for r in &d.rels.items {
                    if !r.external
                        && (rel_is(&r.rel_type, "chart") || r.rel_type.ends_with("/chartEx"))
                        && self
                            .pkg
                            .checked_target(&d.path, &r.target)?
                            .eq_ignore_ascii_case(&p.path)
                    {
                        references += 1;
                    }
                }
            }
        }
        if references != 1 {
            return Err(Error::unsupported("shared chart part"));
        }
        Ok(p)
    }
    fn put_chart(&mut self, p: Part, raw: Vec<u8>) -> Result<()> {
        self.check_part_size(&p.path, raw.len())?;
        Elem::parse(&raw, &self.limits)?;
        self.pending
            .put(p.path, raw, if p.modern { XCT } else { CT });
        Ok(())
    }
}
impl Part {
    fn plot(&self) -> Result<&Elem> {
        child(child(&self.root, "chart")?, "plotArea")
    }
    fn dimension(&self, ser: &Elem) -> Result<&Elem> {
        let id = child(ser, "dataId")?
            .attr("val")
            .ok_or_else(|| Error::corrupt("missing data id"))?;
        let mut data = child(&self.root, "chartData")?
            .all("data")
            .filter(|e| e.attr("id") == Some(id));
        let target = data
            .next()
            .ok_or_else(|| Error::corrupt("unresolved series data"))?;
        if data.next().is_some() {
            return Err(Error::corrupt("duplicate chart data id"));
        }
        Ok(target)
    }
    fn info(&self) -> Result<ChartInfo> {
        let plot = self.plot()?;
        let mut series = vec![];
        let mut kind = None;
        if self.modern {
            for s in child(plot, "plotAreaRegion")?.all("series") {
                if family(s) == Some(Pareto) {
                    kind = Some(Pareto);
                    continue;
                }
                kind = family(s);
                let d = self.dimension(s)?;
                series.push(SeriesInfo {
                    name: string_value(s.child("tx")),
                    categories: formula(d.child("strDim")),
                    values: formula(d.child("numDim")),
                    sizes: None,
                });
            }
        } else {
            for group in &plot.children {
                if let Some(f) = family(group) {
                    kind = if kind.is_some() && f != Stock {
                        Some(Combo)
                    } else {
                        Some(f)
                    }
                }
                for s in group.all("ser") {
                    series.push(SeriesInfo {
                        name: string_value(s.child("tx")),
                        categories: formula(s.child("cat").or_else(|| s.child("xVal"))),
                        values: formula(s.child("val").or_else(|| s.child("yVal"))),
                        sizes: formula(s.child("bubbleSize")),
                    });
                }
            }
        }
        let title = string_value(
            child(&self.root, "chart")?
                .child("title")
                .and_then(|t| t.child("tx")),
        );
        Ok(ChartInfo {
            id: self.id,
            kind,
            title,
            series,
        })
    }
}
impl Worksheet<'_> {
    /// Chart titles and source references, including pending changes.
    pub fn charts(&self) -> Result<Vec<ChartInfo>> {
        self.wb
            .chart_parts(self.i, None)?
            .iter()
            .map(Part::info)
            .collect()
    }
}
// A rebind replaces the formula and cached points. Preserve unfamiliar
// structures by declining the operation instead of dropping extra children.
fn plain_dimension(e: &Elem, modern: bool) -> bool {
    if modern {
        return e.all("f").count() == 1
            && e.children.iter().all(|c| match c.local() {
                "f" => c.children.is_empty(),
                "lvl" => c
                    .children
                    .iter()
                    .all(|p| p.local() == "pt" && p.children.is_empty()),
                _ => false,
            });
    }
    let [reference] = e.children.as_slice() else {
        return false;
    };
    matches!(reference.local(), "numRef" | "strRef")
        && reference.all("f").count() == 1
        && reference.children.iter().all(|c| match c.local() {
            "f" => c.children.is_empty(),
            "numCache" | "strCache" => c.children.iter().all(|p| match p.local() {
                "formatCode" | "ptCount" => p.children.is_empty(),
                "pt" => p
                    .children
                    .iter()
                    .all(|v| v.local() == "v" && v.children.is_empty()),
                _ => false,
            }),
            _ => false,
        })
}
impl WorksheetMut<'_> {
    /// Change the title of a chart, without rewriting its series or plot.
    pub fn set_chart_title(&mut self, id: u32, title: &str) -> Result<&mut Self> {
        valid(title)?;
        let p = self.wb.editable_chart(self.i, id)?;
        let chart = child(&p.root, "chart")?;
        let mut data = p.raw.clone();
        if !p.modern
            && let Some(del) = chart.child("autoTitleDeleted")
        {
            data = set_attrs(
                &data,
                del.start,
                &[("val", Some(u8::from(title.is_empty()).to_string()))],
                &self.wb.limits,
            )?;
        }
        let fresh = if p.modern {
            extended::title(title)
        } else {
            classic::title(title)
        };
        if let Some(old) = chart.child("title") {
            if chart
                .child("autoTitleDeleted")
                .is_some_and(|el| el.start < old.start)
            {
                return Err(Error::corrupt("misordered chart title"));
            }
            data = if let Some(tx) = old.child("tx")
                && !title.is_empty()
            {
                let new = Elem::parse(fresh.as_bytes(), &self.wb.limits)?;
                let text = child(&new, "tx")?;
                let inner = &fresh[text.start..text.end];
                let ns = if p.modern {
                    format!(r#" xmlns:cx="{CX}""#)
                } else {
                    format!(r#" xmlns:c="{C}" xmlns:a="{A}""#)
                };
                splice(
                    &data,
                    tx.start,
                    tx.end,
                    inner.replacen('>', &format!("{ns}>"), 1).as_bytes(),
                )
            } else {
                splice(&data, old.start, old.end, fresh.as_bytes())
            };
        } else if !title.is_empty() {
            data = splice(&data, chart.open_end, chart.open_end, fresh.as_bytes());
        }
        self.wb.put_chart(p, data)?;
        Ok(self)
    }
    /// Rebind a zero-based series and rebuild its caches from current cells.
    /// Existing formatting and the series caption are preserved.
    pub fn set_chart_series_ranges(
        &mut self,
        id: u32,
        index: usize,
        ranges: &ChartSeries,
    ) -> Result<&mut Self> {
        let p = self.wb.editable_chart(self.i, id)?;
        if p.root.child("externalData").is_some()
            || p.root.child("pivotSource").is_some()
            || p.root
                .child("chartData")
                .is_some_and(|c| c.child("externalData").is_some())
        {
            return Err(Error::unsupported("cannot rebind a linked chart"));
        }
        let plot = p.plot()?;
        let missing = || Error::not_found("chart series");
        let mut subtotals = None;
        let target = if p.modern {
            let series = child(plot, "plotAreaRegion")?
                .all("series")
                .filter(|s| s.child("dataId").is_some())
                .nth(index)
                .ok_or_else(missing)?;
            subtotals = series.child("layoutPr").and_then(|e| e.child("subtotals"));
            let target = p.dimension(series)?;
            if child(plot, "plotAreaRegion")?
                .all("series")
                .filter(|s| s.child("dataId").and_then(|e| e.attr("val")) == target.attr("id"))
                .count()
                != 1
            {
                return Err(Error::unsupported("shared chart data"));
            }
            target
        } else {
            plot.children
                .iter()
                .flat_map(|e| e.all("ser"))
                .nth(index)
                .ok_or_else(missing)?
        };
        let xy = target.child("xVal").is_some();
        let bubble = target.child("bubbleSize").is_some();
        let mut budget = crate::limits::Budget::new(&self.wb.limits);
        let s = Series::read(self.wb, self.i, ranges, xy, bubble, &mut budget)?;
        if let Some(group) = subtotals
            && group
                .all("idx")
                .any(|e| e.num::<u32>("val").is_none_or(|i| i >= s.val.count))
        {
            return Err(Error::invalid_input("subtotal outside the new series"));
        }
        if s.cat.as_ref().is_some_and(|d| !d.parents.is_empty())
            && !(p.modern && target.child("numDim").and_then(|e| e.attr("type")) == Some("size"))
        {
            return Err(Error::invalid_input(
                "multiple category columns require a hierarchy chart",
            ));
        }
        let mut patches = vec![];
        let mut add = |tag: &str, source: Option<&Data>, numeric: bool| -> Result<()> {
            let el = target.child(tag);
            if el.is_some() != source.is_some() || target.all(tag).nth(1).is_some() {
                return Err(Error::unsupported("series dimensions differ"));
            }
            if let (Some(e), Some(d)) = (el, source) {
                if !plain_dimension(e, p.modern) {
                    return Err(Error::unsupported("series has extended data"));
                }
                let xml = if p.modern {
                    extended::dim(
                        d,
                        numeric,
                        match e.attr("type") {
                            Some(t @ ("val" | "size" | "colorVal")) if numeric => t,
                            Some("cat") if !numeric => "cat",
                            _ => return Err(Error::unsupported("unknown dimension type")),
                        },
                    )
                } else {
                    classic::reference(tag, d, numeric)
                };
                patches.push((e.start, e.end, xml));
            }
            Ok(())
        };
        if p.modern {
            add("strDim", s.cat.as_ref(), false)?;
            add("numDim", Some(&s.val), true)?;
        } else {
            add(if xy { "xVal" } else { "cat" }, s.cat.as_ref(), xy)?;
            add(if xy { "yVal" } else { "val" }, Some(&s.val), true)?;
            add("bubbleSize", s.size.as_ref(), true)?;
        }
        patches.sort_by_key(|(a, _, _)| std::cmp::Reverse(*a));
        let mut data = p.raw.clone();
        for (start, end, xml) in patches {
            data = splice(&data, start, end, xml.as_bytes())
        }
        self.wb.put_chart(p, data)?;
        Ok(self)
    }
}
