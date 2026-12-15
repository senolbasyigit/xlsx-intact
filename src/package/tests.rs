use super::*;
use crate::ErrorKind;
use crate::zip::{ZipArchive, ZipWriter};
use std::path::PathBuf;

const FIXTURES: &[(&str, &[u8])] = &[
    (
        "basic.xlsx",
        include_bytes!("../../tests/fixtures/basic.xlsx"),
    ),
    (
        "styled.xlsx",
        include_bytes!("../../tests/fixtures/styled.xlsx"),
    ),
    (
        "chart.xlsx",
        include_bytes!("../../tests/fixtures/chart.xlsx"),
    ),
    (
        "rich.xlsx",
        include_bytes!("../../tests/fixtures/rich.xlsx"),
    ),
    (
        "macro.xlsm",
        include_bytes!("../../tests/fixtures/macro.xlsm"),
    ),
];
const BASIC: &[u8] = FIXTURES[0].1;
const SHEET1: &str = "xl/worksheets/sheet1.xml";

fn basic() -> Package {
    Package::from_bytes(BASIC.to_vec(), Limits::default()).unwrap()
}

// Review finding Ö1
#[test]
fn raw_entry_and_archive_metadata() {
    let mut bytes = zip_of(&[
        (CONTENT_TYPES_NAME, MIN_CT),
        ("a.xml", b"a"),
        ("b.xml", b"b"),
    ]);
    let central = |v: &[u8]| v.windows(4).rposition(|s| s == b"PK\x01\x02").unwrap();
    let pos = central(&bytes);
    bytes[pos + 36..pos + 42].copy_from_slice(b"abcdef");
    // Local-only extra field and an entry comment on the last record.
    let local = u32::from_le_bytes(bytes[pos + 42..pos + 46].try_into().unwrap()) as usize;
    let extra = b"\xfe\xca\x02\x00xy";
    bytes[local + 28..local + 30].copy_from_slice(&6u16.to_le_bytes());
    bytes[pos + 32..pos + 34].copy_from_slice(&4u16.to_le_bytes());
    let eocd = bytes.len() - 22;
    for (at, increment) in [(eocd + 12, 4), (eocd + 16, 6)] {
        let value = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        bytes[at..at + 4].copy_from_slice(&(value + increment).to_le_bytes());
    }
    bytes.splice(eocd..eocd, *b"note");
    bytes.splice(local + 35..local + 35, *extra);
    let end = bytes.len();
    bytes[end - 2..].copy_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(b"zip");
    let mut pkg = Package::from_bytes(bytes.clone(), Limits::default()).unwrap();
    assert!(pkg.to_bytes().unwrap() == bytes);
    pkg.set_part("a.xml", b"changed".to_vec(), None).unwrap();
    let out = pkg.to_bytes().unwrap();
    let pos = central(&out);
    assert_eq!(&out[pos + 36..pos + 42], b"abcdef");
    assert!(out.windows(extra.len()).any(|w| w == extra));
    assert!(out.ends_with(b"zip") && out.windows(8).any(|s| s == b"notePK\x05\x06"));
    assert_eq!(
        &*Package::from_bytes(out, Limits::default())
            .unwrap()
            .part("b.xml")
            .unwrap()
            .unwrap(),
        b"b"
    );
}

// Review finding Ö2
#[test]
fn preserves_opc_extensions() {
    let ct = br#"<Types xmlns='http://schemas.openxmlformats.org/package/2006/content-types' xmlns:v='urn:v'><Default Extension='xml' ContentType='application/xml' v:k='1'/><!--keep--><v:meta/></Types>"#;
    let rel = br#"<Relationships xmlns='http://schemas.openxmlformats.org/package/2006/relationships' xmlns:v='urn:v'><Relationship Id='id' Type='urn:x' Target='a.xml' v:k='1'/><!--keep--><v:meta/></Relationships>"#;
    let mut pkg = Package::from_bytes(
        zip_of(&[(CONTENT_TYPES_NAME, ct), ("_rels/.rels", rel)]),
        Limits::default(),
    )
    .unwrap();
    let mut rels = pkg.rels("").unwrap();
    rels.items.push(Relationship {
        id: "new".into(),
        rel_type: "urn:new".into(),
        target: "new.xml".into(),
        external: false,
    });
    pkg.set_rels("", &rels).unwrap();
    pkg.set_part("new.xml", vec![], Some("urn:new")).unwrap();
    let out = Package::from_bytes(pkg.to_bytes().unwrap(), Limits::default()).unwrap();
    for name in [CONTENT_TYPES_NAME, "_rels/.rels"] {
        let xml = String::from_utf8(out.part(name).unwrap().unwrap().into_owned()).unwrap();
        assert!(
            xml.contains("xmlns:v='urn:v'") && xml.contains("v:k='1'/><!--keep--><v:meta/>"),
            "{xml}"
        );
    }
    assert_eq!(out.rels("").unwrap(), rels);
    assert_eq!(out.content_type("new.xml"), Some("urn:new"));
}

