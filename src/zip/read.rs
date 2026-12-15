//! Zip reader: central directory first, local headers only to locate the data.

use super::{
    CENTRAL_SIG, EOCD_SIG, FLAG_DATA_DESCRIPTOR, FLAG_ENCRYPTED, FLAG_UTF8, LOCAL_SIG,
    METHOD_DEFLATE, METHOD_STORED, ZIP64_EOCD_SIG, ZIP64_EXTRA_ID, ZIP64_LOCATOR_SIG,
};
use crate::codec::crc32::crc32;
use crate::codec::deflate::inflate;
use crate::error::{Error, Result};
use crate::limits::Limits;
use std::ops::Range;

/// One file in the archive, as the central directory describes it.
///
/// The central directory is authoritative: sizes and CRC come from it even when
/// the local header carries zeros (data descriptor, flag bit 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Entry name, decoded from UTF-8 (flag bit 11) or CP437.
    pub name: String,
    /// Compression method: 0 stored, 8 deflate.
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    /// MS-DOS time and date.
    pub mod_time: u16,
    pub mod_date: u16,
    /// General purpose bit flags.
    pub flags: u16,
    /// Original records including local extras, descriptor and entry comment.
    pub(super) local: Range<usize>,
    pub(super) central: Range<usize>,
    /// Position of the 64-bit local offset within the central record.
    pub(super) offset64: Option<usize>,
    /// Offset of the compressed data in the archive bytes.
    data_start: usize,
}

/// A parsed zip archive that owns its bytes.
#[derive(Debug)]
pub struct ZipArchive {
    pub(super) data: Vec<u8>,
    entries: Vec<Entry>,
}

impl ZipArchive {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn comment(&self) -> Result<&[u8]> {
        let mut c = Cursor::at(&self.data, find_eocd(&self.data)? + 20);
        let len = c.u16()?;
        c.take(len.into())
    }

    /// Parses the central directory and checks every entry against `limits`.
    /// Entry data is not inflated until [`read`](Self::read).
    pub fn parse(bytes: Vec<u8>, limits: &Limits) -> Result<Self> {
        let entries = parse_entries(&bytes, limits).map_err(|e| e.context("zip archive"))?;
        Ok(ZipArchive {
            data: bytes,
            entries,
        })
    }

    /// Entries in central directory order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Decompresses an entry and verifies its size and CRC-32.
    pub fn read(&self, e: &Entry) -> Result<Vec<u8>> {
        self.read_inner(e)
            .map_err(|err| err.context(format!("zip entry '{}'", e.name)))
    }

    fn read_inner(&self, e: &Entry) -> Result<Vec<u8>> {
        if e.flags & FLAG_ENCRYPTED != 0 {
            return Err(Error::unsupported("encrypted zip entry"));
        }
        let raw = self.raw(e);
        if raw.len() as u64 != e.compressed_size {
            return Err(Error::corrupt("entry data is out of range"));
        }
        // Parse already checked the declared size against max_part_size and
        // max_total_uncompressed, so the declared size is the output bound.
        let len =
            usize::try_from(e.uncompressed_size).map_err(|_| Error::limit("max_part_size"))?;
        let out = match e.method {
            METHOD_STORED if raw.len() == len => raw.to_vec(),
            METHOD_STORED => {
                return Err(Error::corrupt(
                    "stored entry has different compressed and uncompressed sizes",
                ));
            }
            METHOD_DEFLATE => inflate(raw, Some(len), len)?,
            m => return Err(Error::unsupported(format!("compression method {m}"))),
        };
        let actual = crc32(&out);
        if actual != e.crc32 {
            return Err(Error::corrupt(format!(
                "CRC-32 mismatch (declared {:08x}, actual {actual:08x})",
                e.crc32
            )));
        }
        Ok(out)
    }

