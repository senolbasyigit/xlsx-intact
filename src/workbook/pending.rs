//! Auxiliary parts participate in the same transaction as the cell edits.
use super::{Package, Workbook};
use crate::{Error, Result};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

#[derive(Default)]
pub(super) struct Pending {
    pub(super) rels: BTreeMap<String, crate::package::Relationships>,
    pub(super) tables: BTreeMap<(usize, u32), (crate::CellRef, crate::CellRef)>,
    pub(super) theme: Option<(String, Option<String>)>,
    parts: BTreeMap<String, (Vec<u8>, &'static str)>,
}
impl Pending {
    pub(super) fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }
    pub(super) fn apply(&self, pkg: &mut Package) -> Result<()> {
        for (path, (bytes, ct)) in &self.parts {
            let new = pkg.stored_name(path).is_none();
            pkg.set_part(path, bytes.clone(), new.then_some(ct))?;
        }
        for (path, rels) in &self.rels {
            pkg.set_rels(path, rels)?;
        }
        Ok(())
    }
    pub(super) fn put(&mut self, path: String, bytes: Vec<u8>, ct: &'static str) {
        self.parts.insert(path, (bytes, ct));
    }
    pub(super) fn is_table(&self, p: &str) -> bool {
        self.parts
            .get(p)
            .is_some_and(|(_, ct)| *ct == super::list_objects::CT)
    }
    pub(super) fn paths(&self) -> impl Iterator<Item = &str> {
        self.parts.keys().map(String::as_str)
    }
}
impl Workbook {
    pub(super) fn current_part(&self, name: &str) -> Result<Cow<'_, [u8]>> {
        if let Some((data, _)) = self.pending.parts.get(name) {
            return Ok(Cow::Borrowed(data));
        }
        self.pkg
            .part(name)?
            .ok_or_else(|| Error::corrupt(format!("missing part '{name:.100}'")))
    }
    pub(super) fn check_part_size(&self, path: &str, bytes: usize) -> Result<()> {
        if bytes as u64 > self.limits.max_part_size {
            return Err(Error::limit("max_part_size"));
        }
        let mut count = self.pkg.part_names().count();
        let mut size = bytes as u64;
        for (p, (b, _)) in &self.pending.parts {
            if p != path {
                size = size.saturating_add(b.len() as u64);
                count += usize::from(self.pkg.stored_name(p).is_none());
            }
        }
        count += usize::from(self.pkg.stored_name(path).is_none());
        if count > self.limits.max_parts {
            return Err(Error::limit("max_parts"));
        }
        if size > self.limits.max_total_uncompressed {
            return Err(Error::limit("max_total_uncompressed"));
        }
        Ok(())
    }
    /// Reserve even the missing targets of dangling links. Creating a part
    /// must never silently attach it to some other feature of this book.
    pub(super) fn allocate_part(
        &self,
        source: &str,
        stem: &str,
        ext: &str,
    ) -> Result<(String, String)> {
        let mut taken: HashSet<_> = self
            .pkg
            .part_names()
            .chain(self.pending.paths())
            .map(str::to_ascii_lowercase)
            .collect();
        let mut budget = crate::limits::Budget::new(&self.limits);
        for name in self.pkg.part_names() {
            let Some(base) = name.strip_suffix(".rels") else {
                continue;
            };
            let Some((dir, file)) = base.rsplit_once('/') else {
                continue;
            };
            if dir.rsplit('/').next() != Some("_rels") {
                continue;
            }
            let src = match dir.rsplit_once('/') {
                Some((d, _)) => format!("{d}/{file}"),
                None => file.into(),
            };
            for r in self.pkg.rels(&src)?.items {
                if !r.external {
                    let t = self.pkg.checked_target(&src, &r.target)?;
                    budget.take(t.len())?;
                    taken.insert(t.to_ascii_lowercase());
                }
            }
        }
        for n in 1..=taken.len() + 1 {
            let target = format!("{stem}{n}{ext}");
            let path = self.pkg.checked_target(source, &target)?;
            if !taken.contains(&path.to_ascii_lowercase()) {
                return Ok((path, target));
            }
        }
        Err(Error::limit("max_parts"))
    }
    pub(super) fn shell_view(&self, i: usize) -> Result<Cow<'_, super::Shell>> {
        if let Some(s) = &self.shells[i] {
            return Ok(Cow::Borrowed(s));
        }
        Ok(Cow::Owned(super::Shell::parse(
            &self.sheet_xml(i)?,
            self.pkg.rels(self.worksheet_part(i)?)?,
            &self.limits,
        )?))
    }
}