// Review finding Ö2
#[test]
fn override_change_keeps_following_records() {
    let ct = br#"<p:Types xmlns:p='urn:test'><p:Override PartName='/a.xml' ContentType='old'/><p:Override PartName='/b.xml' ContentType='b' custom='keep'/></p:Types>"#;
    let mut pkg =
        Package::from_bytes(zip_of(&[(CONTENT_TYPES_NAME, ct)]), Limits::default()).unwrap();
    pkg.set_part("a.xml", vec![], Some("new")).unwrap();
    let out = Package::from_bytes(pkg.to_bytes().unwrap(), Limits::default()).unwrap();
    let xml =
        String::from_utf8(out.part(CONTENT_TYPES_NAME).unwrap().unwrap().into_owned()).unwrap();
    assert!(
        xml.contains("<p:Override PartName='/b.xml' ContentType='b' custom='keep'/>"),
        "{xml}"
    );
    assert_eq!(out.content_type("a.xml"), Some("new"));
}

// Review finding Ö13
#[cfg(unix)]
#[test]
#[ignore = "requires a Unix host with umask 0022 to reproduce the permissions change"]
fn atomic_save_preserves_private_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("private");
    let target = dir.0.join("private.xlsx");
    std::fs::write(&target, BASIC).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    basic().save(&target).unwrap();
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

fn archive(bytes: &[u8]) -> ZipArchive {
    ZipArchive::parse(bytes.to_vec(), &Limits::default()).unwrap()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = ZipWriter::new();
    for (name, data) in entries {
        w.add(name, data, crate::codec::deflate::Level::Default);
    }
    w.finish()
}

const MIN_CT: &[u8] = b"<?xml version=\"1.0\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"xml\" ContentType=\"application/xml\"/></Types>";

/// A scratch directory under the system temp dir, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("xlsx-intact-pkg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn leftover_temps(&self) -> Vec<String> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".~xlsx-intact-"))
            .collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn untouched_roundtrip_is_identical() {
    for (name, bytes) in FIXTURES {
        let p = Package::from_bytes(bytes.to_vec(), Limits::default()).unwrap();
        let out = p.to_bytes().unwrap();
        let (a, b) = (archive(bytes), archive(&out));
        assert_eq!(a.entries().len(), b.entries().len(), "{name}");
        for (x, y) in a.entries().iter().zip(b.entries()) {
            assert_eq!(x.name, y.name, "{name}");
            assert_eq!(x.crc32, y.crc32, "{name} {}", x.name);
            assert_eq!(x.method, y.method, "{name} {}", x.name);
            assert_eq!(a.raw(x), b.raw(y), "{name} {}", x.name);
        }
    }
}

#[test]
fn modified_part_only_changes_that_part() {
    let mut p = basic();
    let old = p.part(SHEET1).unwrap().unwrap().into_owned();
    let new = String::from_utf8(old)
        .unwrap()
        .replace("<v>42.5</v>", "<v>43.5</v>")
        .into_bytes();
    p.set_part(SHEET1, new.clone(), None).unwrap();
    assert!(matches!(p.part(SHEET1).unwrap(), Some(Cow::Borrowed(_))));

    let out = p.to_bytes().unwrap();
    let (a, b) = (archive(BASIC), archive(&out));
    assert_eq!(a.entries().len(), b.entries().len());
    for (x, y) in a.entries().iter().zip(b.entries()) {
        assert_eq!(x.name, y.name);
        if x.name == SHEET1 {
            assert_ne!(a.raw(x), b.raw(y));
            assert_eq!(b.read(y).unwrap(), new);
        } else {
            assert_eq!(a.raw(x), b.raw(y), "{}", x.name);
        }
    }
}

