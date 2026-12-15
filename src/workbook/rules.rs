//! Data validation (§18.3.1.33) and conditional formatting (§18.3.1.18).

use super::layout::{append_to_list, remove_from_list};
use super::sheet::{check_color, check_formula, check_style};
use super::{Worksheet, WorksheetMut};
use crate::limits::Budget;
use crate::model::span::{covers, overlap, range_text};
use crate::model::{CellRef, Color, IntoCellRange, Style, color_xml};
use crate::sheet::shell::{Shell, sqref, sqref_text};
use crate::xml::tree::{Elem, splice};
use crate::xml::{decode_ooxml_x, encode_ooxml_x, escape_attr, escape_text, is_xml_char};
use crate::{Error, Limits, Result};

type Range = (CellRef, CellRef);

/// Longest list of choices written into the rule itself.
const MAX_LIST: usize = 255;

/// A value that a rule compares with: a number, text, or a formula such as
/// a reference to another cell.
///
/// Numbers convert directly. Text converts to text, so spell a reference or
/// formula out with [`Operand::formula`]. Dates are serials: take one from
/// [`tr::parse_date`](crate::tr::parse_date).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Operand {
    /// A number, or the serial of a date or time.
    Number(f64),
    /// A text.
    Text(String),
    /// A formula without the leading `=`. Relative references count from
    /// the first cell of the range the rule is for.
    Formula(String),
}

impl Operand {
    /// A reference or formula, such as `"$B$1"`.
    #[must_use]
    pub fn formula(f: &str) -> Self {
        Operand::Formula(f.strip_prefix('=').unwrap_or(f).to_owned())
    }

    /// The operand as formula text.
    fn text(&self) -> Result<String> {
        Ok(match self {
            Operand::Number(n) if n.is_finite() => n.to_string(),
            Operand::Number(n) => {
                return Err(Error::invalid_input(format!("{n} is not a finite number")));
            }
            Operand::Text(t) => format!("\"{}\"", t.replace('"', "\"\"")),
            Operand::Formula(f) => {
                check_formula(f)?;
                f.clone()
            }
        })
    }

    fn read(f: &str) -> Self {
        let f = decode_ooxml_x(f.trim()).into_owned();
        if let Ok(n) = f.parse::<f64>()
            && n.is_finite()
            && !f.starts_with(|c: char| c.is_ascii_alphabetic())
        {
            return Operand::Number(n);
        }
        match f.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
            // A lone quote inside means an expression such as `"a"&"b"`.
            Some(t) if !t.replace("\"\"", "").contains('"') => {
                Operand::Text(t.replace("\"\"", "\""))
            }
            _ => Operand::Formula(f),
        }
    }
}

impl From<f64> for Operand {
    fn from(n: f64) -> Self {
        Operand::Number(n)
    }
}

impl From<i32> for Operand {
    fn from(n: i32) -> Self {
        Operand::Number(n.into())
    }
}

impl From<&str> for Operand {
    fn from(t: &str) -> Self {
        Operand::Text(t.to_owned())
    }
}

impl From<String> for Operand {
    fn from(t: String) -> Self {
        Operand::Text(t)
    }
}

/// How a rule compares a cell's value.
///
/// ```
/// use xlsx_intact::Compare;
///
/// let percent = Compare::between(0, 100);
/// let positive = Compare::greater(0);
/// # let _ = (percent, positive);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum Compare {
    /// From the first to the second value, both included.
    Between(Operand, Operand),
    /// Outside that range.
    NotBetween(Operand, Operand),
    /// Equal.
    Equal(Operand),
    /// Not equal.
    NotEqual(Operand),
    /// Greater.
    Greater(Operand),
    /// Greater or equal.
    GreaterOrEqual(Operand),
    /// Less.
    Less(Operand),
    /// Less or equal.
    LessOrEqual(Operand),
}

impl Compare {
    /// [`Compare::Between`] from anything that converts to operands.
    pub fn between(a: impl Into<Operand>, b: impl Into<Operand>) -> Self {
        Compare::Between(a.into(), b.into())
    }

    /// [`Compare::Equal`].
    pub fn equal(a: impl Into<Operand>) -> Self {
        Compare::Equal(a.into())
    }

    /// [`Compare::NotEqual`].
    pub fn not_equal(a: impl Into<Operand>) -> Self {
        Compare::NotEqual(a.into())
    }

    /// [`Compare::Greater`].
    pub fn greater(a: impl Into<Operand>) -> Self {
        Compare::Greater(a.into())
    }

    /// [`Compare::GreaterOrEqual`].
    pub fn at_least(a: impl Into<Operand>) -> Self {
        Compare::GreaterOrEqual(a.into())
    }

    /// [`Compare::Less`].
    pub fn less(a: impl Into<Operand>) -> Self {
        Compare::Less(a.into())
    }

    /// [`Compare::LessOrEqual`].
    pub fn at_most(a: impl Into<Operand>) -> Self {
        Compare::LessOrEqual(a.into())
    }

    /// The operator's name in the file and the operands as formulas.
    fn parts(&self) -> Result<(&'static str, String, Option<String>)> {
        let (op, a, b) = match self {
            Compare::Between(a, b) => ("between", a, Some(b)),
            Compare::NotBetween(a, b) => ("notBetween", a, Some(b)),
            Compare::Equal(a) => ("equal", a, None),
            Compare::NotEqual(a) => ("notEqual", a, None),
            Compare::Greater(a) => ("greaterThan", a, None),
            Compare::GreaterOrEqual(a) => ("greaterThanOrEqual", a, None),
            Compare::Less(a) => ("lessThan", a, None),
            Compare::LessOrEqual(a) => ("lessThanOrEqual", a, None),
        };
        Ok((op, a.text()?, b.map(Operand::text).transpose()?))
    }

    fn read(op: &str, a: Operand, b: Option<Operand>) -> Option<Self> {
        Some(match op {
            "between" => Compare::Between(a, b?),
            "notBetween" => Compare::NotBetween(a, b?),
            "equal" => Compare::Equal(a),
            "notEqual" => Compare::NotEqual(a),
            "greaterThan" => Compare::Greater(a),
            "greaterThanOrEqual" => Compare::GreaterOrEqual(a),
            "lessThan" => Compare::Less(a),
            "lessThanOrEqual" => Compare::LessOrEqual(a),
            _ => return None,
        })
    }
}

