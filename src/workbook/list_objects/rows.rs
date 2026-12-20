//! Validate a whole row before touching the workbook.
use super::*;
use crate::sheet::{CellEdit, DATE1904_OFFSET};
use crate::{Cell, tr};

type Cells = BTreeMap<CellRef, (Cell, bool)>;
struct RowPlan {
    row: u32,
    writes: BTreeMap<CellRef, CellEdit>,
    extension: Option<(Range, Vec<u8>)>,
    hide: Option<bool>,
}
fn occupied(c: &(Cell, bool)) -> bool {
    c.1 || c.0.value != CellValue::Empty
}
fn equal(a: &CellValue, b: &CellValue) -> bool {
    use CellValue::{DateTime, Number, Text};
    match (a, b) {
        (Text(x), Text(y)) => tr::fold(x) == tr::fold(y),
        (DateTime(x) | Number(x), DateTime(y) | Number(y)) => x == y,
        _ => a == b,
    }
}
fn include(filter: &Elem, t: &ExcelTable, values: &BTreeMap<u16, CellValue>) -> Result<bool> {
    let unsupported = || Error::unsupported("cannot evaluate this table filter");
    let [fc] = filter.children.as_slice() else {
        return Err(unsupported());
    };
    let [group] = fc.children.as_slice() else {
        return Err(unsupported());
    };
    let [criterion] = group.children.as_slice() else {
        return Err(unsupported());
    };
    if fc.local() != "filterColumn"
        || group.local() != "customFilters"
        || criterion.local() != "customFilter"
    {
        return Err(unsupported());
    }
    let col = t
        .range
        .0
        .col
        .checked_add(fc.num::<u16>("colId").ok_or_else(unsupported)?)
        .ok_or_else(unsupported)?;
    let Some(CellValue::Number(x)) = values.get(&col) else {
        return Err(unsupported());
    };
    let y = criterion
        .num::<f64>("val")
        .filter(|x| x.is_finite())
        .ok_or_else(unsupported)?;
    Ok(match criterion.attr("operator").unwrap_or("equal") {
        "equal" => *x == y,
        "notEqual" => *x != y,
        "lessThan" => *x < y,
        "lessThanOrEqual" => *x <= y,
        "greaterThan" => *x > y,
        "greaterThanOrEqual" => *x >= y,
        _ => return Err(unsupported()),
    })
}
fn safe_calculation(t: &ExcelTable, f: &str) -> bool {
    // Structured current-row references are invariant when copied down.
    let mut rest = f;
    let mut reference = false;
    while !rest.is_empty() {
        if let Some(s) = rest
            .strip_prefix(&t.display)
            .and_then(|s| s.strip_prefix("[[#This Row],["))
        {
            let Some((column, tail)) = s.split_once("]]") else {
                return false;
            };
            if !t.columns.iter().any(|c| c.name == column) {
                return false;
            }
            reference = true;
            rest = tail;
        } else if rest.as_bytes()[0].is_ascii_digit() || b" +-*/.()^%".contains(&rest.as_bytes()[0])
        {
            rest = &rest[1..];
        } else {
            return false;
        }
    }
    reference
}

