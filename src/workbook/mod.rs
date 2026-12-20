//! The public API: [`Workbook`], [`Worksheet`] and [`WorksheetMut`].
//!
//! Loading is lazy: opening reads the package directory, the workbook part
//! and its relationships; shared strings and styles are parsed the first time
//! they are needed, and worksheets are streamed each time they are read.
//! Edits are collected per sheet and applied by [`Workbook::save`] (or
//! [`Workbook::to_bytes`]) as one cell-level patch per sheet; every part that
//! was not edited is copied byte for byte, compressed bytes included.

mod book_xml;
mod chart;
mod defined;
pub use chart::{BarShape, Chart, ChartInfo, ChartKind, ChartSeries, Grouping, SeriesInfo};
mod drawing;
mod facts;
pub use drawing::{Anchor, DrawingInfo, Shape, ShapeKind};
mod layout;
mod links;
mod list_objects;
mod names;
mod pending;
pub use list_objects::{ExcelTable, ExcelTableColumn, FilterState, TableOptions, TableStyle};
mod rows;
mod rules;
mod sheet;
mod sparkline;
pub use sparkline::{EmptyCells, SparklineGroup, SparklineInfo, SparklineKind};
mod theme;
pub use theme::ThemePalette;

pub use defined::DefinedName;
pub use layout::{
    ColumnProperties, Margins, Orientation, PageSetup, Paper, RowProperties, SheetProtection,
};
pub use links::{Comment, Link};
pub(crate) use names::fold as fold_case;
pub use rules::{
    Accept, Compare, ConditionalFormat, ConditionalFormatInfo, IconSet, OnInvalid, Operand,
    Validation,
};
pub use sheet::{Worksheet, WorksheetMut};

use crate::model::{CellRef, SharedStrings, Style, Styles};
use crate::package::{Package, Relationship};
use crate::sheet::shell::{PartEdit, Shell};
use crate::sheet::{CellEdit, apply, empty_sheet_xml};
use crate::{Error, Limits, Result};
use book_xml::{BookXml, REL_NS};
use facts::SheetFacts;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const OFFICE_DOCUMENT_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const WORKSHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const STYLES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const SST_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const WORKBOOK_CT: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml";
const WORKSHEET_CT: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";
const STYLES_CT: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
const SST_CT: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml";
const CALC_CHAIN_CT: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.calcChain+xml";
const COMMENTS_CT: &str =
    "application/vnd.openxmlformats-officedocument.spreadsheetml.comments+xml";
const VML_CT: &str = "application/vnd.openxmlformats-officedocument.vmlDrawing";
const VBA_CT: &str = "application/vnd.ms-office.vbaProject";

/// Whether relationship type `t` is `kind` in the transitional or the strict
/// namespace (both end in `/kind`).
fn rel_is(t: &str, kind: &str) -> bool {
    t.rsplit_once('/').is_some_and(|(ns, k)| {
        matches!(
            ns,
            REL_NS | "http://purl.oclc.org/ooxml/officeDocument/relationships"
        ) && k == kind
    })
}

fn part_context(name: &str) -> String {
    format!("part '{name}'")
}

fn sheet_context(name: &str) -> String {
    format!("Sheet '{name}'")
}

/// What a `<sheet>` entry points at.
#[derive(Debug)]
enum SheetKind {
    /// A worksheet part.
    Worksheet(String),
    /// The relationship points to a missing worksheet.
    MissingPart,
    /// A chartsheet, dialog sheet, macro sheet or other non-worksheet.
    Other(String),
    /// The relationship id names no relationship.
    Missing(String),
}

#[derive(Debug)]
struct SheetInfo {
    name: String,
    kind: SheetKind,
}

