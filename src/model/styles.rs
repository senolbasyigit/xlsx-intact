//! The style sheet (`xl/styles.xml`, ECMA-376 Part 1 §18.8): date detection,
//! reading a cell's style and appending new styles without disturbing the
//! existing ones.

use crate::xml::{Event, Tag, XmlReader, escape_attr, raw_attrs};
use crate::{Error, Limits, Result};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// An opaque RGB color.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// A color as a style sheet stores it (§18.8.19).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum Color {
    /// The color the application picks (black text, no line color); also
    /// what an absent color means.
    #[default]
    Auto,
    /// An explicit RGB color.
    Rgb(Rgb),
    /// Color `index` of the workbook theme, lightened (`tint` > 0) or
    /// darkened (`tint` < 0) by up to 1.0.
    Theme {
        /// Index into the theme's color scheme.
        index: u8,
        /// Lightness change, from -1.0 to 1.0; 0.0 keeps the theme color.
        tint: f64,
    },
    /// An entry of the legacy indexed palette.
    Indexed(u8),
}

/// A font. `None` fields take the value of the workbook's default font.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Font {
    /// Typeface name, such as `"Calibri"`.
    pub name: Option<String>,
    /// Size in points.
    pub size: Option<f64>,
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Underline kind; `None` is not underlined.
    pub underline: Option<Underline>,
    /// Strikethrough.
    pub strike: bool,
    /// Text color.
    pub color: Color,
}

/// Underline kinds (§18.18.85).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Underline {
    /// One line.
    Single,
    /// Two lines.
    Double,
    /// One line below the descenders.
    SingleAccounting,
    /// Two lines below the descenders.
    DoubleAccounting,
}

/// A cell's background.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum Fill {
    /// No fill.
    #[default]
    None,
    /// A solid color.
    Solid(Color),
    /// A two-color pattern: `fg` draws the pattern over `bg`.
    Pattern {
        /// The pattern.
        kind: PatternKind,
        /// Pattern color.
        fg: Color,
        /// Background color.
        bg: Color,
    },
    /// A fill this crate does not model, such as a gradient. Writing a style
    /// read from the workbook keeps it unchanged.
    Other,
}

impl Underline {
    fn as_str(self) -> &'static str {
        match self {
            Underline::Single => "single",
            Underline::Double => "double",
            Underline::SingleAccounting => "singleAccounting",
            Underline::DoubleAccounting => "doubleAccounting",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [
            Underline::Single,
            Underline::Double,
            Underline::SingleAccounting,
            Underline::DoubleAccounting,
        ]
        .into_iter()
        .find(|u| u.as_str() == s.trim())
    }
}

/// Fill patterns other than none and solid (§18.18.55).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PatternKind {
    /// 75% gray.
    DarkGray,
    /// 50% gray.
    MediumGray,
    /// 25% gray.
    LightGray,
    /// 12.5% gray.
    Gray125,
    /// 6.25% gray.
    Gray0625,
    /// Thick horizontal stripes.
    DarkHorizontal,
    /// Thick vertical stripes.
    DarkVertical,
    /// Thick diagonal stripes, top left to bottom right.
    DarkDown,
    /// Thick diagonal stripes, bottom left to top right.
    DarkUp,
    /// Thick grid.
    DarkGrid,
    /// Thick trellis.
    DarkTrellis,
    /// Thin horizontal stripes.
    LightHorizontal,
    /// Thin vertical stripes.
    LightVertical,
    /// Thin diagonal stripes, top left to bottom right.
    LightDown,
    /// Thin diagonal stripes, bottom left to top right.
    LightUp,
    /// Thin grid.
    LightGrid,
    /// Thin trellis.
    LightTrellis,
}

/// Line styles of a border (§18.18.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BorderStyle {
    /// Thin line.
    Thin,
    /// Medium line.
    Medium,
    /// Thick line.
    Thick,
    /// Thin dashes.
    Dashed,
    /// Thin dots.
    Dotted,
    /// Double line.
    Double,
    /// Hairline.
    Hair,
    /// Medium dashes.
    MediumDashed,
    /// Thin dash-dot.
    DashDot,
    /// Medium dash-dot.
    MediumDashDot,
    /// Thin dash-dot-dot.
    DashDotDot,
    /// Medium dash-dot-dot.
    MediumDashDotDot,
    /// Slanted medium dash-dot.
    SlantDashDot,
}

/// One side of a border.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Border {
    /// Line style.
    pub style: BorderStyle,
    /// Line color.
    pub color: Color,
}

/// A cell's borders; `None` draws no line on that side.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Borders {
    /// Left side.
    pub left: Option<Border>,
    /// Right side.
    pub right: Option<Border>,
    /// Top side.
    pub top: Option<Border>,
    /// Bottom side.
    pub bottom: Option<Border>,
    /// Diagonal line, drawn in the directions below.
    pub diagonal: Option<Border>,
    /// Draw the diagonal from bottom left to top right.
    pub diagonal_up: bool,
    /// Draw the diagonal from top left to bottom right.
    pub diagonal_down: bool,
}

impl Borders {
    /// The same line, in the automatic color, on all four sides (no diagonal).
    #[must_use]
    pub fn all(style: BorderStyle) -> Self {
        let side = Some(Border {
            style,
            color: Color::Auto,
        });
        Self {
            left: side,
            right: side,
            top: side,
            bottom: side,
            ..Self::default()
        }
    }
}

/// Horizontal alignment; general alignment (text left, numbers right) is
/// `None` in [`Align::h`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum HAlign {
    /// Left-aligned.
    Left,
    /// Centered.
    Center,
    /// Right-aligned.
    Right,
    /// Repeats the content to fill the cell.
    Fill,
    /// Justified.
    Justify,
    /// Centered across the selection.
    CenterContinuous,
    /// Distributed.
    Distributed,
}

/// Vertical alignment.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum VAlign {
    /// Top.
    Top,
    /// Centered.
    Center,
    /// Bottom.
    Bottom,
    /// Justified.
    Justify,
    /// Distributed.
    Distributed,
}

/// Text placement in a cell.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Align {
    /// Horizontal alignment; `None` is general.
    pub h: Option<HAlign>,
    /// Vertical alignment; `None` is the default (bottom).
    pub v: Option<VAlign>,
    /// Wrap text.
    pub wrap: bool,
    /// Indent level.
    pub indent: u8,
    /// Text rotation in degrees: 0–90 counterclockwise, 91–180 clockwise
    /// (as 90 + degrees), 255 for vertical stacked text.
    pub rotation: i16,
    /// Shrink the text to fit the cell.
    pub shrink: bool,
}

/// Cell protection; takes effect only when the sheet is protected.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Protection {
    /// The cell cannot be edited. Excel's default is `true`.
    pub locked: bool,
    /// The formula is hidden.
    pub hidden: bool,
}

impl Default for Protection {
    fn default() -> Self {
        Self {
            locked: true,
            hidden: false,
        }
    }
}

/// The formatting of a cell.
///
/// `Style::default()` (or [`Style::new`]) is the workbook's default cell
/// format. Build one with the chained setters
/// (`Style::new().bold().fill(Color::Rgb(Rgb(255, 255, 0)))`) or by
/// assigning fields to a default value; the fields are public for reading.
/// A style also remembers which cell format it was read from, so it cannot
/// be built with a struct literal; equality ignores that.
#[derive(Clone, Debug, Default)]
pub struct Style {
    /// Font.
    pub font: Font,
    /// Background.
    pub fill: Fill,
    /// Borders.
    pub borders: Borders,
    /// Number format code such as `"0.00"` or `"dd.mm.yyyy"`; `None` is General.
    /// `Some("General")` maps to the General format too, so reading the style
    /// back gives `None`.
    pub number_format: Option<String>,
    /// Alignment.
    pub align: Align,
    /// Protection.
    pub protection: Protection,
    /// The cell format this style was read from, if any.
    pub(crate) origin: Option<Origin>,
}

/// A cell format of one style sheet, where a [`Style`] was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    /// [`Styles::id`] of the style sheet.
    pub(crate) sheet: u64,
    pub(crate) xf: u32,
}

/// Source of [`Styles::id`].
static NEXT_SHEET_ID: AtomicU64 = AtomicU64::new(1);

impl PartialEq for Style {
    fn eq(&self, other: &Self) -> bool {
        self.font == other.font
            && self.fill == other.fill
            && self.borders == other.borders
            && self.number_format == other.number_format
            && self.align == other.align
            && self.protection == other.protection
    }
}

impl Style {
    /// The workbook's default cell format; same as `Style::default()`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bold font.
    #[must_use]
    pub fn bold(mut self) -> Self {
        self.font.bold = true;
        self
    }

    /// Italic font.
    #[must_use]
    pub fn italic(mut self) -> Self {
        self.font.italic = true;
        self
    }

    /// Underlined font.
    #[must_use]
    pub fn underline(mut self, u: Underline) -> Self {
        self.font.underline = Some(u);
        self
    }

    /// Struck-through font.
    #[must_use]
    pub fn strike(mut self) -> Self {
        self.font.strike = true;
        self
    }

    /// Typeface name.
    #[must_use]
    pub fn font_name(mut self, name: &str) -> Self {
        self.font.name = Some(name.to_owned());
        self
    }

    /// Font size in points.
    #[must_use]
    pub fn size(mut self, points: f64) -> Self {
        self.font.size = Some(points);
        self
    }

    /// Text color.
    #[must_use]
    pub fn color(mut self, c: Color) -> Self {
        self.font.color = c;
        self
    }

    /// Solid background color.
    #[must_use]
    pub fn fill(mut self, c: Color) -> Self {
        self.fill = Fill::Solid(c);
        self
    }

    /// The same line on all four sides, see [`Borders::all`].
    #[must_use]
    pub fn border(mut self, style: BorderStyle) -> Self {
        self.borders = Borders::all(style);
        self
    }

    /// Horizontal alignment.
    #[must_use]
    pub fn h_align(mut self, h: HAlign) -> Self {
        self.align.h = Some(h);
        self
    }

    /// Vertical alignment.
    #[must_use]
    pub fn v_align(mut self, v: VAlign) -> Self {
        self.align.v = Some(v);
        self
    }

    /// Wrap text.
    #[must_use]
    pub fn wrap(mut self) -> Self {
        self.align.wrap = true;
        self
    }

    /// Number format code, such as `"#,##0.00"`.
    #[must_use]
    pub fn number_format(mut self, code: &str) -> Self {
        self.number_format = Some(code.to_owned());
        self
    }

    /// Whether the cell is locked when the sheet is protected.
    #[must_use]
    pub fn locked(mut self, locked: bool) -> Self {
        self.protection.locked = locked;
        self
    }
}

impl BorderStyle {
    fn as_str(self) -> &'static str {
        match self {
            BorderStyle::Thin => "thin",
            BorderStyle::Medium => "medium",
            BorderStyle::Thick => "thick",
            BorderStyle::Dashed => "dashed",
            BorderStyle::Dotted => "dotted",
            BorderStyle::Double => "double",
            BorderStyle::Hair => "hair",
            BorderStyle::MediumDashed => "mediumDashed",
            BorderStyle::DashDot => "dashDot",
            BorderStyle::MediumDashDot => "mediumDashDot",
            BorderStyle::DashDotDot => "dashDotDot",
            BorderStyle::MediumDashDotDot => "mediumDashDotDot",
            BorderStyle::SlantDashDot => "slantDashDot",
        }
    }
}

impl BorderStyle {
    const ALL: [BorderStyle; 13] = [
        BorderStyle::Thin,
        BorderStyle::Medium,
        BorderStyle::Thick,
        BorderStyle::Dashed,
        BorderStyle::Dotted,
        BorderStyle::Double,
        BorderStyle::Hair,
        BorderStyle::MediumDashed,
        BorderStyle::DashDot,
        BorderStyle::MediumDashDot,
        BorderStyle::DashDotDot,
        BorderStyle::MediumDashDotDot,
        BorderStyle::SlantDashDot,
    ];

    /// `None` for `none` and unknown names.
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.as_str() == s)
    }
}

impl PatternKind {
    const ALL: [PatternKind; 17] = [
        PatternKind::DarkGray,
        PatternKind::MediumGray,
        PatternKind::LightGray,
        PatternKind::Gray125,
        PatternKind::Gray0625,
        PatternKind::DarkHorizontal,
        PatternKind::DarkVertical,
        PatternKind::DarkDown,
        PatternKind::DarkUp,
        PatternKind::DarkGrid,
        PatternKind::DarkTrellis,
        PatternKind::LightHorizontal,
        PatternKind::LightVertical,
        PatternKind::LightDown,
        PatternKind::LightUp,
        PatternKind::LightGrid,
        PatternKind::LightTrellis,
    ];