    /// The entry's compressed bytes exactly as stored in the archive.
    /// Empty if `e` does not describe a range of this archive.
    pub fn raw(&self, e: &Entry) -> &[u8] {
        let len = usize::try_from(e.compressed_size).unwrap_or(usize::MAX);
        self.data
            .get(e.data_start..e.data_start.saturating_add(len))
            .unwrap_or(&[])
    }
}

/// Little-endian reader over a byte slice; every read is bounds-checked.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn at(buf: &'a [u8], pos: usize) -> Self {
        Cursor { buf, pos }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self
            .pos
            .checked_add(n)
            .and_then(|end| self.buf.get(self.pos..end))
            .ok_or_else(|| Error::corrupt("unexpected end of data"))?;
        self.pos += n;
        Ok(s)
    }

    fn u16(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
}

fn to_usize(v: u64) -> Result<usize> {
    usize::try_from(v).map_err(|_| Error::corrupt("offset out of range"))
}

/// Where the central directory is and how many records it holds.
struct Directory {
    count: u64,
    offset: u64,
    size: u64,
    /// The central directory must end at or before this offset.
    end_limit: u64,
}

fn parse_entries(buf: &[u8], limits: &Limits) -> Result<Vec<Entry>> {
    let dir = find_directory(buf)?;
    if dir.count > limits.max_parts as u64 {
        return Err(Error::limit("max_parts"));
    }
    let cd_end = dir
        .offset
        .checked_add(dir.size)
        .filter(|&end| end <= dir.end_limit)
        .ok_or_else(|| Error::corrupt("central directory is out of range"))?;
    // Each record is at least 46 bytes: rejects absurd counts before allocating.
    if dir.count.saturating_mul(46) > dir.size {
        return Err(Error::corrupt(
            "central directory is too small for its entry count",
        ));
    }
    let cd_start = to_usize(dir.offset)?;
    let cd = &buf[..to_usize(cd_end)?];
    // Local headers and data must lie before the central directory.
    let body = &buf[..cd_start];

    // count <= max_parts, a usize
    let count = dir.count as usize;
    let mut entries = Vec::with_capacity(count);
    let mut ranges = Vec::with_capacity(count);
    let mut total: u64 = 0;
    let mut c = Cursor::at(cd, cd_start);
    for i in 0..count {
        let (entry, range) = parse_record(&mut c, body, limits)
            .map_err(|e| e.context(format!("central directory record {i}")))?;
        total = total
            .checked_add(entry.uncompressed_size)
            .filter(|&t| t <= limits.max_total_uncompressed)
            .ok_or_else(|| Error::limit("max_total_uncompressed"))?;
        entries.push(entry);
        ranges.push(range);
    }

    ranges.sort_unstable();
    if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err(Error::corrupt("entries overlap"));
    }
    Ok(entries)
}

/// Finds the end of central directory record (and the zip64 one, if present).
fn find_directory(buf: &[u8]) -> Result<Directory> {
    let eocd = find_eocd(buf)?;
    let mut c = Cursor::at(buf, eocd + 4);
    let disk = c.u16()?;
    let cd_disk = c.u16()?;
    let count_disk = c.u16()?;
    let count = c.u16()?;
    let size = c.u32()?;
    let offset = c.u32()?;

    let has_locator = eocd >= 20 && buf[eocd - 20..eocd - 16] == ZIP64_LOCATOR_SIG.to_le_bytes();
    if !has_locator {
        if disk != 0 || cd_disk != 0 || count_disk != count {
            return Err(Error::unsupported("multi-disk zip archive"));
        }
        return Ok(Directory {
            count: count.into(),
            offset: offset.into(),
            size: size.into(),
            end_limit: eocd as u64,
        });
    }

    let mut loc = Cursor::at(buf, eocd - 16);
    loc.u32()?; // disk with the zip64 end record
    let z64_pos = loc.u64()?;
    if loc.u32()? > 1 {
        return Err(Error::unsupported("multi-disk zip archive"));
    }
    // The zip64 end record (56 bytes without extensible data) precedes the locator.
    let locator = (eocd - 20) as u64;
    if z64_pos.checked_add(56).is_none_or(|end| end > locator) {
        return Err(Error::corrupt("zip64 end record is out of range"));
    }
    let mut z = Cursor::at(buf, to_usize(z64_pos)?);
    if z.u32()? != ZIP64_EOCD_SIG {
        return Err(Error::corrupt("bad zip64 end record signature"));
    }
    z.take(8 + 2 + 2)?; // record size, version made by, version needed
    let disk = z.u32()?;
    let cd_disk = z.u32()?;
    let count_disk = z.u64()?;
    let count = z.u64()?;
    if disk != 0 || cd_disk != 0 || count_disk != count {
        return Err(Error::unsupported("multi-disk zip archive"));
    }
    Ok(Directory {
        count,
        size: z.u64()?,
        offset: z.u64()?,
        end_limit: z64_pos,
    })
}

