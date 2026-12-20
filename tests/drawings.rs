mod common;
use common::*;
use xlsx_intact::{Anchor, Result, Shape, ShapeKind, Workbook};
#[test]
fn pictures_share_a_drawing_with_existing_charts() -> Result<()> {
    let source = fixture_bytes("chart.xlsx");
    let mut w = Workbook::from_bytes(source.clone())?;
    let png = fixture_bytes("tile.png");
    let jpg = fixture_bytes("tile.jpg");
    let mut s = w.sheet_mut("Sheet1")?;
    let anchor = Anchor::new("H1", 96, 48)?.offset(2, 3);
    let a = s.add_image(anchor, &png, "Icon")?;
    let b = s.add_image(Anchor::new("J1", 80, 40)?, &jpg, "Icon 2")?;
    s.add_shape(
        Anchor::new("H7", 100, 45)?,
        &Shape::new(ShapeKind::Arrow, "More"),
    )?;
    s.set_drawing_anchor(a, Anchor::new("G2", 72, 48)?)?;
    let ws = w.sheet("Sheet1")?;
    assert_eq!(ws.drawings()?.len(), 4);
    assert_eq!(ws.image_bytes(a)?, png);
    let saved = w.to_bytes()?;
    assert_eq!(
        part(&source, "xl/charts/chart1.xml"),
        part(&saved, "xl/charts/chart1.xml")
    );
    let w = Workbook::from_bytes(saved)?;
    let ws = w.sheet("Sheet1")?;
    assert_eq!(ws.image_bytes(b)?, jpg);
    assert_eq!(ws.drawings()?[1].at.unwrap().to_string(), "G2");
    Ok(())
}
#[test]
fn reject_bad_drawing_edits_and_discard() -> Result<()> {
    let mut w = Workbook::new();
    let mut s = w.sheet_mut("Sheet1")?;
    let a = Anchor::new("B1", 40, 50)?;
    assert!(s.add_image(a, b"bad", "").is_err());
    assert!(s.add_button("A2:B3", "Run", Some("Hello")).is_err());
    assert!(w.sheet("Sheet1")?.drawings()?.is_empty());
    w.sheet_mut("Sheet1")?
        .add_image(a, &fixture_bytes("tile.png"), "Example")?;
    w.discard_edits();
    assert!(w.sheet("Sheet1")?.drawings()?.is_empty());
    assert!(
        !entries(&w.to_bytes()?)
            .iter()
            .any(|e| e.name.contains("drawing"))
    );
    Ok(())
}

#[test]
fn reject_truncated_or_damaged_images() -> Result<()> {
    let mut w = Workbook::new();
    let mut ws = w.sheet_mut("Sheet1")?;
    let anchor = Anchor::new("D3", 32, 32)?;
    for file in ["tile.png", "tile.jpg"] {
        let mut data = fixture_bytes(file);
        for n in 0..data.len() {
            assert!(ws.add_image(anchor, &data[..n], "").is_err());
        }
        data[4] ^= 0x80;
        assert!(ws.add_image(anchor, &data, "").is_err());
    }
    assert!(w.sheet("Sheet1")?.drawings()?.is_empty());
    Ok(())
}