    fn as_str(self) -> &'static str {
        match self {
            PatternKind::DarkGray => "darkGray",
            PatternKind::MediumGray => "mediumGray",
            PatternKind::LightGray => "lightGray",
            PatternKind::Gray125 => "gray125",
            PatternKind::Gray0625 => "gray0625",
            PatternKind::DarkHorizontal => "darkHorizontal",
            PatternKind::DarkVertical => "darkVertical",
            PatternKind::DarkDown => "darkDown",
            PatternKind::DarkUp => "darkUp",
            PatternKind::DarkGrid => "darkGrid",
            PatternKind::DarkTrellis => "darkTrellis",
            PatternKind::LightHorizontal => "lightHorizontal",
            PatternKind::LightVertical => "lightVertical",
            PatternKind::LightDown => "lightDown",
            PatternKind::LightUp => "lightUp",
            PatternKind::LightGrid => "lightGrid",
            PatternKind::LightTrellis => "lightTrellis",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

impl VAlign {
    fn as_str(self) -> &'static str {
        match self {
            VAlign::Top => "top",
            VAlign::Center => "center",
            VAlign::Bottom => "bottom",
            VAlign::Justify => "justify",
            VAlign::Distributed => "distributed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
            VAlign::Justify,
            VAlign::Distributed,
        ]
        .into_iter()
        .find(|v| v.as_str() == s)
    }
}

impl HAlign {
    fn as_str(self) -> &'static str {
        match self {
            HAlign::Left => "left",
            HAlign::Center => "center",
            HAlign::Right => "right",
            HAlign::Fill => "fill",
            HAlign::Justify => "justify",
            HAlign::CenterContinuous => "centerContinuous",
            HAlign::Distributed => "distributed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ]
        .into_iter()
        .find(|h| h.as_str() == s)
    }
}

/// Built-in number formats (§18.8.30) that have a fixed format code.
const BUILTIN_FORMATS: [(u32, &str); 28] = [
    (0, "General"),
    (1, "0"),
    (2, "0.00"),
    (3, "#,##0"),
    (4, "#,##0.00"),
    (9, "0%"),
    (10, "0.00%"),
    (11, "0.00E+00"),
    (12, "# ?/?"),
    (13, "# ??/??"),
    (14, "mm-dd-yy"),
    (15, "d-mmm-yy"),
    (16, "d-mmm"),
    (17, "mmm-yy"),
    (18, "h:mm AM/PM"),
    (19, "h:mm:ss AM/PM"),
    (20, "h:mm"),
    (21, "h:mm:ss"),
    (22, "m/d/yy h:mm"),
    (37, "#,##0 ;(#,##0)"),
    (38, "#,##0 ;[Red](#,##0)"),
    (39, "#,##0.00;(#,##0.00)"),
    (40, "#,##0.00;[Red](#,##0.00)"),
    (45, "mm:ss"),
    (46, "[h]:mm:ss"),
    (47, "mmss.0"),
    (48, "##0.0E+0"),
    (49, "@"),
];

/// Whether built-in format `id` displays a date or time. Ids with a fixed
/// code go through [`is_date_format`], so 14–22, 45 and 47 are dates while
/// 46 (`[h]:mm:ss`, a duration, spec §7.3) is not; the locale-dependent ids
/// without a fixed code (27–36, 50–58) are dates.
fn is_builtin_date(id: u32) -> bool {
    match BUILTIN_FORMATS.iter().find(|(i, _)| *i == id) {
        Some((_, code)) => is_date_format(code),
        None => matches!(id, 27..=36 | 50..=58),
    }
}

/// Whether a custom number format code shows a date or time.
///
/// Only the first section (before `;`) counts. Quoted text, `\x` escapes,
/// `_x` / `*x` padding and bracketed parts (`[Red]`, `[$-41F]`) are skipped;
/// any remaining `d y m h s` makes it a date. A bracketed elapsed-time token
/// (`[h]`, `[mm]`, `[ss]`) marks a duration, which is not a date.
fn is_date_format(code: &str) -> bool {
    let b = code.as_bytes();
    let mut found = false;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b';' => break,
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += 1;
                }
            }
            // The next byte is literal (or a padding character); a multi-byte
            // character leaves only non-ASCII bytes, which match nothing.
            b'\\' | b'_' | b'*' => i += 1,
            b'[' => {
                let start = i + 1;
                while i < b.len() && b[i] != b']' {
                    i += 1;
                }
                let inner = &b[start.min(i)..i];
                let elapsed = !inner.is_empty()
                    && b"hms"
                        .iter()
                        .any(|&t| inner.iter().all(|c| c.to_ascii_lowercase() == t));
                if elapsed {
                    return false;
                }
            }
            c if matches!(c.to_ascii_lowercase(), b'd' | b'y' | b'm' | b'h' | b's') => {
                found = true;
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// Children of `styleSheet` in schema order (CT_Stylesheet).
const ORDER: [&str; 11] = [
    "numFmts",
    "fonts",
    "fills",
    "borders",
    "cellStyleXfs",
    "cellXfs",
    "cellStyles",
    "dxfs",
    "tableStyles",
    "colors",
    "extLst",
];

/// The sections `add` appends to: (section, item, index in `ORDER`).
const SECTIONS: [(&str, &str, usize); 5] = [
    ("numFmts", "numFmt", 0),
    ("fonts", "font", 1),
    ("fills", "fill", 2),
    ("borders", "border", 3),
    ("cellXfs", "xf", 5),
];
const NUM_FMTS: usize = 0;
const FONTS: usize = 1;
const FILLS: usize = 2;
const BORDERS: usize = 3;
const XFS: usize = 4;
/// Differential formats: what conditional formatting lays over a cell.
const DXFS: (&str, &str, usize) = ("dxfs", "dxf", 7);

/// Levels of the element tree kept: styleSheet > section > item > child >
/// grandchild (`fill > patternFill > fgColor`). Deeper content is only
/// carried along as bytes.
const TREE_DEPTH: usize = 5;

/// An element of the kept tree with its byte range in the source.
#[derive(Debug)]
struct Node {
    /// Qualified name as written.
    name: String,
    attrs: Vec<(String, String)>,
    /// Offset of the opening `<`.
    start: usize,
    /// Just past the start tag.
    open_end: usize,
    /// Offset of the end tag (`open_end` for an empty element).
    close_start: usize,
    /// Just past the element.
    end: usize,
    empty: bool,
    children: Vec<Node>,
}

impl Node {
    fn from_tag(tag: &Tag<'_>, empty: bool) -> Result<Self> {
        let mut attrs = Vec::new();
        for a in tag.attrs() {
            let (k, v) = a?;
            attrs.push((String::from_utf8_lossy(k).into_owned(), v.into_owned()));
        }
        Ok(Node {
            name: String::from_utf8_lossy(tag.name).into_owned(),
            attrs,
            start: tag.start,
            open_end: tag.end,
            close_start: tag.end,
            end: tag.end,
            empty,
            children: Vec::new(),
        })
    }

    /// A placeholder element with no name, attributes or children.
    fn empty() -> Self {
        Node {
            name: String::new(),
            attrs: Vec::new(),
            start: 0,
            open_end: 0,
            close_start: 0,
            end: 0,
            empty: true,
            children: Vec::new(),
        }
    }

    /// A boolean attribute: `1`/`true` or `0`/`false`; `None` if absent or
    /// anything else.
    fn bool_attr(&self, name: &str) -> Option<bool> {
        match self.attr(name)?.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        }
    }

    fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn child(&self, local: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.local() == local)
    }

    fn raw<'a>(&self, src: &'a [u8]) -> &'a [u8] {
        src.get(self.start..self.end).unwrap_or_default()
    }

    /// A `<b/>`-style flag: present and not `val="0"`/`"false"`.
    fn flag(&self, local: &str) -> bool {
        self.child(local)
            .is_some_and(|c| !matches!(c.attr("val"), Some("0" | "false")))
    }

    fn num(&self, attr: &str) -> u32 {
        self.attr(attr)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    }

    /// The start tag rebuilt with `count` set (when given).
    fn open_tag(&self, count: Option<&str>) -> Vec<u8> {
        let mut s = format!("<{}", self.name);
        let mut wrote_count = false;
        for (k, v) in &self.attrs {
            let v = match count {
                Some(c) if k == "count" => {
                    wrote_count = true;
                    c
                }
                _ => v.as_str(),
            };
            s.push_str(&format!(" {k}=\"{}\"", escape_attr(v)));
        }
        if let (Some(c), false) = (count, wrote_count) {
            s.push_str(&format!(" count=\"{c}\""));
        }
        s.push('>');
        s.into_bytes()
    }
}