/// Scans back for the end of central directory record. Prefers one whose comment
/// ends exactly at the end of the file; tolerates trailing junk otherwise.
fn find_eocd(buf: &[u8]) -> Result<usize> {
    let not_zip = || Error::corrupt("end of central directory record not found");
    let last = buf.len().checked_sub(22).ok_or_else(not_zip)?;
    let first = last.saturating_sub(0xFFFF);
    let mut fallback = None;
    for pos in (first..=last).rev() {
        if buf[pos..pos + 4] != EOCD_SIG.to_le_bytes() {
            continue;
        }
        let comment = usize::from(u16::from_le_bytes([buf[pos + 20], buf[pos + 21]]));
        let end = pos + 22 + comment;
        if end == buf.len() {
            return Ok(pos);
        }
        if end < buf.len() && fallback.is_none() {
            fallback = Some(pos);
        }
    }
    fallback.ok_or_else(not_zip)
}

/// Parses one central directory record and its local header. Returns the entry
/// and the byte range `[local header, end of data)` it occupies.
fn parse_record(
    c: &mut Cursor<'_>,
    body: &[u8],
    limits: &Limits,
) -> Result<(Entry, (usize, usize))> {
    let record_start = c.pos;
    if c.u32()? != CENTRAL_SIG {
        return Err(Error::corrupt("bad central directory signature"));
    }
    c.take(4)?; // version made by, version needed
    let flags = c.u16()?;
    let method = c.u16()?;
    let mod_time = c.u16()?;
    let mod_date = c.u16()?;
    let crc = c.u32()?;
    let csize32 = c.u32()?;
    let usize32 = c.u32()?;
    let name_len = c.u16()?.into();
    let extra_len = c.u16()?.into();
    let comment_len = c.u16()?.into();
    c.take(2 + 2 + 4)?; // disk number start, internal and external attributes
    let offset32 = c.u32()?;
    let name = c.take(name_len)?;
    let extra_start = c.pos - record_start;
    let extra = c.take(extra_len)?;
    c.take(comment_len)?;

    let name = decode_name(name, flags & FLAG_UTF8 != 0)?;
    let in_entry = |e: Error| e.context(format!("zip entry '{name}'"));

    let mut offset64 = None;
    let mut uncompressed_size = u64::from(usize32);
    let mut compressed_size = u64::from(csize32);
    let mut offset = u64::from(offset32);
    // APPNOTE 4.5.3: only the fields whose 32-bit value is 0xFFFFFFFF appear,
    // in this order.
    if usize32 == u32::MAX || csize32 == u32::MAX || offset32 == u32::MAX {
        let (pos, z) = zip64_field(extra)
            .ok_or_else(|| Error::corrupt("missing zip64 extra field"))
            .map_err(in_entry)?;
        let mut z = Cursor::at(z, 0);
        if offset32 == u32::MAX {
            let sizes = usize::from(usize32 == u32::MAX) + usize::from(csize32 == u32::MAX);
            offset64 = Some(extra_start + pos + 8 * sizes);
        }
        for (sentinel, v) in [
            (usize32 == u32::MAX, &mut uncompressed_size),
            (csize32 == u32::MAX, &mut compressed_size),
            (offset32 == u32::MAX, &mut offset),
        ] {
            if sentinel {
                *v = z
                    .u64()
                    .map_err(|_| in_entry(Error::corrupt("short zip64 extra field")))?;
            }
        }
    }

    if uncompressed_size > limits.max_part_size {
        return Err(in_entry(Error::limit("max_part_size")));
    }

    let (start, data_start, data_end) =
        locate_data(body, offset, compressed_size).map_err(in_entry)?;
    let end = if flags & FLAG_DATA_DESCRIPTOR != 0 {
        let wide = usize32 == u32::MAX || csize32 == u32::MAX;
        data_end
            + descriptor_len(
                &body[data_end..],
                crc,
                compressed_size,
                uncompressed_size,
                wide,
            )
            .map_err(in_entry)?
    } else {
        data_end
    };
    let entry = Entry {
        name,
        method,
        crc32: crc,
        compressed_size,
        uncompressed_size,
        mod_time,
        mod_date,
        flags,
        local: start..end,
        central: record_start..c.pos,
        offset64,
        data_start,
    };
    Ok((entry, (start, end)))
}