#[test]
fn part_lookup_is_case_insensitive() {
    let mut p = basic();
    let data = p.part("XL/Workbook.xml").unwrap().unwrap();
    assert!(data.starts_with(b"<?xml"));
    assert!(matches!(data, Cow::Owned(_)));
    assert!(p.part("/xl/workbook.xml").unwrap().is_some());
    assert!(p.part("xl/nope.xml").unwrap().is_none());
    assert_eq!(
        p.content_type("XL/WORKSHEETS/SHEET1.XML"),
        Some("application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml")
    );
    assert_eq!(p.content_type("xl/other.XML"), Some("application/xml"));

    // writing through a different spelling keeps the original name
    p.set_part("XL/Worksheets/Sheet1.xml", b"<worksheet/>".to_vec(), None)
        .unwrap();
    let names: Vec<&str> = p.part_names().collect();
    assert!(names.contains(&SHEET1));
    assert!(!names.contains(&"XL/Worksheets/Sheet1.xml"));
    assert!(!names.contains(&"[Content_Types].xml"));
    let out = archive(&p.to_bytes().unwrap());
    assert!(out.entries().iter().any(|e| e.name == SHEET1));
}

#[test]
fn relationship_target_resolution() {
    let p = basic();
    let r = |s, t| p.resolve_target(s, t);
    assert_eq!(r("xl/workbook.xml", "worksheets/sheet1.xml"), SHEET1);
    assert_eq!(r("xl/workbook.xml", "/xl/styles.xml"), "xl/styles.xml");
    assert_eq!(
        r("xl/worksheets/sheet1.xml", "../media/a.png"),
        "xl/media/a.png"
    );
    assert_eq!(r("", "xl/workbook.xml"), "xl/workbook.xml");
    assert_eq!(r("/", "/xl/workbook.xml"), "xl/workbook.xml");
    assert_eq!(r("xl/workbook.xml", "./a/../b.xml"), "xl/b.xml");
    // `..` above the root clamps
    assert_eq!(r("xl/workbook.xml", "../../../x.xml"), "x.xml");
    // ASCII percent escapes decode; others and %2F stay
    assert_eq!(r("xl/workbook.xml", "a%20b.xml"), "xl/a b.xml");
    assert_eq!(
        r("xl/workbook.xml", "a%2Fb%C3%A7.xml"),
        "xl/a%2Fb%C3%A7.xml"
    );
    assert_eq!(r("xl/workbook.xml", "bad%2"), "xl/bad%2");

    // the workbook's own relationships resolve to real parts
    let rels = p.rels("xl/workbook.xml").unwrap();
    assert_eq!(rels.items.len(), 5);
    for rel in &rels.items {
        assert!(!rel.external);
        let target = p.resolve_target("xl/workbook.xml", &rel.target);
        assert!(p.part(&target).unwrap().is_some(), "{target}");
    }
    let root = p.rels("").unwrap();
    assert_eq!(p.rels("/").unwrap(), root);
    assert!(root.items.iter().any(|r| r.target == "xl/workbook.xml"));
    // no rels part: empty
    assert!(p.rels(SHEET1).unwrap().items.is_empty());
}

#[test]
fn rels_roundtrip_and_next_id() {
    let mut p = basic();
    let mut rels = p.rels("xl/workbook.xml").unwrap();
    assert_eq!(rels.next_id(), "rId6");
    rels.items.retain(|r| r.id != "rId2");
    assert_eq!(rels.next_id(), "rId2");
    rels.items.push(Relationship {
        id: rels.next_id(),
        rel_type: "http://example.com/link".into(),
        target: "https://example.com/?a=1&b=<2>".into(),
        external: true,
    });
    p.set_rels("xl/workbook.xml", &rels).unwrap();
    assert_eq!(p.rels("xl/workbook.xml").unwrap(), rels);

    // new rels part for a part that had none; its content type comes from a Default
    let mut sheet_rels = Relationships::default();
    sheet_rels.items.push(Relationship {
        id: sheet_rels.next_id(),
        rel_type: "t".into(),
        target: "../media/a.png".into(),
        external: false,
    });
    p.set_rels(SHEET1, &sheet_rels).unwrap();
    let name = "xl/worksheets/_rels/sheet1.xml.rels";
    assert_eq!(p.rels(SHEET1).unwrap(), sheet_rels);
    assert_eq!(p.content_type(name), Some(rels::CONTENT_TYPE));

    let q = Package::from_bytes(p.to_bytes().unwrap(), Limits::default()).unwrap();
    assert_eq!(q.rels("xl/workbook.xml").unwrap(), rels);
    assert_eq!(q.rels(SHEET1).unwrap(), sheet_rels);
    let xml = q.part(name).unwrap().unwrap().into_owned();
    let xml = String::from_utf8(xml).unwrap();
    assert!(xml.contains(rels::NAMESPACE), "{xml}");
}

