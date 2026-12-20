//! OPC package layer: parts, relationships, content types, atomic save.
//!
//! Part names are handled in normalized form: no leading `/`, forward
//! slashes. Lookups compare ASCII-case-insensitively (the OPC rule); the
//! spelling found in the archive is kept when saving. Untouched parts are
//! written back with their original compressed bytes.

mod content_types;
mod rels;

// `Relationship` is built by callers (Task 10) and tests.
pub use rels::{Relationship, Relationships};

use crate::codec::deflate::Level;
use crate::xml::{Event, Tag, XmlReader, XmlWriter, local_name};
use crate::zip::{Entry, ZipArchive, ZipWriter};
use crate::{Error, Limits, Result};
use content_types::ContentTypes;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

const CONTENT_TYPES_NAME: &str = "[Content_Types].xml";
const CONTENT_TYPES_KEY: &str = "[content_types].xml";
/// Longest entry name a zip archive can store.
const MAX_NAME_LEN: usize = 0xFFFF;

#[derive(Debug, Clone)]
enum PartData {
    /// Still in the source archive; copied raw on save.
    Untouched(Entry),
    Modified(Arc<Vec<u8>>),
}

#[derive(Debug, Clone)]
struct Part {
    /// Name as spelled in the archive (or by the caller, for new parts).
    name: String,
    data: PartData,
}

/// An OPC package (the zip container of an `.xlsx`/`.xlsm`): its parts,
/// content types and relationships.
#[derive(Debug, Clone)]
pub struct Package {
    limits: Limits,
    archive: Option<Arc<ZipArchive>>,
    /// Parts in archive order, new ones appended; `None` once removed.
    parts: Vec<Option<Part>>,
    /// Lower-cased normalized name to index in `parts`.
    index: HashMap<String, usize>,
    content_types: ContentTypes,
    /// The original `[Content_Types].xml` entry, copied raw while unchanged.
    ct_entry: Option<Entry>,
    ct_dirty: bool,
}

/// Lookup key of a part name: no leading `/`, `\` as `/`, ASCII lower case.
fn key(name: &str) -> String {
    name.trim_start_matches('/')
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn part_context(name: &str) -> String {
    format!("part '{name}'")
}

/// Collects a tag's attributes, validating all of them.
fn attr_map(tag: &Tag<'_>) -> Result<Vec<(String, String)>> {
    tag.attrs()
        .map(|a| a.map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), v.into_owned())))
        .collect()
}

/// Patch an OPC list in document order. Keep the root, unknown children,
/// whitespace and every unchanged record verbatim. The workbook only
/// removes records and appends new ones.
fn patch_list<T: Eq + std::hash::Hash>(
    src: &[u8],
    limits: &Limits,
    old: &[T],
    new: &[T],
    known: &[&[u8]],
    emit: impl Fn(&mut XmlWriter, &str, &T),
) -> Result<Vec<u8>> {
    let mut reader = XmlReader::new(src, limits);
    let mut w = XmlWriter::new();
    let mut depth = 0usize;
    let mut prefix = String::new();
    let mut copied = 0;
    let positions: HashMap<_, _> = new.iter().enumerate().map(|(i, item)| (item, i)).collect();
    let mut next = 0;
    let mut previous = old.iter();
    let mut removing = false;
    loop {
        let before = reader.position();
        let Some(event) = reader.next()? else { break };
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let empty = matches!(event, Event::Empty(_));
                let local = local_name(tag.name);
                if depth == 0 {
                    let root = std::str::from_utf8(tag.name)
                        .map_err(|_| Error::corrupt("invalid OPC root name"))?;
                    prefix = root[..root.len() - local.len()].to_owned();
                    if empty {
                        w.raw(&src[..tag.end - 2]);
                        w.raw(b">");
                        for item in &new[next..] {
                            emit(&mut w, &prefix, item);
                        }
                        next = new.len();
                        w.end(root);
                        copied = tag.end;
                    }
                } else if depth == 1 && known.contains(&local) {
                    let item = previous
                        .next()
                        .ok_or_else(|| Error::corrupt("unexpected OPC record"))?;
                    if new.get(next) == Some(item) {
                        next += 1;
                    } else if let Some(&i) = positions.get(item).filter(|&&i| i >= next) {
                        // New or replaced records precede this unchanged one.
                        w.raw(&src[copied..tag.start]);
                        copied = tag.start;
                        for inserted in &new[next..i] {
                            emit(&mut w, &prefix, inserted);
                        }
                        next = i + 1;
                    } else {
                        w.raw(&src[copied..tag.start]);
                        copied = tag.end;
                        removing = !empty;
                    }
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 1 && removing {
                    copied = reader.position();
                    removing = false;
                } else if depth == 0 {
                    w.raw(&src[copied..before]);
                    copied = before;
                    for item in &new[next..] {
                        emit(&mut w, &prefix, item);
                    }
                    next = new.len();
                }
            }
            _ => {}
        }
    }
    if previous.next().is_some() || next != new.len() {
        return Err(Error::corrupt("incomplete OPC list"));
    }
    w.raw(&src[copied..]);
    Ok(w.finish())
}

