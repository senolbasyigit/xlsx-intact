//! Streaming reader for worksheet cells (ECMA-376 Part 1 §18.3.1).

use crate::model::{CellRef, CellValue, SharedStrings, Styles};
use crate::xml::{Event, Tag, XmlReader, decode_ooxml_x, local_name, unescape_xml};
use crate::{CellError, Error, Limits, Result};
use std::borrow::Cow;

/// Number of rows in a worksheet; the last row number.
const MAX_ROW: u32 = 1_048_576;
/// Number of columns in a worksheet.
const MAX_COL: u32 = 16_384;
/// Days from 1899-12-30 (serial 0 of the 1900 system) to 1904-01-01
/// (serial 0 of the 1904 system).
pub(crate) const DATE1904_OFFSET: f64 = 1462.0;

/// One cell as stored in a worksheet part.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// Where the cell is.
    pub at: CellRef,
    /// Its value; styled cells without a value are `CellValue::Empty`.
    pub value: CellValue,
    /// The formula text without the leading `=`. Cells that share a formula
    /// (`t="shared"`) report it on the first cell of the group only; the
    /// other cells of the group have `None` (until a later version).
    pub formula: Option<String>,
    /// Index of the cell format (`s` attribute) in the style sheet; 0 if absent.
    pub style: u32,
}

/// Where the reader is in the document.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Before `<sheetData>`; everything else is skipped.
    Head,
    /// Between rows inside `<sheetData>`.
    Rows,
    /// Inside a `<row>`.
    Row,
    /// Finished or failed.
    Done,
}

/// Streams the cells of a worksheet part in document order.
///
/// Only `<sheetData>` is read, and the document is never held as a tree. Cells
/// are reported as written: unsorted rows or cells stay unsorted.
///
/// Known limitation (until 0.5): a shared formula (`t="shared"`) reports its
/// text on the master cell only; dependent cells report `formula = None`.
///
/// Errors come in two kinds. A cell whose value cannot be read (an unknown
/// error code, a bad number, boolean or date, a shared string index past
/// the table, an unknown `t` or a bad `s`) yields an error for that cell,
/// with the cell as context, and reading continues with the next cell.
/// Malformed XML, a bad row or cell position and exceeded limits are
/// structural: the iterator yields the error once and then ends
/// ([`is_fused`](Self::is_fused)).
pub(crate) struct SheetReader<'a> {
    xml: XmlReader<'a>,
    sst: &'a SharedStrings,
    styles: &'a Styles,
    state: State,
    /// Element depth while in `Head`.
    depth: usize,
    /// 1-based number of the current row (the previous one between rows).
    row: u32,
    /// Last 1-based row to decode, even if rows are stored out of order.
    max_row: u32,
    /// 0-based column of the next cell without an `r` attribute.
    next_col: u32,
    /// Added to date-formatted numbers: 1462 in a 1904 workbook, else 0.
    date_offset: f64,
    /// Whether values are decoded; without, every value reads as empty and
    /// only the style can fail.
    values: bool,
    /// Position of the last cell met.
    last_at: Option<CellRef>,
    /// The kind of formula of the last cell met.
    last_formula: FormulaKind,
}

/// What kind of formula a stored cell holds (its `<f>` element).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FormulaKind {
    /// No `<f>`.
    #[default]
    None,
    /// An ordinary formula, or a dependent of a shared formula.
    Plain,
    /// The master of a shared formula (`t="shared"` with `ref`).
    SharedMaster,
    /// The master of an array formula (`t="array"`) and its range (the cell
    /// itself when `ref` is missing or unreadable).
    Array(CellRef, CellRef),
}

/// The children of a `<c>` that matter for its value.
#[derive(Default)]
struct Body<'a> {
    v: Option<Cow<'a, str>>,
    f: Option<Cow<'a, str>>,
    is: Option<String>,
    formula: FormulaKind,
}

impl<'a> SheetReader<'a> {
    /// Starts reading `xml`, the bytes of a `xl/worksheets/*.xml` part.
    pub(crate) fn new(
        xml: &'a [u8],
        sst: &'a SharedStrings,
        styles: &'a Styles,
        limits: &Limits,
    ) -> Self {
        SheetReader {
            xml: XmlReader::new(xml, limits),
            sst,
            styles,
            state: State::Head,
            depth: 0,
            row: 0,
            max_row: MAX_ROW,
            next_col: 0,
            date_offset: 0.0,
            values: true,
            last_at: None,
            last_formula: FormulaKind::None,
        }
    }

    /// Skip entire rows beyond the search window without decoding their cells.
    pub(crate) fn limit_rows(&mut self, count: u32) {
        self.max_row = count;
    }

    /// Skips decoding values: cells report `CellValue::Empty`, their style,
    /// position and formula kind. For scans that only need those.
    pub(crate) fn without_values(mut self) -> Self {
        self.values = false;
        self
    }

    /// Whether a structural error has ended the reading.
    pub(crate) fn is_fused(&self) -> bool {
        self.state == State::Done
    }

    /// Position of the cell last returned (or that failed last).
    pub(crate) fn last_at(&self) -> Option<CellRef> {
        self.last_at
    }

    /// The formula kind of the cell last returned (or that failed last).
    pub(crate) fn last_formula(&self) -> FormulaKind {
        self.last_formula
    }