impl ExcelTable {
    fn plan(
        &self,
        ws: &Worksheet<'_>,
        fields: &[(&str, CellValue)],
        key: Option<(&str, CellValue)>,
    ) -> Result<RowPlan> {
        let wb = ws.wb;
        let (a, b) = self.range;
        let limits = &wb.limits;
        let source = wb.current_part(&self.part)?;
        let root = Elem::parse(&source, limits)?;
        if self.headers != 1
            || root.attr("tableType").is_some_and(|s| s != "worksheet")
            || root.flag("insertRow").unwrap_or(false)
            || root.child("sortState").is_some()
            || root.child("extLst").is_some()
            || self.state == FilterState::Unknown
        {
            return Err(Error::unsupported(
                "table requires a specialized row editor",
            ));
        }
        if let Some((first, last)) = self.filter
            && (first != a || last.col != b.col || last.row != b.row - self.totals)
        {
            return Err(Error::unsupported("unexpected filter range"));
        }
        let mut values = BTreeMap::new();
        for (title, v) in fields {
            let col = self.col(title)?;
            if self.columns[(col - a.col) as usize].formula.is_some() {
                return Err(Error::unsupported("cannot overwrite a calculated column"));
            }
            if values.insert(col, v.clone()).is_some() {
                return Err(Error::invalid_input("duplicate table field"));
            }
        }
        let key = if let Some((k, v)) = key {
            let col = self.col(k)?;
            if v == CellValue::Empty
                || matches!(&v,CellValue::Text(s) if tr::fold(s).is_empty())
                || values.get(&col).is_some_and(|old| *old != v)
            {
                return Err(Error::invalid_input("empty or conflicting key"));
            }
            if self.columns[(col - a.col) as usize].formula.is_some() {
                return Err(Error::unsupported("calculated key column"));
            }
            Some((col, v))
        } else {
            None
        };
        let mut seen = None;
        let last_data = b.row - self.totals;
        let mut heading_count = 0;
        let mut calculated = vec![0u32; self.columns.len()];
        let mut cells = Cells::new();
        let mut side = false;
        let mut budget = crate::limits::Budget::new(limits);
        for item in ws.table_cells() {
            let item = item?;
            let c = &item.0;
            let p = c.at;
            if !(a.col..=b.col).contains(&p.col) {
                if (last_data + 1..=b.row + 1).contains(&p.row) && occupied(&item) {
                    side = true
                }
                continue;
            }
            let spec = &self.columns[(p.col - a.col) as usize];
            if p.row == a.row {
                if item.1 || !matches!(&c.value,CellValue::Text(s) if *s==spec.name) {
                    return Err(Error::corrupt("table column and heading disagree"));
                }
                heading_count += 1;
            }
            if p.row > a.row && p.row <= last_data {
                if let Some((col, k)) = &key
                    && *col == p.col
                {
                    if item.1 {
                        return Err(Error::unsupported("formula in key column"));
                    }
                    if equal(&c.value, k) && seen.replace(p.row).is_some() {
                        return Err(Error::invalid_input("duplicate key in table"));
                    }
                }
                if let Some(f) = &spec.formula {
                    if c.formula.as_deref() != Some(f.as_str()) {
                        return Err(Error::unsupported("exception in calculated column"));
                    }
                    calculated[usize::from(p.col - a.col)] += 1;
                }
            }
            if (last_data..=b.row + 1).contains(&p.row) {
                budget.take(std::mem::size_of::<Cell>())?;
                if let CellValue::Text(s) = &c.value {
                    budget.take(s.len())?
                }
                cells.insert(p, item);
            }
        }
        if heading_count != self.columns.len() {
            return Err(Error::corrupt("incomplete table header"));
        }
        if self
            .columns
            .iter()
            .zip(calculated)
            .any(|(spec, n)| spec.formula.is_some() && n != last_data - a.row)
        {
            return Err(Error::unsupported("incomplete calculated column"));
        }
        if let Some(row) = seen {
            if self.state == FilterState::Active {
                return Err(Error::unsupported(
                    "update would require reapplying a filter",
                ));
            }
            let mut writes = BTreeMap::new();
            for c in ws.table_cells() {
                let (c, formula) = c?;
                if c.at.row == row
                    && let Some(v) = values.remove(&c.at.col)
                {
                    if c.value == v {
                        continue;
                    }
                    if formula {
                        return Err(Error::unsupported("cannot overwrite a formula"));
                    }
                    writes.insert(
                        c.at,
                        CellEdit::Set {
                            value: v,
                            style: Some(c.style),
                        },
                    );
                }
            }
            for (col, value) in values {
                writes.insert(
                    CellRef::new(row, col)?,
                    CellEdit::Set { value, style: None },
                );
            }
            return Ok(RowPlan {
                row,
                writes,
                extension: None,
                hide: None,
            });
        }
        if let Some((col, v)) = key {
            values.insert(col, v);
        }
        if !values.values().any(|v| *v != CellValue::Empty) {
            return Err(Error::invalid_input("empty table row"));
        }
        let row = last_data + 1;
        let end = CellRef::new(b.row + 1, b.col)
            .map_err(|_| Error::unsupported("table reaches the last row"))?;
        let range = (a, end);
        check_space(wb, ws.i, range, Some(&self.part))?;
        wb.check_not_shared(ws.i, &self.part)?;
        let mut writes = BTreeMap::new();
        let hide = if self.state == FilterState::Active {
            let filter = root
                .child("autoFilter")
                .ok_or_else(|| Error::corrupt("missing filter"))?;
            if side
                || ws
                    .row_properties()?
                    .iter()
                    .any(|p| p.row == row && p.hidden)
                || wb.tables_on(ws.i)?.len() != 1
                || wb.shell_view(ws.i)?.raw("autoFilter").is_some()
            {
                return Err(Error::unsupported("filter could affect unrelated rows"));
            }
            Some(!include(filter, self, &values)?)
        } else {
            None
        };
        if self.totals == 1 {
            let area = (CellRef::new(row, a.col)?, end);
            if ws
                .comments()?
                .iter()
                .any(|(at, _)| overlap((*at, *at), area))
                || ws.hyperlinks()?.iter().any(|(r, _)| overlap(*r, area))
            {
                return Err(Error::unsupported(
                    "cannot move a total with links or comments",
                ));
            }
        }
        for col in a.col..=b.col {
            let p = CellRef::new(row, col)?;
            let dest = CellRef::new(end.row, col)?;
            let spec = &self.columns[(col - a.col) as usize];
            let target = cells.get(&dest);
            if target.is_some_and(occupied) {
                return Err(Error::unsupported("table extension would overwrite data")
                    .context(format!("cell {dest}")));
            }
            let previous = cells
                .get(&CellRef::new(last_data, col)?)
                .filter(|_| last_data > a.row);
            let style = target
                .map(|c| c.0.style)
                .filter(|s| *s != 0)
                .or_else(|| previous.map(|c| c.0.style));
            if self.totals == 1
                && let Some((total, has_f)) = cells.get(&p)
            {
                let fmt = Some(total.style);
                let edit = if *has_f {
                    let f = total.formula.as_deref().unwrap_or("");
                    let op = match spec.totals_function.as_deref() {
                        Some("sum") => 109,
                        Some("average") => 101,
                        Some("count") => 103,
                        Some("countNums") => 102,
                        Some("max") => 104,
                        Some("min") => 105,
                        Some("stdDev") => 107,
                        Some("var") => 110,
                        _ => return Err(Error::unsupported("custom totals formula")),
                    };
                    if f != format!("SUBTOTAL({op},{}[{}])", self.display, spec.name) {
                        return Err(Error::unsupported("total depends on relative references"));
                    }
                    CellEdit::Formula {
                        text: f.into(),
                        style: fmt,
                    }
                } else {
                    CellEdit::Set {
                        value: total.value.clone(),
                        style: fmt,
                    }
                };
                writes.insert(dest, edit);
            }
            if let Some(f) = &spec.formula {
                if !safe_calculation(self, f) || previous.is_none() {
                    return Err(Error::unsupported("formula needs translation"));
                }
                writes.insert(
                    p,
                    CellEdit::Formula {
                        text: f.clone(),
                        style,
                    },
                );
            } else if let Some(value) = values.remove(&col) {
                writes.insert(p, CellEdit::Set { value, style });
            } else if self.totals == 1 || style.is_some() {
                writes.insert(
                    p,
                    CellEdit::Set {
                        value: CellValue::Empty,
                        style: Some(style.unwrap_or(0)),
                    },
                );
            }
        }
        let mut data = source.into_owned();
        if let Some(f) = root.child("autoFilter") {
            let area = (a, CellRef::new(row, b.col)?);
            data = set_attrs(&data, f.start, &[("ref", Some(range_text(area)))], limits)?;
        }
        data = set_attrs(
            &data,
            root.start,
            &[("ref", Some(range_text(range)))],
            limits,
        )?;
        wb.check_part_size(&self.part, data.len())?;
        Ok(RowPlan {
            row,
            writes,
            extension: Some((range, data)),
            hide,
        })
    }
}
impl WorksheetMut<'_> {
    /// Extend a named table by one row. The destination must be free across
    /// the entire table width. No worksheet rows are shifted.
    pub fn append_table_row(&mut self, name: &str, fields: &[(&str, CellValue)]) -> Result<Upsert> {
        self.change_table_row(name, fields, None)
    }
    /// Update one matching data row, or append if the key is absent.
    pub fn upsert_table_by(
        &mut self,
        name: &str,
        key_col: &str,
        key: impl Into<CellValue>,
        fields: &[(&str, CellValue)],
    ) -> Result<Upsert> {
        self.change_table_row(name, fields, Some((key_col, key.into())))
    }
    fn change_table_row(
        &mut self,
        name: &str,
        fields: &[(&str, CellValue)],
        key: Option<(&str, CellValue)>,
    ) -> Result<Upsert> {
        let ws = Worksheet::new(self.wb, self.i)?;
        let table = ws.excel_table(name)?;
        let plan = table.plan(&ws, fields, key).map_err(|e| {
            e.context(format!("table '{name:.64}'"))
                .context(sheet_context(self.name()))
        })?;
        self.commit_table_plan(table, plan)
    }
    /// Append many rows to a simple table in one atomic operation.
    /// Each row supplies values in the same order as `columns`.
    /// Returns the first and last inserted worksheet rows (zero-based).
    /// For totals, calculated columns or active filters use `append_table_row`.
    pub fn append_table_rows(
        &mut self,
        name: &str,
        columns: &[&str],
        rows: &[impl AsRef<[CellValue]>],
    ) -> Result<(u32, u32)> {
        let first = rows
            .first()
            .ok_or_else(|| Error::invalid_input("no data rows"))?;
        let ws = Worksheet::new(self.wb, self.i)?;
        let t = ws.excel_table(name)?;
        if t.totals != 0
            || t.columns.iter().any(|c| c.formula.is_some())
            || !matches!(t.state, FilterState::Off | FilterState::Buttons)
        {
            return Err(Error::unsupported(
                "use single row append for complex tables",
            ));
        }
        let (a, b) = t.range;
        let count = u32::try_from(rows.len()).map_err(|_| Error::invalid_input("too many rows"))?;
        let end = CellRef::new(
            b.row
                .checked_add(count)
                .ok_or_else(|| Error::invalid_input("too many rows"))?,
            b.col,
        )?;
        let indices = columns
            .iter()
            .map(|k| t.col(k))
            .collect::<Result<Vec<_>>>()?;
        let supplied: std::collections::HashSet<_> = indices.iter().copied().collect();
        if supplied.len() != indices.len() {
            return Err(Error::invalid_input("duplicate table field"));
        }
        if rows.iter().any(|r| {
            r.as_ref().len() != columns.len() || r.as_ref().iter().all(|v| *v == CellValue::Empty)
        }) {
            return Err(Error::invalid_input("empty row or wrong field count"));
        }
        let fields = columns
            .iter()
            .copied()
            .zip(first.as_ref().iter().cloned())
            .collect::<Vec<_>>();
        let mut plan = t.plan(&ws, &fields, None)?;
        if count > 1 {
            check_space(self.wb, self.i, (a, end), Some(&t.part))?;
            let mut explicit = BTreeMap::new();
            let mut budget = crate::limits::Budget::new(&self.wb.limits);
            for item in ws.table_cells() {
                let cell = item?;
                let p = cell.0.at;
                if (b.row + 2..=end.row).contains(&p.row) && (a.col..=b.col).contains(&p.col) {
                    if occupied(&cell) {
                        return Err(Error::unsupported("table extension would overwrite data")
                            .context(format!("cell {p}")));
                    }
                    if cell.0.style != 0 {
                        budget.take(32)?;
                        explicit.insert(p, cell.0.style);
                    }
                }
            }
            let mut styles = BTreeMap::new();
            for (p, edit) in &plan.writes {
                if let CellEdit::Set {
                    style: Some(xf), ..
                } = edit
                    && *xf != 0
                {
                    styles.insert(p.col, *xf);
                }
            }
            for (j, r) in rows.iter().enumerate().skip(1) {
                let row = b.row + 1 + j as u32;
                for (&col, value) in indices.iter().zip(r.as_ref()) {
                    let at = CellRef { row, col };
                    let style = explicit.get(&at).or_else(|| styles.get(&col)).copied();
                    budget.take(std::mem::size_of::<CellEdit>())?;
                    if let CellValue::Text(s) = value {
                        budget.take(s.len())?
                    }
                    plan.writes.insert(
                        at,
                        CellEdit::Set {
                            value: value.clone(),
                            style,
                        },
                    );
                }
                for (&col, &xf) in &styles {
                    let at = CellRef { row, col };
                    if !explicit.contains_key(&at) && !supplied.contains(&col) {
                        budget.take(std::mem::size_of::<CellEdit>())?;
                        plan.writes.insert(at, CellEdit::Style(xf));
                    }
                }
            }
            let lim = &self.wb.limits;
            let mut data = self.wb.current_part(&t.part)?.into_owned();
            let root = Elem::parse(&data, lim)?;
            let attrs = [("ref", Some(range_text((a, end))))];
            if let Some(f) = root.child("autoFilter") {
                data = set_attrs(&data, f.start, &attrs, lim)?;
            }
            data = set_attrs(&data, root.start, &attrs, lim)?;
            self.wb.check_part_size(&t.part, data.len())?;
            plan.extension = Some(((a, end), data));
        }
        self.commit_table_plan(t, plan)?;
        Ok((b.row + 1, end.row))
    }

    fn commit_table_plan(&mut self, table: ExcelTable, plan: RowPlan) -> Result<Upsert> {
        let RowPlan {
            row,
            mut writes,
            extension,
            hide,
        } = plan;
        if let Some(((_, b), _)) = &extension {
            let start = CellRef::new(table.range.1.row + 1, table.range.0.col)?;
            if let Some(why) = self.wb.facts(self.i)?.merge_refused((start, *b)) {
                return Err(Error::unsupported(why));
            }
        }
        for (&at, edit) in &writes {
            let style = match edit {
                CellEdit::Set { value, style } => {
                    self.check_set(at, value)?;
                    *style
                }
                CellEdit::Formula { text, style } => {
                    super::super::sheet::check_formula(text)?;
                    self.check_set(at, &CellValue::Number(0.))?;
                    *style
                }
                CellEdit::Style(xf) => Some(*xf),
                _ => return Err(Error::corrupt("invalid table edit")),
            };
            if let Some(xf) = style {
                self.check_style_id(at, xf)?
            }
        }
        if hide.is_some() {
            self.wb.shell(self.i)?;
        }
        let date1904 = self.wb.date1904;
        let styles = self.wb.styles_mut()?;
        for e in writes.values_mut() {
            if let CellEdit::Set {
                value: CellValue::DateTime(n),
                style,
            } = e
            {
                if date1904 {
                    *n -= DATE1904_OFFSET
                }
                let xf = style.unwrap_or(0);
                if !styles.is_date(xf) {
                    *style = Some(styles.with_num_fmt(xf, "yyyy-mm-dd"))
                }
            }
        }
        if let Some(hidden) = hide
            && let Some(s) = &mut self.wb.shells[self.i]
        {
            s.row_mut(row).hidden = Some(hidden)
        }
        let created = extension.is_some();
        if let Some((range, data)) = extension {
            self.wb.pending.tables.insert((self.i, table.id), range);
            self.wb.pending.put(table.part, data, CT);
        }
        let changed = writes.keys().copied().collect();
        self.wb.edits[self.i].append(&mut writes);
        Ok(Upsert {
            row,
            created,
            changed,
        })
    }
}