#[test]
fn identical_rels_stay_untouched() {
    let mut p = basic();
    let rels = p.rels("xl/workbook.xml").unwrap();
    p.set_rels("xl/workbook.xml", &rels).unwrap();
    let out = p.to_bytes().unwrap();
    assert_eq!(out, basic().to_bytes().unwrap());
}

#[test]
fn new_part_gets_content_type_override() {
    let mut p = basic();
    p.set_part("xl/foo.xml", b"<foo/>".to_vec(), Some("application/x"))
        .unwrap();
    assert_eq!(p.content_type("xl/foo.xml"), Some("application/x"));
    let out = p.to_bytes().unwrap();
    let z = archive(&out);
    assert_eq!(z.entries()[0].name, "[Content_Types].xml");
    assert_eq!(z.entries().last().unwrap().name, "xl/foo.xml");
    let ct = z.read(&z.entries()[0]).unwrap();
    let ct = String::from_utf8(ct).unwrap();
    assert!(
        ct.contains(r#"<Override PartName="/xl/foo.xml" ContentType="application/x"/>"#),
        "{ct}"
    );
    assert!(ct.contains(content_types::NAMESPACE));
    // existing Overrides survive, in order
    assert!(ct.find("/xl/workbook.xml").unwrap() < ct.find("/xl/foo.xml").unwrap());
    assert!(ct.contains(r#"<Default Extension="rels""#));

    let q = Package::from_bytes(out, Limits::default()).unwrap();
    assert_eq!(q.content_type("xl/foo.xml"), Some("application/x"));
    assert_eq!(&*q.part("xl/foo.xml").unwrap().unwrap(), b"<foo/>");

    // a type that the Default already gives needs no Override
    let mut p = basic();
    p.set_part("xl/bar.xml", b"<bar/>".to_vec(), Some("application/xml"))
        .unwrap();
    let ct = p.part("[Content_Types].xml").unwrap().unwrap().into_owned();
    assert!(!String::from_utf8(ct).unwrap().contains("/xl/bar.xml"));
}

#[test]
fn set_part_rejects_bad_names_and_missing_type() {
    let mut p = basic();
    let long = "a".repeat(65_536);
    for bad in [
        "",
        "/",
        "xl\\a.xml",
        "xl//a.xml",
        "xl/./a.xml",
        "xl/../a.xml",
        "xl/",
        "[Content_Types].xml",
        long.as_str(),
    ] {
        let err = p.set_part(bad, vec![], Some("a/b")).unwrap_err();
        assert!(
            matches!(err.kind(), ErrorKind::InvalidInput(_)),
            "{bad:.20}: {err}"
        );
    }
    // no Override given, no Default for the extension
    let err = p.set_part("xl/a.bin", vec![], None).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
    assert!(p.part("xl/a.bin").unwrap().is_none());
}

#[test]
fn remove_part_drops_override_and_own_rels() {
    let mut p = basic();
    p.remove_part("XL/workbook.xml");
    assert!(p.part("xl/workbook.xml").unwrap().is_none());
    assert!(p.part("xl/_rels/workbook.xml.rels").unwrap().is_none());
    assert_eq!(p.content_type("xl/workbook.xml"), Some("application/xml"));
    // other parts' relationships are the caller's job
    assert!(p.part("_rels/.rels").unwrap().is_some());
    let z = archive(&p.to_bytes().unwrap());
    assert_eq!(z.entries().len(), archive(BASIC).entries().len() - 2);
    let ct = String::from_utf8(z.read(&z.entries()[0]).unwrap()).unwrap();
    assert!(!ct.contains("/xl/workbook.xml"));
    p.remove_part("no/such.xml");
}

#[test]
fn duplicate_part_names_are_corrupt() {
    for names in [
        ["[Content_Types].xml", "a.xml", "A.XML"],
        ["[Content_Types].xml", "a.xml", "[content_types].xml"],
    ] {
        let bytes = zip_of(&[(names[0], MIN_CT), (names[1], b"<a/>"), (names[2], b"<a/>")]);
        let err = Package::from_bytes(bytes, Limits::default()).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }
    let err = Package::from_bytes(zip_of(&[("a.xml", b"<a/>")]), Limits::default()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
}

#[test]
fn bad_xml_errors_name_the_part() {
    let bytes = zip_of(&[("[Content_Types].xml", b"<Types><Default/></Types>")]);
    let err = Package::from_bytes(bytes, Limits::default()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    assert!(
        err.to_string().contains("part '[Content_Types].xml'"),
        "{err}"
    );

    let bytes = zip_of(&[
        ("[Content_Types].xml", MIN_CT),
        (
            "xl/_rels/workbook.xml.rels",
            b"<Relationships><Relationship Id=\"a\"/>",
        ),
    ]);
    let p = Package::from_bytes(bytes, Limits::default()).unwrap();
    let err = p.rels("xl/workbook.xml").unwrap_err();
    assert!(
        err.to_string()
            .contains("part 'xl/_rels/workbook.xml.rels'"),
        "{err}"
    );

    // an unreadable part (bad CRC) names the part on read, but still copies raw
    let mut bytes = zip_of(&[("[Content_Types].xml", MIN_CT), ("x.xml", b"<x/>")]);
    let central = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, s)| *s == crate::zip::CENTRAL_SIG.to_le_bytes())
        .nth(1)
        .unwrap()
        .0;
    bytes[central + 16] ^= 0xFF;
    let p = Package::from_bytes(bytes, Limits::default()).unwrap();
    let err = p.part("x.xml").unwrap_err();
    assert!(err.to_string().contains("part 'x.xml'"), "{err}");
    p.to_bytes().unwrap();
}

#[test]
fn hostile_content_types_never_panic() {
    let ct = archive(BASIC);
    let ct = ct.read(&ct.entries()[0]).unwrap();
    for len in 0..ct.len() {
        let bytes = zip_of(&[("[Content_Types].xml", &ct[..len])]);
        let _ = Package::from_bytes(bytes, Limits::default());
    }
    let deep = format!("<Types>{}", "<a>".repeat(10_000));
    let bytes = zip_of(&[("[Content_Types].xml", deep.as_bytes())]);
    let err = Package::from_bytes(bytes, Limits::default()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::LimitExceeded(_)), "{err}");
}

#[test]
fn new_empty_roundtrips() {
    let mut p = Package::new_empty();
    assert_eq!(p.part_names().count(), 0);
    assert_eq!(p.content_type("_rels/.rels"), Some(rels::CONTENT_TYPE));
    assert_eq!(p.content_type("a.xml"), Some("application/xml"));
    let mut root = Relationships::default();
    root.items.push(Relationship {
        id: "rId1".into(),
        rel_type: "t".into(),
        target: "a.xml".into(),
        external: false,
    });
    p.set_part("a.xml", b"<a/>".to_vec(), None).unwrap();
    p.set_rels("", &root).unwrap();
    let q = Package::from_bytes(p.to_bytes().unwrap(), Limits::default()).unwrap();
    assert_eq!(q.part_names().collect::<Vec<_>>(), ["a.xml", "_rels/.rels"]);
    assert_eq!(q.rels("").unwrap(), root);
}

#[test]
fn save_and_open_roundtrip() {
    let dir = TempDir::new("save");
    let target = dir.0.join("out.xlsx");
    std::fs::write(&target, b"old contents").unwrap();
    let mut p = basic();
    p.set_part("xl/foo.xml", b"<foo/>".to_vec(), Some("application/x"))
        .unwrap();
    p.save(&target).unwrap();
    assert!(dir.leftover_temps().is_empty());
    let q = Package::open(&target, Limits::default()).unwrap();
    assert_eq!(&*q.part("xl/foo.xml").unwrap().unwrap(), b"<foo/>");
    assert_eq!(std::fs::read(&target).unwrap(), p.to_bytes().unwrap());

    let err = Package::open(dir.0.join("missing.xlsx"), Limits::default()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Io(_)), "{err}");
}

#[cfg(windows)]
#[test]
fn save_reports_locked_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TempDir::new("locked");
    let target = dir.0.join("locked.xlsx");
    std::fs::write(&target, BASIC).unwrap();
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    let mut p = basic();
    p.set_part(SHEET1, b"<worksheet/>".to_vec(), None).unwrap();
    let err = p.save(&target).unwrap_err();
    assert!(
        matches!(err.kind(), ErrorKind::Locked(path) if *path == target),
        "{err}"
    );
    let err = Package::open(&target, Limits::default()).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Locked(_)), "{err}");
    drop(handle);
    assert_eq!(std::fs::read(&target).unwrap(), BASIC);
    assert!(dir.leftover_temps().is_empty());
}