    /// Reads date-formatted numbers of a workbook in the 1904 date system:
    /// their serials are converted to the 1900 system (plus 1462 days).
    /// `t="d"` cells hold absolute dates and are not affected.
    pub(crate) fn date1904(mut self, on: bool) -> Self {
        self.date_offset = if on { DATE1904_OFFSET } else { 0.0 };
        self
    }

    /// The next cell. The outer error is structural; the inner one is the
    /// cell's own.
    fn next_cell(&mut self) -> Result<Option<Result<Cell>>> {
        while let Some(ev) = self.xml.next()? {
            match (self.state, ev) {
                (State::Head, Event::Start(tag)) => {
                    self.check_root(&tag)?;
                    self.depth += 1;
                    if self.depth == 2 && local_name(tag.name) == b"sheetData" {
                        self.state = State::Rows;
                    }
                }
                (State::Head, Event::Empty(tag)) => {
                    self.check_root(&tag)?;
                    if self.depth == 1 && local_name(tag.name) == b"sheetData" {
                        break;
                    }
                }
                (State::Head, Event::End(_)) => self.depth = self.depth.saturating_sub(1),
                (State::Rows, Event::Start(tag)) => {
                    if local_name(tag.name) == b"row" {
                        self.begin_row(&tag)?;
                        if self.row <= self.max_row {
                            self.state = State::Row;
                        } else {
                            self.skip()?;
                        }
                    } else {
                        self.skip()?;
                    }
                }
                (State::Rows, Event::Empty(tag)) => {
                    if local_name(tag.name) == b"row" {
                        self.begin_row(&tag)?;
                    }
                }
                (State::Rows, Event::End(_)) => break,
                (State::Row, Event::Start(tag)) => {
                    if local_name(tag.name) == b"c" {
                        return self.read_cell(&tag, false).map(Some);
                    }
                    self.skip()?;
                }
                (State::Row, Event::Empty(tag)) => {
                    if local_name(tag.name) == b"c" {
                        return self.read_cell(&tag, true).map(Some);
                    }
                }
                (State::Row, Event::End(_)) => self.state = State::Rows,
                _ => {}
            }
        }
        self.state = State::Done;
        Ok(None)
    }

    fn check_root(&self, tag: &Tag<'_>) -> Result<()> {
        if self.depth == 0 && local_name(tag.name) != b"worksheet" {
            return Err(Error::corrupt("the root element is not <worksheet>"));
        }
        Ok(())
    }

    /// Discards the rest of the element whose start tag was just read.
    fn skip(&mut self) -> Result<()> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.xml.next()? {
                Some(Event::Start(_)) => depth += 1,
                Some(Event::End(_)) => depth -= 1,
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
        Ok(())
    }

    /// Reads the text of the element whose start tag was just read, up to its
    /// end tag. Borrows from the input unless the text comes in several pieces.
    fn read_text(&mut self) -> Result<Cow<'a, str>> {
        let mut out: Cow<'a, str> = Cow::Borrowed("");
        loop {
            match self.xml.next()? {
                Some(Event::Text(raw)) => push_cow(&mut out, unescape_xml(raw)?),
                Some(Event::CData(raw)) => push_cow(&mut out, Cow::Borrowed(utf8(raw)?)),
                Some(Event::Start(_)) => self.skip()?,
                Some(Event::End(_)) => return Ok(out),
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
    }

    /// Reads an `<is>` element: plain `<t>` and rich `<r><t>` runs are
    /// concatenated, phonetic runs and properties skipped.
    fn read_inline(&mut self) -> Result<String> {
        let mut out = String::new();
        let mut in_run = false;
        loop {
            match self.xml.next()? {
                Some(Event::Start(tag)) => {
                    let name = local_name(tag.name);
                    if name == b"t" {
                        let t = self.read_text()?;
                        out.push_str(&decode_ooxml_x(&t));
                    } else if name == b"r" && !in_run {
                        in_run = true;
                    } else {
                        self.skip()?;
                    }
                }
                Some(Event::End(_)) => {
                    if in_run {
                        in_run = false;
                    } else {
                        return Ok(out);
                    }
                }
                Some(_) => {}
                None => return Err(unexpected_end()),
            }
        }
    }

    /// Positions the reader on a `<row>` and checks its number.
    fn begin_row(&mut self, tag: &Tag<'_>) -> Result<()> {
        let mut number: Option<u32> = None;
        for a in tag.attrs() {
            let (k, v) = a?;
            if k == b"r" {
                number = Some(v.trim().parse::<u32>().map_err(|_| {
                    Error::corrupt(format!("row number '{}' is not a number", shown(&v)))
                })?);
            }
        }
        let n = number.unwrap_or_else(|| self.row.saturating_add(1));
        if n == 0 || n > MAX_ROW {
            return Err(Error::corrupt(format!(
                "row {n} is outside the worksheet (rows 1 to {MAX_ROW})"
            )));
        }
        self.row = n;
        self.next_col = 0;
        Ok(())
    }

    /// Reads one `<c>`; `empty` is whether it was written `<c .../>`. The
    /// whole element is consumed before the value is decoded, so a bad
    /// value leaves the reader in step.
    fn read_cell(&mut self, tag: &Tag<'a>, empty: bool) -> Result<Result<Cell>> {
        let mut r: Option<Cow<'a, str>> = None;
        let mut t: Option<Cow<'a, str>> = None;
        let mut s: Option<Cow<'a, str>> = None;
        for a in tag.attrs() {
            let (k, v) = a?;
            match k {
                b"r" => r = Some(v),
                b"t" => t = Some(v),
                b"s" => s = Some(v),
                _ => {}
            }
        }
        self.last_at = None;
        self.last_formula = FormulaKind::None;
        let at = self.locate(r.as_deref())?;
        self.last_at = Some(at);
        let in_cell = |e: Error| e.context(format!("cell {at}"));
        let body = if empty {
            Body::default()
        } else {
            self.read_body(at).map_err(in_cell)?
        };
        self.last_formula = body.formula;
        Ok(self
            .decode(at, t.as_deref(), s.as_deref(), body)
            .map_err(in_cell))
    }

    /// The position of a cell with the given `r` attribute (if any).
    fn locate(&mut self, r: Option<&str>) -> Result<CellRef> {
        let row0 = self.row - 1;
        let at = match r {
            Some(r) => {
                let at: CellRef = r.trim().parse().map_err(|_| {
                    Error::corrupt(format!(
                        "cell reference '{}' in row {} is invalid",
                        shown(r),
                        self.row
                    ))
                })?;
                if at.row != row0 {
                    return Err(Error::corrupt(format!(
                        "cell {at} is inside row {}",
                        self.row
                    )));
                }
                at
            }
            None => {
                let col = u16::try_from(self.next_col)
                    .ok()
                    .filter(|&c| u32::from(c) < MAX_COL)
                    .ok_or_else(|| {
                        Error::corrupt(format!(
                            "a cell in row {} is beyond the last column (XFD)",
                            self.row
                        ))
                    })?;
                CellRef { row: row0, col }
            }
        };
        self.next_col = u32::from(at.col) + 1;
        Ok(at)
    }

    /// Reads the children of the `<c>` at `at` through its end tag.
    fn read_body(&mut self, at: CellRef) -> Result<Body<'a>> {
        let mut body = Body::default();
        loop {
            let (tag, empty) = match self.xml.next()? {
                Some(Event::Start(tag)) => (tag, false),
                Some(Event::Empty(tag)) => (tag, true),
                Some(Event::End(_)) => return Ok(body),
                Some(_) => continue,
                None => return Err(unexpected_end()),
            };
            match local_name(tag.name) {
                b"v" => body.v = Some(self.text_of(empty)?),
                b"f" => {
                    body.formula = formula_kind(&tag, at)?;
                    body.f = Some(self.text_of(empty)?);
                }
                b"is" if empty => body.is = Some(String::new()),
                b"is" => body.is = Some(self.read_inline()?),
                _ if empty => {}
                _ => self.skip()?,
            }
        }
    }