/// An Excel workbook (`.xlsx`, `.xlsm`) opened from a file or bytes, or
/// created with [`Workbook::new`].
///
/// Reading goes through [`sheet`](Self::sheet); edits through
/// [`sheet_mut`](Self::sheet_mut) and [`add_sheet`](Self::add_sheet) are kept
/// in memory until [`save`](Self::save), [`save_as`](Self::save_as) or
/// [`to_bytes`](Self::to_bytes). Saving rewrites only the parts that changed:
/// edited worksheets, shared strings (including reference counts), styles,
/// the workbook, relationships and content types as needed.
/// Everything else (VBA projects, charts, pivot tables, features this crate
/// does not know) is copied byte for byte.
///
/// When any cell is edited, the calculation chain (`xl/calcChain.xml`, an
/// optional cache) is dropped so it cannot point at stale formulas, and
/// `fullCalcOnLoad` is set so Excel recalculates every formula on open:
/// formulas that depend on edited cells then show current results (this
/// crate does not calculate formulas). A workbook set to manual
/// calculation (`calcMode="manual"`) is the exception: Excel then shows the
/// old results until the user recalculates (F9).
///
/// Its `Debug` output is a summary (path, sheets, what is pending), never
/// the file's contents.
pub struct Workbook {
    pkg: Package,
    pending: pending::Pending,
    limits: Limits,
    path: Option<PathBuf>,
    /// Name of the workbook part, usually `xl/workbook.xml`.
    book_part: String,
    sheets: Vec<SheetInfo>,
    /// The workbook uses the 1904 date system.
    date1904: bool,
    /// Pending edits, one map per entry of `sheets`.
    edits: Vec<BTreeMap<CellRef, CellEdit>>,
    /// Sheet-level edits (columns, merges, comments and so on) per sheet,
    /// loaded on the first such edit and dropped when the sheet is written.
    shells: Vec<Option<Shell>>,
    /// What edit checks know of each stored sheet, gathered on first need
    /// and dropped when the sheet is written.
    facts: Vec<Option<SheetFacts>>,
    sst_part: Option<String>,
    sst: OnceLock<SharedStrings>,
    styles_part: Option<String>,
    styles: OnceLock<Styles>,
    theme_part: Option<String>,
    /// The theme's scheme colors, read on first need; `None` when the
    /// workbook has no readable theme.
    theme: OnceLock<Option<[Option<crate::Rgb>; 12]>>,
}

impl std::fmt::Debug for Workbook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let edited: Vec<&str> = self
            .sheets
            .iter()
            .enumerate()
            .filter(|(i, _)| self.is_edited(*i))
            .map(|(_, s)| s.name.as_str())
            .collect();
        f.debug_struct("Workbook")
            .field("path", &self.path)
            .field("sheets", &self.sheet_names())
            .field("date1904", &self.date1904)
            .field("edited_sheets", &edited)
            .field(
                "shared_strings_dirty",
                &self.sst.get().is_some_and(SharedStrings::is_dirty),
            )
            .field(
                "styles_dirty",
                &self.styles.get().is_some_and(Styles::is_dirty),
            )
            .finish_non_exhaustive()
    }
}

impl Default for Workbook {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbook {
    /// Opens a workbook file with the default [`Limits`].
    ///
    /// # Errors
    ///
    /// `Io` or `Locked` when the file cannot be read; `Corrupt`,
    /// `LimitExceeded` or `Unsupported` when it is not a readable workbook.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, Limits::default())
    }

    /// Opens a workbook file with the given [`Limits`].
    ///
    /// # Errors
    ///
    /// As for [`open`](Self::open).
    pub fn open_with(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let path = path.as_ref();
        let pkg = Package::open(path, limits.clone())?;
        Self::load(pkg, limits, Some(path.to_path_buf()))
            .map_err(|e| e.context(format!("file '{}'", path.display())))
    }

