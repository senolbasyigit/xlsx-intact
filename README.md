<p align="center">
  <img src="https://raw.githubusercontent.com/senolbasyigit/xlsx-intact/main/assets/banner.svg" alt="xlsx-intact — edit Excel files in Rust without breaking what you didn't touch" width="100%">
</p>

<p align="center">
  <a href="https://crates.io/crates/xlsx-intact"><img src="https://img.shields.io/crates/v/xlsx-intact?style=for-the-badge&logo=rust&logoColor=white&color=f74c00" alt="crates.io"></a>
  <a href="https://docs.rs/xlsx-intact"><img src="https://img.shields.io/docsrs/xlsx-intact?style=for-the-badge&logo=docs.rs&color=33d17a" alt="docs.rs"></a>
  <a href="https://github.com/senolbasyigit/xlsx-intact/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/senolbasyigit/xlsx-intact/ci.yml?branch=main&style=for-the-badge&logo=github&label=CI" alt="CI"></a>
  <br>
  <img src="https://img.shields.io/badge/unsafe-forbidden-58a6ff?style=for-the-badge" alt="unsafe forbidden">
  <img src="https://img.shields.io/badge/dependencies-1-7ee8a6?style=for-the-badge" alt="one third-party dependency">
  <img src="https://img.shields.io/badge/MSRV-1.88-ffb35c?style=for-the-badge&logo=rust" alt="MSRV 1.88">
  <img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue?style=for-the-badge" alt="MIT or Apache-2.0">
</p>

<h3 align="center">Read, create and <em>edit</em> Excel <code>.xlsx</code> and <code>.xlsm</code> files in Rust —<br>and keep every macro, chart, pivot table and format you didn't touch.</h3>

---

## 🤔 Why another Excel crate?

Because "open the file, change three cells, save it" should not damage the
file.

Somebody built that workbook over years: VBA buttons, pivot tables, charts,
conditional formats, a hidden sheet full of lookups, names nobody remembers.
Your program only needs to fill in this week's numbers. Most libraries
**read** the file into their own object model and **write a brand-new file**
from that model when you save. Whatever the model doesn't understand can be
changed, re-ordered or lost, and the next person who opens the file finds a
broken report.

**`xlsx-intact` does not rebuild the file. It patches it.**

<p align="center">
  <img src="https://raw.githubusercontent.com/senolbasyigit/xlsx-intact/main/assets/how-it-works.svg" alt="On save, only the edited worksheet is patched; the VBA project, charts, pivot tables and unknown parts are copied byte for byte" width="100%">
</p>

- ✏️ **Only what you edit changes.** The cells you set are spliced into the
  worksheet XML in place. Table and drawing edits update the related parts.
- 🧱 **Everything else is copied byte for byte.** Untouched ZIP entries keep
  their original compressed data and records. VBA projects, charts,
  drawings, pivot tables, comments, custom XML and parts this crate has
  never heard of survive the round trip.
- 🎯 **Open + save with no edits gives back the identical file.**
- ✅ **Tested in desktop Excel.** The acceptance suite opens generated
  workbooks and fails on repair dialogs or unexpected results.

## ⚡ Quick start

```toml
[dependencies]
xlsx-intact = "0.3"
```

```rust,no_run
use xlsx_intact::{CellValue, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("sales-report.xlsm")?;

    // read
    if let CellValue::Number(total) = wb.sheet("Summary")?.cell("B7")?.value {
        println!("last week: {total}");
    }

    // write
    wb.sheet_mut("Summary")?
        .set("B8", 1388.0)?
        .set("C8", "updated by the nightly job")?
        .set_formula("B9", "SUM(B2:B8)")?;

    // save: macros, charts, pivots and everything else stay exactly as they were
    wb.save()?;
    Ok(())
}
```

## 🆚 How it compares

The Rust ecosystem has excellent Excel crates. They solve different
problems, so pick the one that fits yours:

