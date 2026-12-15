//! Zip writer: untouched entries retain their local and central records.

use super::{
    CENTRAL_SIG, EOCD_SIG, Entry, FLAG_UTF8, LOCAL_SIG, METHOD_DEFLATE, METHOD_STORED,
    ZIP64_EOCD_SIG, ZIP64_EXTRA_ID, ZIP64_LOCATOR_SIG, ZipArchive,
};
use crate::codec::crc32::crc32;
use crate::codec::deflate::{Level, deflate};
use crate::{Error, Result};

/// MS-DOS date of 1980-01-01, the earliest representable; time 00:00:00.
const DOS_DATE_1980: u16 = (1 << 5) | 1;

/// Builds a zip archive in memory.
#[derive(Debug, Default)]
pub struct ZipWriter {
    out: Vec<u8>,
    central: Vec<Central>,
    comment: Vec<u8>,
    /// Writes zip64 fields and end records even for small values (tests only:
    /// exercises the encoding without a 4 GiB archive).
    pub(super) force_zip64: bool,
}

#[derive(Debug)]
enum Central {
    Raw(Vec<u8>),
    New(Record),
}

/// What the central directory needs to know about a written entry.
#[derive(Debug)]
struct Record {
    name: Vec<u8>,
    flags: u16,
    method: u16,
    mod_time: u16,
    mod_date: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    offset: u64,
}

