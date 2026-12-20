//! Opens workbooks written by the public API in desktop Excel and fails on
//! any repair prompt, error dialog or repair log (`tools/excel-accept.ps1`).
//!
//! Development machine only: `EXCEL_ACCEPT=1 cargo test -- --ignored`.

mod common;

use common::*;
use xlsx_intact::{BorderStyle, CellValue, Color, HAlign, Rgb, Style, Workbook};

fn accept(bytes: &[u8], file: &str) {
    accept_reading(bytes, file, None);
}

/// Opens the file as [`accept`] does and checks what Excel answers to a
/// PowerShell expression over the workbook `$wb`.
fn accept_where(bytes: &[u8], file: &str, expr: &str, expected: &str) {
    if let Some(got) = run(bytes, file, &["-Eval", expr], "EVAL=") {
        assert_eq!(got, expected, "{file}");
    }
}

/// Opens the file in Excel as [`accept`] does and, when `cell` is given
/// (`"Sheet1!D1"`), returns its value as Excel shows it after opening.
fn accept_reading(bytes: &[u8], file: &str, cell: Option<&str>) -> Option<String> {
    match cell {
        Some(c) => run(bytes, file, &["-ReadCells", c], &format!("VALUE {c}=")),
        None => run(bytes, file, &[], "ACCEPT OK"),
    }
}

