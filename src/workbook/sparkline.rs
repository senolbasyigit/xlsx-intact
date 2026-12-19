//! Excel 2010 sparklines live in one worksheet extension shared by all groups.
use super::{Shell, Worksheet, WorksheetMut};
use crate::model::span::{cell_range, overlap, range_text};
use crate::xml::{
    escape_text,
    tree::{Elem, insert_child},
};
use crate::{CellRef, Error, IntoCellRange, IntoCellRef, Result, Rgb};
use std::{collections::HashSet, fmt::Write};
// Excel compares this extension id case-sensitively, including the lowercase fd.
const URI: &str = "{05C60535-1F16-4fd2-B633-F4F36F0B64E0}";
const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM: &str = "http://schemas.microsoft.com/office/excel/2006/main";
/// The three display types supported by Excel.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum SparklineKind {
    /// A line connecting values.
    Line,
    /// A column per value.
    Column,
    /// Positive and negative values drawn at a constant height.
    WinLoss,
}
/// What to plot for an empty source cell.
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum EmptyCells {
    /// Leave a gap.
    Gap,
    /// Plot a zero.
    Zero,
    /// Join the surrounding points.
    Span,
}
/// A sparkline group with shared settings and same-sheet source ranges.
#[derive(Debug, Clone)]
pub struct SparklineGroup {
    /// Rendering style.
    pub kind: SparklineKind,
    /// Handling of blanks.
    pub empty: EmptyCells,
    /// Series color.
    pub color: Rgb,
    /// Include values from hidden rows and columns.
    pub hidden: bool,
    /// Show markers on the line.
    pub markers: bool,
    members: Vec<(CellRef, (CellRef, CellRef))>,
}
impl SparklineGroup {
    /// Create an empty group.
    pub fn new(kind: SparklineKind) -> Self {
        Self {
            kind,
            empty: EmptyCells::Gap,
            color: Rgb(55, 96, 146),
            hidden: false,
            markers: false,
            members: vec![],
        }
    }
    /// Add a single horizontal or vertical series to this group.
    pub fn add(&mut self, at: impl IntoCellRef, source: impl IntoCellRange) -> Result<&mut Self> {
        let p = at.into_cell_ref()?;
        CellRef::new(p.row, p.col)?;
        let (a, b) = cell_range(source)?;
        if a.col != b.col && a.row != b.row || overlap((p, p), (a, b)) {
            return Err(Error::invalid_input(
                "a sparkline needs a separate, one-dimensional source",
            ));
        }
        self.members.push((p, (a, b)));
        Ok(self)
    }
}
/// A sparkline as stored in the worksheet. The source includes the sheet name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SparklineInfo {
    /// Target cell.
    pub at: CellRef,
    /// Source reference as a formula.
    pub source: String,
    /// Chart type.
    pub kind: SparklineKind,
    /// Zero-based position of its group.
    pub group: usize,
    /// Display of empty source cells.
    pub empty: EmptyCells,
    /// Include hidden data.
    pub hidden: bool,
    /// Show individual data points.
    pub markers: bool,
}
fn groups(root: &Elem) -> Result<Option<&Elem>> {
    let mut it = root
        .all("ext")
        .filter(|e| e.attr("uri").is_some_and(|s| s.eq_ignore_ascii_case(URI)));
    let Some(ext) = it.next() else {
        return Ok(None);
    };
    if it.next().is_some() || ext.all("sparklineGroups").count() != 1 {
        return Err(Error::corrupt("ambiguous sparkline extension"));
    }
    Ok(ext.child("sparklineGroups"))
}
fn read(root: &Elem) -> Result<Vec<SparklineInfo>> {
    let mut out = vec![];
    let Some(groups) = groups(root)? else {
        return Ok(out);
    };
    for (group, e) in groups.all("sparklineGroup").enumerate() {
        let kind = match e.attr("type").unwrap_or("line") {
            "line" => SparklineKind::Line,
            "column" => SparklineKind::Column,
            "stacked" => SparklineKind::WinLoss,
            _ => return Err(Error::unsupported("unknown sparkline type")),
        };
        let empty = match e.attr("displayEmptyCellsAs").unwrap_or("zero") {
            "gap" => EmptyCells::Gap,
            "zero" => EmptyCells::Zero,
            "span" => EmptyCells::Span,
            _ => return Err(Error::unsupported("unknown sparkline display mode")),
        };
        let bad = || Error::corrupt("incomplete sparkline");
        let members = e.child("sparklines").ok_or_else(bad)?;
        for member in members.all("sparkline") {
            let at = member
                .child("sqref")
                .ok_or_else(bad)?
                .text
                .trim()
                .parse::<CellRef>()
                .map_err(|_| bad())?;
            let source = member.child("f").ok_or_else(bad)?.text.clone();
            out.push(SparklineInfo {
                at,
                source,
                kind,
                group,
                empty,
                hidden: e.flag("displayHidden").unwrap_or(false),
                markers: e.flag("markers").unwrap_or(false),
            });
        }
    }
    Ok(out)
}
fn guard(s: &Shell) -> Result<()> {
    s.guard("extLst")?;
    if s.raws("extLst").nth(1).is_some() {
        return Err(Error::unsupported("duplicate worksheet extension lists"));
    }
    Ok(())
}
impl Worksheet<'_> {
    /// Read the worksheet's sparklines in group order.
    pub fn sparklines(&self) -> Result<Vec<SparklineInfo>> {
        let s = self.wb.shell_view(self.i)?;
        guard(&s)?;
        match s.elem("extLst", &self.wb.limits)? {
            Some(e) => read(&e),
            None => Ok(vec![]),
        }
    }
}
impl WorksheetMut<'_> {
    /// Add one sparkline using a source on this worksheet.
    pub fn add_sparkline(
        &mut self,
        at: impl IntoCellRef,
        source: impl IntoCellRange,
        kind: SparklineKind,
    ) -> Result<&mut Self> {
        let mut group = SparklineGroup::new(kind);
        group.add(at, source)?;
        self.add_sparkline_group(&group)
    }
    /// Insert one group without replacing any existing worksheet extension.
    pub fn add_sparkline_group(&mut self, g: &SparklineGroup) -> Result<&mut Self> {
        if g.members.is_empty() {
            return Err(Error::invalid_input("empty sparkline group"));
        }
        if g.kind != SparklineKind::Line && (g.markers || g.empty == EmptyCells::Span) {
            return Err(Error::invalid_input(
                "only line sparklines support markers or connected gaps",
            ));
        }
        let name = escape_text(&self.name().replace('\'', "''")).into_owned();
        let lim = self.wb.limits.clone();
        let s = self.wb.shell(self.i)?;
        guard(s)?;
        let p = &s.prefix;
        let blank = format!("<{p}extLst/>");
        let raw = s.raw("extLst").unwrap_or(blank.as_bytes());
        let root = Elem::parse(raw, &lim)?;
        let mut occupied: HashSet<_> = read(&root)?.into_iter().map(|s| s.at).collect();
        let kind = match g.kind {
            SparklineKind::Line => "line",
            SparklineKind::Column => "column",
            SparklineKind::WinLoss => "stacked",
        };
        let empty = match g.empty {
            EmptyCells::Gap => "gap",
            EmptyCells::Zero => "zero",
            EmptyCells::Span => "span",
        };
        let Rgb(r, b, c) = g.color;
        let mut payload = format!(
            r#"<x14:sparklineGroup xmlns:x14="{X14}" xmlns:xm="{XM}" type="{kind}" displayEmptyCellsAs="{empty}" displayHidden="{}" markers="{}"><x14:colorSeries rgb="FF{r:02X}{b:02X}{c:02X}"/><x14:colorNegative rgb="FFCE3030"/><x14:colorAxis rgb="FF222222"/><x14:colorMarkers rgb="FFCE3030"/><x14:colorFirst rgb="FFCE3030"/><x14:colorLast rgb="FFCE3030"/><x14:colorHigh rgb="FFCE3030"/><x14:colorLow rgb="FFCE3030"/><x14:sparklines>"#,
            u8::from(g.hidden),
            u8::from(g.markers)
        );
        for &(at, range) in &g.members {
            if !occupied.insert(at) {
                return Err(Error::invalid_input(format!(
                    "a sparkline already occupies {at}"
                )));
            }
            let _ = write!(
                payload,
                "<x14:sparkline><xm:f>'{name}'!{}</xm:f><xm:sqref>{at}</xm:sqref></x14:sparkline>",
                range_text(range)
            );
            if payload.len() as u64 > lim.max_part_size {
                return Err(Error::limit("max_part_size"));
            }
        }
        payload.push_str("</x14:sparklines></x14:sparklineGroup>");
        let data = if let Some(list) = groups(&root)? {
            insert_child(raw, list, payload.as_bytes(), |k| k == "extLst")
        } else {
            let ext = format!(
                r#"<{p}ext uri="{URI}" xmlns:x14="{X14}"><x14:sparklineGroups>{payload}</x14:sparklineGroups></{p}ext>"#
            );
            insert_child(raw, &root, ext.as_bytes(), |_| false)
        };
        if data.len() as u64 > lim.max_part_size {
            return Err(Error::limit("max_part_size"));
        }
        s.put("extLst", Some(data));
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use crate::{Result, SparklineKind, Workbook};
    #[test]
    fn preserve_sibling_extensions() -> Result<()> {
        let mut w = Workbook::new();
        let keep = r#"<ext uri="other"><x14:dataValidations xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"/></ext>"#;
        w.shell(0)?.put(
            "extLst",
            Some(format!("<extLst>{keep}</extLst>").into_bytes()),
        );
        w.sheet_mut("Sheet1")?
            .add_sparkline("F1", "A1:D1", SparklineKind::Line)?;
        let mut w = Workbook::from_bytes(w.to_bytes()?)?;
        let mut s = w.sheet_mut("Sheet1")?;
        assert!(
            s.add_sparkline("F1", "A1:D1", SparklineKind::Column)
                .is_err()
        );
        s.add_sparkline("F2", "A2:D2", SparklineKind::WinLoss)?;
        let w = Workbook::from_bytes(w.to_bytes()?)?;
        let xml = w.sheet_xml(0)?;
        let text = String::from_utf8_lossy(&xml);
        assert!(text.contains(keep));
        assert_eq!(text.matches(super::URI).count(), 1);
        assert_eq!(w.sheet("Sheet1")?.sparklines()?.len(), 2);
        Ok(())
    }
}
