//! Defined names (§18.2.5), and the print area and print titles, which
//! Excel keeps as defined names.

use super::{Workbook, WorksheetMut, names, part_context};
use crate::model::span;
use crate::model::{CellRef, IntoCellRange, IntoColumns, IntoRows};
use crate::xml::tree::{Elem, insert_child, splice, without};
use crate::xml::{escape_attr, escape_text};
use crate::{Error, Result};

/// Elements after `<definedNames>` in `<workbook>` (CT_Workbook).
const AFTER: [&str; 10] = [
    "calcPr",
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "webPublishObjects",
    "extLst",
];

/// A name for a cell, range, constant or formula, from
/// [`Workbook::defined_names`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DefinedName {
    /// The name, such as `Kdv`. Excel's own names start with `_xlnm.`
    /// (`_xlnm.Print_Area`, for instance).
    pub name: String,
    /// What it stands for, without a leading `=`: `'Sheet1'!$A$1:$B$5`,
    /// `0.2`.
    pub formula: String,
    /// The sheet it is limited to; `None` when the whole workbook sees it.
    pub sheet: Option<String>,
    /// Whether Excel's Name Manager hides it.
    pub hidden: bool,
}

/// A sheet name as formulas write it: `'Ali''nin'`.
pub(super) fn quoted(sheet: &str) -> String {
    format!("'{}'", sheet.replace('\'', "''"))
}