/// Runs the script; returns the rest of the output line that starts with
/// `prefix`.
fn run(bytes: &[u8], file: &str, args: &[&str], prefix: &str) -> Option<String> {
    if std::env::var("EXCEL_ACCEPT").as_deref() != Ok("1") {
        eprintln!("skipped: set EXCEL_ACCEPT=1");
        return None;
    }
    if let Some(out) = std::env::var_os("EXCEL_OUTPUT_DIR") {
        std::fs::write(std::path::PathBuf::from(out).join(file), bytes).unwrap();
    }
    let dir = TempDir::new("excel");
    let path = dir.path(file);
    std::fs::write(&path, bytes).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/excel-accept.ps1");
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        .arg("-Path")
        .arg(&path)
        .args(args);
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    println!("{file}: {}", stdout.trim());
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "{file}: excel-accept failed: {:?}",
        out.status
    );
    let found = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix(prefix).map(str::to_owned));
    assert!(found.is_some(), "{file}: no {prefix} in {stdout}");
    found
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_recalculates_after_a_value_edit() {
    // D1 is =B1*2 with a cached 85; after B1 = 10 Excel must show 20.
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B1", 10.0).unwrap();
    let bytes = wb.to_bytes().unwrap();
    let d1 = accept_reading(&bytes, "value-edit.xlsx", Some("Sheet1!D1"));
    if let Some(d1) = d1 {
        assert_eq!(d1, "20");
    }
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_turkish_dotted_i_sheet() {
    let mut wb = Workbook::new();
    wb.add_sheet("İzin").unwrap().set("A1", "izin").unwrap();
    assert!(wb.add_sheet("izin").is_err());
    wb.sheet_mut("IZIN").unwrap().set("B1", 2.0).unwrap();
    let bytes = wb.to_bytes().unwrap();
    let b1 = accept_reading(&bytes, "izin.xlsx", Some("İzin!B1"));
    if let Some(b1) = b1 {
        assert_eq!(b1, "2");
    }
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_dates_written_into_styled_cells() {
    let mut wb = Workbook::open(fixture("styled.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("A2", CellValue::DateTime(46371.5))
        .unwrap()
        .set("B2", CellValue::DateTime(46000.0))
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "styled-dates.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_formula_edit_without_calc_chain() {
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_formula("G1", "B1+1")
        .unwrap()
        .set("A1", "düzenlendi")
        .unwrap()
        .set("B1", 10.0)
        .unwrap();
    let bytes = wb.to_bytes().unwrap();
    assert!(part(&bytes, "xl/calcChain.xml").is_none());
    accept(&bytes, "formula-edit.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_new_workbook() {
    let mut wb = Workbook::new();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("A1", "Merhaba")
        .unwrap()
        .set("B1", 42.5)
        .unwrap()
        .set_formula("C1", "B1*2")
        .unwrap()
        .set("D1", "styled")
        .unwrap()
        .set_style(
            "D1",
            &Style::new().bold().fill(Color::Rgb(Rgb(255, 255, 0))),
        )
        .unwrap()
        .set("E1", CellValue::DateTime(46371.0))
        .unwrap()
        .set("F1", true)
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "new.xlsx");
    accept(&Workbook::new().to_bytes().unwrap(), "new-empty.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_added_turkish_sheet() {
    let mut wb = Workbook::open(fixture("basic.xlsx")).unwrap();
    wb.add_sheet("Personel İzin")
        .unwrap()
        .set("A1", "Şenol")
        .unwrap()
        .set_formula("B1", "Sheet1!B1*3")
        .unwrap();
    wb.add_sheet("Ali'nin").unwrap();
    accept(&wb.to_bytes().unwrap(), "added-sheet.xlsx");

    let mut wb = Workbook::new();
    wb.add_sheet("Personel İzin")
        .unwrap()
        .set("A1", 1.0)
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "new-added-sheet.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_styled_edits() {
    let mut wb = Workbook::open(fixture("styled.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set("B6", "yeni")
        .unwrap()
        .set("B7", 50.0)
        .unwrap()
        .set_style(
            "A2",
            &Style::new()
                .italic()
                .color(Color::Rgb(Rgb(0, 0, 255)))
                .border(BorderStyle::Medium)
                .h_align(HAlign::Center)
                .wrap()
                .number_format("0.000"),
        )
        .unwrap()
        .set("E3", CellValue::DateTime(46000.25))
        .unwrap()
        .clear("D1")
        .unwrap();
    accept(&wb.to_bytes().unwrap(), "styled-edit.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; run with EXCEL_ACCEPT=1"]
fn excel_accepts_macro_and_chart_edits() {
    let mut wb = Workbook::open(fixture("macro.xlsm")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A2", "makro").unwrap();
    accept(&wb.to_bytes().unwrap(), "macro-edit.xlsm");

    let mut wb = Workbook::open(fixture("chart.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("B3", 99.0).unwrap();
    accept(&wb.to_bytes().unwrap(), "chart-edit.xlsx");

    let mut wb = Workbook::open(fixture("rich.xlsx")).unwrap();
    wb.sheet_mut("Sheet1").unwrap().set("A3", "rich").unwrap();
    accept(&wb.to_bytes().unwrap(), "rich-edit.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn full_style_model_accepted() {
    use xlsx_intact::{Border, Borders, Fill, PatternKind, Underline, VAlign};
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let mut rich = Style::new()
        .bold()
        .italic()
        .strike()
        .underline(Underline::Double)
        .font_name("Arial")
        .size(14.5)
        .color(Color::Theme {
            index: 4,
            tint: -0.25,
        })
        .number_format("#,##0.00 \"TL\"")
        .h_align(HAlign::CenterContinuous)
        .v_align(VAlign::Top)
        .wrap()
        .locked(false);
    rich.fill = Fill::Pattern {
        kind: PatternKind::LightTrellis,
        fg: Color::Indexed(10),
        bg: Color::Rgb(Rgb(255, 255, 0)),
    };
    rich.borders = Borders {
        left: Some(Border {
            style: BorderStyle::MediumDashDotDot,
            color: Color::Rgb(Rgb(0, 0x70, 0xC0)),
        }),
        bottom: Some(Border {
            style: BorderStyle::Double,
            color: Color::Auto,
        }),
        diagonal: Some(Border {
            style: BorderStyle::Hair,
            color: Color::Theme {
                index: 5,
                tint: 0.4,
            },
        }),
        diagonal_up: true,
        diagonal_down: true,
        ..Borders::default()
    };
    rich.align.indent = 2;
    rich.align.rotation = 45;
    rich.protection.hidden = true;
    s.set("A1", 1234.5).unwrap().set_style("A1", &rich).unwrap();
    for (i, line) in [
        BorderStyle::Thin,
        BorderStyle::Dashed,
        BorderStyle::Dotted,
        BorderStyle::SlantDashDot,
        BorderStyle::Thick,
    ]
    .into_iter()
    .enumerate()
    {
        let at = format!("B{}", i + 1);
        let mut st = Style::new()
            .border(line)
            .fill(Color::Theme {
                index: 6,
                tint: 0.6,
            })
            .v_align(VAlign::Center);
        st.align.shrink = true;
        s.set(at.as_str(), "x")
            .unwrap()
            .set_style(at.as_str(), &st)
            .unwrap();
    }
    s.set("C1", "dikey").unwrap();
    let mut vertical = Style::new();
    vertical.align.rotation = 255;
    s.set_style("C1", &vertical).unwrap();
    accept(&wb.to_bytes().unwrap(), "full-style.xlsx");
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_read_modify_write_styles() {
    use xlsx_intact::VAlign;
    for file in ["styled.xlsx"] {
        let mut wb = Workbook::open(fixture(file)).unwrap();
        let name = wb.sheet_names()[0].clone();
        let cells: Vec<_> = wb
            .sheet(&name)
            .unwrap()
            .cells()
            .filter_map(Result::ok)
            .filter(|c| c.style != 0)
            .take(20)
            .collect();
        assert!(!cells.is_empty(), "{file} has styled cells");
        for (i, c) in cells.iter().enumerate() {
            let read = wb.style(c.style).unwrap();
            let changed = match i % 3 {
                0 => read.bold().wrap(),
                1 => read.v_align(VAlign::Top).locked(false),
                _ => read.italic().fill(Color::Rgb(Rgb(255, 230, 153))),
            };
            let at = format!("Z{}", i + 1);
            wb.sheet_mut(&name)
                .unwrap()
                .set(at.as_str(), "rmw")
                .unwrap()
                .set_style(at.as_str(), &changed)
                .unwrap();
        }
        accept(&wb.to_bytes().unwrap(), &format!("rmw-{file}"));
    }
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_upserts() {
    let mut wb = Workbook::new();
    let money = Style::new()
        .number_format("#,##0.00")
        .border(BorderStyle::Thin);
    let head = Style::new().bold();
    {
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for (i, title) in ["ASM No", "Ad Soyad", "Tutar"].iter().enumerate() {
            let at = (0, i as u16);
            s.set(at, *title).unwrap().set_style(at, &head).unwrap();
        }
        for (r, (no, name, amount)) in [
            (101.0, "Ayşe Yılmaz", 1250.0),
            (102.0, "İsmail Işık", 980.5),
        ]
        .into_iter()
        .enumerate()
        {
            let r = r as u32 + 1;
            s.set((r, 0), no).unwrap();
            s.set((r, 1), name).unwrap();
            s.set((r, 2), amount)
                .unwrap()
                .set_style((r, 2), &money)
                .unwrap();
        }
    }
    let t = wb.sheet("Sheet1").unwrap().find_table("asm no").unwrap();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    let updated = s
        .upsert_by(&t, "ASM No", 102.0, &[("Tutar", 1000.0.into())])
        .unwrap();
    assert!(!updated.created);
    let inserted = s
        .upsert_by(
            &t,
            "ASM No",
            103.0,
            &[("ad soyad", "Çağla Öztürk".into()), ("TUTAR", 42.0.into())],
        )
        .unwrap();
    assert!(inserted.created);
    assert_eq!(inserted.row, 3);
    let bytes = wb.to_bytes().unwrap();
    let back = Workbook::from_bytes(bytes.clone()).unwrap();
    let ws = back.sheet("Sheet1").unwrap();
    assert_eq!(ws.cell("C3").unwrap().value, CellValue::Number(1000.0));
    assert_eq!(ws.cell("C4").unwrap().style, ws.cell("C3").unwrap().style);
    accept(&bytes, "upsert.xlsx");
}

/// `[a, b, ...]` in PowerShell, joined with `|`.
fn joined(exprs: &[&str]) -> String {
    format!("@({}) -join '|'", exprs.join(", "))
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_sheet_layout() {
    use xlsx_intact::{Orientation, PageSetup, Paper, SheetProtection};
    let mut wb = Workbook::new();
    let mut page = PageSetup::default();
    page.orientation = Some(Orientation::Landscape);
    page.paper = Some(Paper::A4);
    page.fit_to = Some((1, 0));
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.set("A1", "Başlık")
        .unwrap()
        .merge("A1:C1")
        .unwrap()
        .set_column_width("B:D", 20.0)
        .unwrap()
        .set_columns_hidden("F", true)
        .unwrap()
        .set_row_height("2:3", 30.0)
        .unwrap()
        .set_rows_hidden("5", true)
        .unwrap()
        .freeze("B2")
        .unwrap()
        .set_gridlines(false)
        .unwrap()
        .set_zoom(120)
        .unwrap()
        .set_tab_color(Color::Rgb(Rgb(255, 0, 0)))
        .unwrap()
        .set_page_setup(&page)
        .unwrap()
        .set_print_area("A1:D20")
        .unwrap()
        .repeat_rows_and_columns("1", "A")
        .unwrap()
        .protect(&SheetProtection::default(), Some("gizli"))
        .unwrap();
    wb.define_name("KdvOranı", "0.2").unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_formula("A7", "100*KdvOranı")
        .unwrap();
    accept_where(
        &wb.to_bytes().unwrap(),
        "layout.xlsx",
        &joined(&[
            "$wb.Worksheets.Item(1).Range('A1').MergeArea.Address($false,$false)",
            "[int]$wb.Worksheets.Item(1).Columns.Item(3).ColumnWidth",
            "$wb.Worksheets.Item(1).Columns.Item(6).Hidden",
            "$wb.Worksheets.Item(1).Rows.Item(3).RowHeight",
            "$wb.Worksheets.Item(1).Rows.Item(5).Hidden",
            "$wb.Windows.Item(1).FreezePanes",
            "$wb.Windows.Item(1).SplitRow",
            "$wb.Windows.Item(1).Zoom",
            "$wb.Windows.Item(1).DisplayGridlines",
            "$wb.Worksheets.Item(1).Tab.Color",
            "$wb.Worksheets.Item(1).PageSetup.Orientation",
            "$wb.Worksheets.Item(1).PageSetup.PrintArea",
            "$wb.Worksheets.Item(1).PageSetup.PrintTitleRows",
            "$wb.Worksheets.Item(1).PageSetup.PrintTitleColumns",
            "$wb.Worksheets.Item(1).ProtectContents",
            "$wb.Worksheets.Item(1).Range('A7').Value2",
            "$($wb.Worksheets.Item(1).Unprotect('gizli'); $wb.Worksheets.Item(1).ProtectContents)",
        ]),
        "A1:C1|20|True|30|True|True|1|120|False|255|2|$A$1:$D$20|$1:$1|$A:$A|True|20|False",
    );
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_links_and_comments() {
    use xlsx_intact::{Comment, Link};
    let mut wb = Workbook::new();
    wb.add_sheet("Ali'nin").unwrap();
    for name in ["Sheet1", "Ali'nin"] {
        wb.sheet_mut(name)
            .unwrap()
            .set("A1", "site")
            .unwrap()
            .set_hyperlink("A1", "https://example.com/a b?x=1&y=2#son")
            .unwrap()
            .set_hyperlink("A2", Link::to_cell("Ali'nin", "C3").tooltip("git"))
            .unwrap()
            .set_hyperlink("A3", "http://[::1]:8080/a[1]")
            .unwrap()
            .set_comment("B2", Comment::new("Kontrol <et>\nikinci").by("Şenol"))
            .unwrap()
            .set_comment("XFD1048576", "son")
            .unwrap();
    }
    let checks = joined(&[
        "$wb.Worksheets.Item(1).Hyperlinks.Count",
        "$wb.Worksheets.Item(1).Hyperlinks.Item(1).SubAddress",
        "$wb.Worksheets.Item(1).Range('A2').Hyperlinks.Item(1).SubAddress",
        "$wb.Worksheets.Item(2).Comments.Count",
        "$wb.Worksheets.Item(2).Range('B2').Comment.Text().Replace([string][char]10, '/')",
        "$wb.Worksheets.Item(2).Range('B2').Comment.Author",
        "$wb.Worksheets.Item(2).Range('B2').Comment.Visible",
    ]);
    let expected = "3|son|'Ali''nin'!C3|2|Kontrol <et>/ikinci|Şenol|False";
    accept_where(&wb.to_bytes().unwrap(), "links.xlsx", &checks, expected);

    // A drawing that Excel wrote, with a box added, replaced and removed.
    let mut wb = Workbook::open(fixture("rich.xlsx")).unwrap();
    wb.sheet_mut("Sheet1")
        .unwrap()
        .set_comment("B1", "yeni")
        .unwrap()
        .set_comment("C5", "ek")
        .unwrap();
    let both = joined(&[
        "$wb.Worksheets.Item(1).Comments.Count",
        "$wb.Worksheets.Item(1).Range('B1').Comment.Text()",
        "$wb.Worksheets.Item(1).Range('C5').Comment.Text()",
    ]);
    let bytes = wb.to_bytes().unwrap();
    accept_where(&bytes, "comment-edit.xlsx", &both, "2|yeni|ek");
    let mut wb = Workbook::from_bytes(bytes).unwrap();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.remove_comment("B1")
        .unwrap()
        .remove_comment("C5")
        .unwrap();
    let none = "$wb.Worksheets.Item(1).Comments.Count";
    accept_where(&wb.to_bytes().unwrap(), "comment-none.xlsx", none, "0");
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_validations() {
    use xlsx_intact::{Accept, Compare, Operand, Validation};
    let mut wb = Workbook::new();
    let rules = [
        Validation::list(["Evet", "Hayır & \"belki\""]).prompt("Seç", "Birini seçin"),
        Validation::list_from("$H$1:$H$9").required(),
        Validation::whole(Compare::between(1, 31)).error("Gün", "1 ile 31 arası"),
        Validation::decimal(Compare::NotBetween(0.5.into(), 1.5.into())).warn(),
        Validation::date(Compare::at_least(46371.0)),
        Validation::text_length(Compare::equal(11)),
        Validation::formula("ISNUMBER(A7)"),
        Validation::new(Accept::Time(Compare::less(Operand::formula("$B$1")))),
        Validation::new(Accept::Any).prompt("", "not"),
    ];
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    for (i, v) in rules.iter().enumerate() {
        let at = format!("A{0}:B{0}", i + 1);
        s.add_validation(at.as_str(), v).unwrap();
    }
    accept_where(
        &wb.to_bytes().unwrap(),
        "validations.xlsx",
        &joined(&[
            "(@(1..9 | ForEach-Object { $wb.Worksheets.Item(1).Range(\"B$_\").Validation.Type }) -join ',')",
            "$wb.Worksheets.Item(1).Range('A1').Validation.InputTitle",
            "$wb.Worksheets.Item(1).Range('A3').Validation.ErrorMessage",
            "$wb.Worksheets.Item(1).Range('A3').Validation.Formula2",
            "$wb.Worksheets.Item(1).Range('A4').Validation.AlertStyle",
            "$wb.Worksheets.Item(1).Range('A2').Validation.IgnoreBlank",
        ]),
        "3,3,1,2,4,6,7,5,0|Seç|1 ile 31 arası|31|2|False",
    );
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_conditional_formats() {
    use xlsx_intact::{Compare, ConditionalFormat as Cf, IconSet};
    let red = Style::new()
        .bold()
        .color(Color::Rgb(Rgb(156, 0, 6)))
        .number_format("0.000")
        .border(BorderStyle::Thin)
        .fill(Color::Rgb(Rgb(255, 199, 206)));
    let (a, b) = (
        Color::Rgb(Rgb(248, 105, 107)),
        Color::Rgb(Rgb(99, 190, 123)),
    );
    for file in ["new", "styled.xlsx"] {
        let mut wb = match file {
            "new" => Workbook::new(),
            f => Workbook::open(fixture(f)).unwrap(),
        };
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for r in 0..10u32 {
            s.set((r, 7), f64::from(r)).unwrap();
        }
        for cf in [
            Cf::cell(Compare::greater(7), &red).stop_if_true(),
            Cf::cell(Compare::between(1, 2), &red),
            Cf::formula("$H1=5", &red),
            Cf::contains("a\"b", &red),
            Cf::blank(&red),
            Cf::not_blank(&Style::new().italic()),
            Cf::duplicate(&red),
            Cf::unique(&red),
            Cf::top(3, &red),
            Cf::bottom_percent(10, &red),
            Cf::above_average(&red),
            Cf::below_average(&red),
            Cf::color_scale(a, b),
            Cf::color_scale3(a, Color::Rgb(Rgb(255, 235, 132)), b),
            Cf::data_bar(b),
            Cf::icons(IconSet::Arrows3),
            Cf::icons(IconSet::TrafficLights3),
            Cf::icons(IconSet::Symbols3),
            Cf::icons(IconSet::Flags3),
            Cf::icons(IconSet::Arrows4),
            Cf::icons(IconSet::Arrows5),
            Cf::icons(IconSet::Rating5),
        ] {
            s.add_conditional_format("H1:H10", &cf).unwrap();
        }
        accept_where(
            &wb.to_bytes().unwrap(),
            &format!("cf-{}.xlsx", file.trim_end_matches(".xlsx")),
            &joined(&[
                "$wb.Worksheets.Item(1).Range('H1').FormatConditions.Count",
                "$wb.Worksheets.Item(1).Range('H9').DisplayFormat.Interior.Color",
                "$wb.Worksheets.Item(1).Range('H9').DisplayFormat.Font.Bold",
                "$wb.Worksheets.Item(1).Range('H9').DisplayFormat.Font.Italic",
            ]),
            // 255 + 199 * 256 + 206 * 65536; the first rule stops the rest.
            "22|13551615|True|False",
        );
    }
}

#[cfg(feature = "derive")]
#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_rows_written_as_structs() {
    use xlsx_intact::{ExcelDate, Row};
    #[derive(Row)]
    struct Payment {
        #[row(rename = "ASM No", key)]
        no: u32,
        #[row(rename = "Tutar")]
        amount: Option<f64>,
        #[row(rename = "Tarih")]
        date: Option<ExcelDate>,
    }
    let payment = |no, date| Payment {
        no,
        amount: Some(1.5),
        date,
    };
    let mut wb = Workbook::new();
    let mut s = wb.sheet_mut("Sheet1").unwrap();
    s.write_rows("B2", &[payment(1, None), payment(2, None)])
        .unwrap();
    s.upsert_row(&payment(3, Some(ExcelDate(46371.0)))).unwrap();
    accept_where(
        &wb.to_bytes().unwrap(),
        "rows.xlsx",
        &joined(&[
            "$wb.Worksheets.Item(1).UsedRange.Address($false,$false)",
            "$wb.Worksheets.Item(1).Range('D5').Value().ToString('yyyy-MM-dd')",
        ]),
        "B2:D5|2026-12-15",
    );
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_named_tables() {
    use xlsx_intact::{TableOptions, TableStyle};
    let mut wb = Workbook::open(fixture("table-basic.xlsx")).unwrap();
    let mut s = wb.sheet_mut("Aralık").unwrap();
    for n in [104_i64, 105] {
        s.append_table_row(
            "Satislar",
            &[
                ("No", n.into()),
                ("Ürün", "Pen".into()),
                ("Tutar", 45.into()),
            ],
        )
        .unwrap();
    }
    s.set("F1", "Code").unwrap().set("F2", "X").unwrap();
    s.create_table(
        "F1:F2",
        TableOptions::new("Products").style(TableStyle::new("TableStyleMedium5")),
    )
    .unwrap();
    s.append_table_row("Products", &[("Code", "Y".into())])
        .unwrap();
    accept_where(
        &wb.to_bytes().unwrap(),
        "tables.xlsx",
        "$s=$wb.Worksheets.Item(1); $t=$s.ListObjects.Item('Satislar'); @($t.ListRows.Count,$t.Range.Address(),$t.AutoFilter.Range.Address(),$s.Range('A5').Value2,$s.Range('A6').Value2,$s.Range('D5').Value2,$s.Range('D6').Value2,$s.ListObjects.Item('Products').Range.Address()) -join '|'",
        "5|$A$1:$C$6|$A$1:$C$6|104|105|keep|also keep|$F$1:$F$3",
    );
}
#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_table_calculations() {
    for (file, expr, want) in [
        (
            "table-totals.xlsx",
            "@($t.Range.Address(),$t.AutoFilter.Range.Address(),$t.DataBodyRange.Address(),$t.TotalsRowRange.Address(),$s.Range('C6').Value2,$s.Range('A6').Value2) -join '|'",
            "$A$1:$C$6|$A$1:$C$6|$A$2:$C$5|$A$6:$C$6|140|Toplam",
        ),
        (
            "table-combined.xlsx",
            "@($t.Range.Address(),$s.Rows.Item(5).Hidden,$s.Rows.Item(6).Hidden,$s.Range('C5').Value2,$s.Range('C6').Value2,$s.Range('C7').Value2) -join '|'",
            "$A$1:$C$7|True|False|200|208|618",
        ),
        ("table-formulas.xlsx", "$s.Range('C5').Value2", "208"),
        (
            "table-filter.xlsx",
            "@($s.Rows.Item(5).Hidden,$s.Rows.Item(6).Hidden) -join '|'",
            "True|False",
        ),
    ] {
        let mut wb = Workbook::open(fixture(file)).unwrap();
        let mut s = wb.sheet_mut("Aralık").unwrap();
        let mut fields = vec![("No", 104.into())];
        if file.contains("filter") {
            s.clear("D5").unwrap().clear("D6").unwrap();
            s.append_table_row("Satislar", &[("Tutar", 5.into())])
                .unwrap();
        }
        if file.contains("combined") {
            s.append_table_row("Satislar", &[("No", 100.into())])
                .unwrap();
        } else if !file.contains("formulas") {
            fields.push(("Tutar", 50.into()))
        }
        s.append_table_row("Satislar", &fields).unwrap();
        let bytes = wb.to_bytes().unwrap();
        if file.contains("totals") {
            // Excel includes totals in the COM range, but not in autoFilter/@ref.
            assert!(
                part_text(&bytes, "xl/tables/table1.xml").contains(r#"<autoFilter ref="A1:C5""#)
            );
        }
        accept_where(
            &bytes,
            file,
            &format!("$s=$wb.Worksheets.Item(1); $t=$s.ListObjects.Item('Satislar'); {expr}"),
            want,
        );
    }
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_theme_updates() {
    use xlsx_intact::{Color, Rgb, Style};
    for (mut w, name) in [
        (Workbook::new(), "palette.xlsx"),
        (
            Workbook::open(fixture("chart.xlsx")).unwrap(),
            "recolored.xlsx",
        ),
    ] {
        w.set_theme_color(4, Rgb(1, 2, 3)).unwrap();
        let mut s = w.sheet_mut("Sheet1").unwrap();
        s.set("L1", "theme")
            .unwrap()
            .set_style(
                "L1",
                &Style::new().fill(Color::Theme { index: 4, tint: 0. }),
            )
            .unwrap();
        accept_where(
            &w.to_bytes().unwrap(),
            name,
            "$wb.Worksheets.Item(1).Range('L1').Interior.Color",
            "197121",
        );
    }
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_pictures_shapes_and_forms() {
    use xlsx_intact::{Anchor, Shape, ShapeKind};
    for first in [true, false] {
        let mut w = Workbook::open(fixture("macro.xlsm")).unwrap();
        let mut s = w.sheet_mut("Sheet1").unwrap();
        if first {
            s.set_comment("A3", "Existing note").unwrap();
        }
        s.add_button("C3:E4", "Run", Some("Hello")).unwrap();
        if !first {
            s.set_comment("A3", "Existing note").unwrap();
        }
        let id = s
            .add_image(
                Anchor::new("H3", 100, 80).unwrap(),
                &fixture_bytes("tile.png"),
                "Logo",
            )
            .unwrap();
        s.set_drawing_anchor(id, Anchor::new("H4", 120, 80).unwrap())
            .unwrap();
        s.add_image(
            Anchor::new("K3", 90, 80).unwrap(),
            &fixture_bytes("tile.jpg"),
            "JPEG",
        )
        .unwrap();
        for (pos, k) in [
            ("B9", ShapeKind::Arrow),
            ("F9", ShapeKind::Rectangle),
            ("K9", ShapeKind::TextBox),
        ] {
            s.add_shape(
                Anchor::new(pos, 120, 35).unwrap(),
                &Shape::new(k, "Run & read").assign_macro("Hello"),
            )
            .unwrap();
        }
        accept_where(
            &w.to_bytes().unwrap(),
            "drawings.xlsm",
            "$s=$wb.Worksheets.Item(1); $b=$s.Buttons().Item(1); $p=$s.Pictures().Item(1); @($s.Comments.Count,$s.Buttons().Count,$b.Caption,($b.OnAction -match 'Hello$'),$s.Pictures().Count,$p.TopLeftCell.Address(),[math]::Round($p.Width),($s.Shapes.Item('Shape 3').OnAction -match 'Hello$')) -join '|'",
            "1|1|Run|True|2|$H$4|90|True",
        );
    }
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_sparklines() {
    use xlsx_intact::{EmptyCells, SparklineGroup, SparklineKind::*};
    let mut w = Workbook::new();
    let mut s = w.add_sheet("O'Brien").unwrap();
    for i in 0..4u32 {
        s.set((i, 0u16), 2)
            .unwrap()
            .set((i, 1u16), -1)
            .unwrap()
            .set((i, 3u16), 4)
            .unwrap();
    }
    let mut g = SparklineGroup::new(Line);
    g.empty = EmptyCells::Span;
    g.markers = true;
    g.add("E1", "A1:D1").unwrap().add("E2", "A2:D2").unwrap();
    s.add_sparkline_group(&g)
        .unwrap()
        .add_sparkline("E3", "A3:D3", Column)
        .unwrap()
        .add_sparkline("E4", "A4:D4", WinLoss)
        .unwrap();
    assert_eq!(w.sheet("O'Brien").unwrap().sparklines().unwrap().len(), 4);
    accept_where(
        &w.to_bytes().unwrap(),
        "sparks.xlsx",
        "$s=$wb.Worksheets.Item(2); @($s.Range('E1:E4').SparklineGroups.Count,$s.Range('E1').SparklineGroups.Item(1).Type,$s.Range('E3').SparklineGroups.Item(1).Type,$s.Range('E4').SparklineGroups.Item(1).Type) -join '|'",
        "3|1|2|3",
    );
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_all_chart_families() -> xlsx_intact::Result<()> {
    for modern in [false, true] {
        let (bytes, mut expected, edited) = common::gallery::charts(modern)?;
        // Region maps need the cx4 feature. Older builds display the fallback
        // object while preserving the chart part for a supporting version.
        let mut allowed = vec![expected.clone()];
        if modern {
            expected.pop();
            allowed.push(expected.clone());
        }
        for (changed, data) in [(false, bytes), (true, edited)] {
            let file = match (modern, changed) {
                (false, false) => "classic.xlsx",
                (false, true) => "classic-edited.xlsx",
                (true, false) => "extended.xlsx",
                (true, true) => "extended-edited.xlsx",
            };
            let eval = "$sheet=$wb.Worksheets.Item(1); $objects=$sheet.ChartObjects(); $types=foreach($i in 1..$objects.Count){$c=$objects.Item($i).Chart; if($c.SeriesCollection().Count -lt 1 -or !$c.HasTitle){throw 'missing chart data'}; if($c.ChartType -in 83,85){if($c.SeriesCollection().Count -ne 3 -or $c.SeriesCollection().Item(1).Formula -notmatch $endCell){throw 'surface dimensions'}}elseif($c.SeriesCollection().Item(1).Points().Count -lt 1){throw 'empty series'}; if($c.ChartTitle.Text -eq 'Updated'){$n++}; $c.ChartType}; if($sheet.Shapes.Count -ne $expectedCount){throw 'lost drawing'}; if($n -ne $editedCount){throw 'wrong titles'}; $types -join ','";
            let expr = format!(
                "$n=0; $endCell='B\\${}'; $expectedCount={}; {eval}",
                if changed { 5 } else { 6 },
                allowed[0].len()
            )
            .replace("$editedCount", if changed { "$objects.Count" } else { "0" });
            if let Some(result) = run(&data, file, &["-Eval", &expr], "EVAL=") {
                let got = result
                    .split(',')
                    .map(|x| x.parse::<i32>().unwrap())
                    .collect::<Vec<_>>();
                assert!(allowed.contains(&got), "{file}: {got:?}");
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "needs desktop Excel; EXCEL_ACCEPT=1"]
fn excel_accepts_table_dashboard() -> xlsx_intact::Result<()> {
    use xlsx_intact::{Anchor, Chart, ChartKind, ChartSeries, SparklineKind};
    use xlsx_intact::{Compare, ConditionalFormat, Validation};
    let mut wb = Workbook::open(fixture("table-mixed.xlsm"))?;
    let mut s = wb.sheet_mut("Aralık")?;
    s.add_button("B9:D10", "Run", Some("Hello"))?;
    s.add_validation("E2:E4", &Validation::whole(Compare::between(1, 10)))?;
    s.add_conditional_format(
        "C2:C4",
        &ConditionalFormat::cell(Compare::greater(25), &Style::new().bold()),
    )?;
    let mut wb = Workbook::from_bytes(wb.to_bytes()?)?;
    let mut s = wb.sheet_mut("Aralık")?;
    let chart = Chart::new(ChartKind::Column)
        .title("Sales")
        .series(ChartSeries::new("Amount", "C2:C4")?.categories("B2:B4")?);
    let id = s.add_chart(Anchor::new("G24", 400, 220)?, &chart)?;
    s.add_image(
        Anchor::new("G19", 80, 60)?,
        &fixture_bytes("tile.png"),
        "Logo",
    )?;
    s.append_table_row(
        "Satislar",
        &[
            ("No", 104.into()),
            ("Ürün", "New".into()),
            ("Tutar", 135.into()),
        ],
    )?;
    s.set_chart_series_ranges(
        id,
        0,
        &ChartSeries::new("Amount", "C2:C5")?.categories("B2:B5")?,
    )?;
    s.add_sparkline("F5", "C2:C5", SparklineKind::Line)?;
    let bytes = wb.to_bytes()?;
    for path in [
        "xl/vbaProject.bin",
        "xl/charts/chart1.xml",
        "xl/comments1.xml",
    ] {
        assert!(part(&bytes, path).is_some(), "{path}");
        assert_eq!(
            part(&bytes, path),
            part(&fixture_bytes("table-mixed.xlsm"), path)
        );
    }
    accept_where(
        &bytes,
        "dashboard.xlsm",
        "$s=$wb.Worksheets.Item(1); $t=$s.ListObjects.Item(1); $c=$s.ChartObjects().Item(2).Chart; @($s.Range('E2').Validation.Type,$s.Range('C2').FormatConditions.Count,$s.Range('C5').FormatConditions.Count,$t.ListRows.Count,$t.AutoFilter.Range.Address(),$s.ChartObjects().Count,$c.ChartTitle.Text,($c.SeriesCollection().Item(1).Values -join ','),$s.Range('F5').SparklineGroups.Count,$s.Comments.Count,$s.Pictures().Count,$s.Buttons().Count,($s.Buttons().Item(1).OnAction -match 'Hello$')) -join '|'",
        "1|1|0|4|$A$1:$C$5|2|Sales|20,30,40,135|1|1|1|1|True",
    );
    Ok(())
}

#[test]
#[ignore]
fn excel_chart_variants() -> xlsx_intact::Result<()> {
    let (before, expected, after) = common::gallery::variants()?;
    for (file, bytes, title) in [
        ("variants.xlsx", before, "Variant 52"),
        ("variants-edited.xlsx", after, "Updated"),
    ] {
        let expr = format!(
            "$o=$wb.Worksheets.Item(1).ChartObjects(); $a=$o.Item(1).Chart; if($a.ChartTitle.Text -ne '{title}' -or !$a.SeriesCollection().Item(1).HasDataLabels -or !$a.Axes(1).HasTitle -or !$a.Axes(2).HasTitle){{throw 'missing labels'}}; $types=foreach($i in 1..$o.Count){{$o.Item($i).Chart.ChartType}}; $types -join ','"
        );
        accept_where(
            &bytes,
            file,
            &expr,
            &expected
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    Ok(())
}
