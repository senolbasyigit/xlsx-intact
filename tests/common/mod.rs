//! Helpers shared by the integration tests: fixture paths, temporary
//! folders and a minimal zip reader that exposes each entry's raw
//! (still compressed) bytes, so tests can check what was copied verbatim.

#![allow(dead_code)] // each test crate uses a different subset

use std::path::{Path, PathBuf};

pub mod gallery;
pub const FIXTURES: [&str; 5] = [
    "basic.xlsx",
    "styled.xlsx",
    "macro.xlsm",
    "chart.xlsx",
    "rich.xlsx",
];

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

pub fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// A folder under the system temp directory, removed on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "xlsx-intact-it-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    pub fn path(&self, file: &str) -> PathBuf {
        self.0.join(file)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// One zip entry as stored.
#[derive(Debug)]
pub struct RawEntry {
    pub name: String,
    pub method: u16,
    pub crc32: u32,
    /// The compressed bytes, exactly as in the file.
    pub raw: Vec<u8>,
}

impl RawEntry {
    /// The uncompressed content.
    pub fn data(&self) -> Vec<u8> {
        match self.method {
            0 => self.raw.clone(),
            8 => miniz_oxide::inflate::decompress_to_vec(&self.raw).unwrap(),
            m => panic!("method {m}"),
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The entries of a (non-zip64) archive, in central-directory order.
pub fn entries(zip: &[u8]) -> Vec<RawEntry> {
    let eocd = (0..=zip.len() - 22)
        .rev()
        .find(|&i| u32_at(zip, i) == 0x0605_4b50)
        .expect("end of central directory");
    let count = u16_at(zip, eocd + 10) as usize;
    let mut at = u32_at(zip, eocd + 16) as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        assert_eq!(u32_at(zip, at), 0x0201_4b50);
        let method = u16_at(zip, at + 10);
        let crc32 = u32_at(zip, at + 16);
        let size = u32_at(zip, at + 20) as usize;
        let n = u16_at(zip, at + 28) as usize;
        let x = u16_at(zip, at + 30) as usize;
        let c = u16_at(zip, at + 32) as usize;
        let local = u32_at(zip, at + 42) as usize;
        let name = String::from_utf8(zip[at + 46..at + 46 + n].to_vec()).unwrap();
        let data = local + 30 + u16_at(zip, local + 26) as usize + u16_at(zip, local + 28) as usize;
        out.push(RawEntry {
            name,
            method,
            crc32,
            raw: zip[data..data + size].to_vec(),
        });
        at += 46 + n + x + c;
    }
    out
}

/// The uncompressed content of entry `name`, if present.
pub fn part(zip: &[u8], name: &str) -> Option<Vec<u8>> {
    entries(zip)
        .into_iter()
        .find(|e| e.name == name)
        .map(|e| e.data())
}

pub fn part_text(zip: &[u8], name: &str) -> String {
    String::from_utf8(part(zip, name).unwrap_or_else(|| panic!("no part {name}"))).unwrap()
}

/// Names of the entries whose raw bytes differ between `a` and `b`, plus
/// those present in only one of them.
pub fn changed_entries(a: &[u8], b: &[u8]) -> Vec<String> {
    let (ea, eb) = (entries(a), entries(b));
    let mut out = Vec::new();
    for x in &ea {
        match eb.iter().find(|y| y.name == x.name) {
            Some(y) if y.raw == x.raw && y.crc32 == x.crc32 && y.method == x.method => {}
            _ => out.push(x.name.clone()),
        }
    }
    for y in &eb {
        if !ea.iter().any(|x| x.name == y.name) {
            out.push(y.name.clone());
        }
    }
    out.sort();
    out
}