#[test]
fn save_is_atomic_on_error() {
    let dir = TempDir::new("atomic");
    let p = basic();

    // the target is a directory: the temp file is written, the replace fails
    let target = dir.0.join("taken.xlsx");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"keep").unwrap();
    let err = p.save(&target).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Io(_)), "{err}");
    assert!(err.to_string().contains("taken.xlsx"), "{err}");
    assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep");
    assert!(
        dir.leftover_temps().is_empty(),
        "{:?}",
        dir.leftover_temps()
    );

    // the parent folder does not exist: nothing is created
    let target = dir.0.join("no-such-dir").join("x.xlsx");
    let err = p.save(&target).unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::Io(_)), "{err}");
    assert!(!target.exists());
    assert!(dir.leftover_temps().is_empty());
}

#[test]
fn open_checks_the_file_size_before_reading() {
    let dir = TempDir::new("size");
    let target = dir.0.join("big.xlsx");
    std::fs::write(&target, BASIC).unwrap();
    let limits = Limits {
        max_total_uncompressed: BASIC.len() as u64 - 1,
        ..Limits::default()
    };
    let err = Package::open(&target, limits).unwrap_err();
    assert!(
        matches!(
            err.kind(),
            ErrorKind::LimitExceeded("max_total_uncompressed")
        ),
        "{err}"
    );
    assert!(err.to_string().contains("big.xlsx"), "{err}");
}

