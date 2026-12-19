mod common;
use common::*;
use xlsx_intact::{Color, Result, Rgb, ThemePalette, Workbook};

#[test]
fn palette_is_transactional() -> Result<()> {
    for mut wb in [Workbook::new(), Workbook::open(fixture("chart.xlsx"))?] {
        let before = wb.theme_palette()?;
        let color = Color::Theme { index: 4, tint: 0. };
        let fixed = Color::Rgb(Rgb(20, 30, 40));
        wb.set_theme_color(4, Rgb(1, 2, 3))?;
        assert_eq!(wb.resolve_color(color), Some(Rgb(1, 2, 3)));
        assert_eq!(wb.resolve_color(fixed), Some(Rgb(20, 30, 40)));
        wb.discard_edits();
        assert_eq!(wb.theme_palette()?, before);
        let mut p = ThemePalette::default();
        p.0[4] = Rgb(7, 8, 9);
        p.0[0] = Rgb(252, 252, 248);
        wb.set_theme_palette(&p)?
            .set_theme_color(11, Rgb(4, 3, 2))?;
        p.0[11] = Rgb(4, 3, 2);
        let saved = wb.to_bytes()?;
        assert_eq!(Workbook::from_bytes(saved)?.theme_palette()?, p);
        assert_eq!(wb.theme_palette()?, p);
    }
    Ok(())
}
#[test]
fn changing_accent_preserves_every_other_part() -> Result<()> {
    let source = fixture_bytes("chart.xlsx");
    let mut wb = Workbook::from_bytes(source.clone())?;
    wb.set_theme_color(4, Rgb(1, 2, 3))?;
    let saved = wb.to_bytes()?;
    let name = "xl/theme/theme1.xml";
    let mut changed = changed_entries(&source, &saved);
    changed.sort();
    assert_eq!(changed, vec![name, "xl/workbook.xml"]);
    assert_eq!(
        part_text(&source, "xl/workbook.xml").replace(r#" defaultThemeVersion="166925""#, ""),
        part_text(&saved, "xl/workbook.xml")
    );
    let original = part_text(&source, name);
    let updated = part_text(&saved, name);
    let i = original.find("<a:accent1>").unwrap();
    let j = i + original[i..].find("</a:accent1>").unwrap();
    assert!(updated.starts_with(&original[..i]));
    assert!(updated.ends_with(&original[j..]));
    Ok(())
}
