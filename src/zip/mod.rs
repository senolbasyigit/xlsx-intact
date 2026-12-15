//! Our own zip container (PKWARE APPNOTE 6.3.x): reading, and writing with
//! verbatim copies of untouched entries' compressed bytes.
//!
//! Supported: stored (0) and deflate (8) entries, data descriptors (bit 3),
//! UTF-8 (bit 11) and CP437 names, zip64 extra fields and end records, archive
//! comments. Not supported: multi-disk archives and encryption.

mod read;
mod write;

pub use read::{Entry, ZipArchive};
pub use write::ZipWriter;

pub(crate) const LOCAL_SIG: u32 = 0x0403_4b50;
pub(crate) const CENTRAL_SIG: u32 = 0x0201_4b50;
pub(crate) const EOCD_SIG: u32 = 0x0605_4b50;
pub(crate) const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
pub(crate) const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
/// Header ID of the zip64 extended information extra field.
pub(crate) const ZIP64_EXTRA_ID: u16 = 0x0001;

/// General purpose flag bit 0: the entry is encrypted.
pub(crate) const FLAG_ENCRYPTED: u16 = 0x0001;
/// Bit 3: sizes and CRC follow the data in a data descriptor.
pub(crate) const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;
/// Bit 11: the name is UTF-8 (otherwise CP437).
pub(crate) const FLAG_UTF8: u16 = 0x0800;