#[cfg(windows)]
#[test]
fn read_only_target_is_an_io_error_not_locked() {
    let dir = TempDir::new("readonly");
    let target = dir.0.join("ro.xlsx");
    std::fs::write(&target, BASIC).unwrap();
    let mut perms = std::fs::metadata(&target).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&target, perms.clone()).unwrap();
    let err = basic().save(&target).unwrap_err();
    #[allow(clippy::permissions_set_readonly_false)]
    {
        perms.set_readonly(false);
    }
    std::fs::set_permissions(&target, perms).unwrap();
    assert!(matches!(err.kind(), ErrorKind::Io(_)), "{err}");
    assert!(err.to_string().contains("read-only"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), BASIC);
    assert!(dir.leftover_temps().is_empty());
}

#[test]
fn save_never_touches_a_temp_name_it_did_not_create() {
    let dir = TempDir::new("foreign-temp");
    let target = dir.0.join("out.xlsx");
    // Files with the next temp names exist already (another process with
    // the same id, say): they are skipped, neither overwritten nor removed.
    let next = TEMP_COUNTER.load(Ordering::Relaxed);
    let foreign: Vec<PathBuf> = (next..next + 3)
        .map(|n| {
            dir.0
                .join(format!(".~xlsx-intact-{}-{n}.tmp", std::process::id()))
        })
        .collect();
    for f in &foreign {
        std::fs::write(f, b"not ours").unwrap();
    }
    basic().save(&target).unwrap();
    assert!(std::fs::read(&target).unwrap() == basic().to_bytes().unwrap());
    for f in &foreign {
        assert_eq!(std::fs::read(f).unwrap(), b"not ours");
    }
    // and when the folder cannot take a new file, nothing is removed
    let missing = dir.0.join("gone").join("x.xlsx");
    assert!(basic().save(&missing).is_err());
    for f in &foreign {
        assert!(f.exists());
    }
}

/// Excel opens a package with a modified sheet and regenerated content types
/// and relationships. Run with `EXCEL_ACCEPT=1 cargo test -- --ignored`.
#[test]
#[ignore = "needs Excel; run with EXCEL_ACCEPT=1"]
fn modified_package_is_accepted_by_excel() {
    let mut p = basic();
    let sheet = p.part(SHEET1).unwrap().unwrap().into_owned();
    let sheet = String::from_utf8(sheet)
        .unwrap()
        .replace("<v>42.5</v>", "<v>43.5</v>");
    p.set_part(SHEET1, sheet.into_bytes(), None).unwrap();
    let rels = p.rels("xl/workbook.xml").unwrap();
    p.set_part("xl/_rels/workbook.xml.rels", rels.to_xml(), None)
        .unwrap();
    p.ct_dirty = true;
    crate::test_support::assert_excel_accepts(&p.to_bytes().unwrap(), "package-modified");
}