| | **xlsx-intact** | [calamine](https://crates.io/crates/calamine) | [rust_xlsxwriter](https://crates.io/crates/rust_xlsxwriter) | [umya-spreadsheet](https://crates.io/crates/umya-spreadsheet) |
|---|:---:|:---:|:---:|:---:|
| Read existing files | ✅ `.xlsx` `.xlsm` | ✅ `.xlsx` `.xlsm` `.xlsb` `.xls` `.ods` | ❌ | ✅ |
| Create new files | ✅ | ❌ | ✅ | ✅ |
| Edit an existing file | ✅ | ❌ | ❌ | ✅ |
| How saving works | **patches the edited cells, copies the rest byte for byte** | — | writes a new file | rewrites the whole file from its model |
| Open + save without edits | **identical bytes** | — | — | a regenerated file |
| Parts the library doesn't model (add-ins, custom XML, newer Excel features) | **kept as is** | — | — | depends on the model |

**Pick xlsx-intact** when a human-made workbook has to survive your program:
templates with macros, reports with pivot tables and charts, files that
other people keep editing in Excel.
**Pick calamine** when you only read, especially `.xls`, `.xlsb` or `.ods`.
**Pick rust_xlsxwriter** when you generate richly formatted new reports
with charts from scratch.

## 🧭 Feature tour

### 📖 Reading

```rust,no_run
use xlsx_intact::{CellValue, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let wb = Workbook::open("staff.xlsx")?;
    println!("sheets: {:?}", wb.sheet_names());

    let sheet = wb.sheet("Staff")?;
    if let Some((first, last)) = sheet.used_range() {
        println!("data in {first}:{last}");
    }

    // stream every stored cell in document order
    for cell in sheet.cells() {
        let cell = cell?; // a cell with an unreadable value is an error; the others still read
        match &cell.value {
            CellValue::Text(t) => println!("{}: text {t}", cell.at),
            CellValue::Number(n) => println!("{}: number {n}", cell.at),
            CellValue::DateTime(serial) => println!("{}: date serial {serial}", cell.at),
            CellValue::Bool(b) => println!("{}: {b}", cell.at),
            CellValue::Error(e) => println!("{}: {}", cell.at, e.as_str()),
            CellValue::Empty => {}
            _ => {} // value kinds added by later versions
        }
        if let Some(f) = &cell.formula {
            println!("    formula: ={f}");
        }
    }

    // address cells by name, by CellRef or by 0-based (row, column)
    let b7 = sheet.cell("B7")?;
    let same = sheet.cell((6u32, 1u16))?;
    assert_eq!(b7, same);
    Ok(())
}
```

- Text, numbers, booleans, error values (`#DIV/0!`, `#N/A`, …) and dates.
  A number whose format is a date comes back as `CellValue::DateTime`, an
  Excel serial day number. Workbooks that use the 1904 date system are
  converted for you (see `Workbook::is_date1904`).
- Formulas come back as text, exactly as stored.
- Each cell carries its format index (`cell.style`), and
  `Workbook::style(index)` describes that format.

### ✍️ Writing values and formulas

```rust,no_run
use xlsx_intact::{CellValue, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("invoice-template.xlsx")?;
    wb.sheet_mut("Invoice")?
        .set("B2", "ACME Ltd.")?                   // text
        .set("B3", 42_i64)?                        // integer
        .set("B4", 1999.90)?                       // number
        .set("B5", true)?                          // boolean
        .set("B6", CellValue::DateTime(46371.0))?  // 2026-12-15
        .set_formula("B8", "ROUND(B4*1.2, 2)")?    // the leading `=` is optional
        .clear("B9")?;                             // remove value and formula
    wb.save_as("invoice-0042.xlsx")?;
    Ok(())
}
```

- A cell you write **keeps its format** (font, fill, borders, number
  format). Writing a date into a cell that has no date format adds one,
  without touching the rest of the format.
- A value for a cell that a merged range hides is refused, because nobody
  would see it; write to the range's first cell.
- Formulas are written the way Excel stores them: en-US function names and
  `,` between arguments (`SUM(A1:A3)`), whatever language your Excel shows.
- After any edit the stale calculation chain is dropped and Excel is asked
  to recalculate on open, so formulas that depend on your cells show fresh
  results.

### 🎨 Formatting

```rust,no_run
use xlsx_intact::{BorderStyle, Color, HAlign, Rgb, Style, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("report.xlsx")?;
    let header = Style::new()
        .bold()
        .color(Color::Rgb(Rgb(255, 255, 255)))
        .fill(Color::Rgb(Rgb(33, 115, 70)))
        .border(BorderStyle::Thin)
        .h_align(HAlign::Center);
    let money = Style::new().number_format("#,##0.00 \"€\"");

    let mut sheet = wb.sheet_mut("Report")?;
    sheet.set("A1", "Total")?.set_style("A1", &header)?;
    sheet.set("B1", 15230.5)?.set_style("B1", &money)?;

    // read a cell's format, change one thing, write it elsewhere:
    // everything else of the original format (even a gradient) is kept
    let d5 = wb.style(wb.sheet("Report")?.cell("D5")?.style).unwrap_or_default();
    println!("D5 font: {:?} {:?}pt", d5.font.name, d5.font.size);
    wb.sheet_mut("Report")?.set_style("D6", &d5.bold())?;

    // the color Excel shows for a theme color with a tint
    let accent = Color::Theme { index: 4, tint: 0.4 };
    println!("{:?}", wb.resolve_color(accent)); // ≈ Rgb(142, 169, 219)
    wb.save()?;
    Ok(())
}
```

`Style` covers the whole cell format: font name, size, bold, italic,
underline, strikethrough and color; solid and pattern fills; each border
side (13 line styles, diagonals); horizontal and vertical alignment, wrap,
indent, rotation and shrink-to-fit; protection; and colors as RGB, theme
color with tint, or the indexed palette. New formats are appended to the
workbook's style sheet, an identical existing font, fill, border or format
is reused, and the formats already in the file are never rewritten.
`set_style_id` still copies a format exactly by its index.

### 📐 Layout, printing and protection

```rust,no_run
use xlsx_intact::{Color, Orientation, PageSetup, Paper, Rgb, SheetProtection, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("report.xlsx")?;
    let mut page = PageSetup::default();
    page.orientation = Some(Orientation::Landscape);
    page.paper = Some(Paper::A4);
    page.fit_to = Some((1, 0)); // one page wide, as many as needed tall

    wb.sheet_mut("Report")?
        .merge("A1:D1")?
        .set_column_width("B:D", 18.0)?
        .set_columns_hidden("F", true)?
        .set_row_height("1", 30.0)?
        .freeze("B3")? // rows 1-2 and column A stay in view
        .set_tab_color(Color::Rgb(Rgb(33, 115, 70)))?
        .set_page_setup(&page)?
        .set_print_area("A1:D40")?
        .repeat_rows("1:2")?
        .protect(&SheetProtection::default(), Some("password"))?;
    wb.save()?;
    Ok(())
}
```

Sheet protection keeps people from changing cells by accident. It is not
encryption: any program can read the sheet.

### 🔗 Links, comments and names

```rust,no_run
use xlsx_intact::{Comment, Link, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("staff.xlsx")?;
    wb.define_name("TaxRate", "0.2")?;
    wb.sheet_mut("Staff")?
        .set_hyperlink("A2", "https://example.com/people/1")?
        .set_hyperlink("A3", Link::to_cell("Details", "B7").tooltip("Open the details"))?
        .set_comment("C2", Comment::new("Check with payroll").by("Ayşe"))?
        .set_formula("D2", "C2*(1+TaxRate)")?;

    for (cell, comment) in wb.sheet("Staff")?.comments()? {
        println!("{cell}: {} ({})", comment.text, comment.author);
    }
    wb.save()?;
    Ok(())
}
```

Comments that Excel or other programs wrote keep their boxes, sizes and
formatting when you add or remove others. Threaded comments are kept and can
be read, but not edited yet.

### 🚦 Data validation and conditional formatting

```rust,no_run
use xlsx_intact::{Color, Compare, ConditionalFormat, Rgb, Style, Validation, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("payments.xlsx")?;
    let red = Style::new()
        .color(Color::Rgb(Rgb(156, 0, 6)))
        .fill(Color::Rgb(Rgb(255, 199, 206)));
    wb.sheet_mut("Payments")?
        .add_validation("D2:D500", &Validation::list(["Open", "Paid"]))?
        .add_validation(
            "E2:E500",
            &Validation::whole(Compare::between(1, 31)).error("Day", "Enter 1 to 31."),
        )?
        .add_conditional_format("C2:C500", &ConditionalFormat::cell(Compare::less(0), &red))?
        // the whole row, by the value in column D
        .add_conditional_format("A2:E500", &ConditionalFormat::formula("$D2=\"Open\"", &red))?;
    wb.save()?;
    Ok(())
}
```

Also: lists from a range, dates, text length and formulas; duplicates, top
and bottom values, averages, blanks, text, color scales, data bars and icon
sets.

### 📋 Tables and Turkish data

```rust,no_run
use xlsx_intact::{Workbook, tr};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("payments.xlsx")?;
    let sheet = wb.sheet("Ödemeler")?;
    let table = sheet.find_table("ASM No")?;
    let rows = table.rows(&sheet)?;
    if let Some(&first) = rows.first() {
        println!("first amount: {:?}", table.get(&sheet, first, "Tutar")?);
    }

    if let Some(amount) = tr::parse_number("1.250,00") {
        let result = wb.sheet_mut("Ödemeler")?.upsert_by(
            &table, "ASM No", 42, &[("Tutar", amount.into())],
        )?;
        println!("created: {}, changed: {:?}", result.created, result.changed);
    }

    for (cell, issue) in table.check_tr(&wb.sheet("Ödemeler")?)? {
        println!("{cell}: {issue:?}");
    }
    wb.save()?;
    Ok(())
}
```

- Headers match the whole title after folding case, dotted and dotless
  `i`, and whitespace.
- Three consecutive blank rows end a table. Shorter gaps are skipped.
- `rows` and `check_tr` skip the total row.
- `upsert_by` is all-or-nothing. It refuses to overwrite formulas or
  append inside or directly below Excel tables and filter ranges.
- Text and numeric keys are distinct. `"001"` never matches `1`.
- `check_tr` reports possible problems without changing any cells.

### Named Excel tables and charts

Use `excel_tables()` or `excel_table("Sales")` for an Excel **ListObject**.
These use the stored boundaries, including pending edits. `find_table`
still discovers ordinary ranges by heading.

```rust
use xlsx_intact::{
    Anchor, Chart, ChartKind, ChartSeries, Rgb, SparklineKind, TableOptions,
    TableStyle, Workbook,
};

fn main() -> xlsx_intact::Result<()> {
    let mut book = Workbook::new();
    book.set_theme_color(4, Rgb(33, 99, 170))?;
    let mut sheet = book.sheet_mut("Sheet1")?;
    sheet.set("A1", "Month")?.set("B1", "Amount")?
         .set("A2", "Jan")?.set("B2", 120)?;
    sheet.create_table("A1:B2", TableOptions::new("Sales")
        .style(TableStyle::new("TableStyleMedium5")))?;
    sheet.append_table_row("Sales", &[("Month", "Feb".into()), ("Amount", 140.into())])?;
    let chart = Chart::new(ChartKind::Column).title("Sales")
        .series(ChartSeries::new("Amount", "B2:B3")?.categories("A2:A3")?);
    let id = sheet.add_chart(Anchor::new("D2", 420, 240)?, &chart)?;

    sheet.upsert_table_by("Sales", "Month", "Mar", &[("Amount", 165.into())])?;
    // Extending a table leaves existing chart sources alone.
    sheet.set_chart_series_ranges(id, 0,
        &ChartSeries::new("Amount", "B2:B4")?.categories("A2:A4")?)?;
    sheet.add_sparkline("B5", "B2:B4", SparklineKind::Line)?;

    let saved = book.to_bytes()?;
    let reopened = Workbook::from_bytes(saved)?;
    let sheet = reopened.sheet("Sheet1")?;
    assert_eq!(sheet.excel_table("Sales")?.range().1.to_string(), "B4");
    assert_eq!(sheet.charts()?[0].title, "Sales");
    assert_eq!(sheet.sparklines()?.len(), 1);
    Ok(())
}
```

- **Appending** needs free cells across the table width. Adjacent columns
  stay in place. Duplicate keys, occupied targets and ambiguous references
  fail before the row is written. Use `append_table_rows` for batches of
  ordinary rows. It checks the entire batch and extends the table once.
- **Single-row appends** can also move a standard structured `SUBTOTAL`
  row, carry forward arithmetic on current-row structured references and
  evaluate one numeric custom filter when hiding a row is safe. More
  complex formulas, filter combinations and sorted ranges can return
  `Unsupported`. The library does not shift worksheet rows.
- **Chart edits** use the drawing id from `charts()` or `add_chart`.
  `set_chart_title` changes the title. `set_chart_series_ranges` rebuilds
  a zero-based series from worksheet cells. Supply numeric X values for
  scatter and bubble charts and a size range for bubbles. Formulas with
  unverified results and linked data are refused. Missing cells stay gaps.
  Rebind explicitly after changing the source cells to refresh the cache.

| Chart family | Creation and range editing covered by the Excel tests |
|---|---|
| Column, bar, line, area | Stacked and percent stacked, markers on lines, 3D variants, cylinder, cone and pyramid bars or columns |
| Pie, doughnut, radar | Exploded slices, pie of pie, bar of pie, radar with markers or fill |
| Scatter, bubble | Points, straight or smooth lines with or without markers, bubble sizes and 3D shading |
| Combo, stock, surface | Columns plus a line on the secondary axis, high-low-close with optional open and volume, surface and contour with or without wireframe |
| Histogram, Pareto, box and whisker, waterfall, funnel | ChartEx data, automatic bins, waterfall totals and compatibility shapes |
| Treemap, sunburst | Nested categories in adjacent columns, outermost first |

**Region maps are experimental.** The library writes ChartEx region data
and a fallback shape. The desktop build used for testing kept the map
part on save and displayed the fallback. Native map rendering requires a
supporting Excel installation and remains unverified.

### Pictures, shapes, buttons and themes

- `add_image` embeds PNG or JPEG bytes. `drawings` lists objects and
  `image_bytes` reads an embedded picture. `Anchor::new("D2", 160, 80)`
  takes a cell and pixel dimensions. Use `set_drawing_anchor` to move or
  resize a one-cell anchor without editing shared media.
- `add_shape` draws a rectangle, arrow or text box. In an existing macro
  workbook, use `Shape::assign_macro` or create a Forms button with
  `add_button("D1:E2", "Run", Some("Hello"))`. These calls link to a
  macro. They neither write nor execute VBA.
- `SparklineGroup` groups line, column or win/loss sparklines. Configure
  blank cells, hidden data and color before calling `add_sparkline_group`.
- `theme_palette`, `set_theme_palette` and `set_theme_color` read or update
  the 12 theme slots. A missing theme is created on the first write.
  Explicit RGB colors stay fixed. `discard_edits` rolls back pending object
  and palette edits along with pending cells.

### 🦀 Rows as structs

```rust,no_run
use xlsx_intact::{ExcelDate, Row, Workbook};

#[derive(Row, Debug)]
struct Payment {
    #[row(rename = "Invoice No", key)]
    invoice: u32,
    #[row(rename = "Customer")]
    customer: String,
    #[row(rename = "Amount")]
    amount: Option<f64>, // an empty cell is None
    #[row(rename = "Paid On")]
    paid_on: Option<ExcelDate>,
}

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("payments.xlsx")?;
    let mut payments: Vec<Payment> = wb.sheet("Payments")?.read_rows()?;

    if let Some(p) = payments.iter_mut().find(|p| p.paid_on.is_none()) {
        p.paid_on = Some(ExcelDate(46371.0)); // 2026-12-15
        // finds the row by its key and writes only the cells that differ
        wb.sheet_mut("Payments")?.upsert_row(p)?;
    }
    // a new table on a new sheet
    wb.add_sheet("Copy")?.write_rows("A1", &payments)?;
    wb.save()?;
    Ok(())
}
```

Types are strict: text in a number column is an error that names the cell
(`Sheet 'Payments' > cell C7 > column 'Amount': …`), not a zero. Implement
`CellField` to use your own types. The macro is a small crate of this
project without dependencies; `default-features = false` leaves it out.

### 🆕 Creating workbooks

```rust,no_run
use xlsx_intact::{Style, Workbook};

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::new(); // one empty sheet called "Sheet1"
    wb.sheet_mut("Sheet1")?
        .set("A1", "Name")?
        .set_style("A1", &Style::new().bold())?;

    let mut leave = wb.add_sheet("Personel İzin")?; // Unicode names welcome
    leave.set("A1", "Ayşe")?.set("B1", 3_i64)?;

    wb.save_as("new.xlsx")?;
    Ok(())
}
```

Sheet names follow Excel's own rules (at most 31 characters, none of
`: \ / ? * [ ]`, unique ignoring case), and case is compared the way Excel
does it in Turkish too: `İzin`, `izin` and `IZIN` are the same sheet.