/// What a validated cell accepts.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Accept {
    /// Anything; used to show only an input message.
    Any,
    /// One of these texts, offered in a drop-down.
    List(Vec<String>),
    /// One of the values of a range (`$A$1:$A$9`, `'Listeler'!$B$2:$B$40`)
    /// or a defined name, offered in a drop-down.
    ListFrom(String),
    /// A whole number.
    Whole(Compare),
    /// Any number.
    Decimal(Compare),
    /// A date, compared as a serial.
    Date(Compare),
    /// A time, compared as a fraction of a day.
    Time(Compare),
    /// Text of this length.
    TextLength(Compare),
    /// Whatever makes this formula true.
    Formula(String),
}

/// What Excel does with a value that is not accepted.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum OnInvalid {
    /// Refuses it.
    #[default]
    Stop,
    /// Warns and lets the user keep it.
    Warn,
    /// Only informs.
    Inform,
}

/// A data validation rule: what cells accept, and what Excel tells the user.
///
/// ```
/// use xlsx_intact::{Compare, Validation, Workbook};
///
/// let mut wb = Workbook::new();
/// wb.sheet_mut("Sheet1")?
///     .add_validation("B2:B100", &Validation::list(["Bekliyor", "Ödendi"]))?
///     .add_validation(
///         "C2:C100",
///         &Validation::whole(Compare::between(1, 31))
///             .error("Gün", "1 ile 31 arasında bir sayı yazın."),
///     )?;
/// assert_eq!(wb.sheet("Sheet1")?.validations()?.len(), 2);
/// # Ok::<(), xlsx_intact::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Validation {
    /// What the cells accept.
    pub accept: Accept,
    /// Whether an empty cell is fine (default `true`).
    pub allow_blank: bool,
    /// What happens to other values.
    pub on_invalid: OnInvalid,
    /// Title and text of the error message; Excel has its own when both are
    /// empty.
    pub error: (String, String),
    /// Title and text of the message shown when a cell is selected; none
    /// when both are empty.
    pub prompt: (String, String),
}

impl Validation {
    /// A rule that accepts `accept`.
    #[must_use]
    pub fn new(accept: Accept) -> Self {
        Validation {
            accept,
            allow_blank: true,
            on_invalid: OnInvalid::Stop,
            error: Default::default(),
            prompt: Default::default(),
        }
    }

    /// A drop-down of these texts. The file holds them joined by commas, so
    /// they cannot contain one, and have 255 characters together; put longer
    /// lists in cells and use [`list_from`](Self::list_from).
    pub fn list<T: Into<String>>(items: impl IntoIterator<Item = T>) -> Self {
        Self::new(Accept::List(items.into_iter().map(Into::into).collect()))
    }

    /// A drop-down of the values of a range or defined name.
    #[must_use]
    pub fn list_from(range: &str) -> Self {
        Self::new(Accept::ListFrom(
            range.strip_prefix('=').unwrap_or(range).to_owned(),
        ))
    }

    /// Whole numbers.
    #[must_use]
    pub fn whole(c: Compare) -> Self {
        Self::new(Accept::Whole(c))
    }

    /// Numbers.
    #[must_use]
    pub fn decimal(c: Compare) -> Self {
        Self::new(Accept::Decimal(c))
    }

    /// Dates, given as serials.
    #[must_use]
    pub fn date(c: Compare) -> Self {
        Self::new(Accept::Date(c))
    }

    /// Text of a certain length.
    #[must_use]
    pub fn text_length(c: Compare) -> Self {
        Self::new(Accept::TextLength(c))
    }

    /// Values that make a formula true.
    #[must_use]
    pub fn formula(f: &str) -> Self {
        Self::new(Accept::Formula(f.strip_prefix('=').unwrap_or(f).to_owned()))
    }

    /// Sets the title and text of the error message.
    #[must_use]
    pub fn error(mut self, title: &str, text: &str) -> Self {
        self.error = (title.to_owned(), text.to_owned());
        self
    }

    /// Sets the title and text shown when a cell is selected.
    #[must_use]
    pub fn prompt(mut self, title: &str, text: &str) -> Self {
        self.prompt = (title.to_owned(), text.to_owned());
        self
    }

    /// Requires a value: an empty entry counts as invalid. (Excel checks
    /// only what is typed; a cell never touched stays empty.)
    #[must_use]
    pub fn required(mut self) -> Self {
        self.allow_blank = false;
        self
    }

    /// Warns instead of refusing.
    #[must_use]
    pub fn warn(mut self) -> Self {
        self.on_invalid = OnInvalid::Warn;
        self
    }