    /// The text of the element just opened (empty for `<x/>`).
    fn text_of(&mut self, empty: bool) -> Result<Cow<'a, str>> {
        if empty {
            Ok(Cow::Borrowed(""))
        } else {
            self.read_text()
        }
    }

    /// The cell from its attributes and children: the cell-level errors.
    fn decode(
        &self,
        at: CellRef,
        t: Option<&str>,
        s: Option<&str>,
        body: Body<'a>,
    ) -> Result<Cell> {
        let style = match s {
            None => 0,
            Some(s) => s
                .trim()
                .parse::<u32>()
                .map_err(|_| Error::corrupt(format!("style index '{}' is invalid", shown(s))))?,
        };
        let value = if self.values {
            let kind = CellType::parse(t)?;
            self.value(kind, body.v.as_deref(), body.is, style)?
        } else {
            CellValue::Empty
        };
        // Shared-formula dependents have no text: their formula is unknown.
        // Formula text carries `_xHHHH_` escapes like values (Excel decodes them).
        let formula = body
            .f
            .filter(|f| !f.is_empty())
            .map(|f| decode_ooxml_x(&f).into_owned());
        Ok(Cell {
            at,
            value,
            formula,
            style,
        })
    }

    fn value(
        &self,
        kind: CellType,
        v: Option<&str>,
        is: Option<String>,
        style: u32,
    ) -> Result<CellValue> {
        if kind == CellType::Inline {
            return Ok(is.map_or(CellValue::Empty, CellValue::Text));
        }
        let Some(v) = v else {
            return Ok(CellValue::Empty);
        };
        Ok(match kind {
            CellType::Number => {
                if v.trim().is_empty() {
                    return Ok(CellValue::Empty);
                }
                let n = v
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| Error::corrupt(format!("'{}' is not a number", shown(v))))?;
                if self.styles.is_date(style) {
                    CellValue::DateTime(n + self.date_offset)
                } else {
                    CellValue::Number(n)
                }
            }
            CellType::Shared => {
                let i = v.trim().parse::<usize>().map_err(|_| {
                    Error::corrupt(format!("'{}' is not a shared string index", shown(v)))
                })?;
                let text = self.sst.get(i).ok_or_else(|| {
                    Error::corrupt(format!("shared string {i} does not exist in the table"))
                })?;
                CellValue::Text(text.to_owned())
            }
            CellType::Str => CellValue::Text(decode_ooxml_x(v).into_owned()),
            CellType::Bool => match v.trim() {
                "1" | "true" => CellValue::Bool(true),
                "0" | "false" => CellValue::Bool(false),
                other => {
                    return Err(Error::corrupt(format!(
                        "'{}' is not a boolean (0 or 1)",
                        shown(other)
                    )));
                }
            },
            CellType::Error => {
                let e = v.trim().parse::<CellError>().map_err(|_| {
                    Error::corrupt(format!("'{}' is not an Excel error value", shown(v)))
                })?;
                CellValue::Error(e)
            }
            CellType::Date => {
                let serial = iso_to_serial(v.trim()).ok_or_else(|| {
                    Error::corrupt(format!("'{}' is not an ISO 8601 date", shown(v)))
                })?;
                CellValue::DateTime(serial)
            }
            CellType::Inline => CellValue::Empty,
        })
    }
}