### 🌐 In memory: uploads, web servers, databases

```rust,no_run
use xlsx_intact::{Limits, Workbook};

/// Fills in an uploaded workbook and returns the new file's bytes.
fn fill_template(upload: Vec<u8>) -> xlsx_intact::Result<Vec<u8>> {
    // every file is untrusted: tighten the limits for user uploads
    let mut limits = Limits::default();
    limits.max_part_size = 32 * 1024 * 1024;
    limits.max_parts = 2_000;

    let mut wb = Workbook::from_bytes_with(upload, limits)?;
    wb.sheet_mut("Data")?.set("A1", "processed")?;
    wb.to_bytes() // send it back, store it, attach it to an e-mail
}

fn main() -> xlsx_intact::Result<()> {
    let bytes = fill_template(std::fs::read("upload.xlsx")?)?;
    std::fs::write("processed.xlsx", bytes)?;
    Ok(())
}
```

### 🧯 Errors that tell you where

```rust,no_run
use xlsx_intact::{ErrorKind, Workbook};

fn main() {
    let result = Workbook::open("budget.xlsx").and_then(|mut wb| {
        wb.sheet_mut("2027")?.set("Q12", 1.5e6)?;
        wb.save()
    });
    match result {
        Ok(()) => println!("saved"),
        Err(e) => match e.kind() {
            ErrorKind::Locked(path) => eprintln!("close {} in Excel and try again", path.display()),
            ErrorKind::NotFound(_) => eprintln!("{e}"), // "not found: no sheet named '2027'"
            _ => eprintln!("{e}"), // e.g. "Sheet '2027' > cell Q12: invalid input: ..."
        },
    }
}
```

