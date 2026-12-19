//! Named Excel tables. Table metadata lives in a separate package part;
//! cell values stay in the worksheet.
mod rows;
use super::{MAIN_NS, Shell, Workbook, Worksheet, WorksheetMut, rel_is, sheet_context};
use crate::model::span::{overlap, range_text};
use crate::sheet::parse_range;
use crate::xml::{
    decode_ooxml_x, encode_ooxml_x, escape_attr,
    tree::{Elem, insert_child, set_attrs},
};
use crate::{CellRef, CellValue, Error, IntoCellRange, Limits, Result, Upsert};
use std::collections::{BTreeMap, HashSet};
type Range = (CellRef, CellRef);
pub(super) const CT: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml";

/// Filter state of an Excel table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterState {
    /// No filter.
    Off,
    /// Filter buttons without criteria.
    Buttons,
    /// One or more filter criteria.
    Active,
    /// Filter extensions or settings that cannot be evaluated.
    Unknown,
}
/// Formatting options for a named Excel table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableStyle {
    /// Built-in style name or the name of an existing custom style.
    pub name: String,
    /// Banded rows.
    pub row_stripes: bool,
    /// Banded columns.
    pub column_stripes: bool,
    /// Highlight the first column.
    pub first_column: bool,
    /// Highlight the last column.
    pub last_column: bool,
}
impl TableStyle {
    /// Use a named table style with alternating row fills.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            row_stripes: true,
            ..Self::default()
        }
    }
    fn attrs(&self) -> [(&'static str, Option<String>); 5] {
        let flag = |v: bool| Some(u8::from(v).to_string());
        [
            ("name", Some(self.name.clone())),
            ("showRowStripes", flag(self.row_stripes)),
            ("showColumnStripes", flag(self.column_stripes)),
            ("showFirstColumn", flag(self.first_column)),
            ("showLastColumn", flag(self.last_column)),
        ]
    }
}
/// Options for turning a populated range into an Excel table.
#[derive(Debug, Clone)]
pub struct TableOptions {
    /// Unique workbook-wide name.
    pub name: String,
    /// Show filter buttons.
    pub filter: bool,
    /// Optional table style.
    pub style: Option<TableStyle>,
}
impl TableOptions {
    /// A table with headers and filter buttons.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            filter: true,
            style: None,
        }
    }
    /// Choose a style.
    pub fn style(mut self, style: TableStyle) -> Self {
        self.style = Some(style);
        self
    }
    /// Include or omit filter buttons.
    pub fn filter(mut self, show: bool) -> Self {
        self.filter = show;
        self
    }
}
/// One column of an Excel table, in worksheet order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcelTableColumn {
    /// Column identifier in the table part.
    pub id: u32,
    /// Header text.
    pub name: String,
    /// Structured formula used for new rows, if any.
    pub formula: Option<String>,
    /// Aggregate name such as sum.
    pub totals_function: Option<String>,
    /// Label in the totals row.
    pub totals_label: Option<String>,
    /// Custom totals formula.
    pub totals_formula: Option<String>,
}
/// Snapshot of a named Excel table. Query again after editing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExcelTable {
    part: String,
    id: u32,
    name: String,
    display: String,
    range: Range,
    headers: u32,
    totals: u32,
    columns: Vec<ExcelTableColumn>,
    filter: Option<Range>,
    state: FilterState,
    style: Option<TableStyle>,
}
impl ExcelTable {
    /// Workbook-wide identifier.
    pub fn id(&self) -> u32 {
        self.id
    }
    /// Object name.
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Name used in formulas.
    pub fn display_name(&self) -> &str {
        &self.display
    }
    /// Inclusive corners, including headers and totals.
    pub fn range(&self) -> Range {
        self.range
    }
    /// Data rows only.
    pub fn data_range(&self) -> Option<Range> {
        let (mut a, mut b) = self.range;
        a.row += self.headers;
        b.row = b.row.checked_sub(self.totals)?;
        (a.row <= b.row).then_some((a, b))
    }
    /// Number of header rows.
    pub fn header_rows(&self) -> u32 {
        self.headers
    }
    /// Number of totals rows.
    pub fn totals_rows(&self) -> u32 {
        self.totals
    }
    /// Columns from left to right.
    pub fn columns(&self) -> &[ExcelTableColumn] {
        &self.columns
    }
    /// Range covered by the table filter.
    pub fn filter_range(&self) -> Option<Range> {
        self.filter
    }
    /// Whether the table is filtered.
    pub fn filter_state(&self) -> FilterState {
        self.state
    }
    /// Table style and banding.
    pub fn style(&self) -> Option<&TableStyle> {
        self.style.as_ref()
    }
    fn col(&self, title: &str) -> Result<u16> {
        let key = super::names::fold(title);
        self.columns
            .iter()
            .position(|c| super::names::fold(&c.name) == key)
            .map(|j| self.range.0.col + j as u16)
            .ok_or_else(|| Error::not_found(format!("column '{title:.64}'")))
    }
}
fn number(e: &Elem, k: &str, default: u32) -> Result<u32> {
    if e.attr(k).is_none() {
        return Ok(default);
    }
    e.num(k)
        .ok_or_else(|| Error::corrupt(format!("invalid {k} in table")))
}
fn text(e: &Elem, k: &str) -> Option<String> {
    e.attr(k).map(|s| decode_ooxml_x(s).into_owned())
}
fn extent(e: &Elem) -> Result<Range> {
    e.attr("ref")
        .and_then(parse_range)
        .ok_or_else(|| Error::corrupt("invalid table or filter range"))
}
fn ensure_count(e: &Elem, n: usize) -> Result<()> {
    if e.attr("count").is_some() && e.num::<usize>("count") != Some(n) {
        return Err(Error::corrupt("inconsistent table count"));
    }
    Ok(())
}
fn parse_table(root: &Elem, part: String) -> Result<ExcelTable> {
    let ns = if root.prefix().is_empty() {
        "xmlns".to_owned()
    } else {
        format!("xmlns:{}", root.prefix().trim_end_matches(':'))
    };
    if root.local() != "table"
        || !matches!(
            root.attr(&ns),
            Some(MAIN_NS | "http://purl.oclc.org/ooxml/spreadsheetml/main")
        )
    {
        return Err(Error::corrupt("invalid table root"));
    }
    let id = number(root, "id", 0)?;
    let display = text(root, "displayName")
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::corrupt("missing table display name"))?;
    let name = text(root, "name")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| display.clone());
    let range = extent(root)?;
    let headers = number(root, "headerRowCount", 1)?;
    let totals = number(root, "totalsRowCount", 0)?;
    if id == 0
        || id == u32::MAX
        || headers > 1
        || totals > 1
        || headers + totals > range.1.row - range.0.row + 1
        || totals == 1 && root.flag("totalsRowShown") == Some(false)
    {
        return Err(Error::corrupt("invalid table id or row counts"));
    }
    for k in ["tableColumns", "autoFilter", "tableStyleInfo"] {
        if root.all(k).nth(1).is_some() {
            return Err(Error::corrupt("duplicate table element"));
        }
    }
    let list = root
        .child("tableColumns")
        .ok_or_else(|| Error::corrupt("missing table columns"))?;
    let mut columns = Vec::new();
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let width = usize::from(range.1.col - range.0.col) + 1;
    for c in list.all("tableColumn") {
        let id = number(c, "id", 0)?;
        let name = text(c, "name").unwrap_or_default();
        if columns.len() >= width
            || id == 0
            || !ids.insert(id)
            || name.is_empty()
            || !names.insert(super::names::fold(&name))
        {
            return Err(Error::corrupt("invalid or duplicate table column"));
        }
        columns.push(ExcelTableColumn {
            id,
            name,
            formula: c.child("calculatedColumnFormula").map(|e| e.text.clone()),
            totals_function: text(c, "totalsRowFunction"),
            totals_label: text(c, "totalsRowLabel"),
            totals_formula: c.child("totalsRowFormula").map(|e| e.text.clone()),
        });
    }
    if width != columns.len() {
        return Err(Error::corrupt("table column count does not match range"));
    }
    ensure_count(list, width)?;
    let filter = root.child("autoFilter");
    let state = match filter {
        None => FilterState::Off,
        Some(f) if f.children.is_empty() => FilterState::Buttons,
        Some(f) if f.children.iter().all(|c| c.local() == "filterColumn") => FilterState::Active,
        _ => FilterState::Unknown,
    };
    let style = root.child("tableStyleInfo").map(|e| TableStyle {
        name: text(e, "name").unwrap_or_default(),
        row_stripes: e.flag("showRowStripes").unwrap_or(false),
        column_stripes: e.flag("showColumnStripes").unwrap_or(false),
        first_column: e.flag("showFirstColumn").unwrap_or(false),
        last_column: e.flag("showLastColumn").unwrap_or(false),
    });
    Ok(ExcelTable {
        part,
        id,
        name,
        display,
        range,
        headers,
        totals,
        columns,
        filter: filter.map(extent).transpose()?,
        state,
        style,
    })
}
impl Workbook {
    fn tables_on(&self, i: usize) -> Result<Vec<ExcelTable>> {
        let shell = self.shell_view(i)?;
        shell.guard("tableParts")?;
        let Some(list) = shell.elem("tableParts", &self.limits)? else {
            return Ok(vec![]);
        };
        let sheet = self.worksheet_part(i)?;
        let mut rels = BTreeMap::new();
        for r in &shell.rels.items {
            if rels.insert(r.id.as_str(), r).is_some() {
                return Err(Error::corrupt("duplicate relationship id"));
            }
        }
        let mut out = vec![];
        let mut ids = HashSet::new();
        let mut seen = HashSet::new();
        let mut budget = crate::limits::Budget::new(&self.limits);
        for e in list.all("tablePart") {
            let r = Shell::rel_id(e)
                .and_then(|id| rels.get(id))
                .ok_or_else(|| Error::corrupt("missing table relationship"))?;
            if r.external
                || !rel_is(&r.rel_type, "table")
                || e.attrs
                    .iter()
                    .filter(|(k, _)| k.ends_with(":id") && !k.starts_with("xmlns:"))
                    .count()
                    != 1
            {
                return Err(Error::corrupt("invalid table relationship"));
            }
            let target = self.pkg.checked_target(sheet, &r.target)?;
            let path = self.pkg.stored_name(&target).unwrap_or(&target);
            if !seen.insert(path.to_owned())
                || self.pkg.stored_name(path).is_some() && self.pkg.content_type(path) != Some(CT)
            {
                return Err(Error::corrupt("duplicate or mistyped table part"));
            }
            let bytes = self.current_part(path)?;
            budget.take(bytes.len())?;
            out.push(parse_table(
                &Elem::parse(&bytes, &self.limits)?,
                path.into(),
            )?);
        }
        if out.iter().any(|t| !ids.insert(t.id)) {
            return Err(Error::corrupt("duplicate table id"));
        }
        ensure_count(&list, out.len())?;
        Ok(out)
    }
    fn lookup_table(&self, i: usize, name: &str) -> Result<ExcelTable> {
        let key = super::names::fold(name);
        let mut found = None;
        for t in self.tables_on(i)? {
            if super::names::fold(&t.name) == key || super::names::fold(&t.display) == key {
                if found.is_some() {
                    return Err(Error::corrupt("ambiguous Excel table name"));
                }
                found = Some(t);
            }
        }
        found.ok_or_else(|| Error::not_found(format!("table '{name:.64}'")))
    }
    fn next_table_id(&self, name: &str) -> Result<u32> {
        let key = super::names::fold(name);
        if self
            .defined_names()?
            .iter()
            .any(|d| super::names::fold(&d.name) == key)
        {
            return Err(Error::invalid_input("table conflicts with a defined name"));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for p in self
            .pkg
            .part_names()
            .filter(|p| self.pkg.content_type(p) == Some(CT))
            .chain(
                self.pending
                    .paths()
                    .filter(|p| self.pkg.stored_name(p).is_none() && self.pending.is_table(p)),
            )
        {
            let root = Elem::parse(&self.current_part(p)?, &self.limits)?;
            let t = parse_table(&root, p.into())?;
            if !ids.insert(t.id) {
                return Err(Error::corrupt("duplicate Excel table id"));
            }
            let a = super::names::fold(&t.name);
            let b = super::names::fold(&t.display);
            if a == key || b == key {
                return Err(Error::invalid_input("table name already in use"));
            }
            if !names.insert(a.clone()) || a != b && !names.insert(b) {
                return Err(Error::corrupt("duplicate table name"));
            }
        }
        (1..u32::MAX)
            .find(|v| !ids.contains(v))
            .ok_or_else(|| Error::limit("max_parts"))
    }
    pub(super) fn check_table_name(&self, name: &str) -> Result<()> {
        let key = super::names::fold(name);
        for p in self
            .pkg
            .part_names()
            .filter(|p| self.pkg.content_type(p) == Some(CT))
            .chain(
                self.pending
                    .paths()
                    .filter(|p| self.pkg.stored_name(p).is_none() && self.pending.is_table(p)),
            )
        {
            let root = Elem::parse(&self.current_part(p)?, &self.limits)?;
            if ["name", "displayName"]
                .iter()
                .filter_map(|k| text(&root, k))
                .any(|s| super::names::fold(&s) == key)
            {
                return Err(Error::invalid_input("name conflicts with an Excel table"));
            }
        }
        Ok(())
    }
    fn check_style_name(&self, style: &TableStyle) -> Result<()> {
        for (base, n) in [
            ("TableStyleLight", 21),
            ("TableStyleMedium", 28),
            ("TableStyleDark", 11),
        ] {
            if let Some(v) = style
                .name
                .strip_prefix(base)
                .and_then(|s| s.parse::<u32>().ok())
                && (1..=n).contains(&v)
                && style.name == format!("{base}{v}")
            {
                return Ok(());
            }
        }
        if let Some(p) = &self.styles_part {
            let root = Elem::parse(&self.current_part(p)?, &self.limits)?;
            if root.child("tableStyles").is_some_and(|s| {
                s.all("tableStyle")
                    .any(|c| c.attr("name") == Some(&style.name))
            }) {
                return Ok(());
            }
        }
        Err(Error::invalid_input("unknown Excel table style"))
    }
}
impl Worksheet<'_> {
    /// Named Excel tables in worksheet order, including pending changes.
    pub fn excel_tables(&self) -> Result<Vec<ExcelTable>> {
        self.wb
            .tables_on(self.i)
            .map_err(|e| e.context(sheet_context(self.name)))
    }
    /// A named Excel table, as opposed to a range inferred from a heading.
    pub fn excel_table(&self, name: &str) -> Result<ExcelTable> {
        self.wb
            .lookup_table(self.i, name)
            .map_err(|e| e.context(sheet_context(self.name)))
    }
}
fn check_space(wb: &Workbook, i: usize, r: Range, own: Option<&str>) -> Result<()> {
    let shell = wb.shell_view(i)?;
    shell.guard("mergeCells")?;
    shell.guard("autoFilter")?;
    if let Some(f) = shell.elem("autoFilter", &wb.limits)?
        && overlap(extent(&f)?, r)
    {
        return Err(Error::unsupported("range overlaps a worksheet filter"));
    }
    if super::layout::merges(&shell, &wb.limits)?
        .iter()
        .any(|m| overlap(*m, r))
    {
        return Err(Error::unsupported("range overlaps merged cells"));
    }
    for other in wb.tables_on(i)? {
        if Some(other.part.as_str()) != own && overlap(other.range, r) {
            return Err(Error::unsupported("overlapping Excel tables"));
        }
    }
    Ok(())
}
fn style_xml(style: &TableStyle, prefix: &str, limits: &Limits) -> Result<Vec<u8>> {
    set_attrs(
        format!("<{prefix}tableStyleInfo/>").as_bytes(),
        0,
        &style.attrs(),
        limits,
    )
}
fn encoded(s: &str) -> String {
    escape_attr(&encode_ooxml_x(s)).into_owned()
}
impl WorksheetMut<'_> {
    /// Turn an existing range (text headings followed by data) into an Excel table.
    pub fn create_table(
        &mut self,
        range: impl IntoCellRange,
        options: TableOptions,
    ) -> Result<ExcelTable> {
        use std::fmt::Write;
        let r = self.range(range)?;
        let (a, b) = r;
        if a.row == b.row {
            return Err(Error::invalid_input("include at least one data row"));
        }
        let name = &options.name;
        super::defined::check_name(name)?;
        if name.contains('?') {
            return Err(Error::invalid_input("invalid Excel table name"));
        }
        let id = self.wb.next_table_id(name)?;
        if let Some(s) = &options.style {
            self.wb.check_style_name(s)?
        }
        check_space(self.wb, self.i, r, None)?;
        if let Some(reason) = self.wb.facts(self.i)?.merge_refused(r) {
            return Err(Error::unsupported(reason));
        }
        let mut titles = vec![None; usize::from(b.col - a.col) + 1];
        let mut unique = HashSet::new();
        let ws = Worksheet::new(self.wb, self.i)?;
        for cell in ws.table_cells() {
            let (c, f) = cell?;
            if c.at.row > a.row {
                break;
            }
            if c.at.row == a.row && (a.col..=b.col).contains(&c.at.col) {
                let CellValue::Text(v) = c.value else {
                    return Err(Error::invalid_input("table headings must be text"));
                };
                if f || v.trim().is_empty()
                    || v.encode_utf16().count() > 255
                    || !unique.insert(super::names::fold(&v))
                {
                    return Err(Error::invalid_input("invalid or duplicate table heading"));
                }
                titles[(c.at.col - a.col) as usize] = Some(v);
            }
        }
        let reference = range_text(r);
        let title = encoded(name);
        let mut xml = format!(
            r#"<table xmlns="{MAIN_NS}" id="{id}" name="{title}" displayName="{title}" ref="{reference}" totalsRowShown="0">"#
        );
        if options.filter {
            let _ = write!(xml, r#"<autoFilter ref="{reference}"/>"#);
        }
        let _ = write!(xml, r#"<tableColumns count="{}">"#, titles.len());
        for (j, v) in titles.into_iter().enumerate() {
            let v = v.ok_or_else(|| Error::invalid_input("missing table heading"))?;
            let _ = write!(
                xml,
                r#"<tableColumn id="{}" name="{}"/>"#,
                j + 1,
                encoded(&v)
            );
        }
        xml.push_str("</tableColumns>");
        let mut bytes = xml.into_bytes();
        let limits = &self.wb.limits;
        if let Some(s) = &options.style {
            bytes.extend(style_xml(s, "", limits)?)
        }
        bytes.extend(b"</table>");
        let (path, target) =
            self.wb
                .allocate_part(self.wb.worksheet_part(self.i)?, "../tables/table", ".xml")?;
        self.wb.check_part_size(&path, bytes.len())?;
        let t = parse_table(&Elem::parse(&bytes, limits)?, path.clone())?;
        let mut shell = self.wb.shell_view(self.i)?.into_owned();
        if shell.rels.items.len() >= limits.max_relationships {
            return Err(Error::limit("max_relationships"));
        }
        let [rid, _] = shell.fresh_rel_ids()?;
        let item = format!("<{}tablePart{}/>", shell.prefix, shell.rel_attr(&rid));
        super::layout::append_to_list(&mut shell, "tableParts", "tablePart", &item, limits)?;
        shell.add_rel(&rid, "table", target, false);
        self.wb.shells[self.i] = Some(shell);
        self.wb.pending.put(path, bytes, CT);
        self.wb.pending.tables.insert((self.i, t.id), r);
        Ok(t)
    }
    /// Update just the style of a table without rewriting the worksheet.
    pub fn set_table_style(&mut self, name: &str, style: TableStyle) -> Result<&mut Self> {
        let t = self.wb.lookup_table(self.i, name)?;
        if t.style.as_ref() == Some(&style) {
            return Ok(self);
        }
        self.wb.check_style_name(&style)?;
        self.wb.check_not_shared(self.i, &t.part)?;
        let src = self.wb.current_part(&t.part)?;
        let lim = &self.wb.limits;
        let root = Elem::parse(&src, lim)?;
        let data = if let Some(s) = root.child("tableStyleInfo") {
            set_attrs(&src, s.start, &style.attrs(), lim)?
        } else {
            insert_child(&src, &root, &style_xml(&style, root.prefix(), lim)?, |n| {
                n == "extLst"
            })
        };
        self.wb.check_part_size(&t.part, data.len())?;
        self.wb.pending.put(t.part, data, CT);
        Ok(self)
    }
}