/// Checks a caller-supplied part name and returns it normalized.
fn validate_name(name: &str) -> Result<&str> {
    let n = name.strip_prefix('/').unwrap_or(name);
    let bad = |why: &str| {
        Err(Error::invalid_input(format!(
            "part name '{name:.80}': {why}"
        )))
    };
    if n.is_empty() {
        return bad("empty");
    }
    if n.len() > MAX_NAME_LEN {
        return bad("longer than 65535 bytes");
    }
    if n.contains('\\') {
        return bad("contains '\\'");
    }
    if n.split('/').any(|s| s.is_empty() || s == "." || s == "..") {
        return bad("empty, '.' or '..' segment");
    }
    if n.eq_ignore_ascii_case(CONTENT_TYPES_NAME) {
        return bad("reserved for the content type table");
    }
    Ok(n)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// How many taken temp names [`write_temp`] skips before giving up.
const TEMP_ATTEMPTS: u32 = 100;

/// Writes `bytes` to a new temp file in `dir` and syncs it. Names that
/// exist already are skipped, never opened; only a file this call created
/// is removed when writing it fails. On Unix the temp file is created with
/// the permission bits of `like` when that file exists, so replacing a
/// private file never makes it readable by others, not even briefly.
fn write_temp(dir: &Path, bytes: &[u8], like: &Path) -> std::io::Result<PathBuf> {
    #[cfg(not(unix))]
    let _ = like;
    let mut last = None;
    for _ in 0..TEMP_ATTEMPTS {
        let tmp = dir.join(format!(
            ".~xlsx-intact-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        let mode = std::fs::metadata(like).ok().map(|m| {
            use std::os::unix::fs::PermissionsExt;
            m.permissions().mode() & 0o777
        });
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        let mut file = match options.open(&tmp) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        };
        // The umask may have cleared bits the original had; set them exactly.
        #[cfg(unix)]
        let fixed = match mode {
            Some(mode) => {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(mode))
            }
            None => Ok(()),
        };
        #[cfg(not(unix))]
        let fixed: std::io::Result<()> = Ok(());
        let written = fixed
            .and_then(|()| file.write_all(bytes))
            .and_then(|()| file.sync_all());
        drop(file);
        return match written {
            Ok(()) => Ok(tmp),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        };
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temp file name")))
}

/// Maps an I/O error on `path` to `Locked` when another program holds it.
///
/// Windows only: `ERROR_SHARING_VIOLATION` (32) and `ERROR_LOCK_VIOLATION`
/// (33) always; `ERROR_ACCESS_DENIED` (5) only when `access_denied_is_lock`,
/// which [`Package::save`] sets when its temp file was written in the same
/// folder (so the folder is writable) and the target is an existing file
/// that is not read-only: a replace refused then almost always means the
/// file is open elsewhere.
fn io_error(e: std::io::Error, path: &Path, access_denied_is_lock: bool) -> Error {
    if cfg!(windows) {
        match e.raw_os_error() {
            Some(32 | 33) => return Error::locked(path),
            Some(5) if access_denied_is_lock => return Error::locked(path),
            _ => {}
        }
    }
    Error::from(e).context(format!("file '{}'", path.display()))
}

impl Package {
    /// Reads and parses the package at `path`.
    ///
    /// # Errors
    ///
    /// `Locked` when another program holds the file (Windows), `Io` for other
    /// read failures, and the errors of [`from_bytes`](Self::from_bytes).
    pub fn open(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let path = path.as_ref();
        let in_file = || format!("file '{}'", path.display());
        // A file larger than everything it may unpack to cannot be within
        // the limits; refuse it before reading it into memory.
        let len = std::fs::metadata(path)
            .map_err(|e| io_error(e, path, false))?
            .len();
        if len > limits.max_total_uncompressed {
            return Err(Error::limit("max_total_uncompressed").context(in_file()));
        }
        let bytes = std::fs::read(path).map_err(|e| io_error(e, path, false))?;
        Self::from_bytes(bytes, limits).map_err(|e| e.context(format!("file '{}'", path.display())))
    }

