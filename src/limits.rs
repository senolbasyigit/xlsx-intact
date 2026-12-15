//! Size and depth bounds applied to untrusted input.

/// Bounds that every parser enforces so a hostile file cannot exhaust memory.
///
/// Exceeding a parser bound yields [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded)
/// naming the field. The table header search ends with `NotFound` instead.
///
/// Non-exhaustive: later versions may add bounds. Start from the defaults
/// and change what you need:
///
/// ```
/// use xlsx_intact::{Limits, Workbook};
///
/// let mut limits = Limits::default();
/// limits.max_parts = 500;
/// limits.max_part_size = 64 * 1024 * 1024;
/// let bytes = Workbook::new().to_bytes()?;
/// let wb = Workbook::from_bytes_with(bytes, limits)?;
/// # let _ = wb;
/// # Ok::<(), xlsx_intact::Error>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Largest uncompressed size of a single part, in bytes (default 512 MiB).
    pub max_part_size: u64,
    /// Largest number of entries in the zip archive (default 10 000).
    pub max_parts: usize,
    /// Largest number of sheet declarations in a workbook (default 10 000).
    pub max_sheets: usize,
    /// Number of rows from the top searched by [`Worksheet::find_table`](crate::Worksheet::find_table)
    /// (default 200). Blank rows count.
    pub max_table_header_rows: usize,
    /// Largest number of relationships per source part (default 100 000).
    pub max_relationships: usize,
    /// Deepest XML element nesting (default 256).
    pub max_xml_depth: usize,
    /// Largest total uncompressed size of all parts, in bytes (default 4 GiB).
    pub max_total_uncompressed: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_part_size: 512 * 1024 * 1024,
            max_parts: 10_000,
            max_sheets: 10_000,
            max_table_header_rows: 200,
            max_relationships: 100_000,
            max_xml_depth: 256,
            max_total_uncompressed: 4 * 1024 * 1024 * 1024,
        }
    }
}

/// Bounds what reading copies. A small file can name one long text from many
/// places; without a bound the copies add up to gigabytes.
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn new(limits: &Limits) -> Self {
        Budget(limits.max_part_size)
    }

    /// Takes `bytes` from the budget.
    pub(crate) fn take(&mut self, bytes: usize) -> crate::Result<()> {
        let left = u64::try_from(bytes)
            .ok()
            .and_then(|b| self.0.checked_sub(b));
        self.0 = left.ok_or_else(|| crate::Error::limit("max_part_size"))?;
        Ok(())
    }

    pub(crate) fn copy(&mut self, s: &str) -> crate::Result<String> {
        self.take(s.len())?;
        Ok(s.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_spec() {
        let l = Limits::default();
        assert_eq!(l.max_part_size, 512 * 1024 * 1024);
        assert_eq!(l.max_parts, 10_000);
        assert_eq!(l.max_xml_depth, 256);
        assert_eq!(l.max_total_uncompressed, 4 * 1024 * 1024 * 1024);
    }
}