pub(crate) const METHOD_STORED: u16 = 0;
pub(crate) const METHOD_DEFLATE: u16 = 8;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::deflate::Level;
    use crate::{ErrorKind, Limits};

    const BASIC: &[u8] = include_bytes!("../../tests/fixtures/basic.xlsx");

    // Both zips below come from Python 3.13's stdlib `zipfile`:
    //
    //   class NoSeek(io.RawIOBase):            # non-seekable => bit 3 descriptors
    //       def __init__(s): s.b = bytearray()
    //       def writable(s): return True
    //       def write(s, d): s.b += d; return len(d)
    //   w = NoSeek(); t = (2024, 1, 2, 3, 4, 6)
    //   with zipfile.ZipFile(w, "w") as z:
    //       z.writestr(ZipInfo("stored.txt", t), b"stored bytes\n", compress_type=ZIP_STORED)
    //       z.writestr(ZipInfo("dir/deflated.xml", t), b"<a>" + b"x"*200 + b"</a>",
    //                  compress_type=ZIP_DEFLATED)
    //       z.writestr(ZipInfo("türkçe.txt", t), "şen".encode(),
    //                  compress_type=ZIP_DEFLATED)
    //       z.comment = b"python zipfile comment"
    //   -> descriptor_stored.zip
    //
    //   zipfile.ZIP64_LIMIT = 0; zipfile.ZIP_FILECOUNT_LIMIT = 0   # force zip64 records
    //   with zipfile.ZipFile(io.BytesIO(), "w", allowZip64=True) as z:
    //       z.writestr(ZipInfo("a.txt", t), b"first zip64 entry", compress_type=ZIP_DEFLATED)
    //       z.writestr(ZipInfo("b.txt", t), b"second", compress_type=ZIP_STORED)
    //   -> zip64.zip (zip64 extras in the central directory, zip64 end record + locator)
    const DESCRIPTOR_STORED: &[u8] =
        include_bytes!("../../tests/fixtures/zip/descriptor_stored.zip");
    const ZIP64: &[u8] = include_bytes!("../../tests/fixtures/zip/zip64.zip");

    fn parse(bytes: &[u8]) -> crate::Result<ZipArchive> {
        ZipArchive::parse(bytes.to_vec(), &Limits::default())
    }

    fn find<'a>(z: &'a ZipArchive, name: &str) -> &'a Entry {
        z.entries()
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("no entry {name}"))
    }

    fn read_by_name(z: &ZipArchive, name: &str) -> Vec<u8> {
        z.read(find(z, name)).unwrap()
    }

    #[test]
    fn parses_excel_zip() {
        let z = parse(BASIC).unwrap();
        for name in [
            "[Content_Types].xml",
            "xl/workbook.xml",
            "xl/worksheets/sheet1.xml",
        ] {
            let e = find(&z, name);
            assert_eq!(e.method, METHOD_DEFLATE, "{name}");
            let data = z.read(e).unwrap();
            assert_eq!(data.len() as u64, e.uncompressed_size);
            assert_eq!(crate::codec::crc32::crc32(&data), e.crc32);
            assert!(data.starts_with(b"<?xml"), "{name}");
        }
        // every entry reads and passes its CRC check
        for e in z.entries() {
            z.read(e).unwrap();
        }
    }

    #[test]
    fn parses_data_descriptor_and_stored_entries() {
        let z = parse(DESCRIPTOR_STORED).unwrap();
        assert_eq!(z.entries().len(), 3);
        assert!(
            z.entries()
                .iter()
                .all(|e| e.flags & FLAG_DATA_DESCRIPTOR != 0)
        );

        let stored = find(&z, "stored.txt");
        assert_eq!(stored.method, METHOD_STORED);
        assert_eq!(z.raw(stored), b"stored bytes\n");
        assert_eq!(z.read(stored).unwrap(), b"stored bytes\n");

        let mut xml = b"<a>".to_vec();
        xml.extend(std::iter::repeat_n(b'x', 200));
        xml.extend(b"</a>");
        let deflated = find(&z, "dir/deflated.xml");
        assert_eq!(deflated.method, METHOD_DEFLATE);
        assert!(deflated.compressed_size < deflated.uncompressed_size);
        assert_eq!(z.read(deflated).unwrap(), xml);

        // bit 11 name
        let utf8 = find(&z, "t\u{fc}rk\u{e7}e.txt");
        assert_ne!(utf8.flags & FLAG_UTF8, 0);
        assert_eq!(z.read(utf8).unwrap(), "\u{15f}en".as_bytes());
        // DOS time 03:04:06 on 2024-01-02
        assert_eq!(utf8.mod_time, (3 << 11) | (4 << 5) | 3);
        assert_eq!(utf8.mod_date, ((2024 - 1980) << 9) | (1 << 5) | 2);
    }

    #[test]
    fn parses_zip64_end_record() {
        let check = |bytes: &[u8]| {
            let z = parse(bytes).unwrap();
            assert_eq!(z.entries().len(), 2);
            assert_eq!(read_by_name(&z, "a.txt"), b"first zip64 entry");
            assert_eq!(read_by_name(&z, "b.txt"), b"second");
            assert!(z.entries().iter().any(|e| e.offset64.is_some()));
        };
        check(ZIP64);

        // Python fills the classic end record with real values; make it rely on
        // the zip64 record alone, as a >4 GiB archive would.
        let mut patched = ZIP64.to_vec();
        let eocd = patched.len() - 22;
        assert_eq!(&patched[eocd..eocd + 4], b"PK\x05\x06");
        patched[eocd + 8..eocd + 20].copy_from_slice(&[0xFF; 12]);
        check(&patched);
    }

    #[test]
    fn rejects_overlapping_entries() {
        let mut w = ZipWriter::new();
        w.add("one.xml", b"first entry body", Level::Default);
        w.add("two.xml", b"second entry body", Level::Default);
        let mut bytes = w.finish();
        parse(&bytes).unwrap();

        // point the second central directory record at the first local header
        let second = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, s)| *s == CENTRAL_SIG.to_le_bytes())
            .nth(1)
            .unwrap()
            .0;
        bytes[second + 42..second + 46].copy_from_slice(&0u32.to_le_bytes());
        let err = parse(&bytes).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }

    #[test]
    fn raw_copy_is_byte_identical() {
        let src = parse(BASIC).unwrap();
        let copy = raw_copy(&src);
        let dst = parse(&copy).unwrap();
        assert_eq!(dst.entries().len(), src.entries().len());
        for (a, b) in src.entries().iter().zip(dst.entries()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.method, b.method);
            assert_eq!(a.crc32, b.crc32);
            assert_eq!(a.compressed_size, b.compressed_size);
            assert_eq!(a.uncompressed_size, b.uncompressed_size);
            assert_eq!((a.mod_time, a.mod_date), (b.mod_time, b.mod_date));
            assert_eq!(src.raw(a), dst.raw(b), "{}", a.name);
            assert_eq!(src.read(a).unwrap(), dst.read(b).unwrap());
        }
    }

    fn raw_copy(src: &ZipArchive) -> Vec<u8> {
        let mut w = ZipWriter::new();
        w.preserve_comment(src).unwrap();
        for e in src.entries() {
            w.add_raw(e, src).unwrap();
        }
        w.finish()
    }

    /// The Excel half of `raw_copy_is_byte_identical`: Excel opens the copy cleanly.
    /// Run with `EXCEL_ACCEPT=1 cargo test -- --ignored` on a machine with Excel.
    #[test]
    #[ignore = "needs Excel; run with EXCEL_ACCEPT=1"]
    fn raw_copy_is_accepted_by_excel() {
        let copy = raw_copy(&parse(BASIC).unwrap());
        crate::test_support::assert_excel_accepts(&copy, "zip-raw-copy");
    }

    #[test]
    fn writer_output_roundtrips() {
        let big: Vec<u8> = b"<row/>".iter().copied().cycle().take(50_000).collect();
        let mut w = ZipWriter::new();
        w.add("[Content_Types].xml", b"<Types/>", Level::Default);
        w.add("xl/big.xml", &big, Level::Fast);
        w.add("empty", b"", Level::Default);
        w.add(
            "\u{15e}irket/\u{e7}al\u{131}\u{15f}ma.xml",
            b"x",
            Level::Default,
        );
        let z = parse(&w.finish()).unwrap();
        assert_eq!(z.entries().len(), 4);
        assert_eq!(read_by_name(&z, "[Content_Types].xml"), b"<Types/>");
        let e = find(&z, "xl/big.xml");
        assert_eq!(e.method, METHOD_DEFLATE);
        assert!(e.compressed_size < 1000);
        assert_eq!(z.read(e).unwrap(), big);
        assert_eq!(read_by_name(&z, "empty"), b"");
        let tr = find(&z, "\u{15e}irket/\u{e7}al\u{131}\u{15f}ma.xml");
        assert_ne!(tr.flags & FLAG_UTF8, 0);
        assert_eq!(z.read(tr).unwrap(), b"x");
        assert!(
            z.entries()
                .iter()
                .all(|e| e.flags & FLAG_DATA_DESCRIPTOR == 0)
        );
    }

    #[test]
    fn add_raw_keeps_data_descriptor_and_bytes() {
        let src = parse(DESCRIPTOR_STORED).unwrap();
        let copy = raw_copy(&src);
        assert_eq!(copy, DESCRIPTOR_STORED);
        let dst = parse(&copy).unwrap();
        for (a, b) in src.entries().iter().zip(dst.entries()) {
            assert_eq!(b.flags, a.flags, "{}", a.name);
            assert_eq!(src.raw(a), dst.raw(b));
            assert_eq!(dst.read(b).unwrap(), src.read(a).unwrap());
        }
    }

    #[test]
    fn writer_zip64_encoding_roundtrips() {
        let mut w = ZipWriter::new();
        w.force_zip64 = true;
        w.add(
            "a.xml",
            b"zip64 everywhere zip64 everywhere",
            Level::Default,
        );
        w.add("b.bin", b"\x00\x01", Level::Default);
        let bytes = w.finish();
        assert!(bytes.windows(4).any(|s| s == ZIP64_EOCD_SIG.to_le_bytes()));
        assert!(
            bytes
                .windows(4)
                .any(|s| s == ZIP64_LOCATOR_SIG.to_le_bytes())
        );
        let z = parse(&bytes).unwrap();
        assert_eq!(
            read_by_name(&z, "a.xml"),
            b"zip64 everywhere zip64 everywhere"
        );
        assert_eq!(read_by_name(&z, "b.bin"), b"\x00\x01");
        // the 32-bit fields hold the 0xFFFFFFFF sentinels
        let central = bytes
            .windows(4)
            .position(|s| s == CENTRAL_SIG.to_le_bytes())
            .unwrap();
        assert_eq!(&bytes[central + 20..central + 28], &[0xFF; 8]);
        assert_eq!(&bytes[central + 42..central + 46], &[0xFF; 4]);
    }

    #[test]
    fn enforces_limits() {
        let mut w = ZipWriter::new();
        w.add("a", &[7u8; 1000], Level::Default);
        w.add("b", &[7u8; 1000], Level::Default);
        let bytes = w.finish();
        let limited = |l: Limits| match ZipArchive::parse(bytes.clone(), &l) {
            Err(e) => match e.kind() {
                ErrorKind::LimitExceeded(name) => *name,
                _ => panic!("{e}"),
            },
            Ok(_) => panic!("accepted"),
        };
        let d = Limits::default();
        assert_eq!(
            limited(Limits {
                max_parts: 1,
                ..d.clone()
            }),
            "max_parts"
        );
        assert_eq!(
            limited(Limits {
                max_part_size: 999,
                ..d.clone()
            }),
            "max_part_size"
        );
        assert_eq!(
            limited(Limits {
                max_total_uncompressed: 1999,
                ..d.clone()
            }),
            "max_total_uncompressed"
        );
        ZipArchive::parse(
            bytes.clone(),
            &Limits {
                max_parts: 2,
                max_part_size: 1000,
                max_total_uncompressed: 2000,
                ..d
            },
        )
        .unwrap();
    }

    #[test]
    fn crc_mismatch_names_the_entry() {
        let mut w = ZipWriter::new();
        w.add("xl/sharedStrings.xml", b"<sst/>", Level::Default);
        let mut bytes = w.finish();
        let central = bytes
            .windows(4)
            .position(|s| s == CENTRAL_SIG.to_le_bytes())
            .unwrap();
        bytes[central + 16] ^= 0xFF; // CRC-32 field
        let z = parse(&bytes).unwrap();
        let err = z.read(&z.entries()[0]).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
        assert!(err.to_string().contains("xl/sharedStrings.xml"), "{err}");
    }

    #[test]
    fn unsupported_method_and_encryption_fail_on_read() {
        let mut w = ZipWriter::new();
        w.add("m.bin", b"abc", Level::Default);
        w.add("e.bin", b"abc", Level::Default);
        let mut bytes = w.finish();
        let centrals: Vec<usize> = bytes
            .windows(4)
            .enumerate()
            .filter(|(_, s)| *s == CENTRAL_SIG.to_le_bytes())
            .map(|(i, _)| i)
            .collect();
        bytes[centrals[0] + 10..centrals[0] + 12].copy_from_slice(&12u16.to_le_bytes()); // bzip2
        bytes[centrals[1] + 8] |= FLAG_ENCRYPTED as u8;
        let z = parse(&bytes).unwrap();
        // raw bytes stay copyable
        assert!(!z.raw(&z.entries()[0]).is_empty());
        for (e, name) in z.entries().iter().zip(["m.bin", "e.bin"]) {
            let err = z.read(e).unwrap_err();
            assert!(matches!(err.kind(), ErrorKind::Unsupported(_)), "{err}");
            assert!(err.to_string().contains(name), "{err}");
        }
    }

    #[test]
    fn cp437_names_are_decoded() {
        let mut w = ZipWriter::new();
        w.add("Xbc.txt", b"cp437", Level::Default);
        let mut bytes = w.finish();
        // rewrite the name as CP437 bytes 0x80 0x81 ('\u{c7}' '\u{fc}'); bit 11 stays clear
        for pos in bytes
            .windows(7)
            .enumerate()
            .filter(|(_, s)| *s == b"Xbc.txt")
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
        {
            bytes[pos] = 0x80;
            bytes[pos + 1] = 0x81;
        }
        let z = parse(&bytes).unwrap();
        assert_eq!(z.entries()[0].name, "\u{c7}\u{fc}c.txt");
        assert_eq!(z.entries()[0].flags & FLAG_UTF8, 0);
        assert_eq!(z.read(&z.entries()[0]).unwrap(), b"cp437");
        // Preserve CP437 bytes and the original flag.
        assert_eq!(raw_copy(&z), bytes);
        let copy = parse(&raw_copy(&z)).unwrap();
        assert_eq!(copy.entries()[0].name, "\u{c7}\u{fc}c.txt");
        assert_eq!(copy.entries()[0].flags & FLAG_UTF8, 0);
    }

    #[test]
    fn raw_zip64_offsets_relocate() {
        let src = parse(ZIP64).unwrap();
        let mut w = ZipWriter::new();
        w.add("prefix", b"x", Level::Default);
        for e in src.entries() {
            w.add_raw(e, &src).unwrap();
        }
        let bytes = w.finish();
        let central = bytes.windows(4).rposition(|s| s == b"PK\x01\x02").unwrap();
        assert_eq!(&bytes[central + 42..central + 46], &u32::MAX.to_le_bytes());
        let dst = parse(&bytes).unwrap();
        for (a, b) in src.entries().iter().zip(&dst.entries()[1..]) {
            assert_eq!(src.read(a).unwrap(), dst.read(b).unwrap());
            assert_eq!(src.raw(a), dst.raw(b));
            assert_eq!((a.mod_time, a.mod_date), (b.mod_time, b.mod_date));
        }
        assert!(dst.entries().iter().skip(1).any(|e| e.name == "a.txt"));
    }

    #[test]
    fn cp437_name_too_long_as_utf8_is_corrupt() {
        // 22 000 CP437 bytes 0xB0 fit the 16-bit name length, but decode to
        // U+2591 (3 UTF-8 bytes each): 66 000 bytes, which no writer can store.
        let mut w = ZipWriter::new();
        w.add(&"X".repeat(22_000), b"x", Level::Default); // ASCII: bit 11 clear
        let mut bytes = w.finish();
        for b in bytes.iter_mut().filter(|b| **b == b'X') {
            *b = 0xB0;
        }
        let err = parse(&bytes).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }

    #[test]
    fn invalid_utf8_name_is_corrupt() {
        let mut w = ZipWriter::new();
        w.add("\u{e7}.txt", b"", Level::Default); // UTF-8 c3 a7, bit 11 set
        let mut bytes = w.finish();
        for i in 0..bytes.len() - 1 {
            if bytes[i..i + 2] == [0xC3, 0xA7] {
                bytes[i] = 0xFF;
            }
        }
        let err = parse(&bytes).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }

    #[test]
    fn hostile_bytes_never_panic() {
        // the central directory and end record follow the first central header
        let tail = BASIC
            .windows(4)
            .position(|s| s == CENTRAL_SIG.to_le_bytes())
            .unwrap();
        for len in (0..tail).step_by(61).chain(tail..BASIC.len()) {
            let _ = parse(&BASIC[..len]);
        }
        // flip single bytes in the central directory and end record
        for i in tail..BASIC.len() {
            for v in [0x00, 0xFF] {
                let mut b = BASIC.to_vec();
                b[i] = v;
                if let Ok(z) = parse(&b) {
                    for e in z.entries() {
                        let _ = z.read(e);
                    }
                }
            }
        }
        assert!(matches!(
            parse(b"not a zip").unwrap_err().kind(),
            ErrorKind::Corrupt(_)
        ));
    }
}
