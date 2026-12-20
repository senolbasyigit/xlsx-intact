//! DrawingML chart creation, inspection and selective updates.
use super::{Workbook, Worksheet, WorksheetMut, drawing::Resource};
use crate::model::span::cell_range;
use crate::xml::{escape_text, is_xml_char};
use crate::{Anchor, CellRef, CellValue, Error, IntoCellRange, Result, Rgb};
use std::collections::BTreeMap;
use std::fmt::Write;
const C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const CX: &str = "http://schemas.microsoft.com/office/drawing/2014/chartex";
const CT: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
const XCT: &str = "application/vnd.ms-office.chartex+xml";
mod classic;
mod edit;
pub use edit::{ChartInfo, SeriesInfo};
pub(super) mod extended;

/// Chart family. Use multiple series for stock, surface and combination plots.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChartKind {
    /// Vertical bars.
    Column,
    /// Horizontal bars.
    Bar,
    /// Line plot.
    Line,
    /// Filled area.
    Area,
    /// Pie.
    Pie,
    /// Ring plot.
    Doughnut,
    /// Secondary pie.
    PieOfPie,
    /// Secondary stacked bar.
    BarOfPie,
    /// Radar plot.
    Radar,
    /// Numeric X and Y coordinates.
    Scatter,
    /// Numeric X, Y and bubble sizes.
    Bubble,
    /// Columns and lines. The last series uses a secondary value axis.
    Combo,
    /// High, low, close with optional opening prices.
    Stock,
    /// Column plot in perspective.
    Column3D,
    /// Horizontal bars in perspective.
    Bar3D,
    /// 3D line.
    Line3D,
    /// 3D area.
    Area3D,
    /// 3D pie.
    Pie3D,
    /// 3D surface.
    Surface,
    /// Top view of a surface.
    Contour,
    /// Automatic bins.
    Histogram,
    /// Columns and cumulative percentage.
    Pareto,
    /// Box and whiskers.
    BoxWhisker,
    /// Running totals.
    Waterfall,
    /// Funnel (requires a supporting Excel version).
    Funnel,
    /// Hierarchical rectangles.
    Treemap,
    /// Hierarchical rings.
    Sunburst,
    /// Geographic region map. Excel supplies the map data.
    RegionMap,
}
/// How to group compatible bar, line and area series.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    /// Side by side or superimposed.
    #[default]
    Standard,
    /// Place 3D column series behind one another.
    Depth,
    /// Stack values.
    Stacked,
    /// Stack percentages.
    PercentStacked,
}
/// Geometry of a 3D column or bar.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum BarShape {
    /// Rectangular prism.
    #[default]
    Box,
    /// Round column.
    Cylinder,
    /// Tapered round column.
    Cone,
    /// Tapered square column.
    Pyramid,
}
type Range = (CellRef, CellRef);
/// A series on a single sheet. References use inclusive cell ranges.
#[derive(Clone, Debug)]
pub struct ChartSeries {
    /// Series caption.
    pub name: String,
    /// Use this sheet for source data instead of the chart's sheet.
    pub sheet: Option<String>,
    /// Categories or numeric X values.
    pub categories: Option<Range>,
    /// Numeric Y values.
    pub values: Range,
    /// Size values for a bubble plot.
    pub sizes: Option<Range>,
    /// Override the default series color.
    pub color: Option<Rgb>,
}
impl ChartSeries {
    /// Create a series with one numeric row or column.
    pub fn new(name: &str, values: impl IntoCellRange) -> Result<Self> {
        Ok(Self {
            name: name.into(),
            values: cell_range(values)?,
            categories: None,
            sizes: None,
            sheet: None,
            color: None,
        })
    }
    /// Set categories or numeric X values. For treemap and sunburst, use
    /// a rectangular range with one column per level, outermost first.
    pub fn categories(mut self, range: impl IntoCellRange) -> Result<Self> {
        self.categories = Some(cell_range(range)?);
        Ok(self)
    }
    /// Set bubble sizes.
    pub fn sizes(mut self, range: impl IntoCellRange) -> Result<Self> {
        self.sizes = Some(cell_range(range)?);
        Ok(self)
    }
    /// Take data from another worksheet in this workbook.
    pub fn sheet(mut self, name: &str) -> Self {
        self.sheet = Some(name.into());
        self
    }
    /// Choose an explicit color.
    pub fn color(mut self, rgb: Rgb) -> Self {
        self.color = Some(rgb);
        self
    }
}
/// Description of a new chart. Coordinates are resolved against pending edits.
#[derive(Clone, Debug)]
pub struct Chart {
    /// Main plot type.
    pub kind: ChartKind,
    /// Title, omitted when empty.
    pub title: String,
    /// Plot order.
    pub series: Vec<ChartSeries>,
    /// Include a legend.
    pub legend: bool,
    /// Display values.
    pub labels: bool,
    /// Stacking for bars, lines or areas.
    pub grouping: Grouping,
    /// Horizontal axis caption.
    pub x_title: String,
    /// Vertical axis caption.
    pub y_title: String,
    /// Geometry of 3D bars or columns.
    pub bar_shape: BarShape,
    /// Fill a radar polygon.
    pub filled: bool,
    /// Connect scatter points with straight lines.
    pub connect: bool,
    /// Shade bubbles for a 3D effect.
    pub bubble_3d: bool,
    /// Interpret the first stock series as trading volume.
    pub volume: bool,
    /// Draw markers. Enabled by default for scatter plots.
    pub markers: bool,
    /// Smooth lines.
    pub smooth: bool,
    /// Separation of pie slices in percent.
    pub explosion: u8,
    /// Draw only the mesh of a surface.
    pub wireframe: bool,
    /// Zero-based indices of total bars in a waterfall.
    pub totals: Vec<u32>,
}
impl Chart {
    /// Create an empty plot. Add at least one series before insertion.
    pub fn new(kind: ChartKind) -> Self {
        Self {
            kind,
            title: String::new(),
            series: vec![],
            legend: true,
            labels: false,
            grouping: Grouping::Standard,
            x_title: String::new(),
            y_title: String::new(),
            bar_shape: BarShape::Box,
            filled: false,
            connect: false,
            volume: false,
            bubble_3d: false,
            markers: kind == ChartKind::Scatter,
            smooth: false,
            explosion: 0,
            wireframe: false,
            totals: vec![],
        }
    }
    /// Set the title.
    pub fn title(mut self, t: &str) -> Self {
        self.title = t.into();
        self
    }
    /// Append one series.
    pub fn series(mut self, s: ChartSeries) -> Self {
        self.series.push(s);
        self
    }
}
fn valid(s: &str) -> Result<()> {
    if !s.chars().all(is_xml_char) || s.encode_utf16().count() > 32767 {
        return Err(Error::invalid_input("invalid chart text"));
    }
    Ok(())
}
fn hex(Rgb(r, g, b): Rgb) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}
struct Data {
    reference: String,
    count: u32,
    values: BTreeMap<u32, String>,
    parents: Vec<BTreeMap<u32, String>>,
}
struct Series<'a> {
    spec: &'a ChartSeries,
    cat: Option<Data>,
    val: Data,
    size: Option<Data>,
}
impl Data {
    fn read(
        ws: &Worksheet<'_>,
        range: Range,
        numeric: bool,
        budget: &mut crate::limits::Budget,
    ) -> Result<Self> {
        let (a, b) = cell_range(range)?;
        let hierarchy = a.row != b.row && a.col != b.col;
        if hierarchy && numeric {
            return Err(Error::invalid_input(
                "series must be a single row or column",
            ));
        }
        let levels = if hierarchy {
            usize::from(b.col - a.col)
        } else {
            0
        };
        budget.take(levels * std::mem::size_of::<BTreeMap<u32, String>>())?;
        let mut parents = vec![BTreeMap::new(); levels];
        let count = if hierarchy {
            b.row - a.row + 1
        } else {
            b.row - a.row + u32::from(b.col - a.col) + 1
        };
        let pos = |p: CellRef| format!("${}${}", CellRef::col_name(p.col), p.row + 1);
        let reference = format!(
            "'{}'!{}:{}",
            escape_text(&ws.name.replace('\'', "''")),
            pos(a),
            pos(b)
        );
        let mut values = BTreeMap::new();
        for item in ws.table_cells() {
            let (cell, formula) = item?;
            let p = cell.at;
            if p.row > b.row {
                break;
            }
            if p.row < a.row || p.col < a.col || p.col > b.col {
                continue;
            }
            if formula {
                return Err(Error::unsupported(
                    "cannot establish a current chart value from a formula",
                )
                .context(format!("cell {p}")));
            }
            let v = match cell.value {
                CellValue::Empty => continue,
                CellValue::Number(x) => x.to_string(),
                CellValue::DateTime(x) => (if ws.wb.is_date1904() {
                    x - crate::sheet::DATE1904_OFFSET
                } else {
                    x
                })
                .to_string(),
                CellValue::Text(s) if !numeric => escape_text(&s).into_owned(),
                CellValue::Bool(b) if !numeric => {
                    if b {
                        "TRUE".into()
                    } else {
                        "FALSE".into()
                    }
                }
                _ => {
                    return Err(Error::invalid_input("expected numeric chart data")
                        .context(format!("cell {p}")));
                }
            };
            budget.take(96 + v.len())?;
            if hierarchy && p.col < b.col {
                parents[usize::from(b.col - p.col - 1)].insert(p.row - a.row, v);
            } else {
                let index = if hierarchy {
                    p.row - a.row
                } else {
                    p.row - a.row + u32::from(p.col - a.col)
                };
                values.insert(index, v);
            }
        }
        if numeric && values.is_empty() {
            return Err(Error::invalid_input("empty numeric chart series"));
        }
        Ok(Self {
            reference,
            count,
            values,
            parents,
        })
    }
}
impl<'a> Series<'a> {
    fn read(
        wb: &Workbook,
        i: usize,
        spec: &'a ChartSeries,
        numeric: bool,
        bubble: bool,
        budget: &mut crate::limits::Budget,
    ) -> Result<Self> {
        valid(&spec.name)?;
        let ws = match &spec.sheet {
            Some(name) => wb.sheet(name)?,
            None => Worksheet::new(wb, i)?,
        };
        let val = Data::read(&ws, spec.values, true, budget)?;
        let cat = spec
            .categories
            .map(|r| Data::read(&ws, r, numeric, budget))
            .transpose()?;
        let size = spec
            .sizes
            .map(|r| Data::read(&ws, r, true, budget))
            .transpose()?;
        if numeric && cat.is_none()
            || bubble != size.is_some()
            || cat.iter().chain(size.iter()).any(|d| d.count != val.count)
        {
            return Err(Error::invalid_input(
                "missing or mismatched chart dimensions",
            ));
        }
        Ok(Self {
            spec,
            cat,
            val,
            size,
        })
    }
}
fn frame(id: u32, rid: &str, extended: bool, kind: ChartKind) -> String {
    let (prefix, ns) = if extended { ("cx", CX) } else { ("c", C) };
    let xml = format!(
        r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="Chart {id}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="{ns}"><{prefix}:chart xmlns:{prefix}="{ns}" r:id="{rid}"/></a:graphicData></a:graphic></xdr:graphicFrame>"#
    );
    if !extended {
        return xml;
    }
    let (feature, version) = match kind {
        ChartKind::RegionMap => ("cx4", "2016/5/10"),
        _ => ("cx1", "2015/9/8"),
    };
    format!(
        r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:{feature}="http://schemas.microsoft.com/office/drawing/{version}/chartex" Requires="{feature}">{xml}</mc:Choice><mc:Fallback><xdr:sp><xdr:nvSpPr><xdr:cNvPr id="{id}" name="Fallback {id}"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr><xdr:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Open in a version of Excel that supports this chart.</a:t></a:r></a:p></xdr:txBody></xdr:sp></mc:Fallback></mc:AlternateContent>"#
    )
}
impl WorksheetMut<'_> {
    /// Add a chart. Returns the drawing id used for later chart edits.
    pub fn add_chart(&mut self, anchor: Anchor, chart: &Chart) -> Result<u32> {
        use ChartKind::*;
        let n = chart.series.len();
        let extended = matches!(
            chart.kind,
            Histogram | Pareto | BoxWhisker | Waterfall | Funnel | Treemap | Sunburst | RegionMap
        );
        if n == 0
            || n > 255
            || matches!(chart.kind, Pie | Pie3D | PieOfPie | BarOfPie) && n != 1
            || matches!(chart.kind, Combo | Contour | Surface) && n < 2
            || chart.kind == Stock && !matches!(n - usize::from(chart.volume), 3 | 4)
            || extended && chart.kind != BoxWhisker && n != 1
        {
            return Err(Error::invalid_input(
                "wrong number of series for this chart type",
            ));
        }
        let k = chart.kind;
        if chart.volume && k != Stock
            || chart.markers && !matches!(k, Radar | Scatter | Line | Line3D | Combo)
            || chart.filled && (k != Radar || chart.markers)
            || chart.smooth && !matches!(k, Line | Scatter | Combo)
            || chart.connect && k != Scatter
            || k == Scatter && !(chart.connect || chart.markers || chart.smooth)
            || chart.bubble_3d && k != Bubble
            || chart.explosion > 0 && !matches!(k, Pie | Pie3D | Doughnut)
            || chart.wireframe && !matches!(k, Surface | Contour)
            || !chart.totals.is_empty() && k != Waterfall
            || chart.bar_shape != BarShape::Box && !matches!(k, Column3D | Bar3D)
            || chart.grouping == Grouping::Depth && k != Column3D
            || chart.grouping != Grouping::Standard
                && !matches!(k, Column | Bar | Column3D | Bar3D | Line | Area | Area3D)
            || chart.labels && matches!(k, Surface | Contour)
            || (!chart.x_title.is_empty() || !chart.y_title.is_empty())
                && (extended || matches!(k, Pie | Pie3D | Doughnut | PieOfPie | BarOfPie))
        {
            return Err(Error::invalid_input("incompatible chart options"));
        }
        for title in [&chart.title, &chart.x_title, &chart.y_title] {
            valid(title)?
        }
        let mut budget = crate::limits::Budget::new(&self.wb.limits);
        let series = chart
            .series
            .iter()
            .map(|s| {
                Series::read(
                    self.wb,
                    self.i,
                    s,
                    matches!(chart.kind, Scatter | Bubble),
                    chart.kind == Bubble,
                    &mut budget,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        if !matches!(k, Treemap | Sunburst)
            && series
                .iter()
                .any(|s| s.cat.as_ref().is_some_and(|d| !d.parents.is_empty()))
        {
            return Err(Error::invalid_input(
                "multiple category columns require a hierarchy chart",
            ));
        }
        let resource = if extended {
            Resource {
                kind: "chartEx",
                stem: "../charts/chartEx",
                ext: ".xml",
                ct: XCT,
                data: extended::write(chart, &series)?.into_bytes(),
            }
        } else {
            Resource {
                kind: "chart",
                stem: "../charts/chart",
                ext: ".xml",
                ct: CT,
                data: classic::write(chart, &series, self.wb.is_date1904())?.into_bytes(),
            }
        };
        self.add_object(anchor, Some(resource), |id, rid| {
            frame(id, rid, extended, chart.kind)
        })
    }
}