    /// Parses a package held in memory.
    ///
    /// # Errors
    ///
    /// `Corrupt` for a damaged archive, a missing or malformed
    /// `[Content_Types].xml`, or two parts whose names differ only in case;
    /// `LimitExceeded` past `limits`.
    pub fn from_bytes(bytes: Vec<u8>, limits: Limits) -> Result<Self> {
        let archive = ZipArchive::parse(bytes, &limits)?;
        let mut parts = Vec::with_capacity(archive.entries().len());
        let mut index = HashMap::with_capacity(archive.entries().len());
        let mut ct_entry: Option<Entry> = None;
        for e in archive.entries() {
            let k = key(&e.name);
            if k == CONTENT_TYPES_KEY {
                if ct_entry.is_some() {
                    return Err(
                        Error::corrupt("two content type parts").context(part_context(&e.name))
                    );
                }
                ct_entry = Some(e.clone());
                continue;
            }
            if index.insert(k, parts.len()).is_some() {
                return Err(
                    Error::corrupt("part name used twice (OPC names ignore case)")
                        .context(part_context(&e.name)),
                );
            }
            parts.push(Some(Part {
                name: e.name.clone(),
                data: PartData::Untouched(e.clone()),
            }));
        }
        let ct_entry = ct_entry.ok_or_else(|| {
            Error::corrupt("missing content type part").context(part_context(CONTENT_TYPES_NAME))
        })?;
        let content_types = archive
            .read(&ct_entry)
            .and_then(|data| ContentTypes::parse(&data, &limits))
            .map_err(|e| e.context(part_context(&ct_entry.name)))?;
        Ok(Package {
            limits,
            archive: Some(Arc::new(archive)),
            parts,
            index,
            content_types,
            ct_entry: Some(ct_entry),
            ct_dirty: false,
        })
    }

    /// An empty package whose content type table has only the `rels` and
    /// `xml` Defaults.
    pub fn new_empty() -> Self {
        let mut content_types = ContentTypes::default();
        content_types.add_default("rels", rels::CONTENT_TYPE);
        content_types.add_default("xml", "application/xml");
        Package {
            limits: Limits::default(),
            archive: None,
            parts: Vec::new(),
            index: HashMap::new(),
            content_types,
            ct_entry: None,
            ct_dirty: true,
        }
    }

    fn slot(&self, name: &str) -> Option<&Part> {
        let i = *self.index.get(&key(name))?;
        self.parts.get(i)?.as_ref()
    }