/// APPNOTE 4.3.9: optional signature followed by CRC and two sizes.
/// Some streaming writers use 64-bit sizes even for a small entry.
fn descriptor_len(data: &[u8], crc: u32, compressed: u64, size: u64, wide: bool) -> Result<usize> {
    for skip in [4, 0] {
        if skip == 4 && !data.starts_with(b"PK\x07\x08") {
            continue;
        }
        for big in [wide, !wide] {
            let mut c = Cursor::at(data, skip);
            if c.u32().ok() != Some(crc) {
                continue;
            }
            let mut read_size = || if big { c.u64() } else { c.u32().map(u64::from) };
            if read_size().ok() == Some(compressed) && read_size().ok() == Some(size) {
                return Ok(c.pos);
            }
        }
    }
    Err(Error::corrupt("invalid data descriptor"))
}

/// Reads the local header at `offset`; returns the header offset and the range
/// of the data after it. Sizes in the local header are ignored (bit 3 zeros).
fn locate_data(body: &[u8], offset: u64, compressed_size: u64) -> Result<(usize, usize, usize)> {
    let out_of_range = || Error::corrupt("local header or data is out of range");
    let offset = usize::try_from(offset).map_err(|_| out_of_range())?;
    let mut l = Cursor::at(body, offset);
    if l.u32().map_err(|_| out_of_range())? != LOCAL_SIG {
        return Err(Error::corrupt("bad local header signature"));
    }
    l.take(22).map_err(|_| out_of_range())?;
    let name_len = usize::from(l.u16().map_err(|_| out_of_range())?);
    let extra_len = usize::from(l.u16().map_err(|_| out_of_range())?);
    // offset + 30 <= body.len() here, so this cannot overflow
    l.take(name_len).map_err(|_| out_of_range())?;
    l.take(extra_len).map_err(|_| out_of_range())?;
    let start = l.pos;
    let end = usize::try_from(compressed_size)
        .ok()
        .and_then(|n| start.checked_add(n))
        .filter(|&end| end <= body.len())
        .ok_or_else(out_of_range)?;
    Ok((offset, start, end))
}

/// Locate the ZIP64 field without decoding or rewriting other extra data.
fn zip64_field(extra: &[u8]) -> Option<(usize, &[u8])> {
    let mut c = Cursor::at(extra, 0);
    while c.pos < extra.len() {
        let id = c.u16().ok()?;
        let len = c.u16().ok()?;
        let pos = c.pos;
        let data = c.take(len.into()).ok()?;
        if id == ZIP64_EXTRA_ID {
            return Some((pos, data));
        }
    }
    None
}