impl Iterator for SheetReader<'_> {
    type Item = Result<Cell>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.state == State::Done {
            return None;
        }
        match self.next_cell() {
            Ok(cell) => cell,
            Err(e) => {
                self.state = State::Done;
                Some(Err(e))
            }
        }
    }
}

/// The kind of formula an `<f>` tag of the cell at `at` starts.
pub(super) fn formula_kind(tag: &Tag<'_>, at: CellRef) -> Result<FormulaKind> {
    let (mut t, mut range) = (None, None);
    for a in tag.attrs() {
        let (k, v) = a?;
        match k {
            b"t" => t = Some(v),
            b"ref" => range = Some(v),
            _ => {}
        }
    }
    Ok(match (t.as_deref().map(str::trim), range) {
        (Some("shared"), Some(_)) => FormulaKind::SharedMaster,
        (Some("array"), range) => {
            let (a, b) = range.as_deref().and_then(parse_range).unwrap_or((at, at));
            FormulaKind::Array(a, b)
        }
        _ => FormulaKind::Plain,
    })
}

/// Reads only direct children of the worksheet's `<mergeCells>`. The
/// optional `count` is untrusted; grow the list as ranges are encountered.
pub(crate) fn merged_ranges(xml: &[u8], limits: &Limits) -> Result<Vec<(CellRef, CellRef)>> {
    let mut reader = XmlReader::new(xml, limits);
    let mut ranges = Vec::new();
    let mut depth = 0usize;
    let mut in_merges = false;
    while let Some(ev) = reader.next()? {
        let (tag, empty) = match ev {
            Event::Start(t) => (t, false),
            Event::Empty(t) => (t, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            _ => continue,
        };
        match depth {
            0 if local_name(tag.name) != b"worksheet" => {
                return Err(Error::corrupt("the root element is not <worksheet>"));
            }
            1 => in_merges = local_name(tag.name) == b"mergeCells",
            2 if in_merges && local_name(tag.name) == b"mergeCell" => {
                let mut range = None;
                for attr in tag.attrs() {
                    let (k, v) = attr?;
                    if k == b"ref" {
                        range = Some(parse_range(&v).ok_or_else(|| {
                            Error::corrupt(format!(
                                "mergeCell ref '{}' is not a cell range",
                                shown(&v)
                            ))
                        })?);
                    }
                }
                ranges.push(range.ok_or_else(|| Error::corrupt("the mergeCell has no ref"))?);
            }
            _ => {}
        }
        if !empty {
            depth += 1;
        }
    }
    Ok(ranges)
}

/// Parses `A1` or `A1:C3` (either corner order) into (top-left,
/// bottom-right).
pub(crate) fn parse_range(s: &str) -> Option<(CellRef, CellRef)> {
    let s = s.trim();
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let a: CellRef = a.trim().parse().ok()?;
    let b: CellRef = b.trim().parse().ok()?;
    Some((
        CellRef {
            row: a.row.min(b.row),
            col: a.col.min(b.col),
        },
        CellRef {
            row: a.row.max(b.row),
            col: a.col.max(b.col),
        },
    ))
}

/// The `t` attribute of a cell (ST_CellType).
#[derive(Clone, Copy, PartialEq, Eq)]
enum CellType {
    Number,
    Shared,
    Str,
    Inline,
    Bool,
    Error,
    Date,
}

impl CellType {
    fn parse(t: Option<&str>) -> Result<Self> {
        Ok(match t {
            None | Some("n") => CellType::Number,
            Some("s") => CellType::Shared,
            Some("str") => CellType::Str,
            Some("inlineStr") => CellType::Inline,
            Some("b") => CellType::Bool,
            Some("e") => CellType::Error,
            Some("d") => CellType::Date,
            Some(other) => {
                return Err(Error::corrupt(format!(
                    "unknown cell type '{}'",
                    shown(other)
                )));
            }
        })
    }
}

/// Appends `piece` to `out`, keeping a borrow while there is only one piece.
fn push_cow<'a>(out: &mut Cow<'a, str>, piece: Cow<'a, str>) {
    if out.is_empty() {
        *out = piece;
    } else {
        out.to_mut().push_str(&piece);
    }
}

fn utf8(raw: &[u8]) -> Result<&str> {
    std::str::from_utf8(raw).map_err(|_| Error::corrupt("CDATA is not valid UTF-8"))
}

fn unexpected_end() -> Error {
    Error::corrupt("the worksheet ends inside an element")
}

/// At most 32 characters of untrusted text, for error messages.
fn shown(s: &str) -> String {
    s.chars().take(32).collect()
}