/// The `<xf>` element `raw` with `numFmtId` set to `id` and
/// `applyNumberFormat` to `1`; every other byte is kept. Values are replaced
/// in place (keeping their quotes); a missing `numFmtId` is added right after
/// the element name and a missing `applyNumberFormat` after the last
/// attribute. `None` when `raw` does not start with a well-formed tag.
fn set_num_fmt_attrs(raw: &[u8], id: u32) -> Option<Vec<u8>> {
    let mut r = XmlReader::new(raw, &Limits::default());
    let tag = loop {
        match r.next().ok()?? {
            Event::Start(t) | Event::Empty(t) => break t,
            Event::Text(_) | Event::Comment | Event::Decl | Event::Pi => {}
            _ => return None,
        }
    };
    let attrs = raw_attrs(&tag).ok()?;
    let close = if raw.get(..tag.end)?.ends_with(b"/>") {
        tag.end - 2
    } else {
        tag.end - 1
    };
    let name_end = tag.start + 1 + tag.name.len();
    // (start, end, replacement), applied in order.
    let mut splices: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    match attrs.iter().find(|a| a.name == b"numFmtId") {
        Some(a) => splices.push((a.value.start, a.value.end, id.to_string().into_bytes())),
        None => splices.push((
            name_end,
            name_end,
            format!(r#" numFmtId="{id}""#).into_bytes(),
        )),
    }
    match attrs.iter().find(|a| a.name == b"applyNumberFormat") {
        Some(a) => splices.push((a.value.start, a.value.end, b"1".to_vec())),
        None => {
            let after = attrs
                .iter()
                .map(|a| a.value.end + 1)
                .max()
                .unwrap_or(name_end)
                .min(close);
            splices.push((after, after, br#" applyNumberFormat="1""#.to_vec()));
        }
    }
    splices.sort_by_key(|s| (s.0, s.1));
    let mut out = Vec::with_capacity(raw.len() + 48);
    let mut pos = 0;
    for (start, end, bytes) in splices {
        out.extend_from_slice(raw.get(pos..start)?);
        out.extend_from_slice(&bytes);
        pos = end;
    }
    out.extend_from_slice(raw.get(pos..)?);
    Some(out)
}

/// Builds the element tree down to [`TREE_DEPTH`] levels.
fn parse_tree(xml: &[u8], limits: &Limits) -> Result<Node> {
    fn attach(open: &mut [Node], root: &mut Option<Node>, n: Node) {
        match open.last_mut() {
            Some(parent) => parent.children.push(n),
            None => *root = Some(n),
        }
    }
    let mut r = XmlReader::new(xml, limits);
    let mut open: Vec<Node> = Vec::new();
    let mut root = None;
    // Depth inside an element below the kept levels.
    let mut skipped = 0usize;
    loop {
        let before = r.position();
        let Some(ev) = r.next()? else { break };
        match ev {
            Event::Start(tag) | Event::Empty(tag) => {
                let empty = matches!(ev, Event::Empty(_));
                if skipped > 0 || open.len() >= TREE_DEPTH {
                    for a in tag.attrs() {
                        a?;
                    }
                    skipped += usize::from(!empty);
                    continue;
                }
                let node = Node::from_tag(&tag, empty)?;
                if empty {
                    attach(&mut open, &mut root, node);
                } else {
                    open.push(node);
                }
            }
            Event::End(_) => {
                if skipped > 0 {
                    skipped -= 1;
                    continue;
                }
                let mut n = open
                    .pop()
                    .ok_or_else(|| Error::corrupt("unbalanced end tag"))?;
                n.close_start = before;
                n.end = r.position();
                attach(&mut open, &mut root, n);
            }
            _ => {}
        }
    }
    root.ok_or_else(|| Error::corrupt("style sheet has no root element"))
}

/// Parses `FFRRGGBB` or `RRGGBB`.
fn parse_rgb(s: &str) -> Option<Rgb> {
    let hex = match s.len() {
        8 => s.get(2..)?,
        6 => s,
        _ => return None,
    };
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(hex, 16).ok()?;
    Some(Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// A `CT_Color` element (§18.8.9); absent, automatic, the system foreground
/// (`indexed="64"`) and unreadable colors are [`Color::Auto`]. An `rgb`
/// color's tint is not modeled.
fn color_model(c: Option<&Node>) -> Color {
    let Some(c) = c else { return Color::Auto };
    if c.bool_attr("auto") == Some(true) {
        return Color::Auto;
    }
    if let Some(rgb) = c.attr("rgb").and_then(|v| parse_rgb(v.trim())) {
        return Color::Rgb(rgb);
    }
    if let Some(index) = c.attr("theme").and_then(|v| v.trim().parse().ok()) {
        let tint = c
            .attr("tint")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|t| t.is_finite())
            .unwrap_or(0.0);
        return Color::Theme { index, tint };
    }
    match c.attr("indexed").and_then(|v| v.trim().parse::<u8>().ok()) {
        Some(64) | None => Color::Auto,
        Some(i) => Color::Indexed(i),
    }
}

/// A `<font>` element (§18.8.22).
fn font_model(f: &Node) -> Font {
    let val = |name: &str| f.child(name).and_then(|c| c.attr("val")).map(str::trim);
    Font {
        name: val("name").map(str::to_owned),
        size: val("sz")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite()),
        bold: f.flag("b"),
        italic: f.flag("i"),
        underline: match f.child("u") {
            None => None,
            Some(u) => match u.attr("val") {
                None => Some(Underline::Single),
                Some(v) => Underline::parse(v),
            },
        },
        strike: f.flag("strike"),
        color: color_model(f.child("color")),
    }
}

/// A `<fill>` element (§18.8.20). Gradients and unknown patterns are
/// [`Fill::Other`].
fn fill_model(f: &Node) -> Fill {
    let Some(p) = f.child("patternFill") else {
        return if f.child("gradientFill").is_some() {
            Fill::Other
        } else {
            Fill::None
        };
    };
    let fg = color_model(p.child("fgColor"));
    let kind = match p.attr("patternType").map(str::trim) {
        None | Some("none") => return Fill::None,
        Some("solid") => return Fill::Solid(fg),
        Some(t) => match PatternKind::parse(t) {
            Some(k) => k,
            None => return Fill::Other,
        },
    };
    Fill::Pattern {
        kind,
        fg,
        bg: color_model(p.child("bgColor")),
    }
}

/// A `<border>` element (§18.8.4). `start`/`end` stand for left/right when
/// those are absent.
fn border_model(b: &Node) -> Borders {
    let side = |names: &[&str]| {
        let n = names.iter().find_map(|name| b.child(name))?;
        let style = BorderStyle::parse(n.attr("style")?.trim())?;
        Some(Border {
            style,
            color: color_model(n.child("color")),
        })
    };
    Borders {
        left: side(&["left", "start"]),
        right: side(&["right", "end"]),
        top: side(&["top"]),
        bottom: side(&["bottom"]),
        diagonal: side(&["diagonal"]),
        diagonal_up: b.bool_attr("diagonalUp") == Some(true),
        diagonal_down: b.bool_attr("diagonalDown") == Some(true),
    }
}

/// The alignment and protection of an `<xf>` element (§18.8.1, §18.8.33).
fn xf_model(x: &Node) -> (Align, Protection) {
    let mut align = Align::default();
    if let Some(a) = x.child("alignment") {
        align.h = a.attr("horizontal").and_then(|v| HAlign::parse(v.trim()));
        align.v = a.attr("vertical").and_then(|v| VAlign::parse(v.trim()));
        align.wrap = a.bool_attr("wrapText") == Some(true);
        align.indent = a
            .attr("indent")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(0, |i| u8::try_from(i).unwrap_or(u8::MAX));
        align.rotation = a
            .attr("textRotation")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        align.shrink = a.bool_attr("shrinkToFit") == Some(true);
    }
    let mut protection = Protection::default();
    if let Some(p) = x.child("protection") {
        protection.locked = p.bool_attr("locked").unwrap_or(true);
        protection.hidden = p.bool_attr("hidden") == Some(true);
    }
    (align, protection)
}

/// A color element `<{p}{name} .../>`; automatic is `indexed="64"`.
pub(crate) fn color_xml(p: &str, name: &str, c: Color) -> String {
    let attrs = match c {
        Color::Auto => r#"indexed="64""#.to_owned(),
        Color::Rgb(rgb) => format!(r#"rgb="{}""#, rgb_attr(rgb)),
        Color::Theme { index, tint: 0.0 } => format!(r#"theme="{index}""#),
        Color::Theme { index, tint } => format!(r#"theme="{index}" tint="{tint}""#),
        Color::Indexed(i) => format!(r#"indexed="{i}""#),
    };
    format!("<{p}{name} {attrs}/>")
}

fn bit(on: bool) -> String {
    if on { "1" } else { "0" }.to_owned()
}

/// An `<alignment>` element with the non-default values of `a`.
fn alignment_xml(p: &str, a: &Align) -> String {
    let mut xml = format!("<{p}alignment");
    if let Some(h) = a.h {
        xml.push_str(&format!(r#" horizontal="{}""#, h.as_str()));
    }
    if let Some(v) = a.v {
        xml.push_str(&format!(r#" vertical="{}""#, v.as_str()));
    }
    if a.rotation != 0 {
        xml.push_str(&format!(r#" textRotation="{}""#, a.rotation));
    }
    if a.wrap {
        xml.push_str(r#" wrapText="1""#);
    }
    if a.indent != 0 {
        xml.push_str(&format!(r#" indent="{}""#, a.indent));
    }
    if a.shrink {
        xml.push_str(r#" shrinkToFit="1""#);
    }
    xml.push_str("/>");
    xml
}

/// A `<protection>` element with the non-default values of `p`.
fn protection_xml(prefix: &str, p: &Protection) -> String {
    let mut xml = format!("<{prefix}protection");
    if !p.locked {
        xml.push_str(r#" locked="0""#);
    }
    if p.hidden {
        xml.push_str(r#" hidden="1""#);
    }
    xml.push_str("/>");
    xml
}

/// The `<alignment>` attributes that change `old` into `new`, defaults
/// written out (`general`, `bottom`, `0`).
fn align_sets(old: &Align, new: &Align) -> Vec<(&'static str, String)> {
    let mut sets = Vec::new();
    if old.h != new.h {
        sets.push((
            "horizontal",
            new.h.map_or("general", HAlign::as_str).to_owned(),
        ));
    }
    if old.v != new.v {
        sets.push((
            "vertical",
            new.v.map_or("bottom", VAlign::as_str).to_owned(),
        ));
    }
    if old.rotation != new.rotation {
        sets.push(("textRotation", new.rotation.to_string()));
    }
    if old.wrap != new.wrap {
        sets.push(("wrapText", bit(new.wrap)));
    }
    if old.indent != new.indent {
        sets.push(("indent", new.indent.to_string()));
    }
    if old.shrink != new.shrink {
        sets.push(("shrinkToFit", bit(new.shrink)));
    }
    sets
}

/// A replacement of `raw[start..end]`.
type Splice = (usize, usize, Vec<u8>);

/// Splices that set `sets` on the start tag at offset `at` of `raw`:
/// existing values are replaced in place (keeping their quotes), missing
/// attributes are added after the last one. `None` when there is no
/// well-formed tag at `at`.
fn attr_splices(raw: &[u8], at: usize, sets: &[(&str, String)]) -> Option<Vec<Splice>> {
    let slice = raw.get(at..)?;
    let mut r = XmlReader::new(slice, &Limits::default());
    let tag = match r.next().ok()?? {
        Event::Start(t) | Event::Empty(t) => t,
        _ => return None,
    };
    let attrs = raw_attrs(&tag).ok()?;
    let close = if slice.get(..tag.end)?.ends_with(b"/>") {
        tag.end - 2
    } else {
        tag.end - 1
    };
    let name_end = tag.start + 1 + tag.name.len();
    let after = attrs
        .iter()
        .map(|a| a.value.end + 1)
        .max()
        .unwrap_or(name_end)
        .min(close);
    let mut out = Vec::new();
    let mut added = String::new();
    for (name, value) in sets {
        let value = escape_attr(value).to_string();
        match attrs.iter().find(|a| a.name == name.as_bytes()) {
            Some(a) => out.push((at + a.value.start, at + a.value.end, value.into_bytes())),
            None => added.push_str(&format!(r#" {name}="{value}""#)),
        }
    }
    if !added.is_empty() {
        out.push((at + after, at + after, added.into_bytes()));
    }
    Some(out)
}

/// `raw` with the splices applied; insertions at one offset keep their
/// order. `None` if two splices overlap or one is out of range.
fn apply_splices(raw: &[u8], mut splices: Vec<Splice>) -> Option<Vec<u8>> {
    splices.sort_by_key(|s| (s.0, s.1));
    let mut out = Vec::with_capacity(raw.len() + 64);
    let mut pos = 0;
    for (start, end, bytes) in splices {
        if start < pos {
            return None;
        }
        out.extend_from_slice(raw.get(pos..start)?);
        out.extend_from_slice(&bytes);
        pos = end;
    }
    out.extend_from_slice(raw.get(pos..)?);
    Some(out)
}

/// The record indices of an `<xf>` element.
fn xf_indices(x: &Node) -> Xf {
    Xf {
        num_fmt: x.num("numFmtId"),
        font: x.num("fontId"),
        fill: x.num("fillId"),
        border: x.num("borderId"),
    }
}

/// Whether the element's attributes are all in `known` (namespace
/// declarations aside) and it has no children.
fn only_attrs(n: &Node, known: &[&str]) -> bool {
    n.children.is_empty()
        && n.attrs
            .iter()
            .all(|(k, _)| known.contains(&k.as_str()) || k == "xmlns" || k.starts_with("xmlns:"))
}

/// Whether `children` holds each local name at most once.
fn no_repeats<'a>(children: impl IntoIterator<Item = &'a Node>) -> bool {
    let mut seen = HashSet::new();
    children.into_iter().all(|c| seen.insert(c.local()))
}

/// Whether [`color_model`] reads this color element without loss.
fn color_exact(c: &Node) -> bool {
    if !only_attrs(c, &["rgb", "theme", "tint", "indexed", "auto"]) {
        return false;
    }
    let has = |k| c.attr(k).is_some();
    let n = c.attrs.len();
    if has("auto") {
        n == 1 && c.bool_attr("auto") == Some(true)
    } else if has("rgb") {
        n == 1 && c.attr("rgb").and_then(|v| parse_rgb(v.trim())).is_some()
    } else if has("theme") {
        c.attr("theme")
            .and_then(|v| v.trim().parse::<u8>().ok())
            .is_some()
            && n == 1 + usize::from(has("tint"))
            && c.attr("tint")
                .is_none_or(|v| v.trim().parse::<f64>().is_ok_and(f64::is_finite))
    } else {
        n == 1
            && c.attr("indexed")
                .and_then(|v| v.trim().parse::<u8>().ok())
                .is_some()
    }
}

fn flag_exact(n: &Node) -> bool {
    only_attrs(n, &["val"])
        && n.attr("val")
            .is_none_or(|v| matches!(v, "0" | "1" | "true" | "false"))
}

/// The reuse key of a record in `section`, or `None` if the model does not
/// describe it without loss. `src` holds the bytes `n`'s offsets refer to.
fn record_key(section: usize, n: &Node, src: &[u8]) -> Option<Key> {
    let plain = n
        .attrs
        .iter()
        .all(|(k, _)| k == "xmlns" || k.starts_with("xmlns:"));
    match section {
        FONTS => {
            let modeled = |c: &&Node| MODELED_FONT.contains(&c.local());
            let exact = plain
                && no_repeats(n.children.iter().filter(modeled))
                && n.children.iter().filter(modeled).all(|c| match c.local() {
                    "color" => color_exact(c),
                    "u" => {
                        only_attrs(c, &["val"])
                            && c.attr("val")
                                .is_none_or(|v| v == "none" || Underline::parse(v).is_some())
                    }
                    "sz" => {
                        only_attrs(c, &["val"])
                            && c.attr("val")
                                .is_some_and(|v| v.trim().parse::<f64>().is_ok_and(f64::is_finite))
                    }
                    "name" => only_attrs(c, &["val"]) && c.attr("val").is_some(),
                    _ => flag_exact(c),
                });
            let sig = n
                .children
                .iter()
                .filter(|c| !modeled(c))
                .flat_map(|c| c.raw(src).iter().copied())
                .collect();
            exact.then(|| Key::Font(format!("{:?}", font_model(n)), sig))
        }
        FILLS => {
            let exact = plain
                && match n.children.as_slice() {
                    [] => true,
                    [p] => {
                        p.local() == "patternFill"
                            && p.attrs.iter().all(|(k, _)| k == "patternType")
                            && no_repeats(&p.children)
                            && p.children.iter().all(|c| {
                                matches!(c.local(), "fgColor" | "bgColor") && color_exact(c)
                            })
                    }
                    _ => false,
                };
            let model = fill_model(n);
            (exact && model != Fill::Other).then(|| Key::Fill(format!("{model:?}")))
        }
        BORDERS => {
            let exact = n.attrs.iter().all(|(k, v)| match k.as_str() {
                "diagonalUp" | "diagonalDown" => matches!(v.as_str(), "0" | "1" | "true" | "false"),
                k => k == "xmlns" || k.starts_with("xmlns:"),
            }) && no_repeats(&n.children)
                && n.children.iter().all(|side| {
                    matches!(
                        side.local(),
                        "left" | "right" | "top" | "bottom" | "diagonal"
                    ) && side.attrs.iter().all(|(k, v)| {
                        k == "style" && (v == "none" || BorderStyle::parse(v).is_some())
                    }) && match side.children.as_slice() {
                        [] => true,
                        [c] => c.local() == "color" && color_exact(c),
                        _ => false,
                    }
                });
            exact.then(|| Key::Border(format!("{:?}", border_model(n))))
        }
        XFS => {
            let plain_attrs = n
                .attrs
                .iter()
                .all(|(k, _)| PLAIN_XF_ATTRS.contains(&k.as_str()))
                && matches!(n.attr("xfId"), None | Some("0"));
            let bool_ok = |v: &str| matches!(v, "0" | "1" | "true" | "false");
            let plain_children = no_repeats(&n.children)
                && n.children.iter().all(|c| match c.local() {
                    "alignment" => {
                        c.children.is_empty()
                            && c.attrs.iter().all(|(k, v)| {
                                let v = v.trim();
                                match k.as_str() {
                                    "horizontal" => v == "general" || HAlign::parse(v).is_some(),
                                    "vertical" => VAlign::parse(v).is_some(),
                                    "wrapText" | "shrinkToFit" => bool_ok(v),
                                    "indent" => v.parse::<u8>().is_ok(),
                                    "textRotation" => v.parse::<i16>().is_ok(),
                                    _ => false,
                                }
                            })
                    }
                    "protection" => {
                        c.children.is_empty()
                            && c.attrs.iter().all(|(k, v)| {
                                matches!(k.as_str(), "locked" | "hidden") && bool_ok(v.trim())
                            })
                    }
                    _ => false,
                });
            let (align, protection) = xf_model(n);
            (plain_attrs && plain_children).then(|| Key::Xf(xf_indices(n), align, protection))
        }
        _ => None,
    }
}

fn rgb_attr(c: Rgb) -> String {
    format!("FF{:02X}{:02X}{:02X}", c.0, c.1, c.2)
}

/// Where a section sits in the source.
#[derive(Debug, Default)]
struct Section {
    /// The element, without its children; `None` when the source lacks it.
    loc: Option<Node>,
    /// Number of items, existing and added.
    items: u32,
    /// Serialized items to append.
    new_xml: Vec<u8>,
}

/// One cell format's record indices. Alignment and protection live in
/// `Styles::xf_models`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
struct Xf {
    num_fmt: u32,
    font: u32,
    fill: u32,
    border: u32,
}

/// Font children the model reads and writes; new fonts take every other
/// child of font 0 as is.
const MODELED_FONT: [&str; 7] = ["b", "i", "strike", "u", "sz", "color", "name"];

/// The key under which a record is reusable: two records with equal keys
/// are interchangeable. Only records the model describes without loss get
/// one.
enum Key {
    /// The model, and the bytes of the children it does not describe.
    Font(String, Vec<u8>),
    Fill(String),
    Border(String),
    Xf(Xf, Align, Protection),
}

/// Attributes an existing `<xf>` may carry and still be reused by `add`.
const PLAIN_XF_ATTRS: [&str; 11] = [
    "numFmtId",
    "fontId",
    "fillId",
    "borderId",
    "xfId",
    "applyNumberFormat",
    "applyFont",
    "applyFill",
    "applyBorder",
    "applyAlignment",
    "applyProtection",
];

/// The workbook's style sheet.
///
/// Parsing keeps the original bytes. [`add`](Self::add) only appends fonts,
/// fills, borders, number formats and cell formats (creating a missing
/// section at its schema position); [`to_xml`](Self::to_xml) splices those
/// into the original bytes, so existing indices and everything else in the
/// part stay exactly as they were.
#[derive(Debug)]
pub(crate) struct Styles {
    src: Vec<u8>,
    root: Node,
    /// (index in `ORDER`, start offset) of the known children of the root.
    root_children: Vec<(usize, usize)>,
    /// Namespace prefix of the root including the colon, or empty.
    prefix: String,
    has_cell_style_xfs: bool,
    sections: [Section; 5],
    dxfs: Section,
    /// Differential formats added here, by their XML.
    dxf_ids: HashMap<String, u32>,
    num_fmts: Vec<(u32, String)>,
    xfs: Vec<Xf>,
    /// The `<xf>` element of each cell format as written (or to be written).
    xf_raw: Vec<Vec<u8>>,
    /// The full model of each font, fill, border and cell format (its
    /// alignment and protection), parsed from the record's own bytes.
    font_models: Vec<Font>,
    fill_models: Vec<Fill>,
    border_models: Vec<Borders>,
    xf_models: Vec<(Align, Protection)>,
    /// Each font, fill and border element as written (or to be written).
    font_raw: Vec<Vec<u8>>,
    fill_raw: Vec<Vec<u8>>,
    border_raw: Vec<Vec<u8>>,
    /// Cell formats made by [`with_num_fmt`](Self::with_num_fmt):
    /// (source format, number format id) to the new format.
    num_fmt_xfs: HashMap<(u32, u32), u32>,
    /// Identifies this style sheet among all parsed in the process, so a
    /// [`Style`] read from another workbook is not taken for one of ours.
    id: u64,
    /// Cell formats patched from an origin (see `add_over`), by their bytes.
    patched_xfs: HashMap<Vec<u8>, u32>,
    // Reusable records by `Key`, existing and appended; the first one wins.
    font_ids: HashMap<(String, Vec<u8>), u32>,
    fill_ids: HashMap<String, u32>,
    border_ids: HashMap<String, u32>,
    xf_ids: HashMap<(Xf, Align, Protection), u32>,
    dirty: bool,
}

/// A minimal style sheet: one font (Calibri 11), the two reserved fills, one
/// empty border, the Normal cell style and one cell format.
const DEFAULT_STYLES: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    "\r\n",
    r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    r#"<fonts count="1"><font><sz val="11"/><name val="Calibri"/><family val="2"/></font></fonts>"#,
    r#"<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>"#,
    r#"<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"#,
    r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
    r#"<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>"#,
    r#"<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#,
    r#"<dxfs count="0"/><tableStyles count="0" defaultTableStyle="TableStyleMedium2" defaultPivotStyle="PivotStyleLight16"/>"#,
    "</styleSheet>"
);

impl Styles {
    /// Parses the part.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML or a root other than `styleSheet`;
    /// `LimitExceeded` past `limits.max_xml_depth`. The caller adds the part
    /// name as context.
    pub(crate) fn parse(xml: &[u8], limits: &Limits) -> Result<Self> {
        let mut root = parse_tree(xml, limits)?;
        if root.local() != "styleSheet" {
            return Err(Error::corrupt(format!(
                "style sheet root is <{:.64}>, expected <styleSheet>",
                root.name
            )));
        }
        let mut children = std::mem::take(&mut root.children);
        let prefix = match root.name.find(':') {
            Some(colon) => root.name[..=colon].to_owned(),
            None => String::new(),
        };
        let mut s = Styles {
            src: xml.to_vec(),
            root,
            root_children: Vec::new(),
            prefix,
            has_cell_style_xfs: false,
            sections: Default::default(),
            dxfs: Section::default(),
            dxf_ids: HashMap::new(),
            num_fmts: Vec::new(),
            xfs: Vec::new(),
            xf_raw: Vec::new(),
            font_models: Vec::new(),
            fill_models: Vec::new(),
            border_models: Vec::new(),
            xf_models: Vec::new(),
            font_raw: Vec::new(),
            fill_raw: Vec::new(),
            border_raw: Vec::new(),
            num_fmt_xfs: HashMap::new(),
            id: NEXT_SHEET_ID.fetch_add(1, Ordering::Relaxed),
            patched_xfs: HashMap::new(),
            font_ids: HashMap::new(),
            fill_ids: HashMap::new(),
            border_ids: HashMap::new(),
            xf_ids: HashMap::new(),
            dirty: false,
        };
        for c in &children {
            if let Some(o) = ORDER.iter().position(|n| *n == c.local()) {
                s.root_children.push((o, c.start));
            }
        }
        s.has_cell_style_xfs = children.iter().any(|c| c.local() == "cellStyleXfs");
        for (k, (section, item, _)) in SECTIONS.iter().enumerate() {
            let Some(at) = children.iter().position(|c| c.local() == *section) else {
                continue;
            };
            let mut node = children.remove(at);
            let items: Vec<Node> = std::mem::take(&mut node.children)
                .into_iter()
                .filter(|c| c.local() == *item)
                .collect();
            s.sections[k].items = u32::try_from(items.len())
                .map_err(|_| Error::corrupt(format!("too many <{item}> elements")))?;
            s.sections[k].loc = Some(node);
            for (id, item) in (0u32..).zip(&items) {
                let raw = item.raw(&s.src).to_vec();
                let key = record_key(k, item, &s.src);
                s.note(k, id, item, raw, key);
            }
            match k {
                NUM_FMTS => s.read_num_fmts(&items),
                XFS => s.read_xfs(&items),
                _ => {}
            }
        }
        if let Some(at) = children.iter().position(|c| c.local() == DXFS.0) {
            let mut node = children.remove(at);
            let items = std::mem::take(&mut node.children);
            let count = items.iter().filter(|c| c.local() == DXFS.1).count();
            s.dxfs.items =
                u32::try_from(count).map_err(|_| Error::corrupt("too many <dxf> elements"))?;
            s.dxfs.loc = Some(node);
        }
        s.seed_missing();
        Ok(s)
    }

    /// Records the full model and bytes of one font, fill, border or cell
    /// format, existing or appended, in index order.
    fn note(&mut self, section: usize, id: u32, n: &Node, raw: Vec<u8>, key: Option<Key>) {
        match key {
            Some(Key::Font(m, sig)) => {
                self.font_ids.entry((m, sig)).or_insert(id);
            }
            Some(Key::Fill(m)) => {
                self.fill_ids.entry(m).or_insert(id);
            }
            Some(Key::Border(m)) => {
                self.border_ids.entry(m).or_insert(id);
            }
            Some(Key::Xf(x, a, p)) => {
                self.xf_ids.entry((x, a, p)).or_insert(id);
            }
            None => {}
        }
        match section {
            FONTS => {
                self.font_models.push(font_model(n));
                self.font_raw.push(raw);
            }
            FILLS => {
                self.fill_models.push(fill_model(n));
                self.fill_raw.push(raw);
            }
            BORDERS => {
                self.border_models.push(border_model(n));
                self.border_raw.push(raw);
            }
            XFS => {
                self.xf_models.push(xf_model(n));
                self.xf_raw.push(raw);
            }
            _ => {}
        }
    }

    fn read_num_fmts(&mut self, items: &[Node]) {
        for n in items {
            if let Some(id) = n.attr("numFmtId").and_then(|v| v.trim().parse().ok()) {
                let code = n.attr("formatCode").unwrap_or_default().to_owned();
                self.num_fmts.push((id, code));
            }
        }
    }

    fn read_xfs(&mut self, items: &[Node]) {
        for x in items {
            self.xfs.push(xf_indices(x));
        }
    }

    /// Supplies the defaults that id 0 (and fill 1) must refer to when the
    /// source lacks them. They are written only if the sheet becomes dirty.
    fn seed_missing(&mut self) {
        let p = self.prefix.clone();
        if self.font_models.is_empty() {
            self.add_font(&Self::fallback_font(), 0);
        }
        while self.fill_models.len() < 2 {
            let pattern = if self.fill_models.is_empty() {
                "none"
            } else {
                "gray125"
            };
            let xml = format!(r#"<{p}fill><{p}patternFill patternType="{pattern}"/></{p}fill>"#);
            self.append(FILLS, xml);
        }
        if self.border_models.is_empty() {
            let xml = format!(
                "<{p}border><{p}left/><{p}right/><{p}top/><{p}bottom/><{p}diagonal/></{p}border>"
            );
            self.append(BORDERS, xml);
        }
        if self.xfs.is_empty() {
            self.add_xf(Xf::default(), Align::default(), Protection::default());
        }
        self.dirty = false;
    }

    /// Appends one item to a section and returns its index.
    fn append(&mut self, section: usize, xml: String) -> u32 {
        if section != NUM_FMTS {
            // Our own serialization always parses; an empty node keeps the
            // tables aligned if it ever did not.
            let node =
                parse_tree(xml.as_bytes(), &Limits::default()).unwrap_or_else(|_| Node::empty());
            let key = record_key(section, &node, xml.as_bytes());
            let id = self.sections[section].items;
            self.note(section, id, &node, xml.as_bytes().to_vec(), key);
        }
        let s = &mut self.sections[section];
        s.new_xml.extend_from_slice(xml.as_bytes());
        let id = s.items;
        s.items = s.items.saturating_add(1);
        self.dirty = true;
        id
    }

    /// Whether `date` formatting applies to cells using cell format `xf`.
    /// Unknown indices are not dates.
    pub(crate) fn is_date(&self, xf: u32) -> bool {
        let Some(x) = self.xfs.get(xf as usize) else {
            return false;
        };
        match self.num_fmts.iter().find(|(id, _)| *id == x.num_fmt) {
            Some((_, code)) => is_date_format(code),
            None => is_builtin_date(x.num_fmt),
        }
    }

    /// The format code of number format `id`: a custom one, else the built-in.
    fn format_code(&self, id: u32) -> Option<&str> {
        match self.num_fmts.iter().find(|(i, _)| *i == id) {
            Some((_, code)) => Some(code),
            None => BUILTIN_FORMATS
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, c)| *c),
        }
    }

    /// The [`Style`] of cell format `xf`, or `None` if there is no such
    /// format. Every field holds the stored value (a font's name and size
    /// included); fills the model lacks read as [`Fill::Other`].
    pub(crate) fn get(&self, xf: u32) -> Option<Style> {
        let x = self.xfs.get(xf as usize)?;
        let (align, protection) = self.xf_models.get(xf as usize).copied().unwrap_or_default();
        Some(Style {
            font: self
                .font_models
                .get(x.font as usize)
                .cloned()
                .unwrap_or_default(),
            fill: self
                .fill_models
                .get(x.fill as usize)
                .copied()
                .unwrap_or_default(),
            borders: self
                .border_models
                .get(x.border as usize)
                .copied()
                .unwrap_or_default(),
            number_format: match x.num_fmt {
                0 => None,
                id => self.format_code(id).map(str::to_owned),
            },
            align,
            protection,
            origin: Some(Origin { sheet: self.id, xf }),
        })
    }

    /// Returns the cell format index for `style`, appending a new format
    /// (and the font, fill, border and number format it needs) when no equal
    /// one exists. Existing indices never change. Font fields left at `None`
    /// (and an automatic color) take font 0's value. A [`Fill::Other`]
    /// cannot be written and counts as no fill.
    ///
    /// A style read from this style sheet that is unchanged gives its own
    /// format back. A changed one gets a copy of its format with only the
    /// changed parts replaced, so what the model does not describe (unknown
    /// attributes, a gradient fill, a superscript font) stays.
    pub(crate) fn add(&mut self, style: &Style) -> u32 {
        if let Some(o) = style.origin.filter(|o| o.sheet == self.id)
            && let Some(orig) = self.get(o.xf)
        {
            if orig == *style {
                return o.xf;
            }
            if let Some(id) = self.add_over(o.xf, &orig, style) {
                return id;
            }
        }
        let font = self.resolve_font(&style.font);
        let xf = Xf {
            num_fmt: self.num_fmt_id(style.number_format.as_deref()),
            font: self.font_id(&font, 0),
            fill: self.fill_id(style.fill),
            border: self.border_id(style.borders),
        };
        match self.xf_ids.get(&(xf, style.align, style.protection)) {
            Some(&id) => id,
            None => self.add_xf(xf, style.align, style.protection),
        }
    }

    fn num_fmt_id(&mut self, code: Option<&str>) -> u32 {
        let Some(code) = code else { return 0 };
        let builtin = BUILTIN_FORMATS
            .iter()
            .find(|(id, c)| *c == code && self.num_fmts.iter().all(|(i, _)| i != id));
        if let Some((id, _)) = builtin {
            return *id;
        }
        if let Some((id, _)) = self.num_fmts.iter().find(|(_, c)| c == code) {
            return *id;
        }
        let id = match self.num_fmts.iter().map(|(id, _)| *id).max() {
            None => 164,
            Some(max) => match max.checked_add(1) {
                Some(next) => next.max(164),
                None => {
                    let used: HashSet<u32> = self.num_fmts.iter().map(|(id, _)| *id).collect();
                    (164..u32::MAX).find(|i| !used.contains(i)).unwrap_or(164)
                }
            },
        };
        let p = &self.prefix;
        let xml = format!(
            r#"<{p}numFmt numFmtId="{id}" formatCode="{}"/>"#,
            escape_attr(code)
        );
        self.append(NUM_FMTS, xml);
        self.num_fmts.push((id, code.to_owned()));
        id
    }

    /// `f` with the fields it leaves to the workbook default taken from
    /// font 0.
    fn resolve_font(&self, f: &Font) -> Font {
        let base = self.base_font();
        Font {
            name: f.name.clone().or(base.name),
            size: f.size.or(base.size),
            color: match f.color {
                Color::Auto => base.color,
                c => c,
            },
            ..f.clone()
        }
    }

    /// A copy of cell format `xf` (read as `orig`) changed to `style`: the
    /// font, fill, border and number format that differ are replaced, the
    /// `<xf>` bytes are patched, and everything else is kept. `None` if the
    /// format's bytes cannot be patched.
    fn add_over(&mut self, xf: u32, orig: &Style, style: &Style) -> Option<u32> {
        let old = *self.xfs.get(xf as usize)?;
        let new = Xf {
            num_fmt: if style.number_format == orig.number_format {
                old.num_fmt
            } else {
                self.num_fmt_id(style.number_format.as_deref())
            },
            font: if style.font == orig.font {
                old.font
            } else {
                let font = self.resolve_font(&style.font);
                self.font_id(&font, old.font as usize)
            },
            fill: if style.fill == orig.fill {
                old.fill
            } else {
                self.fill_id(style.fill)
            },
            border: if style.borders == orig.borders {
                old.border
            } else {
                self.border_id(style.borders)
            },
        };
        let raw = self.patch_xf(xf, old, new, orig, style)?;
        if let Ok(node) = parse_tree(&raw, &Limits::default())
            && let Some(Key::Xf(x, a, p)) = record_key(XFS, &node, &raw)
            && let Some(&id) = self.xf_ids.get(&(x, a, p))
        {
            return Some(id);
        }
        if let Some(&id) = self.patched_xfs.get(&raw) {
            return Some(id);
        }
        let text = String::from_utf8(raw.clone()).ok()?;
        let id = self.append(XFS, text);
        self.xfs.push(new);
        self.patched_xfs.insert(raw, id);
        Some(id)
    }

    /// The bytes of cell format `xf` with its indices changed from `old` to
    /// `new` and its alignment and protection from `orig`'s to `style`'s.
    /// Existing values are rewritten in place; a missing `<alignment>` or
    /// `<protection>` is inserted at its schema position.
    fn patch_xf(&self, xf: u32, old: Xf, new: Xf, orig: &Style, style: &Style) -> Option<Vec<u8>> {
        let raw = self.xf_raw.get(xf as usize)?;
        let n = parse_tree(raw, &Limits::default()).ok()?;
        let mut sets: Vec<(&str, String)> = Vec::new();
        for (o, v, id_attr, apply) in [
            (old.num_fmt, new.num_fmt, "numFmtId", "applyNumberFormat"),
            (old.font, new.font, "fontId", "applyFont"),
            (old.fill, new.fill, "fillId", "applyFill"),
            (old.border, new.border, "borderId", "applyBorder"),
        ] {
            if o != v {
                sets.push((id_attr, v.to_string()));
                sets.push((apply, "1".into()));
            }
        }
        let align = (style.align != orig.align).then_some(style.align);
        let protection = (style.protection != orig.protection).then_some(style.protection);
        if align.is_some() {
            sets.push(("applyAlignment", "1".into()));
        }
        if protection.is_some() {
            sets.push(("applyProtection", "1".into()));
        }
        let mut splices = attr_splices(raw, 0, &sets)?;
        let p = match n.name.find(':') {
            Some(colon) => &n.name[..=colon],
            None => "",
        };
        // New children: (offset, bytes) in schema order.
        let mut inserts: Vec<(usize, String)> = Vec::new();
        let after_start = n.open_end;
        let existing_align = n.child("alignment");
        if let Some(a) = align {
            match existing_align {
                Some(node) => {
                    splices.extend(attr_splices(raw, node.start, &align_sets(&orig.align, &a))?)
                }
                None => inserts.push((after_start, alignment_xml(p, &a))),
            }
        }
        if let Some(pr) = protection {
            match n.child("protection") {
                Some(node) => splices.extend(attr_splices(
                    raw,
                    node.start,
                    &[("locked", bit(pr.locked)), ("hidden", bit(pr.hidden))],
                )?),
                None => {
                    let at = existing_align.map_or(after_start, |a| a.end);
                    inserts.push((at, protection_xml(p, &pr)));
                }
            }
        }
        if n.empty && !inserts.is_empty() {
            // `<xf .../>` becomes `<xf ...>children</xf>`.
            let close = raw.get(..n.open_end)?.iter().rposition(|&b| b == b'/')?;
            let children: String = inserts.drain(..).map(|(_, x)| x).collect();
            splices.push((
                close,
                n.open_end,
                format!(">{children}</{}>", n.name).into_bytes(),
            ));
        }
        splices.extend(inserts.into_iter().map(|(at, x)| (at, at, x.into_bytes())));
        apply_splices(raw, splices)
    }

    /// Font 0 as the model reads it; Calibri 11 before there is one.
    fn base_font(&self) -> Font {
        self.font_models
            .first()
            .cloned()
            .unwrap_or_else(Self::fallback_font)
    }

    fn fallback_font() -> Font {
        Font {
            name: Some("Calibri".into()),
            size: Some(11.0),
            ..Font::default()
        }
    }

    /// The namespace declarations and the children that a new `font` copies
    /// from font `from`: everything the model does not describe, except the
    /// theme `scheme` when the name changes.
    fn font_extras(&self, font: &Font, from: usize) -> (String, Vec<Vec<u8>>) {
        let Some(raw) = self.font_raw.get(from) else {
            return (String::new(), Vec::new());
        };
        let Ok(node) = parse_tree(raw, &Limits::default()) else {
            return (String::new(), Vec::new());
        };
        let renamed = self.font_models.get(from).map(|f| &f.name) != Some(&font.name);
        let ns = node
            .attrs
            .iter()
            .filter(|(k, _)| k == "xmlns" || k.starts_with("xmlns:"))
            .map(|(k, v)| format!(r#" {k}="{}""#, escape_attr(v)))
            .collect();
        let extras = node
            .children
            .iter()
            .filter(|c| !MODELED_FONT.contains(&c.local()))
            .filter(|c| !(renamed && c.local() == "scheme"))
            .map(|c| c.raw(raw).to_vec())
            .collect();
        (ns, extras)
    }

    /// The font equal to `font` that takes its other children from font
    /// `from`, appended if there is none.
    fn font_id(&mut self, font: &Font, from: usize) -> u32 {
        let sig = self.font_extras(font, from).1.concat();
        match self.font_ids.get(&(format!("{font:?}"), sig)) {
            Some(&id) => id,
            None => self.add_font(font, from),
        }
    }

    /// Appends `font`: its modeled children, then font `from`'s others.
    fn add_font(&mut self, font: &Font, from: usize) -> u32 {
        let (ns, extras) = self.font_extras(font, from);
        let p = &self.prefix;
        let mut xml = format!("<{p}font{ns}>");
        for (on, name) in [
            (font.bold, "b"),
            (font.italic, "i"),
            (font.strike, "strike"),
        ] {
            if on {
                xml.push_str(&format!("<{p}{name}/>"));
            }
        }
        match font.underline {
            None => {}
            Some(Underline::Single) => xml.push_str(&format!("<{p}u/>")),
            Some(u) => xml.push_str(&format!(r#"<{p}u val="{}"/>"#, u.as_str())),
        }
        if let Some(size) = font.size {
            xml.push_str(&format!(r#"<{p}sz val="{size}"/>"#));
        }
        if font.color != Color::Auto {
            xml.push_str(&color_xml(p, "color", font.color));
        }
        if let Some(name) = &font.name {
            xml.push_str(&format!(r#"<{p}name val="{}"/>"#, escape_attr(name)));
        }
        for raw in &extras {
            xml.push_str(&String::from_utf8_lossy(raw));
        }
        xml.push_str(&format!("</{p}font>"));
        self.append(FONTS, xml)
    }

    fn fill_id(&mut self, fill: Fill) -> u32 {
        if matches!(fill, Fill::None | Fill::Other) {
            return 0;
        }
        if let Some(&id) = self.fill_ids.get(&format!("{fill:?}")) {
            return id;
        }
        let p = &self.prefix;
        let inner = match fill {
            Fill::Solid(c) => format!(
                r#"<{p}patternFill patternType="solid">{}<{p}bgColor indexed="64"/></{p}patternFill>"#,
                color_xml(p, "fgColor", c)
            ),
            Fill::Pattern { kind, fg, bg } => {
                let mut x = format!(r#"<{p}patternFill patternType="{}">"#, kind.as_str());
                for (name, c) in [("fgColor", fg), ("bgColor", bg)] {
                    if c != Color::Auto {
                        x.push_str(&color_xml(p, name, c));
                    }
                }
                x.push_str(&format!("</{p}patternFill>"));
                x
            }
            Fill::None | Fill::Other => unreachable!("returned above"),
        };
        let xml = format!("<{p}fill>{inner}</{p}fill>");
        self.append(FILLS, xml)
    }

    fn border_id(&mut self, b: Borders) -> u32 {
        if b == Borders::default() {
            return 0;
        }
        if let Some(&id) = self.border_ids.get(&format!("{b:?}")) {
            return id;
        }
        let p = &self.prefix;
        let mut xml = format!("<{p}border");
        if b.diagonal_up {
            xml.push_str(r#" diagonalUp="1""#);
        }
        if b.diagonal_down {
            xml.push_str(r#" diagonalDown="1""#);
        }
        xml.push('>');
        for (side, line) in [
            ("left", b.left),
            ("right", b.right),
            ("top", b.top),
            ("bottom", b.bottom),
            ("diagonal", b.diagonal),
        ] {
            match line {
                None => xml.push_str(&format!("<{p}{side}/>")),
                Some(Border { style, color }) => xml.push_str(&format!(
                    r#"<{p}{side} style="{}">{}</{p}{side}>"#,
                    style.as_str(),
                    color_xml(p, "color", color)
                )),
            }
        }
        xml.push_str(&format!("</{p}border>"));
        self.append(BORDERS, xml)
    }

    fn add_xf(&mut self, x: Xf, align: Align, protection: Protection) -> u32 {
        let p = &self.prefix;
        let mut xml = format!(
            r#"<{p}xf numFmtId="{}" fontId="{}" fillId="{}" borderId="{}""#,
            x.num_fmt, x.font, x.fill, x.border
        );
        if self.has_cell_style_xfs {
            xml.push_str(r#" xfId="0""#);
        }
        for (id, attr) in [
            (x.num_fmt, "applyNumberFormat"),
            (x.font, "applyFont"),
            (x.fill, "applyFill"),
            (x.border, "applyBorder"),
        ] {
            if id != 0 {
                xml.push_str(&format!(r#" {attr}="1""#));
            }
        }
        let has_align = align != Align::default();
        let has_protection = protection != Protection::default();
        if has_align {
            xml.push_str(r#" applyAlignment="1""#);
        }
        if has_protection {
            xml.push_str(r#" applyProtection="1""#);
        }
        if !has_align && !has_protection {
            xml.push_str("/>");
        } else {
            xml.push('>');
            if has_align {
                xml.push_str(&alignment_xml(p, &align));
            }
            if has_protection {
                xml.push_str(&protection_xml(p, &protection));
            }
            xml.push_str(&format!("</{p}xf>"));
        }
        let id = self.append(XFS, xml);
        self.xfs.push(x);
        id
    }

    /// A cell format equal to `xf` except for its number format, which
    /// becomes `code`: the `<xf>` element is copied byte for byte with only
    /// `numFmtId` rewritten and `applyNumberFormat="1"` set, so fonts, fills,
    /// borders, alignment, protection and anything else the format carries
    /// are kept. Asking twice for the same pair returns the same format. An
    /// `xf` that does not exist gives a plain format with just `code`.
    pub(crate) fn with_num_fmt(&mut self, xf: u32, code: &str) -> u32 {
        let fallback = |s: &mut Self| {
            s.add(&Style {
                number_format: Some(code.to_owned()),
                ..Style::default()
            })
        };
        let Some(&base) = self.xfs.get(xf as usize) else {
            return fallback(self);
        };
        let num_fmt = self.num_fmt_id(Some(code));
        if base.num_fmt == num_fmt {
            return xf;
        }
        if let Some(&id) = self.num_fmt_xfs.get(&(xf, num_fmt)) {
            return id;
        }
        let raw = self.xf_raw.get(xf as usize).cloned().unwrap_or_default();
        let Some(rewritten) = set_num_fmt_attrs(&raw, num_fmt) else {
            return fallback(self);
        };
        let Ok(text) = String::from_utf8(rewritten) else {
            return fallback(self);
        };
        let id = self.append(XFS, text);
        self.xfs.push(Xf { num_fmt, ..base });
        self.num_fmt_xfs.insert((xf, num_fmt), id);
        id
    }

    /// The differential format that lays `style` over a cell: font effects
    /// and color, number format, fill and the four borders. Excel takes
    /// neither a typeface, a size nor an alignment there, so those are left
    /// out.
    pub(crate) fn add_dxf(&mut self, style: &Style) -> u32 {
        let num_fmt = style.number_format.as_deref().map(|code| {
            // Custom formats have to be declared; a dxf repeats the code.
            (self.num_fmt_id(Some(code)), code)
        });
        let p = &self.prefix;
        let mut xml = format!("<{p}dxf>");
        let f = &style.font;
        let mut font = String::new();
        for (on, name) in [(f.bold, "b"), (f.italic, "i"), (f.strike, "strike")] {
            if on {
                font.push_str(&format!("<{p}{name}/>"));
            }
        }
        if let Some(u) = f.underline {
            font.push_str(&format!(r#"<{p}u val="{}"/>"#, u.as_str()));
        }
        if f.color != Color::Auto {
            font.push_str(&color_xml(p, "color", f.color));
        }
        if !font.is_empty() {
            xml.push_str(&format!("<{p}font>{font}</{p}font>"));
        }
        if let Some((id, code)) = num_fmt {
            xml.push_str(&format!(
                r#"<{p}numFmt numFmtId="{id}" formatCode="{}"/>"#,
                escape_attr(code)
            ));
        }
        match style.fill {
            Fill::None | Fill::Other => {}
            // In a differential format the background is the solid color.
            Fill::Solid(c) => xml.push_str(&format!(
                "<{p}fill><{p}patternFill>{}</{p}patternFill></{p}fill>",
                color_xml(p, "bgColor", c)
            )),
            Fill::Pattern { kind, fg, bg } => {
                xml.push_str(&format!(
                    r#"<{p}fill><{p}patternFill patternType="{}">"#,
                    kind.as_str()
                ));
                for (name, c) in [("fgColor", fg), ("bgColor", bg)] {
                    if c != Color::Auto {
                        xml.push_str(&color_xml(p, name, c));
                    }
                }
                xml.push_str(&format!("</{p}patternFill></{p}fill>"));
            }
        }
        let b = &style.borders;
        let sides = [
            ("left", b.left),
            ("right", b.right),
            ("top", b.top),
            ("bottom", b.bottom),
        ];
        if sides.iter().any(|(_, line)| line.is_some()) {
            xml.push_str(&format!("<{p}border>"));
            for (side, line) in sides {
                if let Some(Border { style, color }) = line {
                    xml.push_str(&format!(
                        r#"<{p}{side} style="{}">{}</{p}{side}>"#,
                        style.as_str(),
                        color_xml(p, "color", color)
                    ));
                }
            }
            xml.push_str(&format!("</{p}border>"));
        }
        xml.push_str(&format!("</{p}dxf>"));
        if let Some(&id) = self.dxf_ids.get(&xml) {
            return id;
        }
        let id = self.dxfs.items;
        self.dxfs.items = id.saturating_add(1);
        self.dxfs.new_xml.extend_from_slice(xml.as_bytes());
        self.dxf_ids.insert(xml, id);
        self.dirty = true;
        id
    }

    /// Number of cell formats (`cellXfs`), existing and added.
    pub(crate) fn cell_format_count(&self) -> usize {
        self.xfs.len()
    }

    /// Whether `add` appended anything, so the part must be written back.
    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The part: the original bytes with the added items spliced in before
    /// each section's end tag and the sections' `count` updated. Nothing else
    /// changes; untouched, it is the original bytes.
    pub(crate) fn to_xml(&self) -> Vec<u8> {
        if !self.dirty {
            return self.src.clone();
        }
        let p = &self.prefix;
        // (start, end, schema order, replacement); an insertion has start == end.
        let mut edits: Vec<(usize, usize, usize, Vec<u8>)> = Vec::new();
        let mut missing: Vec<(usize, Vec<u8>)> = Vec::new();
        let sections = self.sections.iter().zip(&SECTIONS);
        for (sec, &(name, _, order)) in sections.chain([(&self.dxfs, &DXFS)]) {
            if sec.new_xml.is_empty() {
                continue;
            }
            let count = sec.items.to_string();
            match &sec.loc {
                Some(loc) if !loc.empty => {
                    edits.push((loc.start, loc.open_end, order, loc.open_tag(Some(&count))));
                    edits.push((loc.close_start, loc.close_start, order, sec.new_xml.clone()));
                }
                Some(loc) => {
                    let mut b = loc.open_tag(Some(&count));
                    b.extend_from_slice(&sec.new_xml);
                    b.extend_from_slice(format!("</{}>", loc.name).as_bytes());
                    edits.push((loc.start, loc.end, order, b));
                }
                None => {
                    let mut b = format!(r#"<{p}{name} count="{count}">"#).into_bytes();
                    b.extend_from_slice(&sec.new_xml);
                    b.extend_from_slice(format!("</{p}{name}>").as_bytes());
                    missing.push((order, b));
                }
            }
        }
        if self.root.empty {
            if !missing.is_empty() {
                let mut b = self.root.open_tag(None);
                for (_, m) in missing {
                    b.extend_from_slice(&m);
                }
                b.extend_from_slice(format!("</{}>", self.root.name).as_bytes());
                edits.push((self.root.start, self.root.end, 0, b));
            }
        } else {
            for (order, b) in missing {
                let at = self
                    .root_children
                    .iter()
                    .find(|(o, _)| *o > order)
                    .map_or(self.root.close_start, |(_, start)| *start);
                edits.push((at, at, order, b));
            }
        }
        edits.sort_by_key(|e| (e.0, e.1, e.2));
        let extra: usize = edits.iter().map(|e| e.3.len()).sum();
        let mut out = Vec::with_capacity(self.src.len() + extra);
        let mut pos = 0;
        for (start, end, _, bytes) in edits {
            out.extend_from_slice(self.src.get(pos..start).unwrap_or_default());
            out.extend_from_slice(&bytes);
            pos = end;
        }
        out.extend_from_slice(self.src.get(pos..).unwrap_or_default());
        out
    }

    /// A minimal, valid style sheet for a new workbook.
    pub(crate) fn new_default() -> Self {
        Self::parse(DEFAULT_STYLES.as_bytes(), &Limits::default())
            .expect("the built-in style sheet is well-formed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture_part;

    fn styled() -> (Vec<u8>, Styles) {
        let xml = fixture_part("styled.xlsx", "xl/styles.xml");
        let s = Styles::parse(&xml, &Limits::default()).unwrap();
        (xml, s)
    }

    /// The bytes of the first `<name ...>...</name>` (or `<name .../>`) element.
    fn section<'a>(xml: &'a str, name: &str) -> &'a str {
        let start = xml
            .find(&format!("<{name}"))
            .unwrap_or_else(|| panic!("no <{name}> in {xml}"));
        let close = format!("</{name}>");
        let end = match xml[start..].find(&close) {
            Some(e) => start + e + close.len(),
            None => start + xml[start..].find("/>").unwrap() + 2,
        };
        &xml[start..end]
    }

    /// `st` as reading it back gives it: font fields it leaves to the
    /// workbook default come from font 0.
    fn as_read(s: &Styles, st: &Style) -> Option<Style> {
        let base = &s.font_models[0];
        let mut st = st.clone();
        if st.font.name.is_none() {
            st.font.name.clone_from(&base.name);
        }
        if st.font.size.is_none() {
            st.font.size = base.size;
        }
        if st.font.color == Color::Auto {
            st.font.color = base.color;
        }
        Some(st)
    }

    fn bold() -> Style {
        Style::new().bold()
    }

    #[test]
    fn builder_sets_fields() {
        let s = Style::new()
            .bold()
            .italic()
            .size(12.0)
            .font_name("Arial")
            .color(Color::Theme {
                index: 4,
                tint: -0.25,
            })
            .fill(Color::Indexed(13))
            .border(BorderStyle::Dashed)
            .h_align(HAlign::CenterContinuous)
            .v_align(VAlign::Top)
            .wrap()
            .number_format("0.00")
            .locked(false);
        assert!(s.font.bold && s.font.italic);
        assert_eq!(s.font.size, Some(12.0));
        assert_eq!(s.font.name.as_deref(), Some("Arial"));
        assert_eq!(
            s.font.color,
            Color::Theme {
                index: 4,
                tint: -0.25
            }
        );
        assert_eq!(s.fill, Fill::Solid(Color::Indexed(13)));
        assert_eq!(s.borders, Borders::all(BorderStyle::Dashed));
        assert_eq!(s.borders.diagonal, None);
        assert_eq!(s.align.h, Some(HAlign::CenterContinuous));
        assert_eq!(s.align.v, Some(VAlign::Top));
        assert!(s.align.wrap);
        assert_eq!(s.number_format.as_deref(), Some("0.00"));
        assert!(!s.protection.locked);
    }

    #[test]
    fn default_is_unstyled() {
        let s = Style::default();
        assert_eq!(s, Style::new());
        assert_eq!(s.font, Font::default());
        assert_eq!(s.font.name, None);
        assert_eq!(s.font.color, Color::Auto);
        assert_eq!(s.fill, Fill::None);
        assert_eq!(s.borders, Borders::default());
        assert!(s.protection.locked && !s.protection.hidden);
        assert_eq!(s.align, Align::default());
        assert_eq!(s.origin, None);
    }

    #[test]
    fn color_default_auto() {
        assert_eq!(Color::default(), Color::Auto);
        assert_eq!(Font::default().color, Color::Auto);
    }

    #[test]
    fn equality_ignores_origin() {
        let mut read = Style::new().bold();
        read.origin = Some(Origin { sheet: 1, xf: 7 });
        assert_eq!(read, Style::new().bold());
    }

    #[test]
    fn halign_and_border_names_round_trip() {
        for h in [
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ] {
            assert_eq!(HAlign::parse(h.as_str()), Some(h));
        }
        assert_eq!(HAlign::parse("general"), None);
        assert_eq!(BorderStyle::MediumDashDotDot.as_str(), "mediumDashDotDot");
        assert_eq!(BorderStyle::SlantDashDot.as_str(), "slantDashDot");
    }

    /// A style sheet using most of the cell-format model.
    const RICH: &str = concat!(
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r#"<fonts count="3">"#,
        r#"<font><sz val="11"/><color theme="1"/><name val="Calibri"/><family val="2"/></font>"#,
        r#"<font><b/><i/><strike/><u/><sz val="14.5"/><color theme="4" tint="-0.249977111117893"/><name val="Arial"/></font>"#,
        r#"<font><u val="doubleAccounting"/><sz val="9"/><color indexed="10"/><name val="Tahoma"/></font>"#,
        r#"</fonts><fills count="5">"#,
        r#"<fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
        r#"<fill><patternFill patternType="lightTrellis"><fgColor rgb="FF00FF00"/><bgColor theme="0" tint="0.5"/></patternFill></fill>"#,
        r#"<fill><gradientFill degree="90"><stop position="0"><color rgb="FFFFFFFF"/></stop><stop position="1"><color theme="4"/></stop></gradientFill></fill>"#,
        r#"<fill><patternFill patternType="solid"><fgColor auto="1"/></patternFill></fill>"#,
        r#"</fills><borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border>"#,
        r#"<border diagonalUp="1"><left style="thin"><color rgb="FFFF0000"/></left><right/><top style="hair"/><bottom style="thick"><color theme="5"/></bottom><diagonal style="dashDot"><color indexed="64"/></diagonal></border>"#,
        r#"</borders><cellXfs count="5">"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>"#,
        r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" applyFont="1"/>"#,
        r#"<xf numFmtId="0" fontId="2" fillId="3" borderId="0"><alignment horizontal="general" vertical="center" indent="2" textRotation="255" shrinkToFit="1"/></xf>"#,
        r#"<xf numFmtId="0" fontId="0" fillId="4" borderId="0" applyProtection="1"><alignment horizontal="distributed" vertical="justify" wrapText="true" indent="300" textRotation="45"/><protection locked="0" hidden="1"/></xf>"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0"><protection hidden="0"/></xf>"#,
        r#"</cellXfs></styleSheet>"#
    );

    fn rich() -> Styles {
        Styles::parse(RICH.as_bytes(), &Limits::default()).unwrap()
    }

    #[test]
    fn reads_font_name_size_underline() {
        let s = rich();
        let f = s.get(0).unwrap().font;
        assert_eq!(f.name.as_deref(), Some("Calibri"));
        assert_eq!(f.size, Some(11.0));
        assert_eq!(f.underline, None);
        let f = s.get(1).unwrap().font;
        assert_eq!(f.name.as_deref(), Some("Arial"));
        assert_eq!(f.size, Some(14.5));
        assert!(f.bold && f.italic && f.strike);
        assert_eq!(f.underline, Some(Underline::Single));
        let f = s.get(2).unwrap().font;
        assert_eq!(f.underline, Some(Underline::DoubleAccounting));
        assert!(!f.bold && !f.strike);
        assert_eq!(f.color, Color::Indexed(10));
    }

    #[test]
    fn reads_theme_color_and_tint() {
        let s = rich();
        assert_eq!(
            s.get(0).unwrap().font.color,
            Color::Theme {
                index: 1,
                tint: 0.0
            }
        );
        assert_eq!(
            s.get(1).unwrap().font.color,
            Color::Theme {
                index: 4,
                tint: -0.249977111117893
            }
        );
    }

    #[test]
    fn reads_per_side_borders() {
        let b = rich().get(1).unwrap().borders;
        assert_eq!(
            b.left,
            Some(Border {
                style: BorderStyle::Thin,
                color: Color::Rgb(Rgb(255, 0, 0))
            })
        );
        assert_eq!(b.right, None);
        assert_eq!(
            b.top,
            Some(Border {
                style: BorderStyle::Hair,
                color: Color::Auto
            })
        );
        assert_eq!(
            b.bottom,
            Some(Border {
                style: BorderStyle::Thick,
                color: Color::Theme {
                    index: 5,
                    tint: 0.0
                }
            })
        );
        assert_eq!(
            b.diagonal,
            Some(Border {
                style: BorderStyle::DashDot,
                color: Color::Auto
            })
        );
        assert_eq!(rich().get(0).unwrap().borders, Borders::default());
    }

    #[test]
    fn reads_vertical_align_and_indent() {
        let s = rich();
        let a = s.get(2).unwrap().align;
        assert_eq!(a.h, None);
        assert_eq!(a.v, Some(VAlign::Center));
        assert_eq!(a.indent, 2);
        assert_eq!(a.rotation, 255);
        assert!(a.shrink && !a.wrap);
        let a = s.get(3).unwrap().align;
        assert_eq!(a.h, Some(HAlign::Distributed));
        assert_eq!(a.v, Some(VAlign::Justify));
        assert!(a.wrap);
        assert_eq!(a.indent, u8::MAX);
        assert_eq!(a.rotation, 45);
    }

    #[test]
    fn reads_pattern_fill() {
        let s = rich();
        assert_eq!(
            s.get(1).unwrap().fill,
            Fill::Pattern {
                kind: PatternKind::LightTrellis,
                fg: Color::Rgb(Rgb(0, 255, 0)),
                bg: Color::Theme {
                    index: 0,
                    tint: 0.5
                },
            }
        );
        assert_eq!(s.get(2).unwrap().fill, Fill::Other);
        assert_eq!(s.get(3).unwrap().fill, Fill::Solid(Color::Auto));
        assert_eq!(s.get(0).unwrap().fill, Fill::None);
    }

    #[test]
    fn reads_protection_hidden() {
        let s = rich();
        assert_eq!(
            s.get(3).unwrap().protection,
            Protection {
                locked: false,
                hidden: true
            }
        );
        assert_eq!(s.get(4).unwrap().protection, Protection::default());
        assert_eq!(s.get(0).unwrap().protection, Protection::default());
    }

    #[test]
    fn read_style_remembers_its_origin() {
        let s = rich();
        assert_eq!(s.get(3).unwrap().origin.map(|o| o.xf), Some(3));
        assert_eq!(s.get(5), None);
    }

    #[test]
    fn added_records_read_back_in_full() {
        let mut s = rich();
        let id = s.add(&Style::new().bold().border(BorderStyle::Medium));
        let st = s.get(id).unwrap();
        // The new font copies font 0 (Calibri 11, theme color 1).
        assert_eq!(st.font.name.as_deref(), Some("Calibri"));
        assert!(st.font.bold);
        assert_eq!(st.borders, Borders::all(BorderStyle::Medium));
        let again = Styles::parse(&s.to_xml(), &Limits::default()).unwrap();
        assert_eq!(again.get(id), Some(st));
    }

    fn everything() -> Style {
        let mut st = Style::new()
            .bold()
            .italic()
            .strike()
            .underline(Underline::DoubleAccounting)
            .font_name("Times & <Roman>")
            .size(13.5)
            .color(Color::Theme {
                index: 5,
                tint: 0.399975585192419,
            })
            .number_format("#,##0.00 \"TL\"")
            .h_align(HAlign::CenterContinuous)
            .v_align(VAlign::Top)
            .wrap()
            .locked(false);
        st.fill = Fill::Pattern {
            kind: PatternKind::DarkTrellis,
            fg: Color::Indexed(10),
            bg: Color::Rgb(Rgb(1, 2, 3)),
        };
        st.borders = Borders {
            left: Some(Border {
                style: BorderStyle::MediumDashDotDot,
                color: Color::Rgb(Rgb(0xAB, 0xCD, 0xEF)),
            }),
            top: Some(Border {
                style: BorderStyle::Double,
                color: Color::Auto,
            }),
            diagonal: Some(Border {
                style: BorderStyle::Hair,
                color: Color::Theme {
                    index: 2,
                    tint: -0.5,
                },
            }),
            diagonal_down: true,
            ..Borders::default()
        };
        st.align.indent = 3;
        st.align.rotation = 135;
        st.align.shrink = true;
        st.protection.hidden = true;
        st
    }

    #[test]
    fn add_then_get_round_trips() {
        for base in [RICH.as_bytes().to_vec(), Styles::new_default().to_xml()] {
            let mut s = Styles::parse(&base, &Limits::default()).unwrap();
            let id = s.add(&everything());
            assert_eq!(s.get(id), Some(everything()));
            let again = Styles::parse(&s.to_xml(), &Limits::default()).unwrap();
            assert_eq!(again.get(id), Some(everything()));
            // A solid fill in a theme color and every border line too.
            for (i, line) in BorderStyle::ALL.into_iter().enumerate() {
                let st = Style::new()
                    .fill(Color::Theme {
                        index: 3,
                        tint: 0.25,
                    })
                    .border(line)
                    .size(8.0 + i as f64);
                let id = s.add(&st);
                assert_eq!(s.get(id), as_read(&s, &st), "{line:?}");
            }
        }
    }

    #[test]
    fn add_dedups_identical() {
        let mut s = Styles::parse(RICH.as_bytes(), &Limits::default()).unwrap();
        let counts = |s: &Styles| s.sections.iter().map(|x| x.items).collect::<Vec<_>>();
        let before = counts(&s);
        let a = s.add(&everything());
        let after_one = counts(&s);
        assert_eq!(s.add(&everything()), a);
        // A style read back is the same style.
        let read = s.get(a).unwrap();
        assert_eq!(s.add(&read), a);
        assert_eq!(counts(&s), after_one);
        // One new font, fill, border, number format and cell format.
        let grown: Vec<u32> = after_one.iter().zip(&before).map(|(a, b)| a - b).collect();
        assert_eq!(grown, [1, 1, 1, 1, 1]);
    }

    #[test]
    fn add_reuses_excel_written_records() {
        // Excel's own bold font (with family and scheme), a solid theme
        // fill and a thin border with an rgb color are found, not copied.
        let xml = concat!(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
            r#"<fonts count="2"><font><sz val="11"/><color theme="1"/><name val="Calibri"/><family val="2"/><scheme val="minor"/></font>"#,
            r#"<font><b/><sz val="11"/><color theme="1"/><name val="Calibri"/><family val="2"/><scheme val="minor"/></font></fonts>"#,
            r#"<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
            r#"<fill><patternFill patternType="solid"><fgColor theme="4" tint="0.79998168889431442"/><bgColor indexed="64"/></patternFill></fill></fills>"#,
            r#"<borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border>"#,
            r#"<border><left style="thin"><color rgb="FF0070C0"/></left><right/><top/><bottom/><diagonal/></border></borders>"#,
            r#"<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs></styleSheet>"#
        );
        let mut s = Styles::parse(xml.as_bytes(), &Limits::default()).unwrap();
        let mut st = Style::new().bold().fill(Color::Theme {
            index: 4,
            tint: 0.799_981_688_894_314_4,
        });
        st.borders.left = Some(Border {
            style: BorderStyle::Thin,
            color: Color::Rgb(Rgb(0, 0x70, 0xC0)),
        });
        let id = s.add(&st);
        let xfs = &s.xf_raw[id as usize];
        assert_eq!(
            String::from_utf8_lossy(xfs),
            r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" applyFont="1" applyFill="1" applyBorder="1"/>"#
        );
        // A renamed font drops the theme scheme but keeps the family.
        let id = s.add(&Style::new().font_name("Arial"));
        let font = s.xfs[id as usize].font as usize;
        let raw = String::from_utf8_lossy(&s.font_raw[font]).into_owned();
        assert!(
            raw.contains("Arial") && raw.contains("family") && !raw.contains("scheme"),
            "{raw}"
        );
    }

    #[test]
    fn new_records_do_not_shift_old() {
        let src = RICH;
        let mut s = Styles::parse(src.as_bytes(), &Limits::default()).unwrap();
        s.add(&everything());
        s.add(
            &Style::new()
                .border(BorderStyle::Dotted)
                .v_align(VAlign::Bottom),
        );
        let out = String::from_utf8(s.to_xml()).unwrap();
        // Every record of the source is still there, in place.
        for tag in ["fonts", "fills", "borders", "cellXfs"] {
            let old = section(src, tag);
            let new = section(&out, tag);
            let body = &old[old.find('>').unwrap() + 1..old.rfind("</").unwrap()];
            let new_body = &new[new.find('>').unwrap() + 1..];
            assert!(new_body.starts_with(body), "{tag}: {new}");
        }
        let again = Styles::parse(out.as_bytes(), &Limits::default()).unwrap();
        for xf in 0..5 {
            assert_eq!(again.get(xf), rich().get(xf), "{xf}");
        }
    }

    /// Cell formats and a font carrying what the model does not describe.
    const ODD: &str = concat!(
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        r#"<fonts count="2"><font><sz val="11"/><name val="Calibri"/><family val="2"/><scheme val="minor"/></font>"#,
        r#"<font><vertAlign val="superscript"/><sz val="11"/><name val="Calibri"/><family val="2"/><scheme val="minor"/></font></fonts>"#,
        r#"<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
        r#"<fill><gradientFill degree="90"><stop position="0"><color rgb="FFFFFFFF"/></stop><stop position="1"><color theme="4"/></stop></gradientFill></fill></fills>"#,
        r#"<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>"#,
        r#"<cellStyleXfs count="4"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf/><xf/><xf/></cellStyleXfs>"#,
        r#"<cellXfs count="4">"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="3" quotePrefix="1"><alignment horizontal="left" readingOrder="2"/></xf>"#,
        r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="0" xfId="0" applyFill="1"/>"#,
        r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" pivotButton="1" />"#,
        r#"</cellXfs></styleSheet>"#
    );

    fn odd() -> Styles {
        Styles::parse(ODD.as_bytes(), &Limits::default()).unwrap()
    }

    fn xf_text(s: &Styles, xf: u32) -> String {
        String::from_utf8_lossy(&s.xf_raw[xf as usize]).into_owned()
    }

    #[test]
    fn unchanged_style_keeps_xf() {
        let mut s = odd();
        for xf in 0..4 {
            let st = s.get(xf).unwrap();
            assert_eq!(s.add(&st), xf);
        }
        assert!(!s.is_dirty());
        assert_eq!(s.to_xml(), ODD.as_bytes());
    }

    #[test]
    fn changed_style_preserves_unknown_attrs() {
        let mut s = odd();
        let st = s.get(1).unwrap().bold();
        let id = s.add(&st);
        assert_eq!(id, 4);
        let x = xf_text(&s, id);
        assert!(x.contains(r#"xfId="3" quotePrefix="1""#), "{x}");
        assert!(
            x.contains(r#"<alignment horizontal="left" readingOrder="2"/>"#),
            "{x}"
        );
        assert!(
            x.contains(r#"fontId="2""#) && x.contains(r#"applyFont="1""#),
            "{x}"
        );
        assert_eq!(s.get(id), Some(st.clone()));
        // The same change again finds the patched format.
        assert_eq!(s.add(&st), id);
        // Alignment changes are patched into the existing element.
        let wrapped = s.get(1).unwrap().wrap().v_align(VAlign::Center);
        let id = s.add(&wrapped);
        let x = xf_text(&s, id);
        assert!(
            x.contains(
                r#"<alignment horizontal="left" readingOrder="2" vertical="center" wrapText="1"/>"#
            ),
            "{x}"
        );
        assert_eq!(s.get(id), Some(wrapped));
        let again = Styles::parse(&s.to_xml(), &Limits::default()).unwrap();
        assert_eq!(again.get(id).unwrap().align.v, Some(VAlign::Center));
    }

    #[test]
    fn changed_style_inserts_missing_children() {
        let mut s = odd();
        let mut st = s.get(3).unwrap().v_align(VAlign::Top).locked(false);
        st.protection.hidden = true;
        let id = s.add(&st);
        assert_eq!(
            xf_text(&s, id),
            r#"<xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0" pivotButton="1" applyAlignment="1" applyProtection="1" ><alignment vertical="top"/><protection locked="0" hidden="1"/></xf>"#
        );
        assert_eq!(s.get(id), Some(st));
        // Protection alone goes after an existing alignment.
        let st = s.get(1).unwrap().locked(false);
        let id = s.add(&st);
        let x = xf_text(&s, id);
        assert!(
            x.ends_with(
                r#"<alignment horizontal="left" readingOrder="2"/><protection locked="0"/></xf>"#
            ),
            "{x}"
        );
        assert_eq!(s.get(id), Some(st));
    }

    #[test]
    fn changed_style_keeps_gradient_and_font_details() {
        let mut s = odd();
        let read = s.get(2).unwrap();
        assert_eq!(read.fill, Fill::Other);
        let st = read.italic();
        let id = s.add(&st);
        let x = xf_text(&s, id);
        assert!(x.contains(r#"fillId="2""#), "gradient kept: {x}");
        let font =
            String::from_utf8_lossy(&s.font_raw[s.xfs[id as usize].font as usize]).into_owned();
        assert!(
            font.contains(r#"<vertAlign val="superscript"/>"#) && font.contains("<i/>"),
            "{font}"
        );
        assert!(
            font.contains("scheme"),
            "same name keeps the scheme: {font}"
        );
        assert_eq!(s.get(id), Some(st));
        // The untouched part of the sheet keeps its bytes.
        let out = String::from_utf8(s.to_xml()).unwrap();
        assert_eq!(section(&out, "fills"), section(ODD, "fills"));
        let old = section(ODD, "cellXfs");
        let body = &old[old.find('>').unwrap() + 1..old.rfind("</").unwrap()];
        assert!(section(&out, "cellXfs").contains(body));
    }

    #[test]
    fn foreign_origin_is_ignored() {
        let mut a = odd();
        let mut b = odd();
        let st = a.get(1).unwrap().bold();
        let id = b.add(&st);
        let x = xf_text(&b, id);
        assert!(
            !x.contains("quotePrefix"),
            "built fresh in another sheet: {x}"
        );
        assert_eq!(a.add(&st), 4);
    }

    #[test]
    fn date_detection() {
        let xml = br##"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="5"><numFmt numFmtId="164" formatCode="dd.mm.yyyy"/><numFmt numFmtId="165" formatCode="[h]:mm"/><numFmt numFmtId="166" formatCode="0.00&quot;d&quot;"/><numFmt numFmtId="167" formatCode="#.##0,00"/><numFmt numFmtId="168" formatCode="[Red][&lt;=100]0;[$-409]General"/></numFmts><cellXfs count="7"><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="166"/><xf numFmtId="167"/><xf numFmtId="0"/><xf numFmtId="168"/></cellXfs></styleSheet>"##;
        let s = Styles::parse(xml, &Limits::default()).unwrap();
        let got: Vec<bool> = (0..7).map(|i| s.is_date(i)).collect();
        assert_eq!(got, [true, true, false, false, false, false, false]);
        assert!(!s.is_date(7));
        assert!(!s.is_date(u32::MAX));
    }

    #[test]
    fn builtin_duration_is_not_a_date() {
        let xml = br#"<styleSheet><cellXfs><xf numFmtId="46"/><xf numFmtId="14"/><xf numFmtId="22"/><xf numFmtId="45"/><xf numFmtId="47"/><xf numFmtId="27"/><xf numFmtId="58"/><xf numFmtId="4"/></cellXfs></styleSheet>"#;
        let s = Styles::parse(xml, &Limits::default()).unwrap();
        let got: Vec<bool> = (0..8).map(|i| s.is_date(i)).collect();
        assert_eq!(got, [false, true, true, true, true, true, true, false]);
    }

    #[test]
    fn non_canonical_borders_and_fills_are_not_reused() {
        let xml = br#"<styleSheet><fonts><font><sz val="11"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00" tint="-0.25"/><bgColor indexed="64"/></patternFill></fill></fills><borders count="3"><border><left/><right/><top/><bottom/><diagonal/></border><border><left style="thin"><color rgb="FFFF0000"/></left><right style="thin"><color rgb="FFFF0000"/></right><top style="thin"><color rgb="FFFF0000"/></top><bottom style="thin"><color rgb="FFFF0000"/></bottom><diagonal/></border><border diagonalUp="1"><left style="thin"/><right style="thin"/><top style="thin"/><bottom style="thin"/><diagonal style="thin"/></border></borders><cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf numFmtId="0" fontId="0" fillId="0" borderId="1"/><xf numFmtId="0" fontId="0" fillId="2" borderId="0"/></cellXfs></styleSheet>"#;
        let mut s = Styles::parse(xml, &Limits::default()).unwrap();
        let thin = Style::new().border(BorderStyle::Thin);
        let id = s.add(&thin);
        assert!(id >= 3, "red-bordered xf 1 must not be reused: {id}");
        let yellow = Style::new().fill(Color::Rgb(Rgb(0xFF, 0xFF, 0)));
        let yid = s.add(&yellow);
        assert!(yid >= 3, "tinted fill xf 2 must not be reused: {yid}");
        let out = String::from_utf8(s.to_xml()).unwrap();
        assert!(
            section(&out, "borders").starts_with(r#"<borders count="4">"#),
            "{out}"
        );
        assert!(
            section(&out, "fills").starts_with(r#"<fills count="4">"#),
            "{out}"
        );
        let again = Styles::parse(out.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(again.get(id), as_read(&again, &thin));
        assert_eq!(again.get(yid), as_read(&again, &yellow));
        // The new canonical border and fill are reused from then on.
        let mut again = again;
        assert_eq!(again.add(&thin), id);
        assert_eq!(again.add(&yellow), yid);
        assert!(!again.is_dirty());
    }

    #[test]
    fn with_num_fmt_keeps_every_other_byte_of_the_format() {
        use crate::test_support::{RICH_STYLES, RICH_XF};
        let mut s = Styles::parse(RICH_STYLES.as_bytes(), &Limits::default()).unwrap();
        let id = s.with_num_fmt(1, "yyyy-mm-dd");
        assert_eq!(id, 2);
        assert!(s.is_date(id));
        // asked again for the same format: the same new xf
        assert_eq!(s.with_num_fmt(1, "yyyy-mm-dd"), id);
        let out = String::from_utf8(s.to_xml()).unwrap();
        let xfs = section(&out, "cellXfs");
        assert!(xfs.starts_with(r#"<cellXfs count="3">"#), "{xfs}");
        let want = RICH_XF.replace(r#"numFmtId="0" fontId="1""#, r#"numFmtId="164" fontId="1""#);
        let want = want.replace(
            r#"applyProtection="1">"#,
            r#"applyProtection="1" applyNumberFormat="1">"#,
        );
        assert!(
            xfs.ends_with(&format!("{RICH_XF}{want}</cellXfs>")),
            "{xfs}"
        );
        // a format that already says applyNumberFormat gets its value replaced
        let xml = br#"<styleSheet><cellXfs><xf numFmtId="4" applyNumberFormat='0' fontId="0"/><xf/></cellXfs></styleSheet>"#;
        let mut s = Styles::parse(xml, &Limits::default()).unwrap();
        assert_eq!(s.with_num_fmt(0, "dd.mm.yyyy"), 2);
        assert_eq!(s.with_num_fmt(1, "dd.mm.yyyy"), 3);
        let out = String::from_utf8(s.to_xml()).unwrap();
        assert!(
            out.contains(r#"<xf numFmtId="164" applyNumberFormat='1' fontId="0"/><xf numFmtId="164" applyNumberFormat="1"/></cellXfs>"#),
            "{out}"
        );
        // an unknown format falls back to a plain date format
        let id = s.with_num_fmt(99, "dd.mm.yyyy");
        assert_eq!(
            s.get(id).unwrap().number_format.as_deref(),
            Some("dd.mm.yyyy")
        );
    }

    #[test]
    fn date_format_rules() {
        for (f, want) in [
            ("yyyy\\-mm\\-dd", true),
            ("h:mm AM/PM", true),
            ("[$-41F]d mmmm yyyy;@", true),
            ("[mm]:ss", false),
            ("[ss]", false),
            ("0.00E+00", false),
            ("General", false),
            ("\\d0", false),
            ("_d0*m", false),
            ("0;dd", false),
            ("\"yyyy\"", false),
            ("@", false),
        ] {
            assert_eq!(is_date_format(f), want, "{f}");
        }
    }

    #[test]
    fn date_detection_on_fixtures() {
        let basic = fixture_part("basic.xlsx", "xl/styles.xml");
        let s = Styles::parse(&basic, &Limits::default()).unwrap();
        assert!(s.is_date(1), "C1 uses yyyy\\-mm\\-dd");
        assert!(!s.is_date(0));
        let (_, styled) = styled();
        assert!(!styled.is_date(4), "B2 uses built-in 4");
    }

    #[test]
    fn add_style_dedups_and_appends() {
        let (xml, mut s) = styled();
        let src = String::from_utf8(xml).unwrap();
        let old_xfs = section(&src, "cellXfs");
        let old_inner =
            &old_xfs[old_xfs.find('>').unwrap() + 1..old_xfs.len() - "</cellXfs>".len()];
        assert!(!s.is_dirty());
        let a = s.add(&bold());
        let b = s.add(&bold());
        assert_eq!(a, b);
        assert!(a >= 6, "{a}");
        assert!(s.is_dirty());
        let out = String::from_utf8(s.to_xml()).unwrap();
        let new_xfs = section(&out, "cellXfs");
        assert!(new_xfs.contains(old_inner), "{new_xfs}");
        assert!(new_xfs.starts_with(r#"<cellXfs count="7">"#), "{new_xfs}");
        // Bold reuses the existing bold font 1, so no font is added.
        assert!(section(&out, "fonts").starts_with(r#"<fonts count="2""#));
        // Everything outside the touched sections is byte-identical.
        assert!(out.ends_with(&src[src.find("<cellStyles").unwrap()..]));
        assert!(out.starts_with(&src[..src.find("<fonts").unwrap()]));
        let again = Styles::parse(out.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(again.get(a), as_read(&again, &bold()));
    }

    #[test]
    fn add_reuses_identical_existing_xf() {
        let (_, mut s) = styled();
        let bold_thin = Style::new().bold().border(BorderStyle::Thin);
        assert_eq!(s.get(1), as_read(&s, &bold_thin));
        assert_eq!(s.add(&bold_thin), 1);
        assert_eq!(s.add(&Style::default()), 0);
        let yellow = Style::new()
            .fill(Color::Rgb(Rgb(0xFF, 0xFF, 0)))
            .border(BorderStyle::Thin);
        assert_eq!(s.add(&yellow), 3);
        let money = Style::new()
            .number_format("#,##0.00")
            .border(BorderStyle::Thin);
        assert_eq!(s.add(&money), 4);
        assert!(!s.is_dirty());
    }

    fn samples() -> Vec<Style> {
        vec![
            bold(),
            Style::new()
                .italic()
                .color(Color::Rgb(Rgb(0x12, 0x34, 0x56))),
            Style::new()
                .fill(Color::Rgb(Rgb(1, 2, 3)))
                .border(BorderStyle::Medium)
                .h_align(HAlign::Center),
            Style::new().number_format("0.00").wrap(),
            Style::new()
                .bold()
                .italic()
                .color(Color::Rgb(Rgb(255, 0, 0)))
                .fill(Color::Rgb(Rgb(0, 255, 0)))
                .number_format("dd.mm.yyyy")
                .border(BorderStyle::Thick)
                .h_align(HAlign::Right)
                .wrap(),
            Style::new()
                .number_format("0.000\"kg\"")
                .h_align(HAlign::Left),
        ]
    }

    #[test]
    fn get_round_trips_added_styles() {
        for base in [
            fixture_part("styled.xlsx", "xl/styles.xml"),
            Styles::new_default().to_xml(),
        ] {
            let mut s = Styles::parse(&base, &Limits::default()).unwrap();
            let ids: Vec<u32> = samples().iter().map(|st| s.add(st)).collect();
            for (st, &id) in samples().iter().zip(&ids) {
                assert_eq!(s.get(id), as_read(&s, st));
            }
            // And after a write/parse cycle.
            let again = Styles::parse(&s.to_xml(), &Limits::default()).unwrap();
            for (st, &id) in samples().iter().zip(&ids) {
                assert_eq!(again.get(id), as_read(&again, st));
            }
            assert_eq!(again.get(10_000), None);
        }
    }

    #[test]
    fn custom_number_formats_get_fresh_ids() {
        let (_, mut s) = styled();
        let id = s.add(&Style::new().number_format("0.000"));
        let out = String::from_utf8(s.to_xml()).unwrap();
        let nf = section(&out, "numFmts");
        assert_eq!(
            nf,
            r#"<numFmts count="1"><numFmt numFmtId="164" formatCode="0.000"/></numFmts>"#
        );
        // numFmts must be the first child of styleSheet.
        let root_end = out.find("<styleSheet").unwrap()
            + out[out.find("<styleSheet").unwrap()..].find('>').unwrap()
            + 1;
        assert!(out[root_end..].starts_with("<numFmts"), "{out}");
        let again = Styles::parse(out.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(
            again.get(id).unwrap().number_format.as_deref(),
            Some("0.000")
        );

        // basic.xlsx already uses 164.
        let basic = fixture_part("basic.xlsx", "xl/styles.xml");
        let mut b = Styles::parse(&basic, &Limits::default()).unwrap();
        b.add(&Style::new().number_format("0.000"));
        let same = b.add(&Style::new().number_format("yyyy\\-mm\\-dd"));
        assert_eq!(same, 1, "existing custom format and xf are reused");
        let out = String::from_utf8(b.to_xml()).unwrap();
        assert!(out.contains(r#"<numFmts count="2"><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd"/><numFmt numFmtId="165" formatCode="0.000"/></numFmts>"#), "{out}");
    }

    #[test]
    fn self_closing_and_missing_sections() {
        let xml = br#"<x:styleSheet xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:numFmts count="0"/><x:fonts count="1"><x:font><x:sz val="11"/><x:name val="Arial"/></x:font></x:fonts><x:cellXfs count="1"><x:xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></x:cellXfs><x:extLst/></x:styleSheet>"#;
        let mut s = Styles::parse(xml, &Limits::default()).unwrap();
        let st = samples().pop().unwrap();
        let fancy = st
            .fill(Color::Rgb(Rgb(9, 9, 9)))
            .border(BorderStyle::Thin)
            .bold();
        let id = s.add(&fancy);
        assert_eq!(id, 1);
        let out = String::from_utf8(s.to_xml()).unwrap();
        let again = Styles::parse(out.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(again.get(id), as_read(&again, &fancy));
        assert_eq!(again.get(0), as_read(&again, &Style::default()));
        // New fills keep the two reserved fills first; schema order holds.
        let order: Vec<usize> = [
            "<x:numFmts",
            "<x:fonts",
            "<x:fills",
            "<x:borders",
            "<x:cellXfs",
            "<x:extLst",
        ]
        .iter()
        .map(|n| out.find(n).unwrap_or_else(|| panic!("{n} missing: {out}")))
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{out}");
        assert!(section(&out, "x:fills").contains("gray125"), "{out}");
        assert!(
            out.contains("<x:font><x:b/><x:sz val=\"11\"/><x:name val=\"Arial\"/></x:font>"),
            "{out}"
        );
    }

    #[test]
    fn new_default_is_usable() {
        let mut s = Styles::new_default();
        assert!(!s.is_dirty());
        assert_eq!(s.get(0), as_read(&s, &Style::default()));
        assert_eq!(s.get(0).unwrap().font.name.as_deref(), Some("Calibri"));
        assert!(!s.is_date(0));
        let id = s.add(&bold());
        assert_eq!(id, 1);
        let out = s.to_xml();
        let again = Styles::parse(&out, &Limits::default()).unwrap();
        assert_eq!(again.get(1), as_read(&again, &bold()));
    }

    #[test]
    fn rejects_wrong_root() {
        assert!(Styles::parse(b"<sst/>", &Limits::default()).is_err());
        assert!(Styles::parse(b"", &Limits::default()).is_err());
    }

    #[test]
    fn malformed_input_never_panics() {
        let src = fixture_part("basic.xlsx", "xl/styles.xml");
        let samples = samples();
        for cut in 0..src.len() {
            if let Ok(mut s) = Styles::parse(&src[..cut], &Limits::default()) {
                for st in &samples {
                    let id = s.add(st);
                    let _ = s.get(id);
                    let _ = s.is_date(id);
                }
                let _ = Styles::parse(&s.to_xml(), &Limits::default());
            }
        }
        // Hostile attribute values.
        let xml = br#"<styleSheet><numFmts><numFmt numFmtId="4294967295" formatCode="[[[&quot;\"/></numFmts><fonts><font><color rgb="zz"/></font></fonts><cellXfs><xf numFmtId="4294967295" fontId="-1" fillId="99999999999" borderId="x"><alignment horizontal="justify"/></xf></cellXfs></styleSheet>"#;
        let mut s = Styles::parse(xml, &Limits::default()).unwrap();
        assert!(!s.is_date(0));
        let _ = s.get(0);
        for st in &samples {
            s.add(st);
        }
        Styles::parse(&s.to_xml(), &Limits::default()).unwrap();
    }

    #[test]
    #[ignore = "needs Excel; run with EXCEL_ACCEPT=1 cargo test -- --ignored"]
    fn excel_accepts_added_styles_and_strings() {
        use crate::package::Package;
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/styled.xlsx");
        let mut pkg = Package::from_bytes(std::fs::read(path).unwrap(), Limits::default()).unwrap();
        let mut styles = Styles::parse(
            &pkg.part("xl/styles.xml").unwrap().unwrap(),
            &Limits::default(),
        )
        .unwrap();
        for st in samples() {
            styles.add(&st);
        }
        let sst_xml = pkg
            .part("xl/sharedStrings.xml")
            .unwrap()
            .unwrap()
            .into_owned();
        let mut sst = crate::model::SharedStrings::parse(&sst_xml, &Limits::default()).unwrap();
        sst.intern(" new\r\nline ");
        pkg.set_part("xl/styles.xml", styles.to_xml(), None)
            .unwrap();
        pkg.set_part("xl/sharedStrings.xml", sst.to_xml(), None)
            .unwrap();
        crate::test_support::assert_excel_accepts(&pkg.to_bytes().unwrap(), "task7-styles");
    }
}