    fn xml(&self, p: &str, ranges: &str) -> Result<String> {
        for (what, text, max) in [
            ("error title", &self.error.0, 32),
            ("error message", &self.error.1, 255),
            ("input title", &self.prompt.0, 32),
            ("input message", &self.prompt.1, 255),
        ] {
            let len = text.encode_utf16().count();
            if len > max {
                return Err(Error::invalid_input(format!(
                    "{what} of {len} characters is longer than Excel's limit of {max}"
                )));
            }
            if !text.chars().all(is_xml_char) {
                return Err(Error::invalid_input(format!(
                    "{what} contains an invalid XML character"
                )));
            }
        }
        let compare = |kind, c: &Compare| {
            let (op, a, b) = c.parts()?;
            Ok::<_, Error>((kind, Some(op), Some(a), b))
        };
        let (kind, op, a, b) = match &self.accept {
            Accept::Any => ("none", None, None, None),
            Accept::List(items) => ("list", None, Some(list_text(items)?), None),
            Accept::ListFrom(f) | Accept::Formula(f) => {
                check_formula(f)?;
                let kind = match self.accept {
                    Accept::Formula(_) => "custom",
                    _ => "list",
                };
                (kind, None, Some(f.clone()), None)
            }
            Accept::Whole(c) => compare("whole", c)?,
            Accept::Decimal(c) => compare("decimal", c)?,
            Accept::Date(c) => compare("date", c)?,
            Accept::Time(c) => compare("time", c)?,
            Accept::TextLength(c) => compare("textLength", c)?,
        };
        let mut x = format!("<{p}dataValidation");
        let mut attr = |name: &str, value: &str| {
            x.push_str(&format!(" {name}=\"{}\"", escape_attr(value)));
        };
        if kind != "none" {
            attr("type", kind);
        }
        match self.on_invalid {
            OnInvalid::Stop => {}
            OnInvalid::Warn => attr("errorStyle", "warning"),
            OnInvalid::Inform => attr("errorStyle", "information"),
        }
        if let Some(op) = op.filter(|op| *op != "between") {
            attr("operator", op);
        }
        if self.allow_blank {
            attr("allowBlank", "1");
        }
        attr("showInputMessage", "1");
        attr("showErrorMessage", "1");
        for (name, text) in [
            ("errorTitle", &self.error.0),
            ("error", &self.error.1),
            ("promptTitle", &self.prompt.0),
            ("prompt", &self.prompt.1),
        ] {
            if !text.is_empty() {
                attr(name, &encode_ooxml_x(text));
            }
        }
        attr("sqref", ranges);
        x.push('>');
        for (name, f) in [("formula1", a), ("formula2", b)] {
            if let Some(f) = f {
                x.push_str(&formula_xml(p, name, &f));
            }
        }
        x.push_str(&format!("</{p}dataValidation>"));
        Ok(x)
    }

    fn read(e: &Elem) -> Self {
        let formula = |name| e.child(name).map(|f| f.text.trim().to_owned());
        let f1 = formula("formula1").unwrap_or_default();
        let operand = |name| formula(name).map(|f| Operand::read(&f));
        let compare = || {
            let op = e.attr("operator").unwrap_or("between");
            Compare::read(op, operand("formula1")?, operand("formula2"))
        };
        // A comparison that cannot be read still has its first formula.
        let or_formula =
            |c: Option<Accept>| c.unwrap_or_else(|| Accept::Formula(decode_ooxml_x(&f1).into()));
        let accept = match e.attr("type").unwrap_or("none") {
            "none" => Accept::Any,
            "list" => match Operand::read(&f1) {
                Operand::Text(t) => Accept::List(t.split(',').map(|s| s.trim().into()).collect()),
                _ => Accept::ListFrom(decode_ooxml_x(&f1).into()),
            },
            "whole" => or_formula(compare().map(Accept::Whole)),
            "decimal" => or_formula(compare().map(Accept::Decimal)),
            "date" => or_formula(compare().map(Accept::Date)),
            "time" => or_formula(compare().map(Accept::Time)),
            "textLength" => or_formula(compare().map(Accept::TextLength)),
            _ => or_formula(None),
        };
        let text = |name| decode_ooxml_x(e.attr(name).unwrap_or_default()).into_owned();
        Validation {
            accept,
            allow_blank: e.flag("allowBlank") == Some(true),
            on_invalid: match e.attr("errorStyle") {
                Some("warning") => OnInvalid::Warn,
                Some("information") => OnInvalid::Inform,
                _ => OnInvalid::Stop,
            },
            error: (text("errorTitle"), text("error")),
            prompt: (text("promptTitle"), text("prompt")),
        }
    }
}

/// The choices as one quoted text.
fn list_text(items: &[String]) -> Result<String> {
    let bad = |m: &str| Err(Error::invalid_input(m));
    if items.is_empty() || items.iter().any(|i| i.trim().is_empty()) {
        return bad("a list of choices needs at least one item and no empty ones");
    }
    if items.iter().any(|i| i.contains(',')) {
        return bad("a choice contains a comma, which separates choices; \
             put the list in cells and use Validation::list_from");
    }
    let text = items.join(",");
    if text.encode_utf16().count() > MAX_LIST {
        return bad("the choices are longer than 255 characters together; \
             put the list in cells and use Validation::list_from");
    }
    if text.chars().any(|c| c.is_control() || !is_xml_char(c)) {
        return bad("a choice contains a control character");
    }
    Operand::Text(text).text()
}

fn formula_xml(p: &str, name: &str, f: &str) -> String {
    format!("<{p}{name}>{}</{p}{name}>", escape_text(&encode_ooxml_x(f)))
}

/// A set of icons for [`ConditionalFormat::icons`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum IconSet {
    /// Red, yellow and green arrows.
    Arrows3,
    /// Red, yellow and green lights.
    TrafficLights3,
    /// Cross, exclamation mark, check mark.
    Symbols3,
    /// Red, yellow and green flags.
    Flags3,
    /// Four arrows.
    Arrows4,
    /// Five arrows.
    Arrows5,
    /// Five rating bars.
    Rating5,
}