/// Converts an ISO 8601 date, date-time or time to an Excel 1900-system
/// serial: `YYYY-MM-DD`, `YYYY-MM-DDTHH:MM[:SS[.fff]]` or `HH:MM[:SS[.fff]]`
/// (a time alone is a fraction of a day, serial below 1), each optionally
/// followed by `Z` or a `+HH:MM`/`-HH:MM` offset.
///
/// The offset is ignored: Excel stores local wall-clock time and has no
/// time zones, so `10:00+03:00` is 10:00.
fn iso_to_serial(s: &str) -> Option<f64> {
    let b = strip_offset(s.as_bytes())?;
    if b.get(2) == Some(&b':') {
        return Some(time_seconds(b)? / 86_400.0);
    }
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let day = excel_day(digits(b, 0, 4)?, digits(b, 5, 2)?, digits(b, 8, 2)?)?;
    let seconds = match b.get(10) {
        None => 0.0,
        Some(b'T') => time_seconds(&b[11..])?,
        Some(_) => return None,
    };
    Some(day as f64 + seconds / 86_400.0)
}

/// Validate a calendar date and return its Excel 1900-system serial day.
/// Excel counts the fictitious 1900-02-29 as day 60, so dates from
/// 1900-03-01 on are one higher than the real day count.
pub(crate) fn excel_day(y: i64, m: i64, d: i64) -> Option<i64> {
    if !(1900..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_days = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let fake_leap_day = (y, m, d) == (1900, 2, 29);
    if d > month_days && !fake_leap_day {
        return None;
    }
    let day = if fake_leap_day {
        60
    } else {
        let days = days_from_civil(y, m, d) - days_from_civil(1899, 12, 30);
        if (y, m) < (1900, 3) { days - 1 } else { days }
    };
    Some(day)
}

/// `b` without a trailing `Z` or `±HH:MM` (checked, then ignored).
fn strip_offset(b: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = b.strip_suffix(b"Z") {
        return Some(rest);
    }
    let n = b.len();
    if n >= 6 && matches!(b[n - 6], b'+' | b'-') && b[n - 3] == b':' {
        let (h, m) = (digits(b, n - 5, 2)?, digits(b, n - 2, 2)?);
        if h > 14 || m > 59 {
            return None;
        }
        return Some(&b[..n - 6]);
    }
    Some(b)
}

/// The `len` ASCII digits of `b` at `from` as a number.
fn digits(b: &[u8], from: usize, len: usize) -> Option<i64> {
    let part = b.get(from..from.checked_add(len)?)?;
    part.iter()
        .all(u8::is_ascii_digit)
        .then(|| part.iter().fold(0i64, |n, d| n * 10 + i64::from(d - b'0')))
}

/// Seconds since midnight of `HH:MM[:SS[.fff]]`.
fn time_seconds(b: &[u8]) -> Option<f64> {
    if b.get(2) != Some(&b':') {
        return None;
    }
    let (h, min) = (digits(b, 0, 2)?, digits(b, 3, 2)?);
    if h > 23 || min > 59 {
        return None;
    }
    let mut sec = 0;
    let mut fraction = 0.0;
    match b.len() {
        5 => {}
        n if n >= 8 && b[5] == b':' => {
            sec = digits(b, 6, 2)?;
            if sec > 59 {
                return None;
            }
            if n > 8 {
                let frac = &b[9..];
                if b[8] != b'.' || frac.is_empty() || !frac.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                fraction = format!("0.{}", std::str::from_utf8(frac).ok()?)
                    .parse::<f64>()
                    .ok()?;
            }
        }
        _ => return None,
    }
    Some((h * 3600 + min * 60 + sec) as f64 + fraction)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's
/// `days_from_civil`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture_part;
    use crate::{CellError, ErrorKind};

    const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;

    fn sheet(rows: &str) -> Vec<u8> {
        format!(r#"<?xml version="1.0"?><worksheet {NS}><sheetData>{rows}</sheetData></worksheet>"#)
            .into_bytes()
    }

    fn empty_sst() -> SharedStrings {
        SharedStrings::parse(
            format!("<sst {NS} count=\"0\" uniqueCount=\"0\"/>").as_bytes(),
            &Limits::default(),
        )
        .unwrap()
    }

    fn read_with(xml: &[u8], sst: &SharedStrings, styles: &Styles) -> Vec<Result<Cell>> {
        SheetReader::new(xml, sst, styles, &Limits::default()).collect()
    }

    fn read(xml: &[u8]) -> Vec<Result<Cell>> {
        read_with(xml, &empty_sst(), &Styles::new_default())
    }

    fn ok(xml: &[u8]) -> Vec<Cell> {
        read(xml).into_iter().map(|c| c.unwrap()).collect()
    }

    fn at(s: &str) -> CellRef {
        s.parse().unwrap()
    }

    fn fixture(file: &str) -> (Vec<u8>, SharedStrings, Styles) {
        let xml = fixture_part(file, "xl/worksheets/sheet1.xml");
        let sst = SharedStrings::parse(
            &fixture_part(file, "xl/sharedStrings.xml"),
            &Limits::default(),
        )
        .unwrap();
        let styles =
            Styles::parse(&fixture_part(file, "xl/styles.xml"), &Limits::default()).unwrap();
        (xml, sst, styles)
    }

    #[test]
    fn reads_basic_values() {
        let (xml, sst, styles) = fixture("basic.xlsx");
        let cells: Vec<Cell> = read_with(&xml, &sst, &styles)
            .into_iter()
            .map(|c| c.unwrap())
            .collect();
        assert_eq!(cells.len(), 7);
        let get = |r: &str| cells.iter().find(|c| c.at == at(r)).unwrap();
        assert_eq!(get("A1").value, CellValue::Text("Hello".into()));
        assert_eq!(get("B1").value, CellValue::Number(42.5));
        assert_eq!(get("C1").value, CellValue::DateTime(46371.0));
        assert_eq!(get("C1").style, 1);
        assert_eq!(get("D1").formula.as_deref(), Some("B1*2"));
        assert_eq!(get("D1").value, CellValue::Number(85.0));
        assert_eq!(get("E1").value, CellValue::Bool(true));
        assert_eq!(get("F1").value, CellValue::Error(CellError::Div0));
        assert_eq!(get("F1").formula.as_deref(), Some("1/0"));
        assert_eq!(get("A2").value, CellValue::Text("ŞĞÜİÇÖ ığüşçö".into()));
        assert_eq!(get("B1").formula, None);
        assert_eq!(get("B1").style, 0);
    }

    #[test]
    fn cells_without_ref_follow_previous_position() {
        let cells = ok(&sheet(
            "<row><c><v>1</v></c><c><v>2</v></c></row><row><c><v>3</v></c></row>",
        ));
        let pos: Vec<CellRef> = cells.iter().map(|c| c.at).collect();
        assert_eq!(pos, [at("A1"), at("B1"), at("A2")]);
        assert_eq!(cells[2].value, CellValue::Number(3.0));
    }

    #[test]
    fn mixed_explicit_and_implicit_positions() {
        let cells = ok(&sheet(
            r#"<row r="5"><c r="C5"><v>1</v></c><c><v>2</v></c></row><row><c><v>3</v></c></row>"#,
        ));
        let pos: Vec<CellRef> = cells.iter().map(|c| c.at).collect();
        assert_eq!(pos, [at("C5"), at("D5"), at("A6")]);
    }

    #[test]
    fn rejects_row_beyond_limit() {
        let r = read(&sheet(r#"<row r="1048577"><c><v>1</v></c></row>"#));
        let e = r.into_iter().find_map(|c| c.err()).unwrap();
        assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{e}");
        assert!(e.to_string().contains("1048577"), "{e}");
    }

    #[test]
    fn rejects_implicit_row_beyond_limit() {
        let r = read(&sheet(r#"<row r="1048576"/><row><c><v>1</v></c></row>"#));
        let e = r.into_iter().find_map(|c| c.err()).unwrap();
        assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{e}");
    }

    #[test]
    fn rejects_column_beyond_limit() {
        let r = read(&sheet(
            r#"<row><c r="XFD1"><v>1</v></c><c><v>2</v></c></row>"#,
        ));
        assert!(r[0].is_ok());
        let e = r[1].as_ref().unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{e}");
    }

    #[test]
    fn rejects_row_mismatch_and_bad_ref() {
        let r = read(&sheet(r#"<row r="2"><c r="A3"><v>1</v></c></row>"#));
        let e = r[0].as_ref().unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{e}");
        assert!(e.to_string().contains("A3"), "{e}");
        let r = read(&sheet(r#"<row r="2"><c r="zz"><v>1</v></c></row>"#));
        assert!(matches!(
            r[0].as_ref().unwrap_err().kind(),
            ErrorKind::Corrupt(_)
        ));
    }

    #[test]
    fn styled_empty_cells_are_reported() {
        let (xml, sst, styles) = fixture("styled.xlsx");
        let cells: Vec<Cell> = read_with(&xml, &sst, &styles)
            .into_iter()
            .map(|c| c.unwrap())
            .collect();
        let get = |r: &str| cells.iter().find(|c| c.at == at(r)).unwrap();
        let b1 = get("B1");
        assert_eq!(b1.value, CellValue::Empty);
        assert_eq!(b1.style, 2);
        assert_eq!(b1.formula, None);
        assert_eq!(get("A3").style, 2);
        assert_eq!(get("B2").value, CellValue::Number(1234.5));
        assert_eq!(get("B7").value, CellValue::Number(150.0));
        assert_eq!(get("B7").at, at("B7"));
        assert_eq!(cells.len(), 14);
    }

    #[test]
    fn inline_strings_concatenate_and_decode() {
        let cells = ok(&sheet(concat!(
            r#"<row r="1"><c r="A1" t="inlineStr"><is><t>plain_x000D_</t></is></c>"#,
            r#"<c r="B1" t="inlineStr"><is><r><t>Ah</t></r><r><rPr><b/></rPr><t xml:space="preserve">met </t></r>"#,
            r#"<rPh sb="0" eb="1"><t>zz</t></rPh></is></c>"#,
            r#"<c r="C1" t="inlineStr"><is/></c></row>"#
        )));
        assert_eq!(cells[0].value, CellValue::Text("plain\r".into()));
        assert_eq!(cells[1].value, CellValue::Text("Ahmet ".into()));
        assert_eq!(cells[2].value, CellValue::Text(String::new()));
    }

    #[test]
    fn str_type_is_formula_text_result() {
        let cells = ok(&sheet(
            r#"<row><c t="str"><f>A2&amp;"x"</f><v>a &amp; b</v></c></row>"#,
        ));
        assert_eq!(cells[0].value, CellValue::Text("a & b".into()));
        assert_eq!(cells[0].formula.as_deref(), Some("A2&\"x\""));
    }

    #[test]
    fn date_type_converts_to_serial() {
        let v = |s: &str| {
            ok(&sheet(&format!(r#"<row><c t="d"><v>{s}</v></c></row>"#)))[0]
                .value
                .clone()
        };
        assert_eq!(v("2026-12-15"), CellValue::DateTime(46371.0));
        assert_eq!(v("1900-03-01"), CellValue::DateTime(61.0));
        assert_eq!(v("1900-02-28"), CellValue::DateTime(59.0));
        assert_eq!(v("1900-02-29"), CellValue::DateTime(60.0));
        assert_eq!(v("1900-01-01"), CellValue::DateTime(1.0));
        assert_eq!(v("2026-12-15T12:00"), CellValue::DateTime(46371.5));
        assert_eq!(v("2026-12-15T18:00:00"), CellValue::DateTime(46371.75));
        assert_eq!(v("2026-12-15T06:00:00.000"), CellValue::DateTime(46371.25));
        assert_eq!(v("2024-02-29"), CellValue::DateTime(45351.0));
        // time only, a UTC marker and offsets (ignored: wall-clock time)
        assert_eq!(v("12:00"), CellValue::DateTime(0.5));
        assert_eq!(v("18:00:00"), CellValue::DateTime(0.75));
        assert_eq!(v("06:00:00.000"), CellValue::DateTime(0.25));
        assert_eq!(v("00:00Z"), CellValue::DateTime(0.0));
        assert_eq!(v("2026-12-15T12:00:00Z"), CellValue::DateTime(46371.5));
        assert_eq!(v("2026-12-15T12:00+03:00"), CellValue::DateTime(46371.5));
        assert_eq!(
            v("2026-12-15T06:00:00.000-05:30"),
            CellValue::DateTime(46371.25)
        );
        assert_eq!(v("2026-12-15Z"), CellValue::DateTime(46371.0));
        assert_eq!(v("12:00+03:00"), CellValue::DateTime(0.5));
        for bad in [
            "2026-13-01",
            "2026-02-29",
            "2026-12-32",
            "1899-12-31",
            "2026-12-15T25:00",
            "2026-12-15T10:61",
            "15/12/2026",
            "",
            "2026-12-15T",
            "2026-12-15x",
            "25:00",
            "12:0",
            "12",
            "12:00:5",
            "12:00.5",
            "12:00+3:00",
            "2026-12-15T12:00+15:00",
            "2026-12-15T12:00+03:60",
            "2026-12-15T12:00ZZ",
            "Z",
        ] {
            let r = read(&sheet(&format!(r#"<row><c t="d"><v>{bad}</v></c></row>"#)));
            let e = r[0].as_ref().unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{bad}: {e}");
            assert!(e.to_string().contains("A1"), "{bad}: {e}");
        }
    }

    #[test]
    fn non_finite_numbers_are_rejected() {
        for bad in ["inf", "-inf", "NaN", "infinity", "1e999", "abc", "1.2.3"] {
            let r = read(&sheet(&format!(r#"<row><c><v>{bad}</v></c></row>"#)));
            let e = r[0].as_ref().unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{bad}: {e}");
        }
    }

    #[test]
    fn bad_typed_values_are_corrupt_with_cell_context() {
        for body in [
            r#"<c r="C7" t="s"><v>5</v></c>"#,
            r#"<c r="C7" t="s"><v>x</v></c>"#,
            r#"<c r="C7" t="b"><v>2</v></c>"#,
            r#"<c r="C7" t="e"><v>#BOGUS!</v></c>"#,
            r#"<c r="C7" t="q"><v>1</v></c>"#,
        ] {
            let r = read(&sheet(&format!(r#"<row r="7">{body}</row>"#)));
            let e = r[0].as_ref().unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{body}: {e}");
            assert!(e.to_string().contains("cell C7"), "{body}: {e}");
        }
    }

    #[test]
    fn bool_accepts_words() {
        let cells = ok(&sheet(
            r#"<row><c t="b"><v>true</v></c><c t="b"><v>0</v></c><c t="b"><v>false</v></c></row>"#,
        ));
        let v: Vec<_> = cells.iter().map(|c| c.value.clone()).collect();
        assert_eq!(
            v,
            [
                CellValue::Bool(true),
                CellValue::Bool(false),
                CellValue::Bool(false)
            ]
        );
    }

    #[test]
    fn shared_formula_master_and_dependent() {
        let cells = ok(&sheet(concat!(
            r#"<row r="1"><c r="A1"><f t="shared" ref="A1:A3" si="0">B1*2</f><v>2</v></c></row>"#,
            r#"<row r="2"><c r="A2"><f t="shared" si="0"/><v>4</v></c></row>"#,
            r#"<row r="3"><c r="A3"><f t="array" ref="A3">SUM(B1:B2)</f><v>6</v></c></row>"#,
        )));
        assert_eq!(cells[0].formula.as_deref(), Some("B1*2"));
        assert_eq!(cells[1].formula, None);
        assert_eq!(cells[1].value, CellValue::Number(4.0));
        assert_eq!(cells[2].formula.as_deref(), Some("SUM(B1:B2)"));
    }

    #[test]
    fn skips_foreign_content_and_prefixes() {
        let xml = concat!(
            r#"<x:worksheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
            r#"<x:cols><x:col min="1" max="1"/></x:cols>"#,
            r#"<x:sheetData><x:row r="1"><x:c r="A1"><x:extLst><x:ext><x:v>9</x:v></x:ext></x:extLst>"#,
            r#"<x:v>1</x:v></x:c><x:extLst/><x:c r="B1" s="3"/></x:row><x:row r="2"/></x:sheetData>"#,
            r#"<x:mergeCells><x:mergeCell ref="A1:B1"/></x:mergeCells></x:worksheet>"#
        );
        let cells = ok(xml.as_bytes());
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0].value, CellValue::Number(1.0));
        assert_eq!(cells[1].style, 3);
    }

    #[test]
    fn empty_sheet_data_yields_nothing() {
        assert!(ok(&sheet("")).is_empty());
        let xml = format!("<worksheet {NS}><sheetData/><mergeCells/></worksheet>");
        assert!(ok(xml.as_bytes()).is_empty());
        let xml = format!("<worksheet {NS}/>");
        assert!(ok(xml.as_bytes()).is_empty());
    }

    #[test]
    fn cdata_and_entities_in_values() {
        let cells = ok(&sheet(
            r#"<row><c t="str"><v><![CDATA[a<b]]> &amp; c</v></c></row>"#,
        ));
        assert_eq!(cells[0].value, CellValue::Text("a<b & c".into()));
    }

    #[test]
    fn a_bad_value_fails_only_its_cell() {
        let xml = sheet(concat!(
            r#"<row r="1"><c r="A1" t="b"><v>9</v></c><c r="B1" t="e"><v>#WHAT!</v></c>"#,
            r#"<c r="C1"><v>x</v></c><c r="D1" t="s"><v>7</v></c><c r="E1" t="d"><v>nope</v></c>"#,
            r#"<c r="F1" t="q"><f>1+1</f><v>1</v></c><c r="G1" s="-1"><v>1</v></c><c r="H1"><v>1</v></c></row>"#,
            r#"<row r="2"><c r="A2" t="b"><v>1</v></c></row>"#,
        ));
        let sst = empty_sst();
        let styles = Styles::new_default();
        let mut it = SheetReader::new(&xml, &sst, &styles, &Limits::default());
        for want in ["A1", "B1", "C1", "D1", "E1", "F1", "G1"] {
            let e = it.next().unwrap().unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Corrupt(_)), "{want}: {e}");
            assert!(e.to_string().starts_with(&format!("cell {want}: ")), "{e}");
            assert_eq!(it.last_at(), Some(at(want)));
            assert!(!it.is_fused());
        }
        assert_eq!(it.next().unwrap().unwrap().value, CellValue::Number(1.0));
        let a2 = it.next().unwrap().unwrap();
        assert_eq!((a2.at, a2.value), (at("A2"), CellValue::Bool(true)));
        assert!(it.next().is_none());
    }

    #[test]
    fn structural_errors_end_the_iterator() {
        let sst = empty_sst();
        let styles = Styles::new_default();
        for xml in [
            sheet(r#"<row r="x"><c><v>1</v></c></row><row><c><v>2</v></c></row>"#),
            sheet(r#"<row r="2"><c r="A3"><v>1</v></c><c><v>2</v></c></row>"#),
            sheet(r#"<row><c><v>1</c></row><row><c><v>2</v></c></row>"#),
        ] {
            let mut it = SheetReader::new(&xml, &sst, &styles, &Limits::default());
            assert!(it.next().unwrap().is_err());
            assert!(it.is_fused());
            assert!(it.next().is_none());
            assert!(it.next().is_none());
        }
    }

    #[test]
    fn without_values_reports_styles_and_formula_kinds() {
        let xml = sheet(concat!(
            r#"<row r="1"><c r="A1" s="3" t="e"><v>#BAD</v></c>"#,
            r#"<c r="B1"><f t="shared" ref="B1:B3" si="0">A1</f><v>1</v></c>"#,
            r#"<c r="C1"><f t="shared" si="0"/></c>"#,
            r#"<c r="D1"><f t="array" ref="D3:E1">A1:B2</f></c>"#,
            r#"<c r="E1"><f t="array">1</f></c><c r="F1"><f>1</f></c></row>"#,
        ));
        let sst = empty_sst();
        let styles = Styles::new_default();
        let mut it = SheetReader::new(&xml, &sst, &styles, &Limits::default()).without_values();
        let a1 = it.next().unwrap().unwrap();
        assert_eq!((a1.style, a1.value), (3, CellValue::Empty));
        assert_eq!(it.last_formula(), FormulaKind::None);
        let mut kinds = Vec::new();
        while let Some(c) = it.next() {
            c.unwrap();
            kinds.push(it.last_formula());
        }
        assert_eq!(
            kinds,
            [
                FormulaKind::SharedMaster,
                FormulaKind::Plain,
                FormulaKind::Array(at("D1"), at("E3")),
                FormulaKind::Array(at("E1"), at("E1")),
                FormulaKind::Plain,
            ]
        );
    }

    #[test]
    fn malformed_xml_is_an_error_not_a_panic() {
        let r = read(b"<worksheet><sheetData><row><c></row></sheetData></worksheet>");
        assert!(r.iter().any(|c| c.is_err()));
        let r = read(b"<notasheet><sheetData/></notasheet>");
        assert!(r.iter().any(|c| c.is_err()));
    }

    #[test]
    fn hostile_input_never_panics() {
        let (xml, sst, styles) = fixture("basic.xlsx");
        let run = |bytes: &[u8]| {
            for c in SheetReader::new(bytes, &sst, &styles, &Limits::default()) {
                let _ = c;
            }
        };
        for n in 0..xml.len() {
            run(&xml[..n]);
        }
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..1000 {
            let mut m = xml.clone();
            for _ in 0..(1 + next() % 4) {
                let i = (next() % m.len() as u64) as usize;
                m[i] = (next() & 0xFF) as u8;
            }
            run(&m);
        }
    }
}