/// Checks a name by Excel's rules.
pub(super) fn check_name(name: &str) -> Result<()> {
    let bad = |why: &str| {
        let shown: String = name.chars().take(64).collect();
        Err(Error::invalid_input(format!("name '{shown}': {why}")))
    };
    let Some(first) = name.chars().next() else {
        return bad("it is empty");
    };
    if name.encode_utf16().count() > 255 {
        return bad("it is longer than 255 characters");
    }
    if !(first.is_alphabetic() || matches!(first, '_' | '\\')) {
        return bad("it must start with a letter, an underscore or a backslash");
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\\' | '.' | '?'))
    {
        return bad("only letters, digits, underscores, periods, ? and \\ are allowed");
    }
    if name.to_ascii_lowercase().starts_with("_xlnm") {
        return bad("Excel reserves names that start with _xlnm");
    }
    // `KDV20` is a cell in Excel's grid, and so are R1C1 references.
    if name.parse::<CellRef>().is_ok() || is_r1c1(name) {
        return bad("it reads as a cell reference");
    }
    Ok(())
}

/// `R`, `C`, `R1`, `C5`, `R1C1`, `RC3`...
fn is_r1c1(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let rest = match upper.strip_prefix('R') {
        Some(r) => {
            let r = r.trim_start_matches(|c: char| c.is_ascii_digit());
            if r.is_empty() {
                return true;
            }
            r
        }
        None => &upper,
    };
    rest.strip_prefix('C').is_some_and(digits)
}

impl Workbook {
    fn book_elem(&self) -> Result<(Vec<u8>, Elem)> {
        let ctx = |e: Error| e.context(part_context(&self.book_part));
        let xml = self
            .pkg
            .part(&self.book_part)?
            .ok_or_else(|| ctx(Error::corrupt("the workbook part is missing")))?
            .into_owned();
        let root = Elem::parse(&xml, &self.limits).map_err(ctx)?;
        Ok((xml, root))
    }

    /// The names defined in the workbook, including Excel's own such as
    /// `_xlnm.Print_Area`.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the workbook part cannot be read.
    pub fn defined_names(&self) -> Result<Vec<DefinedName>> {
        let (_, root) = self.book_elem()?;
        let list = root.child("definedNames");
        Ok(list
            .iter()
            .flat_map(|l| l.all("definedName"))
            .map(|n| DefinedName {
                name: n.attr("name").unwrap_or_default().to_owned(),
                formula: n.text.trim().to_owned(),
                sheet: n
                    .num::<usize>("localSheetId")
                    .and_then(|i| self.sheets.get(i))
                    .map(|s| s.name.clone()),
                hidden: n.flag("hidden") == Some(true),
            })
            .collect())
    }

    /// Gives a cell, range, constant or formula a name the whole workbook
    /// can use, or changes what an existing name stands for.
    ///
    /// ```
    /// use xlsx_intact::Workbook;
    ///
    /// let mut wb = Workbook::new();
    /// wb.define_name("KdvOrani", "0.2")?;
    /// wb.define_name("Tutarlar", "Sheet1!$B$2:$B$10")?;
    /// wb.sheet_mut("Sheet1")?.set_formula("B11", "SUM(Tutarlar)*(1+KdvOrani)")?;
    /// assert_eq!(wb.defined_names()?[0].formula, "0.2");
    /// # Ok::<(), xlsx_intact::Error>(())
    /// ```
    ///
    /// Write references with `$`: relative ones move with the cell that uses
    /// the name. The change is made at once and
    /// [`discard_edits`](Self::discard_edits) does not undo it.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a name Excel would refuse (it must start with a
    /// letter, `_` or `\`, hold only letters, digits, `_`, `.`, `?` and `\`,
    /// and not read as a cell such as `KDV20`), or a bad formula as for
    /// [`WorksheetMut::set_formula`]; `Corrupt` when the workbook part
    /// cannot be read.
    pub fn define_name(&mut self, name: &str, formula: &str) -> Result<()> {
        check_name(name)?;
        self.check_table_name(name)?;
        self.put_name(name, None, Some(formula))
    }

    /// Removes a name the whole workbook sees. Formulas that use it show
    /// `#NAME?`.
    ///
    /// # Errors
    ///
    /// `NotFound` when there is no such name; `Corrupt` when the workbook
    /// part cannot be read.
    pub fn remove_name(&mut self, name: &str) -> Result<()> {
        self.put_name(name, None, None)
    }

    /// Sets or removes (`None`) a name of the workbook or of one sheet.
    fn put_name(&mut self, name: &str, sheet: Option<usize>, formula: Option<&str>) -> Result<()> {
        let formula = formula.map(|f| f.strip_prefix('=').unwrap_or(f));
        if let Some(f) = formula {
            super::sheet::check_formula(f).map_err(|e| e.context(format!("name '{name}'")))?;
        }
        let (xml, root) = self.book_elem()?;
        let list = root.child("definedNames");
        let folded = names::fold(name);
        let old = list.and_then(|l| {
            l.all("definedName").find(|n| {
                n.attr("name").is_some_and(|n| names::fold(n) == folded)
                    && n.num::<usize>("localSheetId") == sheet
            })
        });
        let p = root.prefix();
        let patched = match (old, formula) {
            (Some(n), Some(f)) => {
                let f = escape_text(f);
                if n.empty {
                    insert_child(&xml, n, f.as_bytes(), |_| false)
                } else {
                    splice(&xml, n.open_end, n.close_start, f.as_bytes())
                }
            }
            (Some(n), None) => match list {
                // An empty list is not valid.
                Some(l) if l.children.len() == 1 => without(&xml, &[l]),
                _ => without(&xml, &[n]),
            },
            (None, Some(f)) => {
                let local = sheet.map_or(String::new(), |i| format!(r#" localSheetId="{i}""#));
                let el = format!(
                    r#"<{p}definedName name="{}"{local}>{}</{p}definedName>"#,
                    escape_attr(name),
                    escape_text(f)
                );
                match list {
                    Some(l) => insert_child(&xml, l, el.as_bytes(), |_| false),
                    None => {
                        let el = format!("<{p}definedNames>{el}</{p}definedNames>");
                        insert_child(&xml, &root, el.as_bytes(), |n| AFTER.contains(&n))
                    }
                }
            }
            (None, None) => {
                return Err(Error::not_found(format!("no name '{name}' is defined")));
            }
        };
        // Cells that use the name hold results of its old meaning.
        let book = super::BookXml::parse(&patched, &self.limits)
            .map_err(|e| e.context(part_context(&self.book_part)))?;
        let patched = book.set_full_calc(&patched).unwrap_or(patched);
        self.pkg.set_part(&self.book_part, patched, None)
    }
}

impl WorksheetMut<'_> {
    /// Prints only this range. Replaces an earlier print area.
    ///
    /// The print area is a defined name of the workbook: it is set at once
    /// and [`Workbook::discard_edits`] does not undo it.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range; `Corrupt` when the workbook part
    /// cannot be read.
    pub fn set_print_area(&mut self, range: impl IntoCellRange) -> Result<&mut Self> {
        let (a, b) = self.range(range)?;
        let abs = |r: CellRef| format!("${}${}", CellRef::col_name(r.col), r.row + 1);
        let f = format!("{}!{}:{}", quoted(self.name()), abs(a), abs(b));
        self.put_local("_xlnm.Print_Area", Some(&f))
    }

    /// Prints the whole sheet again.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the workbook part cannot be read.
    pub fn clear_print_area(&mut self) -> Result<&mut Self> {
        self.put_local("_xlnm.Print_Area", None)
    }

    /// Repeats these rows at the top of every printed page, such as `"1"`
    /// or `"1:2"`. Replaces rows and columns repeated so far; as for
    /// [`set_print_area`](Self::set_print_area) it takes effect at once.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for bad rows; `Corrupt` when the workbook part cannot
    /// be read.
    pub fn repeat_rows(&mut self, rows: impl IntoRows) -> Result<&mut Self> {
        let (a, b) = span::rows(rows).map_err(|e| self.context(e))?;
        let f = format!("{}!${}:${}", quoted(self.name()), a + 1, b + 1);
        self.put_local("_xlnm.Print_Titles", Some(&f))
    }

    /// Repeats these rows at the top and these columns at the left of every
    /// printed page. See [`repeat_rows`](Self::repeat_rows).
    ///
    /// # Errors
    ///
    /// As for [`repeat_rows`](Self::repeat_rows).
    pub fn repeat_rows_and_columns(
        &mut self,
        rows: impl IntoRows,
        columns: impl IntoColumns,
    ) -> Result<&mut Self> {
        let (a, b) = span::rows(rows).map_err(|e| self.context(e))?;
        let (c, d) = span::columns(columns).map_err(|e| self.context(e))?;
        let s = quoted(self.name());
        let (c, d) = (CellRef::col_name(c), CellRef::col_name(d));
        let f = format!("{s}!${c}:${d},{s}!${}:${}", a + 1, b + 1);
        self.put_local("_xlnm.Print_Titles", Some(&f))
    }

    fn put_local(&mut self, name: &str, formula: Option<&str>) -> Result<&mut Self> {
        let i = self.i;
        match self.wb.put_name(name, Some(i), formula) {
            // Nothing to clear.
            Err(e) if formula.is_none() && matches!(e.kind(), crate::ErrorKind::NotFound(_)) => {}
            r => r.map_err(|e| self.context(e))?,
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn book(wb: &Workbook) -> String {
        String::from_utf8(
            wb.pkg
                .part("xl/workbook.xml")
                .unwrap()
                .unwrap()
                .into_owned(),
        )
        .unwrap()
    }

    #[test]
    fn name_rules() {
        for ok in [
            "Kdv",
            "_x",
            "\\a",
            "Şube.Toplamı",
            "a1b",
            "ABCD1",
            "Satır_1",
            "XFE1",
            "Rx",
        ] {
            check_name(ok).unwrap();
        }
        for bad in [
            "",
            "1a",
            "a b",
            "a-b",
            "A1",
            "kdv20",
            "R",
            "c",
            "R1C1",
            "rc5",
            "_xlnm.Print_Area",
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn names_are_added_changed_and_removed() {
        let mut wb = Workbook::new();
        let before = book(&wb);
        wb.define_name("Kdv", "=0.2").unwrap();
        wb.define_name("Liste", "Sheet1!$A$1:$A$3&\"<\"").unwrap();
        wb.define_name("KDV", "0.1").unwrap();
        let xml = book(&wb);
        assert!(
            xml.contains(r#"</sheets><definedNames><definedName name="Kdv">0.1</definedName><definedName name="Liste">Sheet1!$A$1:$A$3&amp;"&lt;"</definedName></definedNames><calcPr"#),
            "{xml}"
        );
        assert!(wb.define_name("Kdv", "SUM(").is_err());
        assert_eq!(wb.defined_names().unwrap().len(), 2);
        wb.remove_name("kdv").unwrap();
        assert!(matches!(
            wb.remove_name("kdv").unwrap_err().kind(),
            ErrorKind::NotFound(_)
        ));
        wb.remove_name("Liste").unwrap();
        assert_eq!(book(&wb).replace(r#" fullCalcOnLoad="1""#, ""), before);
    }

    #[test]
    fn print_names_belong_to_their_sheet() {
        let mut wb = Workbook::new();
        wb.add_sheet("Ali'nin").unwrap();
        wb.sheet_mut("Ali'nin")
            .unwrap()
            .set_print_area("C9:A1")
            .unwrap()
            .repeat_rows("1:2")
            .unwrap();
        wb.sheet_mut("Sheet1")
            .unwrap()
            .repeat_rows_and_columns("1", "A:B")
            .unwrap()
            .clear_print_area()
            .unwrap();
        let wb = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
        let names: Vec<_> = wb
            .defined_names()
            .unwrap()
            .into_iter()
            .map(|n| (n.name, n.formula, n.sheet.unwrap()))
            .collect();
        let n = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            names,
            [
                n("_xlnm.Print_Area", "'Ali''nin'!$A$1:$C$9", "Ali'nin"),
                n("_xlnm.Print_Titles", "'Ali''nin'!$1:$2", "Ali'nin"),
                n(
                    "_xlnm.Print_Titles",
                    "'Sheet1'!$A:$B,'Sheet1'!$1:$1",
                    "Sheet1"
                ),
            ]
        );
    }
}