fn decode_name(bytes: &[u8], utf8: bool) -> Result<String> {
    if utf8 || bytes.is_ascii() {
        return String::from_utf8(bytes.to_vec())
            .map_err(|_| Error::corrupt("entry name is not valid UTF-8"));
    }
    let name: String = bytes
        .iter()
        .map(|&b| match b {
            0x00..=0x7F => char::from(b),
            _ => CP437_HIGH[usize::from(b - 0x80)],
        })
        .collect();
    // A CP437 byte can grow to 3 UTF-8 bytes; the writer stores names as UTF-8
    // in a 16-bit length field, so a longer name could never be saved.
    if name.len() > 0xFFFF {
        return Err(Error::corrupt(
            "entry name is longer than 65535 bytes as UTF-8",
        ));
    }
    Ok(name)
}

/// IBM code page 437, bytes 0x80..=0xFF (the lower half is ASCII).
#[rustfmt::skip]
const CP437_HIGH: [char; 128] = [
    '\u{00c7}', '\u{00fc}', '\u{00e9}', '\u{00e2}', '\u{00e4}', '\u{00e0}', '\u{00e5}', '\u{00e7}',
    '\u{00ea}', '\u{00eb}', '\u{00e8}', '\u{00ef}', '\u{00ee}', '\u{00ec}', '\u{00c4}', '\u{00c5}',
    '\u{00c9}', '\u{00e6}', '\u{00c6}', '\u{00f4}', '\u{00f6}', '\u{00f2}', '\u{00fb}', '\u{00f9}',
    '\u{00ff}', '\u{00d6}', '\u{00dc}', '\u{00a2}', '\u{00a3}', '\u{00a5}', '\u{20a7}', '\u{0192}',
    '\u{00e1}', '\u{00ed}', '\u{00f3}', '\u{00fa}', '\u{00f1}', '\u{00d1}', '\u{00aa}', '\u{00ba}',
    '\u{00bf}', '\u{2310}', '\u{00ac}', '\u{00bd}', '\u{00bc}', '\u{00a1}', '\u{00ab}', '\u{00bb}',
    '\u{2591}', '\u{2592}', '\u{2593}', '\u{2502}', '\u{2524}', '\u{2561}', '\u{2562}', '\u{2556}',
    '\u{2555}', '\u{2563}', '\u{2551}', '\u{2557}', '\u{255d}', '\u{255c}', '\u{255b}', '\u{2510}',
    '\u{2514}', '\u{2534}', '\u{252c}', '\u{251c}', '\u{2500}', '\u{253c}', '\u{255e}', '\u{255f}',
    '\u{255a}', '\u{2554}', '\u{2569}', '\u{2566}', '\u{2560}', '\u{2550}', '\u{256c}', '\u{2567}',
    '\u{2568}', '\u{2564}', '\u{2565}', '\u{2559}', '\u{2558}', '\u{2552}', '\u{2553}', '\u{256b}',
    '\u{256a}', '\u{2518}', '\u{250c}', '\u{2588}', '\u{2584}', '\u{258c}', '\u{2590}', '\u{2580}',
    '\u{03b1}', '\u{00df}', '\u{0393}', '\u{03c0}', '\u{03a3}', '\u{03c3}', '\u{00b5}', '\u{03c4}',
    '\u{03a6}', '\u{0398}', '\u{03a9}', '\u{03b4}', '\u{221e}', '\u{03c6}', '\u{03b5}', '\u{2229}',
    '\u{2261}', '\u{00b1}', '\u{2265}', '\u{2264}', '\u{2320}', '\u{2321}', '\u{00f7}', '\u{2248}',
    '\u{00b0}', '\u{2219}', '\u{00b7}', '\u{221a}', '\u{207f}', '\u{00b2}', '\u{25a0}', '\u{00a0}',
];
