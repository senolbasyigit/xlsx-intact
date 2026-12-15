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

/// Opens the file in Excel as [`accept`] does and, when `cell` is given
/// (`"Sheet1!D1"`), returns its value as Excel shows it after opening.
fn accept_reading(bytes: &[u8], file: &str, cell: Option<&str>) -> Option<String> {
    if std::env::var("EXCEL_ACCEPT").as_deref() != Ok("1") {
        eprintln!("skipped: set EXCEL_ACCEPT=1");
        return None;
    }
    let dir = TempDir::new("excel");
    let path = dir.path(file);
    std::fs::write(&path, bytes).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/excel-accept.ps1");
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        .arg("-Path")
        .arg(&path);
    if let Some(cell) = cell {
        cmd.arg("-ReadCells").arg(cell);
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    println!("{file}: {}", stdout.trim());
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "{file}: excel-accept failed: {:?}",
        out.status
    );
    let prefix = format!("VALUE {}=", cell?);
    stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix(prefix.as_str()).map(str::to_owned))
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
        .set("B5", "yeni")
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
