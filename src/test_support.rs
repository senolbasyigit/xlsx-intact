//! Helpers shared by unit tests.

/// Writes `bytes` to a temporary `.xlsx` and asserts that Excel opens it
/// without repairs, via `tools/excel-accept.ps1`. Does nothing unless
/// `EXCEL_ACCEPT=1`; callers are `#[ignore]` tests run with
/// `EXCEL_ACCEPT=1 cargo test -- --ignored` on a machine with Excel.
pub(crate) fn assert_excel_accepts(bytes: &[u8], tag: &str) {
    if std::env::var("EXCEL_ACCEPT").as_deref() != Ok("1") {
        eprintln!("skipped: set EXCEL_ACCEPT=1");
        return;
    }
    let path = std::env::temp_dir().join(format!("xlsx-intact-{tag}-{}.xlsx", std::process::id()));
    std::fs::write(&path, bytes).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/excel-accept.ps1");
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", script])
        .arg("-Path")
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    eprintln!("{}", String::from_utf8_lossy(&out.stdout));
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "excel-accept failed: {:?}",
        out.status
    );
}

/// The bytes of `tests/fixtures/<file>`.
pub(crate) fn fixture_bytes(file: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{file}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// Reads `part` out of `tests/fixtures/<file>`.
pub(crate) fn fixture_part(file: &str, part: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
    let pkg =
        crate::package::Package::from_bytes(std::fs::read(path).unwrap(), crate::Limits::default())
            .unwrap();
    pkg.part(part).unwrap().unwrap().into_owned()
}

/// A style sheet whose cell format 1 uses what [`Style`](crate::Style)
/// cannot express: Arial 16, a theme-tinted `lightGrid` pattern fill, a
/// double bottom border only, vertical centring with an indent and an
/// unlocked protection. Format 1 has the General number format.
pub(crate) const RICH_STYLES: &str = concat!(
    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
    "\r\n",
    r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
    r#"<fonts count="2"><font><sz val="11"/><name val="Calibri"/><family val="2"/></font>"#,
    r#"<font><sz val="16"/><color theme="4" tint="-0.249977111117893"/><name val="Arial"/><family val="2"/></font></fonts>"#,
    r#"<fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>"#,
    r#"<fill><patternFill patternType="lightGrid"><fgColor theme="5" tint="0.59999389629810485"/><bgColor indexed="64"/></patternFill></fill></fills>"#,
    r#"<borders count="2"><border><left/><right/><top/><bottom/><diagonal/></border>"#,
    r#"<border><left/><right/><top/><bottom style="double"><color auto="1"/></bottom><diagonal/></border></borders>"#,
    r#"<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>"#,
    r#"<cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>"#,
    r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1" applyProtection="1">"#,
    r#"<alignment vertical="center" indent="2"/><protection locked="0"/></xf></cellXfs>"#,
    r#"<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>"#,
    r#"<dxfs count="0"/><tableStyles count="0" defaultTableStyle="TableStyleMedium2" defaultPivotStyle="PivotStyleLight16"/>"#,
    "</styleSheet>"
);

/// The cell format 1 of [`RICH_STYLES`], as written there.
pub(crate) const RICH_XF: &str = concat!(
    r#"<xf numFmtId="0" fontId="1" fillId="2" borderId="1" xfId="0" applyFont="1" applyFill="1" applyBorder="1" applyAlignment="1" applyProtection="1">"#,
    r#"<alignment vertical="center" indent="2"/><protection locked="0"/></xf>"#
);