    /// Reads a workbook from the bytes of a file, with the default
    /// [`Limits`]. [`save`](Self::save) needs a path; use
    /// [`save_as`](Self::save_as) or [`to_bytes`](Self::to_bytes).
    ///
    /// # Errors
    ///
    /// `Corrupt`, `LimitExceeded` or `Unsupported` when the bytes are not a
    /// readable workbook.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::from_bytes_with(bytes, Limits::default())
    }

    /// Reads a workbook from the bytes of a file, with the given [`Limits`].
    ///
    /// # Errors
    ///
    /// As for [`from_bytes`](Self::from_bytes).
    pub fn from_bytes_with(bytes: Vec<u8>, limits: Limits) -> Result<Self> {
        let pkg = Package::from_bytes(bytes, limits.clone())?;
        Self::load(pkg, limits, None)
    }

    /// Creates a workbook with one empty sheet named `Sheet1`.
    #[must_use]
    pub fn new() -> Self {
        Self::build_new().expect("the built-in workbook parts are valid")
    }

    fn build_new() -> Result<Self> {
        let mut pkg = Package::new_empty();
        let rel = |id: &str, rel_type: &str, target: &str| Relationship {
            id: id.to_owned(),
            rel_type: rel_type.to_owned(),
            target: target.to_owned(),
            external: false,
        };
        let mut root = crate::package::Relationships::default();
        root.items
            .push(rel("rId1", OFFICE_DOCUMENT_REL, "xl/workbook.xml"));
        pkg.set_rels("", &root)?;
        let book = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{REL_NS}\">\
             <bookViews><workbookView/></bookViews>\
             <sheets><sheet name=\"Sheet1\" sheetId=\"1\" r:id=\"rId1\"/></sheets>\
             <calcPr calcId=\"191029\"/></workbook>"
        );
        pkg.set_part("xl/workbook.xml", book.into_bytes(), Some(WORKBOOK_CT))?;
        let mut rels = crate::package::Relationships::default();
        rels.items
            .push(rel("rId1", WORKSHEET_REL, "worksheets/sheet1.xml"));
        rels.items.push(rel("rId2", STYLES_REL, "styles.xml"));
        pkg.set_rels("xl/workbook.xml", &rels)?;
        pkg.set_part(
            "xl/worksheets/sheet1.xml",
            empty_sheet_xml(),
            Some(WORKSHEET_CT),
        )?;
        pkg.set_part(
            "xl/styles.xml",
            Styles::new_default().to_xml(),
            Some(STYLES_CT),
        )?;
        Self::load(pkg, Limits::default(), None)
    }

    fn load(pkg: Package, limits: Limits, path: Option<PathBuf>) -> Result<Self> {
        let root = pkg.rels("")?;
        let office = root
            .items
            .iter()
            .find(|r| !r.external && rel_is(&r.rel_type, "officeDocument"))
            .ok_or_else(|| {
                Error::corrupt("no officeDocument relationship: not a workbook")
                    .context(part_context("_rels/.rels"))
            })?;
        let book_part = pkg.checked_target("", &office.target)?;
        let mut book = Self::read_book(&pkg, &book_part, &limits)?;
        let rels = pkg.rels(&book_part)?;
        let find_part = |kind: &str| {
            rels.items
                .iter()
                .find(|r| !r.external && rel_is(&r.rel_type, kind))
                .map(|r| pkg.checked_target(&book_part, &r.target))
                .transpose()
        };
        let sst_part = find_part("sharedStrings")?;
        let styles_part = find_part("styles")?;
        let theme_part = find_part("theme")?;
        let mut by_id = HashMap::new();
        for rel in &rels.items {
            if by_id.insert(&rel.id, rel).is_some() {
                return Err(Error::corrupt("duplicate workbook relationship id"));
            }
        }
        let mut used_ids = HashSet::new();
        let mut targets = HashSet::new();
        let mut sheets = Vec::with_capacity(book.sheets.len());
        for d in book.sheets.drain(..) {
            if !used_ids.insert(d.rid.clone()) {
                return Err(Error::corrupt("two sheets use the same relationship"));
            }
            let kind = match by_id.get(&d.rid) {
                Some(r) if !r.external && rel_is(&r.rel_type, "worksheet") => {
                    let target = pkg.checked_target(&book_part, &r.target)?;
                    match pkg.stored_name(&target) {
                        Some(name) if !targets.insert(name) => {
                            return Err(Error::corrupt("two sheets refer to the same worksheet")
                                .context(part_context(name)));
                        }
                        Some(name) => SheetKind::Worksheet(name.to_owned()),
                        None => SheetKind::MissingPart,
                    }
                }
                Some(r) => {
                    SheetKind::Other(r.rel_type.rsplit('/').next().unwrap_or_default().to_owned())
                }
                None => SheetKind::Missing(d.rid),
            };
            sheets.push(SheetInfo { name: d.name, kind });
        }
        Ok(Workbook {
            edits: sheets.iter().map(|_| BTreeMap::new()).collect(),
            shells: sheets.iter().map(|_| None).collect(),
            facts: sheets.iter().map(|_| None).collect(),
            pkg,
            pending: pending::Pending::default(),
            limits,
            path,
            book_part,
            sheets,
            date1904: book.date1904,
            sst_part,
            sst: OnceLock::new(),
            styles_part,
            styles: OnceLock::new(),
            theme_part,
            theme: OnceLock::new(),
        })
    }

    fn read_book(pkg: &Package, book_part: &str, limits: &Limits) -> Result<BookXml> {
        let ctx = || part_context(book_part);
        let xml = pkg
            .part(book_part)?
            .ok_or_else(|| Error::corrupt("the workbook part is missing").context(ctx()))?;
        BookXml::parse(&xml, limits).map_err(|e| e.context(ctx()))
    }

    /// The sheet names in workbook order, including chartsheets and other
    /// sheets that [`sheet`](Self::sheet) cannot read.
    #[must_use]
    pub fn sheet_names(&self) -> Vec<String> {
        self.sheets.iter().map(|s| s.name.clone()).collect()
    }

    /// Whether the workbook carries a VBA project (`xl/vbaProject.bin`). The
    /// project is kept byte for byte; this crate neither runs nor edits it.
    #[must_use]
    pub fn has_vba(&self) -> bool {
        self.pkg.part_names().any(|n| {
            n.eq_ignore_ascii_case("xl/vbaProject.bin") || self.pkg.content_type(n) == Some(VBA_CT)
        })
    }

    /// Whether the workbook uses the 1904 date system (`date1904`, set by
    /// old Mac versions of Excel), where stored serials count days from
    /// 1904-01-01. The API hides the difference: [`CellValue::DateTime`]
    /// is always a 1900-system serial, converted when read and written.
    ///
    /// [`CellValue::DateTime`]: crate::CellValue::DateTime
    #[must_use]
    pub fn is_date1904(&self) -> bool {
        self.date1904
    }

    /// The [`Style`] of cell format `xf` (a [`Cell::style`](crate::Cell::style)),
    /// or `None` when there is no such format or the style sheet cannot be
    /// read. Without a style sheet part every cell has the default style.
    ///
    /// Fields hold the stored values, so a cell in the default format reads
    /// as the workbook's default font (for example `font.name ==
    /// Some("Calibri")`), not as `Style::default()`.
    #[must_use]
    pub fn style(&self, xf: u32) -> Option<Style> {
        self.styles().ok()?.get(xf)
    }

    /// The RGB value of a style color, as Excel shows it: an RGB color as
    /// is; a theme color from the workbook's theme (the Office theme of
    /// Excel 2013–2021 when the workbook has none) with its tint applied;
    /// an indexed color from the default palette. `None` for
    /// [`Color::Auto`](crate::Color::Auto), the system colors (indexed 64
    /// and 65), and theme colors the theme does not define or cannot be
    /// read.
    ///
    /// Excel's tint rounding is not documented: a tinted color can differ
    /// from what Excel shows by up to 2 per channel. A custom indexed
    /// palette (`<colors>` in the style sheet) is not applied. Pending palette changes are visible immediately.
    #[must_use]
    pub fn resolve_color(&self, c: crate::Color) -> Option<crate::Rgb> {
        let theme = self.theme.get_or_init(|| {
            let part = self
                .pending
                .theme
                .as_ref()
                .map(|(p, _)| p.as_str())
                .or(self.theme_part.as_deref())?;
            let xml = self.current_part(part).ok()?;
            crate::model::color::theme_colors(&xml, &self.limits).ok()
        });
        if self.theme_part.is_some() && theme.is_none() {
            // A theme that cannot be read is not the Office theme.
            return match c {
                crate::Color::Theme { .. } => None,
                c => crate::model::color::resolve(c, None),
            };
        }
        crate::model::color::resolve(c, theme.as_ref())
    }

    /// Index of the sheet called `name`: the exact name first, else the
    /// one name equal ignoring case (Turkish `I`/`ı`/`İ`/`i` included; see
    /// [`add_sheet`](Self::add_sheet)).
    fn index(&self, name: &str) -> Result<usize> {
        if let Some(i) = self.sheets.iter().position(|s| s.name == name) {
            return Ok(i);
        }
        let folded = names::fold(name);
        let mut found = self
            .sheets
            .iter()
            .enumerate()
            .filter(|(_, s)| names::fold(&s.name) == folded);
        match (found.next(), found.next()) {
            (Some((i, _)), None) => Ok(i),
            (Some((_, a)), Some((_, b))) => Err(Error::invalid_input(format!(
                "sheet name '{name}' is ambiguous: it matches both '{}' and '{}' ignoring case; give the exact name",
                a.name, b.name
            ))),
            (None, _) => Err(Error::not_found(format!("no sheet named '{name}'"))),
        }
    }

    /// The worksheet part of sheet `i`.
    fn worksheet_part(&self, i: usize) -> Result<&str> {
        let s = &self.sheets[i];
        match &s.kind {
            SheetKind::Worksheet(p) => Ok(p.as_str()),
            SheetKind::MissingPart => Err(Error::corrupt("the worksheet part is missing")),
            SheetKind::Other(kind) => Err(Error::unsupported(format!(
                "'{kind}' sheets cannot be read or edited, only kept"
            ))),
            SheetKind::Missing(rid) => Err(Error::corrupt(format!(
                "relationship '{rid}' of the sheet does not exist"
            ))),
        }
        .map_err(|e| e.context(sheet_context(&s.name)))
    }

    /// The raw bytes of worksheet `i` as loaded or last saved.
    fn sheet_xml(&self, i: usize) -> Result<std::borrow::Cow<'_, [u8]>> {
        let part = self.worksheet_part(i)?;
        self.pkg.part(part)?.ok_or_else(|| {
            Error::corrupt("the worksheet part is missing")
                .context(part_context(part))
                .context(sheet_context(&self.sheets[i].name))
        })
    }

    /// Reads a sheet, including edits not saved yet.
    ///
    /// # Errors
    ///
    /// `NotFound` when there is no sheet called `name` (names ignore case);
    /// `InvalidInput` when `name` is not exact and matches two sheets
    /// ignoring case (possible only in files made by other programs);
    /// `Unsupported` for chartsheets and other non-worksheets; `Corrupt` when
    /// the sheet's parts cannot be read, or the pending edits cannot be applied.
    pub fn sheet(&self, name: &str) -> Result<Worksheet<'_>> {
        let i = self.index(name)?;
        Worksheet::new(self, i)
    }

    /// Opens a sheet for editing. Edits are kept until the workbook is saved.
    ///
    /// # Errors
    ///
    /// As for [`sheet`](Self::sheet).
    pub fn sheet_mut(&mut self, name: &str) -> Result<WorksheetMut<'_>> {
        let i = self.index(name)?;
        self.worksheet_part(i)?;
        Ok(WorksheetMut::new(self, i))
    }

    /// Adds an empty worksheet after the last sheet and opens it for editing.
    ///
    /// Names follow Excel's rules: 1 to 31 characters, no control characters
    /// (tab and line breaks included) or U+FFFE/U+FFFF, none of
    /// `: \ / ? * [ ]`, no apostrophe at either end, not `History` (which
    /// Excel reserves), and unique ignoring case. Length counts UTF-16 units, as Excel does (an emoji counts
    /// two). Case is compared broadly so that no name Excel would call equal
    /// slips through: `I`, `ı`, `İ` and `i` all count as the same letter
    /// (Turkish and default casing), other letters use Unicode's default
    /// lowercase mapping. So after `add_sheet("İzin")`, `add_sheet("izin")`
    /// is refused and `sheet("IZIN")` finds `İzin`.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a name that breaks those rules; `Corrupt` when the
    /// workbook part cannot be read; `LimitExceeded` for the sheet or
    /// relationship limit.
    pub fn add_sheet(&mut self, name: &str) -> Result<WorksheetMut<'_>> {
        names::validate(name, self.sheets.iter().map(|s| s.name.as_str()))?;
        let book_part = self.book_part.clone();
        let book = Self::read_book(&self.pkg, &book_part, &self.limits)?;
        if book.sheets.len() >= self.limits.max_sheets {
            return Err(Error::limit("max_sheets"));
        }
        let ids: HashSet<_> = book.sheets.iter().map(|s| s.sheet_id).collect();
        let sheet_id = ids
            .iter()
            .max()
            .copied()
            .unwrap_or(0)
            .checked_add(1)
            .or_else(|| (1..=u32::MAX).find(|n| !ids.contains(n)))
            .ok_or_else(|| Error::unsupported("no free sheet id"))?;
        let mut rels = self.pkg.rels(&book_part)?;
        if rels.items.len() >= self.limits.max_relationships {
            return Err(Error::limit("max_relationships"));
        }
        let rid = self.free_rel_id(&self.pkg, &rels)?;
        let (part, target) = self.free_part_name(&self.pkg, "worksheets/sheet", ".xml");
        self.pkg
            .set_part(&part, empty_sheet_xml(), Some(WORKSHEET_CT))?;
        rels.items.push(Relationship {
            id: rid.clone(),
            rel_type: WORKSHEET_REL.to_owned(),
            target,
            external: false,
        });
        self.pkg.set_rels(&book_part, &rels)?;
        let xml = self.pkg.part(&book_part)?.unwrap_or_default().into_owned();
        let patched = book.add_sheet(&xml, name, sheet_id, &rid);
        self.pkg.set_part(&book_part, patched, None)?;
        self.sheets.push(SheetInfo {
            name: name.to_owned(),
            kind: SheetKind::Worksheet(part),
        });
        self.edits.push(BTreeMap::new());
        self.shells.push(None);
        self.facts.push(None);
        Ok(WorksheetMut::new(self, self.sheets.len() - 1))
    }

    /// A relationship id of the workbook part that is neither in `rels` nor
    /// named by a `<sheet>` (whose relationship may be missing: reusing its
    /// id would point that sheet at the new part).
    fn free_rel_id(&self, pkg: &Package, rels: &crate::package::Relationships) -> Result<String> {
        let book = Self::read_book(pkg, &self.book_part, &self.limits)?;
        let used: HashSet<&str> = rels
            .items
            .iter()
            .map(|r| r.id.as_str())
            .chain(book.sheets.iter().map(|s| s.rid.as_str()))
            .collect();
        Ok((1..)
            .map(|n: usize| format!("rId{n}"))
            .find(|id| !used.contains(id.as_str()))
            .unwrap_or_default())
    }

    /// A part name next to the workbook part, `{stem}{N}{ext}` with the first
    /// N from 1 neither stored nor the target of a workbook relationship
    /// (ignoring case; a target whose part is missing is still claimed), and
    /// its target relative to the workbook part.
    fn free_part_name(&self, pkg: &Package, stem: &str, ext: &str) -> (String, String) {
        self.free_name(pkg, &self.book_part, stem, ext)
    }

    /// As [`free_part_name`](Self::free_part_name), relative to `source`.
    fn free_name(&self, pkg: &Package, source: &str, stem: &str, ext: &str) -> (String, String) {
        let mut taken: HashSet<String> = pkg.part_names().map(str::to_ascii_lowercase).collect();
        if let Ok(rels) = pkg.rels(source) {
            taken.extend(
                rels.items
                    .iter()
                    .filter(|r| !r.external)
                    .map(|r| pkg.resolve_target(source, &r.target).to_ascii_lowercase()),
            );
        }
        let mut n = 1usize;
        loop {
            let target = format!("{stem}{n}{ext}");
            let part = pkg.resolve_target(source, &target);
            if !taken.contains(&part.to_ascii_lowercase()) {
                return (part, target);
            }
            n += 1;
        }
    }

    /// Whether sheet `i` has edits that are not saved yet.
    fn is_edited(&self, i: usize) -> bool {
        !self.edits[i].is_empty() || self.shells[i].as_ref().is_some_and(Shell::is_dirty)
    }

    /// The stored sheet `i` with its pending edits applied; `None` when
    /// there are none.
    fn patched_xml(&self, i: usize, sst: &mut SharedStrings) -> Result<Option<Vec<u8>>> {
        if !self.is_edited(i) {
            return Ok(None);
        }
        let ctx = |e: Error| e.context(sheet_context(&self.sheets[i].name));
        let mut xml = self.sheet_xml(i)?;
        if let Some(shell) = self.shells[i].as_ref().filter(|s| s.is_dirty()) {
            xml = shell.render(&xml, &self.limits).map_err(ctx)?.into();
        }
        if !self.edits[i].is_empty() {
            xml = apply(&xml, &self.edits[i], sst, &self.limits)
                .map_err(ctx)?
                .into();
        }
        Ok(Some(xml.into_owned()))
    }

    /// The sheet-level content of sheet `i` for editing.
    fn shell(&mut self, i: usize) -> Result<&mut Shell> {
        if self.shells[i].is_none() {
            let rels = self.pkg.rels(self.worksheet_part(i)?)?;
            let shell = Shell::parse(&self.sheet_xml(i)?, rels, &self.limits)
                .map_err(|e| e.context(sheet_context(&self.sheets[i].name)))?;
            self.shells[i] = Some(shell);
        }
        self.shells[i]
            .as_mut()
            .ok_or_else(|| Error::corrupt("sheet not loaded"))
    }

    /// Writes the parts and relationships of sheet `i` that its shell holds.
    fn write_sheet_parts(&self, pkg: &mut Package, i: usize) -> Result<()> {
        let Some(shell) = self.shells[i].as_ref().filter(|s| s.is_dirty()) else {
            return Ok(());
        };
        let sheet = self.worksheet_part(i)?;
        let mut rels = shell.rels.clone();
        let kinds = [
            (&shell.comments, "../comments", ".xml", COMMENTS_CT),
            (&shell.vml, "../drawings/vmlDrawing", ".vml", VML_CT),
        ];
        for (edit, stem, ext, ct) in kinds {
            let Some(PartEdit { part, rel_id, xml }) = edit else {
                continue;
            };
            if let Some(part) = part {
                pkg.set_part(part, xml.clone(), None)?;
                continue;
            }
            let (part, target) = self.free_name(pkg, sheet, stem, ext);
            pkg.set_part(&part, xml.clone(), Some(ct))?;
            if let Some(rel) = rels.items.iter_mut().find(|r| r.id == *rel_id) {
                rel.target = target;
            }
        }
        if rels.items.len() > self.limits.max_relationships {
            return Err(Error::limit("max_relationships"));
        }
        if rels != pkg.rels(sheet)? {
            pkg.set_rels(sheet, &rels)?;
        }
        Ok(())
    }

    /// The facts of stored sheet `i`, gathered on first use.
    fn facts(&mut self, i: usize) -> Result<&SheetFacts> {
        if self.facts[i].is_none() {
            let part = self.worksheet_part(i)?.to_owned();
            let gathered = {
                let xml = self.sheet_xml(i)?;
                SheetFacts::gather(&self.pkg, &part, &xml, self.styles()?, &self.limits)
                    .map_err(|e| e.context(sheet_context(&self.sheets[i].name)))?
            };
            self.facts[i] = Some(gathered);
        }
        self.facts[i]
            .as_ref()
            .ok_or_else(|| Error::corrupt("sheet facts not gathered"))
    }

    /// The shared strings, parsed on first use; empty when the workbook has
    /// no shared strings part.
    fn sst(&self) -> Result<&SharedStrings> {
        if let Some(s) = self.sst.get() {
            return Ok(s);
        }
        let parsed = self.read_sst()?;
        Ok(self.sst.get_or_init(|| parsed))
    }

    fn read_sst(&self) -> Result<SharedStrings> {
        Ok(match &self.sst_part {
            Some(p) => match self.pkg.part(p)? {
                Some(data) => SharedStrings::parse(&data, &self.limits)
                    .map_err(|e| e.context(part_context(p)))?,
                None => SharedStrings::empty(),
            },
            None => SharedStrings::empty(),
        })
    }

    /// The style sheet, parsed on first use; the default one when the
    /// workbook has no styles part.
    fn styles(&self) -> Result<&Styles> {
        if let Some(s) = self.styles.get() {
            return Ok(s);
        }
        let parsed = match &self.styles_part {
            Some(p) => match self.pkg.part(p)? {
                Some(data) => {
                    Styles::parse(&data, &self.limits).map_err(|e| e.context(part_context(p)))?
                }
                None => Styles::new_default(),
            },
            None => Styles::new_default(),
        };
        Ok(self.styles.get_or_init(|| parsed))
    }

    fn styles_mut(&mut self) -> Result<&mut Styles> {
        self.styles()?;
        self.styles
            .get_mut()
            .ok_or_else(|| Error::corrupt("style sheet not loaded"))
    }

    /// Stage every change, including the lazy string table. Only commit
    /// after serialization and (for file saves) atomic replacement succeed.
    fn save_transaction<T>(&mut self, write: impl FnOnce(&Package) -> Result<T>) -> Result<T> {
        let dirty: Vec<_> = self
            .edits
            .iter()
            .enumerate()
            .filter_map(|(i, _)| self.is_edited(i).then_some(i))
            .collect();
        if dirty.is_empty()
            && self.pending.is_empty()
            && !self.styles.get().is_some_and(Styles::is_dirty)
        {
            return write(&self.pkg);
        }
        let mut pkg = self.pkg.clone();
        self.pending.apply(&mut pkg)?;
        let mut sst_part = self.sst_part.clone();
        let mut styles_part = self.styles_part.clone();
        let mut staged_sst = None;
        if !dirty.is_empty() {
            let mut sst = match self.sst.get() {
                Some(sst) => sst.clone(),
                None => self.read_sst()?,
            };
            for &i in &dirty {
                if let Some(out) = self.patched_xml(i, &mut sst)? {
                    pkg.set_part(self.worksheet_part(i)?, out, None)?;
                }
                self.write_sheet_parts(&mut pkg, i)?;
            }
            if sst.is_dirty() {
                sst_part = Some(self.write_part(
                    &mut pkg,
                    sst_part,
                    sst.to_xml(),
                    ("sharedStrings", SST_REL, SST_CT),
                )?);
            }
            staged_sst = Some(sst);
        }
        if let Some(styles) = self.styles.get().filter(|s| s.is_dirty()) {
            styles_part = Some(self.write_part(
                &mut pkg,
                styles_part,
                styles.to_xml(),
                ("styles", STYLES_REL, STYLES_CT),
            )?);
        }
        if !dirty.is_empty() {
            self.drop_calc_chain(&mut pkg)?;
            let book = Self::read_book(&pkg, &self.book_part, &self.limits)?;
            let xml = pkg.part(&self.book_part)?.unwrap_or_default();
            if let Some(patched) = book.set_full_calc(&xml) {
                pkg.set_part(&self.book_part, patched, None)?;
            }
        }
        let theme_part = self.save_theme(&mut pkg)?;
        if !self.pending.is_empty() {
            pkg.check_output_limits()?;
        }
        let result = write(&pkg)?;
        self.theme_part = theme_part;
        self.pending = pending::Pending::default();
        self.pkg = pkg;
        self.sst_part = sst_part;
        self.styles_part = styles_part;
        if let Some(mut sst) = staged_sst {
            sst.mark_saved();
            self.sst = OnceLock::from(sst);
        }
        for i in dirty {
            self.facts[i] = None;
            self.shells[i] = None;
            self.edits[i].clear();
        }
        Ok(result)
    }

    /// Update a shared table or allocate its part and workbook relationship.
    fn write_part(
        &self,
        pkg: &mut Package,
        existing: Option<String>,
        bytes: Vec<u8>,
        (stem, rel_type, content_type): (&str, &str, &str),
    ) -> Result<String> {
        if let Some(part) = existing {
            if pkg.part(&part)?.as_deref() != Some(bytes.as_slice()) {
                let ct = pkg.content_type(&part).is_none().then_some(content_type);
                pkg.set_part(&part, bytes, ct)?;
            }
            return Ok(part);
        }
        let candidate = pkg.checked_target(&self.book_part, &format!("{stem}.xml"))?;
        let (part, target) = if pkg.stored_name(&candidate).is_some() {
            self.free_part_name(pkg, stem, ".xml")
        } else {
            (candidate, format!("{stem}.xml"))
        };
        pkg.set_part(&part, bytes, Some(content_type))?;
        let mut rels = pkg.rels(&self.book_part)?;
        if rels.items.len() >= self.limits.max_relationships {
            return Err(Error::limit("max_relationships"));
        }
        let id = self.free_rel_id(pkg, &rels)?;
        rels.items.push(Relationship {
            id,
            rel_type: rel_type.to_owned(),
            target,
            external: false,
        });
        pkg.set_rels(&self.book_part, &rels)?;
        Ok(part)
    }

    /// Only a genuine, exclusively referenced calculation cache may be removed.
    fn drop_calc_chain(&self, pkg: &mut Package) -> Result<()> {
        let mut rels = pkg.rels(&self.book_part)?;
        let chain = |r: &Relationship| !r.external && rel_is(&r.rel_type, "calcChain");
        let mut doomed = HashSet::new();
        let mut found = false;
        for rel in rels.items.iter().filter(|r| chain(r)) {
            found = true;
            let part = pkg.checked_target(&self.book_part, &rel.target)?;
            // A relationship to a missing chain is only dropped.
            if pkg.stored_name(&part).is_none() {
                continue;
            }
            if pkg.content_type(&part) != Some(CALC_CHAIN_CT) {
                return Err(
                    Error::corrupt("invalid calculation chain target").context(part_context(&part))
                );
            }
            doomed.insert(part.to_ascii_lowercase());
        }
        if !found {
            return Ok(());
        }
        rels.items.retain(|r| !chain(r));
        pkg.set_rels(&self.book_part, &rels)?;
        pkg.check_unreferenced(&doomed)?;
        for part in doomed {
            pkg.remove_part(&part);
        }
        Ok(())
    }

    /// Drops every pending edit of every sheet: those made since the
    /// workbook was opened or since the last [`save`](Self::save),
    /// [`save_as`](Self::save_as) or [`to_bytes`](Self::to_bytes). Use it to
    /// recover after an edit made applying the edits fail.
    ///
    /// A failed save leaves all pending edits available to retry or discard.
    ///
    /// Not undone: sheets added with [`add_sheet`](Self::add_sheet),
    /// defined names (print areas and titles included), and
    /// cell formats and shared strings that edits added to the style sheet
    /// and shared string table (they are kept, unused, and harmless).
    pub fn discard_edits(&mut self) {
        for edits in &mut self.edits {
            edits.clear();
        }
        self.shells.fill(None);
        self.theme.take();
        self.pending = pending::Pending::default();
    }

    /// Saves to the file the workbook was opened from, replacing it
    /// atomically (a temporary file in the same folder is renamed over it).
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the workbook has no path (it came from
    /// [`new`](Self::new) or [`from_bytes`](Self::from_bytes)); `Locked` when
    /// another program (such as Excel) holds the file on Windows; `Io` for other file
    /// errors; and the errors of applying the pending edits. On any error
    /// the workbook is unchanged and edits stay pending until a successful
    /// save or [`discard_edits`](Self::discard_edits).
    pub fn save(&mut self) -> Result<()> {
        let Some(path) = self.path.clone() else {
            return Err(Error::invalid_input(
                "the workbook has no path; use save_as",
            ));
        };
        self.save_transaction(|pkg| pkg.save(path))
    }

    /// Saves to `path` (atomically, as [`save`](Self::save)); later saves go
    /// to that path.
    ///
    /// Excel refuses to open a file whose extension does not match its
    /// kind, and this crate does not convert between kinds (yet), so a
    /// workbook with macros (`.xlsm`/`.xltm` kind, such as one opened from an
    /// `.xlsm`) cannot be saved as `.xlsx`/`.xltx`, nor a plain one (such as
    /// [`Workbook::new`]) as `.xlsm`/`.xltm`. Other extensions, and none,
    /// are not checked.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for an extension of the other kind (nothing is
    /// written); otherwise as for [`save`](Self::save), except that a path
    /// is always given.
    pub fn save_as(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        self.check_extension(path)?;
        self.save_transaction(|pkg| pkg.save(path))?;
        self.path = Some(path.to_path_buf());
        Ok(())
    }

    /// Refuses a `.xlsx`/`.xltx` path for a macro-enabled workbook and a
    /// `.xlsm`/`.xltm` one for a plain workbook.
    fn check_extension(&self, path: &Path) -> Result<()> {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return Ok(());
        };
        let ext = ext.to_ascii_lowercase();
        let wants_macro = match ext.as_str() {
            "xlsx" | "xltx" => false,
            "xlsm" | "xltm" => true,
            _ => return Ok(()),
        };
        let is_macro = self
            .pkg
            .content_type(&self.book_part)
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("macroenabled"));
        if wants_macro == is_macro {
            return Ok(());
        }
        let (kind, fit) = if is_macro {
            ("is macro-enabled", ".xlsm (or .xltm for a template)")
        } else {
            ("has no macros", ".xlsx (or .xltx for a template)")
        };
        Err(Error::invalid_input(format!(
            "the workbook {kind}, so Excel would refuse to open it as '.{ext}'; save it as {fit}"
        ))
        .context(format!("file '{}'", path.display())))
    }

    /// The bytes of the file that [`save`](Self::save) would write.
    ///
    /// # Errors
    ///
    /// The errors of applying the pending edits.
    pub fn to_bytes(&mut self) -> Result<Vec<u8>> {
        self.save_transaction(Package::to_bytes)
    }
}

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod tests;