- Every error carries its location: `Sheet 'Staff' > cell C7: corrupt data: …`.
- Saving is **atomic**: the new file is written next to the target and
  renamed over it, so a crash never leaves half a workbook behind. If saving
  fails, the workbook is unchanged and your edits are still pending: retry,
  or call `discard_edits()`.
- On Windows, a file held open by Excel is reported as `ErrorKind::Locked`
  instead of an obscure OS error.

### 🧩 Macros

```rust,no_run
use xlsx_intact::Workbook;

fn main() -> xlsx_intact::Result<()> {
    let mut wb = Workbook::open("tool.xlsm")?;
    assert!(wb.has_vba());
    wb.sheet_mut("Input")?.set("B2", "2026-Q4")?;
    wb.save()?; // the VBA project is copied byte for byte; the buttons keep working
    Ok(())
}
```

`save_as` refuses to write a macro workbook under `.xlsx` (or a plain one
under `.xlsm`), because Excel would refuse to open it.

## 🛡️ Built to be trusted with other people's files

- **`#![forbid(unsafe_code)]`** and a single third-party dependency
  ([`miniz_oxide`](https://crates.io/crates/miniz_oxide) for deflate). The
  ZIP container, the XML reader and writer and the OOXML package layer are
  this crate's own, small, auditable code.
- **Bounded parsing.** Size, count and nesting limits
  (`Limits`) stop zip bombs and absurd sheet or relationship counts, and
  XML entity declarations are refused, so entity-expansion attacks cannot
  happen.
- **Tested against the real thing.** Besides 400+ unit, integration and
  doc tests, the acceptance suite opens the files this crate writes in
  desktop Excel and fails on any repair prompt or dialog. During
  development it was also run against thousands of randomly corrupted
  workbooks (no panics) and went through an independent code review
  whose findings were fixed with regression tests.

## 🗺️ Roadmap

Version 0.3 adds named Excel tables, themes, pictures, shapes, Forms
buttons, charts and sparklines. Planned milestones follow.

| Version | Planned |
|---|---|
| **0.4** | VBA: read, export `.bas`, generate from source, replace modules, convert `.xlsx` ↔ `.xlsm` |
| **0.5** | Formula parser; insert and delete rows and columns with references shifted |
| **0.6** | Calculation engine |
| **0.7** | Reading `.xlsb`, `.xls` and `.ods` |
| **0.8** | Pivot tables, external connections, slicers |

### Current limits

- Calculating formulas. Excel recalculates them on open; a workbook set to
  *manual* calculation keeps the old results until you press F9.
- Inserting or deleting entire rows or columns, and writing VBA.
- `.xls`, `.xlsb`, `.ods`, or converting between `.xlsx` and `.xlsm`.
- Changing the value of a table header cell, an array formula cell or the
  first cell of a shared formula (their format can be changed).
- The formula text of the other cells of a shared formula (they read as
  `formula: None`).
- Writing a gradient fill from scratch (one read from the file is kept when
  you change other parts of that format) and custom indexed palettes.
- Editing threaded comments, and validation or conditional formatting rules
  that newer Excel versions store as an extension. They are kept, and
  calls that would damage them return `Unsupported`.
- Moving a ZIP entry with a 32-bit offset past 4 GiB while editing (returns
  `Unsupported`; the workbook is unchanged).

## ❓ FAQ

**How do I edit an existing Excel file in Rust without losing formatting?**
Open it with `Workbook::open`, change cells with `sheet_mut(...)?.set(...)`
and call `save()`. Only the cells you set change; formats, formulas and
everything else in the file stay as they were.

**Will my VBA macros survive?**
Yes. The VBA project is copied byte for byte, and an `.xlsm` saved as
`.xlsm` stays a macro workbook.

**Does it calculate formulas?**
Not yet (planned for 0.6). It writes the formula and makes Excel
recalculate the workbook when it is opened.

**Is it safe for files uploaded by users?**
That is what it was designed for: no `unsafe`, no panics on malformed
input, and configurable limits for size, part count and XML depth.

**Does it run on Linux and macOS?**
Yes. It is plain Rust with no system dependencies, and CI runs the tests on
Linux, macOS and Windows. Only the Excel acceptance tests need Windows with
desktop Excel.

## 🛠️ Development

```sh
cargo test                               # unit, integration and doc tests
EXCEL_ACCEPT=1 cargo test -- --ignored   # Windows + desktop Excel: open every written file in Excel
```

The tests and their fixtures live in the repository and are not part of
the published crate. Issues and pull requests are welcome.

## 📄 License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE),
at your option.