impl IconSet {
    fn name(self) -> (&'static str, u32) {
        match self {
            IconSet::Arrows3 => ("3Arrows", 3),
            IconSet::TrafficLights3 => ("3TrafficLights1", 3),
            IconSet::Symbols3 => ("3Symbols", 3),
            IconSet::Flags3 => ("3Flags", 3),
            IconSet::Arrows4 => ("4Arrows", 4),
            IconSet::Arrows5 => ("5Arrows", 5),
            IconSet::Rating5 => ("5Rating", 5),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Rule {
    Cell(Compare, Style),
    Formula(String, Style),
    Contains(String, Style),
    Blank(bool, Style),
    Duplicate(bool, Style),
    Top {
        count: u16,
        percent: bool,
        bottom: bool,
        style: Style,
    },
    Average(bool, Style),
    Scale(Vec<Color>),
    Bar(Color),
    Icons(IconSet),
}

/// A conditional format: a rule and the look it gives the cells it is true
/// for.
///
/// Of a [`Style`] Excel uses the font's effects and color, the number
/// format, the fill and the borders here; typeface, size and alignment have
/// no effect.
///
/// ```
/// use xlsx_intact::{Color, Compare, ConditionalFormat, Rgb, Style, Workbook};
///
/// let red = Style::new().fill(Color::Rgb(Rgb(255, 199, 206)));
/// let mut wb = Workbook::new();
/// wb.sheet_mut("Sheet1")?
///     .add_conditional_format("B2:B50", &ConditionalFormat::cell(Compare::less(0), &red))?
///     .add_conditional_format("A2:C50", &ConditionalFormat::formula("$C2=\"Gecikti\"", &red))?
///     .add_conditional_format("D2:D50", &ConditionalFormat::data_bar(Color::Rgb(Rgb(99, 142, 198))))?;
/// # Ok::<(), xlsx_intact::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct ConditionalFormat {
    rule: Rule,
    stop: bool,
}

impl ConditionalFormat {
    fn new(rule: Rule) -> Self {
        ConditionalFormat { rule, stop: false }
    }

    /// Cells whose value compares this way.
    #[must_use]
    pub fn cell(compare: Compare, style: &Style) -> Self {
        Self::new(Rule::Cell(compare, style.clone()))
    }

    /// Cells for which the formula is true. Write it for the first cell of
    /// the range; relative references move with the cell, so `$C2="x"`
    /// colors whole rows by column C.
    #[must_use]
    pub fn formula(formula: &str, style: &Style) -> Self {
        let f = formula.strip_prefix('=').unwrap_or(formula);
        Self::new(Rule::Formula(f.to_owned(), style.clone()))
    }

    /// Cells that contain the text, in any case.
    #[must_use]
    pub fn contains(text: &str, style: &Style) -> Self {
        Self::new(Rule::Contains(text.to_owned(), style.clone()))
    }

    /// Empty cells, or those with only spaces.
    #[must_use]
    pub fn blank(style: &Style) -> Self {
        Self::new(Rule::Blank(true, style.clone()))
    }

    /// Cells that are not empty.
    #[must_use]
    pub fn not_blank(style: &Style) -> Self {
        Self::new(Rule::Blank(false, style.clone()))
    }

    /// Values that occur more than once in the range.
    #[must_use]
    pub fn duplicate(style: &Style) -> Self {
        Self::new(Rule::Duplicate(true, style.clone()))
    }

    /// Values that occur once in the range.
    #[must_use]
    pub fn unique(style: &Style) -> Self {
        Self::new(Rule::Duplicate(false, style.clone()))
    }

    /// The `count` greatest values (1 to 1000).
    #[must_use]
    pub fn top(count: u16, style: &Style) -> Self {
        Self::top_rule(count, false, false, style)
    }

    /// The `count` smallest values (1 to 1000).
    #[must_use]
    pub fn bottom(count: u16, style: &Style) -> Self {
        Self::top_rule(count, false, true, style)
    }

    /// The greatest `percent` percent of the values (1 to 100).
    #[must_use]
    pub fn top_percent(percent: u16, style: &Style) -> Self {
        Self::top_rule(percent, true, false, style)
    }

    /// The smallest `percent` percent of the values (1 to 100).
    #[must_use]
    pub fn bottom_percent(percent: u16, style: &Style) -> Self {
        Self::top_rule(percent, true, true, style)
    }

    fn top_rule(count: u16, percent: bool, bottom: bool, style: &Style) -> Self {
        Self::new(Rule::Top {
            count,
            percent,
            bottom,
            style: style.clone(),
        })
    }

    /// Values above the average of the range.
    #[must_use]
    pub fn above_average(style: &Style) -> Self {
        Self::new(Rule::Average(true, style.clone()))
    }

    /// Values below the average of the range.
    #[must_use]
    pub fn below_average(style: &Style) -> Self {
        Self::new(Rule::Average(false, style.clone()))
    }

    /// Colors cells between two colors, from the lowest to the highest
    /// value.
    #[must_use]
    pub fn color_scale(low: Color, high: Color) -> Self {
        Self::new(Rule::Scale(vec![low, high]))
    }

    /// Colors cells between three colors; `middle` is at the median.
    #[must_use]
    pub fn color_scale3(low: Color, middle: Color, high: Color) -> Self {
        Self::new(Rule::Scale(vec![low, middle, high]))
    }

    /// A bar in each cell, as long as its value.
    #[must_use]
    pub fn data_bar(color: Color) -> Self {
        Self::new(Rule::Bar(color))
    }

    /// An icon in each cell, by where its value lies in the range.
    #[must_use]
    pub fn icons(set: IconSet) -> Self {
        Self::new(Rule::Icons(set))
    }

    /// Does not look at later rules for cells this one is true for. Excel
    /// has no such switch for color scales, data bars and icons.
    #[must_use]
    pub fn stop_if_true(mut self) -> Self {
        self.stop = true;
        self
    }

    /// The look the rule gives, if it is a style.
    fn style(&self) -> Option<&Style> {
        match &self.rule {
            Rule::Cell(_, s)
            | Rule::Formula(_, s)
            | Rule::Contains(_, s)
            | Rule::Blank(_, s)
            | Rule::Duplicate(_, s)
            | Rule::Top { style: s, .. }
            | Rule::Average(_, s) => Some(s),
            Rule::Scale(_) | Rule::Bar(_) | Rule::Icons(_) => None,
        }
    }

    fn check(&self) -> Result<()> {
        if let Some(s) = self.style() {
            check_style(s)?;
        }
        let bad = |m: &str| Err(Error::invalid_input(m));
        match &self.rule {
            Rule::Top { count, percent, .. }
                if !(1..=if *percent { 100 } else { 1000 }).contains(count) =>
            {
                return bad("a top or bottom rule takes 1 to 1000 items or 1 to 100 percent");
            }
            Rule::Contains(t, _) if t.is_empty() || t.encode_utf16().count() > 255 => {
                return bad("the text to look for needs 1 to 255 characters");
            }
            Rule::Contains(t, _) if !t.chars().all(is_xml_char) => {
                return bad("the text to look for contains an invalid XML character");
            }
            Rule::Scale(c) if c.contains(&Color::Auto) => {
                return bad("a color scale needs explicit colors");
            }
            Rule::Bar(Color::Auto) => return bad("a data bar needs an explicit color"),
            _ => {}
        }
        match &self.rule {
            Rule::Scale(colors) => colors.iter().try_for_each(|c| check_color(*c))?,
            Rule::Bar(c) => check_color(*c)?,
            _ => {}
        }
        // Finds bad operands and formulas.
        self.xml("", CellRef { row: 0, col: 0 }, 1, None).map(drop)
    }

    /// The `<cfRule>`; `first` is the top-left cell of its range.
    fn xml(&self, p: &str, first: CellRef, priority: u32, dxf: Option<u32>) -> Result<String> {
        let mut attrs = String::new();
        let mut body = String::new();
        let formula = |body: &mut String, f: &str| body.push_str(&formula_xml(p, "formula", f));
        let kind = match &self.rule {
            Rule::Cell(c, _) => {
                let (op, a, b) = c.parts()?;
                attrs.push_str(&format!(r#" operator="{op}""#));
                formula(&mut body, &a);
                if let Some(b) = b {
                    formula(&mut body, &b);
                }
                "cellIs"
            }
            Rule::Formula(f, _) => {
                check_formula(f)?;
                formula(&mut body, f);
                "expression"
            }
            Rule::Contains(t, _) => {
                attrs.push_str(&format!(
                    " operator=\"containsText\" text=\"{}\"",
                    escape_attr(&encode_ooxml_x(t))
                ));
                let quoted = Operand::Text(t.clone()).text()?;
                formula(
                    &mut body,
                    &format!("NOT(ISERROR(SEARCH({quoted},{first})))"),
                );
                "containsText"
            }
            Rule::Blank(true, _) => {
                formula(&mut body, &format!("LEN(TRIM({first}))=0"));
                "containsBlanks"
            }
            Rule::Blank(false, _) => {
                formula(&mut body, &format!("LEN(TRIM({first}))>0"));
                "notContainsBlanks"
            }
            Rule::Duplicate(true, _) => "duplicateValues",
            Rule::Duplicate(false, _) => "uniqueValues",
            Rule::Top {
                count,
                percent,
                bottom,
                ..
            } => {
                if *percent {
                    attrs.push_str(r#" percent="1""#);
                }
                if *bottom {
                    attrs.push_str(r#" bottom="1""#);
                }
                attrs.push_str(&format!(r#" rank="{count}""#));
                "top10"
            }
            Rule::Average(above, _) => {
                if !above {
                    attrs.push_str(r#" aboveAverage="0""#);
                }
                "aboveAverage"
            }
            Rule::Scale(colors) => {
                body.push_str(&format!(r#"<{p}colorScale><{p}cfvo type="min"/>"#));
                if colors.len() == 3 {
                    body.push_str(&format!(r#"<{p}cfvo type="percentile" val="50"/>"#));
                }
                body.push_str(&format!(r#"<{p}cfvo type="max"/>"#));
                for c in colors {
                    body.push_str(&color_xml(p, "color", *c));
                }
                body.push_str(&format!("</{p}colorScale>"));
                "colorScale"
            }
            Rule::Bar(c) => {
                body.push_str(&format!(
                    r#"<{p}dataBar><{p}cfvo type="min"/><{p}cfvo type="max"/>{}</{p}dataBar>"#,
                    color_xml(p, "color", *c)
                ));
                "dataBar"
            }
            Rule::Icons(set) => {
                let (name, n) = set.name();
                body.push_str(&format!(r#"<{p}iconSet iconSet="{name}">"#));
                for i in 0..n {
                    // Excel rounds the thirds to 33 and 67.
                    let at = (i * 100 + n / 2) / n;
                    body.push_str(&format!(r#"<{p}cfvo type="percent" val="{at}"/>"#));
                }
                body.push_str(&format!("</{p}iconSet>"));
                "iconSet"
            }
        };
        let dxf = dxf.map_or(String::new(), |d| format!(r#" dxfId="{d}""#));
        let stop = if self.stop && self.style().is_some() {
            r#" stopIfTrue="1""#
        } else {
            ""
        };
        Ok(format!(
            r#"<{p}cfRule type="{kind}"{dxf} priority="{priority}"{stop}{attrs}>{body}</{p}cfRule>"#
        ))
    }
}

/// A conditional formatting rule of a sheet, as far as it is listed by
/// [`Worksheet::conditional_formats`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConditionalFormatInfo {
    /// The ranges it applies to.
    pub ranges: Vec<(CellRef, CellRef)>,
    /// The kind of rule as the file names it: `cellIs`, `expression`,
    /// `colorScale`...
    pub kind: String,
    /// Its formulas, without a leading `=`.
    pub formulas: Vec<String>,
    /// Lower numbers are looked at first.
    pub priority: u32,
}

impl Worksheet<'_> {
    /// The data validation rules with their ranges, in document order. Lists
    /// that newer versions of Excel store as an extension are not included.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    #[allow(clippy::type_complexity)]
    pub fn validations(&self) -> Result<Vec<(Vec<(CellRef, CellRef)>, Validation)>> {
        let read = || {
            let list = self.shell()?.elem("dataValidations", &self.wb.limits)?;
            list.iter()
                .flat_map(|l| l.all("dataValidation"))
                .map(|v| Ok((sqref(v)?, Validation::read(v))))
                .collect::<Result<Vec<_>>>()
        };
        read().map_err(|e| self.context(e))
    }

    /// The conditional formatting rules, in document order. Rules that newer
    /// versions of Excel store as an extension are not included.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet cannot be read.
    pub fn conditional_formats(&self) -> Result<Vec<ConditionalFormatInfo>> {
        let read = || {
            let mut out = Vec::new();
            let mut budget = Budget::new(&self.wb.limits);
            for raw in self.shell()?.raws("conditionalFormatting") {
                let e = Elem::parse(raw, &self.wb.limits)?;
                let ranges = sqref(&e)?;
                for r in e.all("cfRule") {
                    budget.take(std::mem::size_of_val(ranges.as_slice()))?;
                    out.push(ConditionalFormatInfo {
                        ranges: ranges.clone(),
                        kind: r.attr("type").unwrap_or_default().to_owned(),
                        formulas: r
                            .all("formula")
                            .map(|f| decode_ooxml_x(f.text.trim()).into_owned())
                            .collect(),
                        priority: r.num("priority").unwrap_or(0),
                    });
                }
            }
            Ok(out)
        };
        read().map_err(|e| self.context(e))
    }
}

/// Whether the sheet keeps some of its `what` in an extension, which this
/// crate does not edit.
fn in_extension(shell: &Shell, what: &str) -> bool {
    shell
        .raw("extLst")
        .is_some_and(|x| x.windows(what.len()).any(|w| w == what.as_bytes()))
}

impl WorksheetMut<'_> {
    /// Adds a data validation rule to a range. A rule that lies inside the
    /// range is replaced.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range, formula or list, or texts over
    /// Excel's limits (32 characters for titles, 255 for messages);
    /// `Unsupported` when a rule covers only part of the range (its formulas
    /// would have to move, which comes with 0.5) or the first cell of several
    /// ranges its relative formulas count from, or when
    /// a rule in the range is stored as an extension;
    /// `Corrupt` when the sheet cannot be read.
    pub fn add_validation(
        &mut self,
        range: impl IntoCellRange,
        validation: &Validation,
    ) -> Result<&mut Self> {
        let range = self.range(range)?;
        self.edit_shell(|shell, limits| {
            let ctx = |e: Error| e.context(format!("range {}", range_text(range)));
            let xml = validation
                .xml(&shell.prefix, &range_text(range))
                .map_err(ctx)?;
            check_cut(shell, range, limits).map_err(ctx)?;
            cut_validations(shell, range, limits)?;
            append_to_list(shell, "dataValidations", "dataValidation", &xml, limits)
        })?;
        Ok(self)
    }

    /// Removes the data validation rules inside a range.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range; `Unsupported` when a rule also covers
    /// cells outside it, or a rule in the range is stored as an extension (as
    /// newer versions of Excel do for lists on other sheets); `Corrupt` when
    /// the sheet cannot be read.
    pub fn remove_validations(&mut self, range: impl IntoCellRange) -> Result<&mut Self> {
        let range = self.range(range)?;
        self.edit_shell(|shell, limits| {
            let ctx = |e: Error| e.context(format!("range {}", range_text(range)));
            check_cut(shell, range, limits).map_err(ctx)?;
            cut_validations(shell, range, limits)
        })?;
        Ok(self)
    }

    /// Adds a conditional format to a range. Rules are looked at in the order
    /// they were added: where two set the same thing, the earlier one wins.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad range, formula, number format or count;
    /// `Corrupt` when the sheet or style sheet cannot be read.
    pub fn add_conditional_format(
        &mut self,
        range: impl IntoCellRange,
        format: &ConditionalFormat,
    ) -> Result<&mut Self> {
        let range = self.range(range)?;
        format
            .check()
            .map_err(|e| self.context(e.context(format!("range {}", range_text(range)))))?;
        // Reads the sheet before anything is added to the style sheet.
        let last = self.edit_shell(|shell, limits| {
            shell.guard("conditionalFormatting")?;
            let mut last = 0;
            for raw in shell.raws("conditionalFormatting") {
                let e = Elem::parse(raw, limits)?;
                last = e
                    .all("cfRule")
                    .filter_map(|r| r.num("priority"))
                    .fold(last, u32::max);
            }
            Ok(last)
        })?;
        let dxf = match format.style() {
            Some(s) => Some(self.wb.styles_mut()?.add_dxf(s)),
            None => None,
        };
        self.edit_shell(|shell, _| {
            let p = shell.prefix.clone();
            let rule = format.xml(&p, range.0, last.saturating_add(1), dxf)?;
            let xml = format!(
                r#"<{p}conditionalFormatting sqref="{}">{rule}</{p}conditionalFormatting>"#,
                range_text(range)
            );
            shell.guard("conditionalFormatting")?;
            shell.add("conditionalFormatting", xml.into_bytes());
            Ok(())
        })?;
        Ok(self)
    }

    /// Removes every conditional format of the sheet.
    ///
    /// # Errors
    ///
    /// `Unsupported` when the sheet keeps rules in an extension (newer data
    /// bars and icons, rules that look at other sheets): removing only the
    /// others would leave those half there. `Corrupt` when the sheet cannot
    /// be read.
    pub fn clear_conditional_formats(&mut self) -> Result<&mut Self> {
        self.edit_shell(|shell, _| {
            if in_extension(shell, "conditionalFormatting") {
                return Err(Error::unsupported(
                    "some conditional formats of the sheet are stored as an extension, which cannot be edited yet",
                ));
            }
            shell.guard("conditionalFormatting")?;
            shell.remove_all("conditionalFormatting");
            Ok(())
        })?;
        Ok(self)
    }
}

/// The ranges of the validation rules in the sheet's extension list.
fn extension_ranges(shell: &Shell, limits: &Limits) -> Result<Vec<Range>> {
    fn collect(e: &Elem, out: &mut Vec<Range>) -> Result<()> {
        for c in &e.children {
            if e.local() == "dataValidation" && c.local() == "sqref" {
                out.extend(crate::model::span::parse_sqref(&c.text).ok_or_else(|| {
                    Error::corrupt("a data validation extension has no valid sqref")
                })?);
            }
            collect(c, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    if in_extension(shell, "dataValidation")
        && let Some(list) = shell.elem("extLst", limits)?
    {
        collect(&list, &mut out)?;
    }
    Ok(out)
}

/// Refuses a range that covers a part of one of a rule's ranges, or cells
/// with a rule in the extension list.
fn check_cut(shell: &Shell, range: Range, limits: &Limits) -> Result<()> {
    if let Some(r) = extension_ranges(shell, limits)?
        .into_iter()
        .find(|r| overlap(*r, range))
    {
        return Err(Error::unsupported(format!(
            "the data validation rule on {} is stored as an extension, which cannot be edited yet",
            range_text(r)
        )));
    }
    shell.guard("dataValidations")?;
    let list = shell.elem("dataValidations", limits)?;
    for v in list.iter().flat_map(|l| l.all("dataValidation")) {
        // Relative references count from the rule's first cell.
        let ranges = sqref(v)?;
        let left: Vec<_> = ranges.iter().filter(|r| !overlap(**r, range)).collect();
        let first = ranges.first().map(|r| r.0);
        let corner = |r: &mut dyn Iterator<Item = Range>| {
            r.map(|(a, _)| (a.row, a.col))
                .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1)))
        };
        let moved = first != left.first().map(|r| r.0)
            || corner(&mut ranges.iter().copied()) != corner(&mut left.iter().map(|r| **r));
        if !left.is_empty() && moved && v.children.iter().any(|f| has_relative_ref(&f.text)) {
            return Err(Error::unsupported(
                "removing the first cell of a data validation rule would move its formulas",
            ));
        }
        for r in ranges {
            if overlap(r, range) && !covers(range, r) {
                return Err(Error::unsupported(format!(
                    "a data validation rule covers {}, only part of which is in the range",
                    range_text(r)
                )));
            }
        }
    }
    Ok(())
}

/// Whether a formula may hold a reference that is not absolute (`A1`,
/// `$A1`, `A:A`). Texts are skipped; when in doubt the answer is yes.
fn has_relative_ref(f: &str) -> bool {
    // Outside double quotes, names and references are runs of these.
    f.split('"').step_by(2).any(|part| {
        let is_name = |c: char| c.is_alphanumeric() || matches!(c, '$' | '_' | '.' | '\\');
        let mut at = 0;
        while let Some(start) = part[at..].find(is_name).map(|i| at + i) {
            let end = part[start..]
                .find(|c| !is_name(c))
                .map_or(part.len(), |i| start + i);
            let token = &part[start..end];
            at = end;
            let called = part[end..].starts_with(['(', '!']);
            let spans = part[end..].starts_with(':') || part[..start].ends_with(':');
            let bare = token.replace('$', "");
            let letters = bare.trim_end_matches(|c: char| c.is_ascii_digit());
            let digits = bare.len() - letters.len();
            let column = (1..=3).contains(&letters.len())
                && letters.bytes().all(|b| b.is_ascii_alphabetic());
            let dollars = token.matches('$').count();
            let relative = match (column, digits > 0) {
                (true, true) => dollars < 2,
                (true, false) => spans && dollars < 1,
                (false, true) => letters.is_empty() && spans && dollars < 1,
                (false, false) => false,
            };
            if relative && !called {
                return true;
            }
        }
        false
    })
}

/// Takes the ranges inside `range` away from the rules, and the rules left
/// without one out of the list. [`check_cut`] has passed.
fn cut_validations(shell: &mut Shell, range: Range, limits: &Limits) -> Result<()> {
    let left = |v: &Elem| -> Vec<Range> {
        let ranges = sqref(v).unwrap_or_default();
        ranges.into_iter().filter(|r| !overlap(*r, range)).collect()
    };
    remove_from_list(shell, "dataValidations", "dataValidation", limits, |v| {
        left(v).is_empty()
    })?;
    let Some(mut raw) = shell.raw("dataValidations").map(<[u8]>::to_vec) else {
        return Ok(());
    };
    let list = Elem::parse(&raw, limits)?;
    let mut changed = false;
    // From the last on, so that earlier offsets stay right.
    for v in list.all("dataValidation").collect::<Vec<_>>().iter().rev() {
        let left = left(v);
        if left.len() == sqref(v)?.len() {
            continue;
        }
        let sets = [("sqref", Some(sqref_text(&left)))];
        let one = crate::xml::tree::set_attrs(&raw[v.start..v.end], 0, &sets, limits)?;
        raw = splice(&raw, v.start, v.end, &one);
        changed = true;
    }
    if changed {
        shell.put("dataValidations", Some(raw));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorKind, Rgb, Workbook};

    fn xml(wb: &mut Workbook) -> String {
        let back = Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap();
        String::from_utf8(back.sheet_xml(0).unwrap().into_owned()).unwrap()
    }

    fn red() -> Style {
        Style::new().bold().fill(Color::Rgb(Rgb(255, 0, 0)))
    }

    #[test]
    fn operands_round_trip() {
        for o in [
            Operand::Number(-1.5),
            Operand::Text("a \"b\"".into()),
            Operand::Text(String::new()),
            Operand::formula("=$B$1+1"),
            Operand::formula("\"a\"&\"b\""),
            Operand::formula("INF"),
        ] {
            assert_eq!(Operand::read(&o.text().unwrap()), o);
        }
        assert!(Operand::Number(f64::NAN).text().is_err());
        assert!(Operand::formula("SUM(").text().is_err());
    }

    #[test]
    fn validations_round_trip() {
        let mut wb = Workbook::new();
        let all = [
            Validation::list(["Evet", "Hayır & \"belki\""]).prompt("Seç", "Birini seçin"),
            Validation::list_from("=$H$1:$H$9").required(),
            Validation::whole(Compare::between(1, 31)).error("Gün", "1 ile 31 arası"),
            Validation::decimal(Compare::NotBetween(0.5.into(), 1.5.into())).warn(),
            Validation::date(Compare::at_least(46371.0)),
            Validation::text_length(Compare::equal(11)),
            Validation::formula("ISNUMBER(A1)"),
            Validation::new(Accept::Time(Compare::less(Operand::formula("$B$1")))),
            Validation::new(Accept::Any).prompt("", "not"),
        ];
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for (i, v) in all.iter().enumerate() {
            s.add_validation((i as u32 * 2, 0).into_range(), v).unwrap();
        }
        let out = xml(&mut wb);
        assert!(
            out.contains(r#"<dataValidations count="9"><dataValidation type="list" allowBlank="1" showInputMessage="1" showErrorMessage="1" promptTitle="Seç" prompt="Birini seçin" sqref="A1"><formula1>"Evet,Hayır &amp; ""belki"""</formula1></dataValidation>"#),
            "{out}"
        );
        let back: Vec<_> = wb
            .sheet("Sheet1")
            .unwrap()
            .validations()
            .unwrap()
            .into_iter()
            .map(|(_, v)| v)
            .collect();
        assert_eq!(back, all);
    }

    trait IntoRange {
        fn into_range(self) -> Range;
    }
    impl IntoRange for (u32, u16) {
        fn into_range(self) -> Range {
            let c = CellRef::new(self.0, self.1).unwrap();
            (c, c)
        }
    }

    #[test]
    fn validations_replace_and_refuse() {
        let mut wb = Workbook::new();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        let v = Validation::list(["a"]);
        s.add_validation("A1:A5", &v).unwrap();
        assert!(matches!(
            s.add_validation("A3:A9", &v).unwrap_err().kind(),
            ErrorKind::Unsupported(_)
        ));
        s.add_validation("A1:B9", &Validation::list(["b"])).unwrap();
        for bad in [
            Validation::list(Vec::<String>::new()),
            Validation::list(["a,b"]),
            Validation::list(["x".repeat(256)]),
            Validation::list(["a"]).error(&"x".repeat(33), ""),
            Validation::formula(""),
        ] {
            assert!(matches!(
                s.add_validation("D1", &bad).unwrap_err().kind(),
                ErrorKind::InvalidInput(_)
            ));
        }
        let got = wb.sheet("Sheet1").unwrap().validations().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1, Validation::list(["b"]));
        wb.sheet_mut("Sheet1")
            .unwrap()
            .remove_validations("A1:Z99")
            .unwrap();
        assert!(!xml(&mut wb).contains("dataValidation"));
    }

    #[test]
    fn cutting_keeps_a_rules_other_ranges() {
        let l = Limits::default();
        let src = r#"<worksheet><sheetData/><dataValidations count="2"><dataValidation sqref="A1 C1:C3" type="list"><formula1>"x"</formula1></dataValidation><dataValidation sqref="A2"/></dataValidations></worksheet>"#;
        let mut s = Shell::parse(src.as_bytes(), Default::default(), &l).unwrap();
        let r = "A1:B9".into_cell_range().unwrap();
        check_cut(&s, r, &l).unwrap();
        cut_validations(&mut s, r, &l).unwrap();
        assert_eq!(
            s.raw("dataValidations").unwrap(),
            br#"<dataValidations count="1"><dataValidation sqref="C1:C3" type="list"><formula1>"x"</formula1></dataValidation></dataValidations>"#
        );
    }

    #[test]
    fn conditional_formats_are_written() {
        let bytes = crate::test_support::fixture_bytes("styled.xlsx");
        let mut wb = Workbook::from_bytes(bytes).unwrap();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        let blue = Color::Rgb(Rgb(0, 0, 255));
        for cf in [
            ConditionalFormat::cell(Compare::between(1, "z"), &red()).stop_if_true(),
            ConditionalFormat::formula("=$C2=\"x\"", &red()),
            ConditionalFormat::contains("a\"b", &red()),
            ConditionalFormat::bottom_percent(5, &red()),
            ConditionalFormat::color_scale3(blue, Color::Rgb(Rgb(1, 2, 3)), blue),
            ConditionalFormat::data_bar(blue),
            ConditionalFormat::icons(IconSet::Arrows3),
        ] {
            s.add_conditional_format("C2:D9", &cf).unwrap();
        }
        for bad in [
            ConditionalFormat::top(0, &red()),
            ConditionalFormat::top_percent(101, &red()),
            ConditionalFormat::contains("", &red()),
            ConditionalFormat::formula("(", &red()),
            ConditionalFormat::data_bar(Color::Auto),
        ] {
            assert!(s.add_conditional_format("A1", &bad).is_err());
        }
        let got = wb.sheet("Sheet1").unwrap().conditional_formats().unwrap();
        assert_eq!(got.len(), 8);
        assert_eq!(got[7].priority, 8);
        assert_eq!(got[3].formulas, ["NOT(ISERROR(SEARCH(\"a\"\"b\",C2)))"]);
        let out = xml(&mut wb);
        for part in [
            r#"<cfRule type="cellIs" dxfId="1" priority="2" stopIfTrue="1" operator="between"><formula>1</formula><formula>"z"</formula></cfRule>"#,
            r#"<cfRule type="top10" dxfId="1" priority="5" percent="1" bottom="1" rank="5"></cfRule>"#,
            r#"<cfvo type="percent" val="0"/><cfvo type="percent" val="33"/><cfvo type="percent" val="67"/>"#,
        ] {
            assert!(out.contains(part), "missing {part} in {out}");
        }
        let styles = wb.pkg.part("xl/styles.xml").unwrap().unwrap().into_owned();
        let styles = String::from_utf8(styles).unwrap();
        assert!(
            styles.contains(r#"<dxfs count="2"><dxf><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></dxf><dxf><font><b/></font><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></dxf></dxfs>"#),
            "{styles}"
        );
        wb.sheet_mut("Sheet1")
            .unwrap()
            .clear_conditional_formats()
            .unwrap();
        assert!(!xml(&mut wb).contains("conditionalFormatting"));
    }

    #[test]
    fn rules_in_extensions_are_not_half_removed() {
        let src = "<worksheet><sheetData/><extLst><ext><x14:conditionalFormattings xmlns:x14=\"u\"/><x14:dataValidations xmlns:x14=\"u\"><x14:dataValidation><xm:sqref xmlns:xm=\"m\">A1:A3 C1</xm:sqref></x14:dataValidation></x14:dataValidations></ext></extLst></worksheet>";
        let mut wb = Workbook::new();
        wb.pkg
            .set_part("xl/worksheets/sheet1.xml", src.into(), None)
            .unwrap();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for e in [
            s.clear_conditional_formats().err(),
            s.remove_validations("A1").err(),
            s.add_validation("B1:C1", &Validation::list(["a"])).err(),
        ] {
            assert!(matches!(e.unwrap().kind(), ErrorKind::Unsupported(_)));
        }
        s.add_validation("B1", &Validation::list(["a"])).unwrap();
        s.remove_validations("B1:B9").unwrap();
    }
}