    /// The uncompressed bytes of a part, `None` if there is no such part.
    /// `[Content_Types].xml` is served too (as it would be saved).
    ///
    /// # Errors
    ///
    /// `Corrupt` or `Unsupported` (encrypted, unknown compression) when an
    /// untouched part cannot be read; the context names the part.
    pub fn part(&self, name: &str) -> Result<Option<Cow<'_, [u8]>>> {
        if key(name) == CONTENT_TYPES_KEY {
            return Ok(Some(Cow::Owned(self.content_types_bytes()?)));
        }
        let Some(part) = self.slot(name) else {
            return Ok(None);
        };
        match &part.data {
            PartData::Modified(d) => Ok(Some(Cow::Borrowed(d))),
            PartData::Untouched(e) => self
                .read_entry(e)
                .map(|d| Some(Cow::Owned(d)))
                .map_err(|err| err.context(part_context(&part.name))),
        }
    }

    fn archive(&self) -> Result<&ZipArchive> {
        // Untouched entries only exist when there is an archive.
        self.archive
            .as_deref()
            .ok_or_else(|| Error::corrupt("untouched part without a source archive"))
    }

    fn read_entry(&self, e: &Entry) -> Result<Vec<u8>> {
        self.archive()?.read(e)
    }

    fn content_types_bytes(&self) -> Result<Vec<u8>> {
        match (&self.ct_entry, self.ct_dirty) {
            (Some(e), false) => self.read_entry(e),
            (Some(e), true) => self.content_types.patch(&self.read_entry(e)?, &self.limits),
            (None, _) => Ok(self.content_types.to_xml()),
        }
    }

    /// Replaces or adds a part. An existing part (found ignoring case) keeps
    /// its name's spelling and position; a new part is appended.
    ///
    /// `content_type`: `Some` makes the part resolve to that type, adding or
    /// updating an Override unless the extension's Default already gives it;
    /// `None` keeps whatever type the name resolves to now.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for an empty name, one over 65 535 bytes, with `\` or an
    /// empty, `.` or `..` segment, for `[Content_Types].xml`, and when
    /// `content_type` is `None` but the name resolves to no type. Nothing
    /// changes on error.
    pub fn set_part(
        &mut self,
        name: &str,
        data: Vec<u8>,
        content_type: Option<&str>,
    ) -> Result<()> {
        let n = validate_name(name)?;
        let existing = self.index.get(&key(n)).copied();
        let stored_name = match existing.and_then(|i| self.parts[i].as_ref()) {
            Some(p) => p.name.clone(),
            None => n.to_owned(),
        };
        match content_type {
            Some(ct) => {
                if self.content_types.set_override(&stored_name, ct) {
                    self.ct_dirty = true;
                }
            }
            None if self.content_types.lookup(&stored_name).is_none() => {
                return Err(Error::invalid_input(format!(
                    "part name '{n:.80}': no content type (give one, or add a Default for its extension)"
                )));
            }
            None => {}
        }
        let data = PartData::Modified(Arc::new(data));
        match existing {
            Some(i) => {
                self.parts[i] = Some(Part {
                    name: stored_name,
                    data,
                })
            }
            None => {
                self.index.insert(key(n), self.parts.len());
                self.parts.push(Some(Part {
                    name: stored_name,
                    data,
                }));
            }
        }
        Ok(())
    }

    /// Removes a part, its Override and its own relationship part
    /// (`dir/_rels/name.rels`). Relationships of other parts that point at it
    /// are left alone: updating them is the caller's job. Unknown names and
    /// `[Content_Types].xml` are ignored.
    pub fn remove_part(&mut self, name: &str) {
        let n = name.trim_start_matches('/').replace('\\', "/");
        if key(&n) == CONTENT_TYPES_KEY {
            return;
        }
        let own_rels = rels::rels_part_name(&n);
        self.remove_one(&n);
        self.remove_one(&own_rels);
    }

    fn remove_one(&mut self, name: &str) {
        if let Some(i) = self.index.remove(&key(name)) {
            self.parts[i] = None;
        }
        if self.content_types.remove_override(name) {
            self.ct_dirty = true;
        }
    }

    /// Part names in save order, as spelled in the archive (without
    /// `[Content_Types].xml`).
    pub fn part_names(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().flatten().map(|p| p.name.as_str())
    }

    /// The content type of a part name: its Override, else the Default for its
    /// extension. The name need not exist.
    pub fn content_type(&self, name: &str) -> Option<&str> {
        self.content_types.lookup(name.trim_start_matches('/'))
    }

    /// The relationships of `source` (`""` or `"/"` for the package itself).
    /// A missing relationship part yields an empty set.
    ///
    /// # Errors
    ///
    /// A malformed or unreadable relationship part; the context names it.
    pub fn rels(&self, source: &str) -> Result<Relationships> {
        let name = rels::rels_part_name(source.trim_start_matches('/'));
        match self.part(&name)? {
            None => Ok(Relationships::default()),
            Some(data) => Relationships::parse(&data, &self.limits)
                .map_err(|e| e.context(part_context(&name))),
        }
    }

    /// Replaces the relationships of `source` (`""` or `"/"` for the package).
    /// Nothing is marked changed when `rels` equals what is stored. Adds the
    /// `rels` Default to the content types if the part would have no type.
    pub fn set_rels(&mut self, source: &str, rels: &Relationships) -> Result<()> {
        let name = rels::rels_part_name(source.trim_start_matches('/'));
        let bytes = match self.part(&name)? {
            Some(src) => rels.patch(&src, &self.limits)?,
            None => Some(rels.to_xml()),
        };
        let Some(bytes) = bytes else { return Ok(()) };
        validate_name(&name)?;
        if self.content_types.lookup(&name).is_none() {
            self.content_types.add_default("rels", rels::CONTENT_TYPE);
            self.ct_dirty = true;
        }
        self.set_part(&name, bytes, None)
    }

    /// Resolves a relationship target of `source` to a part name: absolute
    /// targets (`/x`) from the package root, relative ones from the source's
    /// folder; `.` and `..` are applied (`..` stops at the root) and `%XX`
    /// escapes of ASCII characters other than `/` are decoded. External
    /// targets are not part names: check [`Relationship::external`] first.
    pub fn resolve_target(&self, source: &str, target: &str) -> String {
        rels::resolve(source, target)
    }

    /// Internal targets must fit in a ZIP entry name after resolution.
    pub(crate) fn checked_target(&self, source: &str, target: &str) -> Result<String> {
        // Even a fully percent-encoded name needs at most three bytes per
        // output byte. Bound the input before allocating path segments.
        if target.len() > 3 * MAX_NAME_LEN {
            return Err(Error::limit("ZIP entry name length"));
        }
        let part = self.resolve_target(source, target);
        if part.len() > MAX_NAME_LEN {
            return Err(Error::limit("ZIP entry name length"));
        }
        Ok(part)
    }

    /// The stored spelling also gives a single key for all aliases of a part.
    pub(crate) fn stored_name(&self, part: &str) -> Option<&str> {
        self.slot(part).map(|p| p.name.as_str())
    }

    /// Check all remaining internal references before deleting cache parts.
    pub(crate) fn check_unreferenced(&self, targets: &HashSet<String>) -> Result<()> {
        for name in self.part_names() {
            let lower = key(name);
            let Some(stem) = lower.strip_suffix(".rels") else {
                continue;
            };
            let Some((folder, file)) = stem.rsplit_once('/') else {
                continue;
            };
            if folder.rsplit('/').next() != Some("_rels") {
                continue;
            }
            let source = match folder.rsplit_once('/') {
                Some((dir, _)) => format!("{dir}/{file}"),
                None => file.to_owned(),
            };
            for rel in self.rels(&source)?.items {
                if !rel.external
                    && targets.contains(&key(&self.checked_target(&source, &rel.target)?))
                {
                    return Err(
                        Error::corrupt("part is still referenced").context(part_context(name))
                    );
                }
            }
        }
        Ok(())
    }

    /// Saves atomically: writes a temp file in the target's folder, syncs it,
    /// then replaces the target. On error the target is unchanged and the
    /// temp file is removed.
    ///
    /// # Errors
    ///
    /// `Locked(path)` when another program holds the target (Windows; see
    /// the access-denied heuristic on `io_error`), `Io` otherwise.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let bytes = self.to_bytes()?;
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        let tmp = write_temp(dir, &bytes, path).map_err(|e| io_error(e, path, false))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            // The temp file is ours: we created it.
            let _ = std::fs::remove_file(&tmp);
            let read_only = std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly());
            if read_only && e.kind() == std::io::ErrorKind::PermissionDenied {
                return Error::from(std::io::Error::new(
                    e.kind(),
                    format!("the file is read-only ({e})"),
                ))
                .context(format!("file '{}'", path.display()));
            }
            io_error(e, path, path.is_file() && !read_only)
        })
    }

    /// Include generated relationship and content-type parts in the final
    /// budget without inflating any untouched entries.
    pub(crate) fn check_output_limits(&self) -> Result<()> {
        if self.index.len() >= self.limits.max_parts {
            return Err(Error::limit("max_parts"));
        }
        let content_size = match (&self.ct_entry, self.ct_dirty) {
            (Some(e), false) => e.uncompressed_size,
            _ => self.content_types_bytes()?.len() as u64,
        };
        let mut total = 0u64;
        for size in std::iter::once(content_size).chain(self.parts.iter().flatten().map(|part| {
            match &part.data {
                PartData::Untouched(entry) => entry.uncompressed_size,
                PartData::Modified(bytes) => bytes.len() as u64,
            }
        })) {
            if size > self.limits.max_part_size {
                return Err(Error::limit("max_part_size"));
            }
            total = total
                .checked_add(size)
                .filter(|&n| n <= self.limits.max_total_uncompressed)
                .ok_or_else(|| Error::limit("max_total_uncompressed"))?;
        }
        Ok(())
    }

    /// Serializes the package: original entry order, `[Content_Types].xml`
    /// first, new parts last. Untouched parts (and the content type table and
    /// relationship parts, unless changed) keep their compressed bytes.
    ///
    /// # Errors
    ///
    /// An unreadable record or content type table, or a 32-bit entry
    /// offset that would need to be widened to ZIP64.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut w = ZipWriter::new();
        if let Some(archive) = &self.archive {
            if !self.ct_dirty
                && self.parts.iter().all(|p| {
                    matches!(
                        p,
                        Some(Part {
                            data: PartData::Untouched(_),
                            ..
                        })
                    )
                })
            {
                return Ok(archive.bytes().to_vec());
            }
            w.preserve_comment(archive)?;
        }
        match (&self.ct_entry, self.ct_dirty) {
            (Some(e), false) => w.add_raw(e, self.archive()?)?,
            (e, _) => {
                let name = e.as_ref().map_or(CONTENT_TYPES_NAME, |e| e.name.as_str());
                w.add(name, &self.content_types_bytes()?, Level::Default);
            }
        }
        for part in self.parts.iter().flatten() {
            match &part.data {
                PartData::Untouched(e) => w.add_raw(e, self.archive()?)?,
                PartData::Modified(d) => w.add(&part.name, d, Level::Default),
            }
        }
        Ok(w.finish())
    }
}

#[cfg(test)]
mod tests;