impl ZipWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn preserve_comment(&mut self, src: &ZipArchive) -> Result<()> {
        self.comment = src.comment()?.to_vec();
        Ok(())
    }

    /// Copy both records, relocating only the central directory offset.
    pub fn add_raw(&mut self, e: &Entry, src: &ZipArchive) -> Result<()> {
        let bad = || Error::corrupt("invalid original ZIP record");
        let mut central = src.data.get(e.central.clone()).ok_or_else(bad)?.to_vec();
        let offset = self.out.len() as u64;
        if let Some(pos) = e.offset64 {
            central
                .get_mut(pos..pos + 8)
                .ok_or_else(bad)?
                .copy_from_slice(&offset.to_le_bytes());
        } else {
            if needs64(offset) {
                return Err(Error::unsupported(
                    "relocating a 32-bit ZIP offset beyond 4 GiB",
                ));
            }
            central
                .get_mut(42..46)
                .ok_or_else(bad)?
                .copy_from_slice(&(offset as u32).to_le_bytes());
        }
        self.out
            .extend_from_slice(src.data.get(e.local.clone()).ok_or_else(bad)?);
        self.central.push(Central::Raw(central));
        Ok(())
    }

    /// Compresses `data` and adds it; stores it instead when deflate does not
    /// make it smaller. Dated 1980-01-01 so output is reproducible.
    ///
    /// # Panics
    /// If the name is longer than 65 535 bytes.
    pub fn add(&mut self, name: &str, data: &[u8], level: Level) {
        let packed = deflate(data, level);
        let (method, body) = if packed.len() < data.len() {
            (METHOD_DEFLATE, packed.as_slice())
        } else {
            (METHOD_STORED, data)
        };
        self.push(
            Record {
                name: name.as_bytes().to_vec(),
                flags: 0,
                method,
                mod_time: 0,
                mod_date: DOS_DATE_1980,
                crc32: crc32(data),
                compressed_size: body.len() as u64,
                uncompressed_size: data.len() as u64,
                offset: 0,
            },
            body,
        );
    }

    fn push(&mut self, mut r: Record, data: &[u8]) {
        assert!(
            r.name.len() <= 0xFFFF,
            "zip entry name longer than 65535 bytes"
        );
        if !r.name.is_ascii() {
            r.flags |= FLAG_UTF8;
        }
        r.offset = self.out.len() as u64;
        let big_sizes = self.big_sizes(&r);
        // APPNOTE 4.5.3: in the local header the zip64 field holds both sizes.
        let mut z64 = Vec::new();
        if big_sizes {
            z64.extend_from_slice(&r.uncompressed_size.to_le_bytes());
            z64.extend_from_slice(&r.compressed_size.to_le_bytes());
        }
        let extra = zip64_extra(&z64);
        let o = &mut self.out;
        put32(o, LOCAL_SIG);
        put16(o, version_needed(big_sizes));
        put16(o, r.flags);
        put16(o, r.method);
        put16(o, r.mod_time);
        put16(o, r.mod_date);
        put32(o, r.crc32);
        put32(o, field32(r.compressed_size, big_sizes));
        put32(o, field32(r.uncompressed_size, big_sizes));
        put16(o, r.name.len() as u16);
        put16(o, extra.len() as u16);
        o.extend_from_slice(&r.name);
        o.extend_from_slice(&extra);
        o.extend_from_slice(data);
        self.central.push(Central::New(r));
    }

    fn big_sizes(&self, r: &Record) -> bool {
        self.force_zip64 || needs64(r.compressed_size) || needs64(r.uncompressed_size)
    }

    /// Writes the central directory and end records and returns the archive.
    pub fn finish(mut self) -> Vec<u8> {
        let cd_offset = self.out.len() as u64;
        for record in &self.central {
            let r = match record {
                Central::Raw(bytes) => {
                    self.out.extend_from_slice(bytes);
                    continue;
                }
                Central::New(r) => r,
            };
            let big_sizes = self.big_sizes(r);
            let big_offset = self.force_zip64 || needs64(r.offset);
            let mut z64 = Vec::new();
            if big_sizes {
                z64.extend_from_slice(&r.uncompressed_size.to_le_bytes());
                z64.extend_from_slice(&r.compressed_size.to_le_bytes());
            }
            if big_offset {
                z64.extend_from_slice(&r.offset.to_le_bytes());
            }
            let extra = zip64_extra(&z64);
            let version = version_needed(big_sizes || big_offset);
            let o = &mut self.out;
            put32(o, CENTRAL_SIG);
            put16(o, version); // made by: MS-DOS host, same version
            put16(o, version);
            put16(o, r.flags);
            put16(o, r.method);
            put16(o, r.mod_time);
            put16(o, r.mod_date);
            put32(o, r.crc32);
            put32(o, field32(r.compressed_size, big_sizes));
            put32(o, field32(r.uncompressed_size, big_sizes));
            put16(o, r.name.len() as u16);
            put16(o, extra.len() as u16);
            put16(o, 0); // comment length
            put16(o, 0); // disk number start
            put16(o, 0); // internal attributes
            put32(o, 0); // external attributes
            put32(o, field32(r.offset, big_offset));
            o.extend_from_slice(&r.name);
            o.extend_from_slice(&extra);
        }
        let cd_size = self.out.len() as u64 - cd_offset;
        let count = self.central.len() as u64;
        let zip64 = self.force_zip64 || count >= 0xFFFF || needs64(cd_offset) || needs64(cd_size);
        let o = &mut self.out;
        if zip64 {
            let z64_pos = o.len() as u64;
            put32(o, ZIP64_EOCD_SIG);
            put64(o, 44); // size of the rest of this record
            put16(o, version_needed(true));
            put16(o, version_needed(true));
            put32(o, 0); // this disk
            put32(o, 0); // disk with the central directory
            put64(o, count);
            put64(o, count);
            put64(o, cd_size);
            put64(o, cd_offset);
            put32(o, ZIP64_LOCATOR_SIG);
            put32(o, 0); // disk with the zip64 end record
            put64(o, z64_pos);
            put32(o, 1); // total disks
        }
        let count16 = if zip64 { 0xFFFF } else { count as u16 };
        put32(o, EOCD_SIG);
        put16(o, 0); // this disk
        put16(o, 0); // disk with the central directory
        put16(o, count16);
        put16(o, count16);
        put32(o, field32(cd_size, zip64));
        put32(o, field32(cd_offset, zip64));
        put16(o, self.comment.len() as u16);
        o.extend_from_slice(&self.comment);
        self.out
    }
}

/// A value that does not fit a 32-bit field (0xFFFFFFFF itself is the sentinel).
fn needs64(v: u64) -> bool {
    v >= u64::from(u32::MAX)
}

/// The 32-bit field: the value, or the sentinel when zip64 carries it.
fn field32(v: u64, zip64: bool) -> u32 {
    if zip64 { u32::MAX } else { v as u32 }
}

fn version_needed(zip64: bool) -> u16 {
    if zip64 { 45 } else { 20 }
}

fn zip64_extra(z64: &[u8]) -> Vec<u8> {
    let mut extra = Vec::new();
    if !z64.is_empty() {
        put16(&mut extra, ZIP64_EXTRA_ID);
        put16(&mut extra, z64.len() as u16);
        extra.extend_from_slice(z64);
    }
    extra
}

fn put16(o: &mut Vec<u8>, v: u16) {
    o.extend_from_slice(&v.to_le_bytes());
}

fn put32(o: &mut Vec<u8>, v: u32) {
    o.extend_from_slice(&v.to_le_bytes());
}

fn put64(o: &mut Vec<u8>, v: u64) {
    o.extend_from_slice(&v.to_le_bytes());
}
