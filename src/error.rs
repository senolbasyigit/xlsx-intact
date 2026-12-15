//! Error type shared by the whole crate.

use std::fmt;
use std::path::PathBuf;

/// Result alias used throughout the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// What went wrong, without the location information.
#[derive(Debug)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The file is damaged or violates the format.
    Corrupt(String),
    /// A [`Limits`](crate::Limits) bound was exceeded; carries the limit's name.
    LimitExceeded(&'static str),
    /// A valid but unsupported feature.
    Unsupported(String),
    /// A named part, sheet or cell does not exist.
    NotFound(String),
    /// The caller passed an invalid argument.
    InvalidInput(String),
    /// An operating-system I/O failure.
    Io(std::io::Error),
    /// The file is held open by another program (for example Excel).
    Locked(PathBuf),
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Corrupt(m) => write!(f, "corrupt data: {m}"),
            ErrorKind::LimitExceeded(name) => write!(f, "limit exceeded: {name}"),
            ErrorKind::Unsupported(m) => write!(f, "unsupported: {m}"),
            ErrorKind::NotFound(m) => write!(f, "not found: {m}"),
            ErrorKind::InvalidInput(m) => write!(f, "invalid input: {m}"),
            ErrorKind::Io(e) => write!(f, "I/O error: {e}"),
            ErrorKind::Locked(p) => write!(f, "file is locked: {}", p.display()),
        }
    }
}

/// An error with the location (part, sheet, cell) it happened at.
///
/// `Display` prints the context from the outermost to the innermost frame,
/// separated by `" > "`, then the kind: `Sheet 'Personel' > cell C7: corrupt data: ...`.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    /// Innermost frame first; [`Error::context`] pushes outer frames at the end.
    context: Vec<String>,
}

impl Error {
    /// Creates an error of the given kind with no context.
    pub(crate) fn new(kind: ErrorKind) -> Self {
        Error {
            kind,
            context: Vec::new(),
        }
    }

    pub(crate) fn corrupt(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Corrupt(msg.into()))
    }

    pub(crate) fn limit(name: &'static str) -> Self {
        Self::new(ErrorKind::LimitExceeded(name))
    }

    pub(crate) fn unsupported(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::Unsupported(msg.into()))
    }

    pub(crate) fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound(msg.into()))
    }

    pub(crate) fn invalid_input(msg: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidInput(msg.into()))
    }

    pub(crate) fn locked(path: impl Into<PathBuf>) -> Self {
        Self::new(ErrorKind::Locked(path.into()))
    }

    /// What went wrong.
    pub fn kind(&self) -> &ErrorKind {
        &self.kind
    }

    /// Wraps the error in an outer location frame such as `"Sheet 'Personel'"`.
    /// Later calls are more outer than earlier ones.
    #[must_use]
    pub fn context(mut self, c: impl Into<String>) -> Self {
        self.context.push(c.into());
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut frames = self.context.iter().rev();
        if let Some(outer) = frames.next() {
            write!(f, "{outer}")?;
            for frame in frames {
                write!(f, " > {frame}")?;
            }
            f.write_str(": ")?;
        }
        write!(f, "{}", self.kind)
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            ErrorKind::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::new(ErrorKind::Io(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn display_orders_context_outside_in() {
        let e = Error::corrupt("bad shared string index")
            .context("cell C7")
            .context("Sheet 'Personel'");
        assert_eq!(
            e.to_string(),
            "Sheet 'Personel' > cell C7: corrupt data: bad shared string index"
        );
    }

    #[test]
    fn display_without_context_is_kind_message() {
        let e = Error::limit("max_part_size");
        assert_eq!(e.to_string(), "limit exceeded: max_part_size");
        assert!(matches!(
            e.kind(),
            ErrorKind::LimitExceeded("max_part_size")
        ));
    }

    #[test]
    fn constructors_pick_the_right_kind() {
        assert!(matches!(
            Error::unsupported("x").kind(),
            ErrorKind::Unsupported(_)
        ));
        assert!(matches!(
            Error::not_found("x").kind(),
            ErrorKind::NotFound(_)
        ));
        assert!(matches!(
            Error::invalid_input("x").kind(),
            ErrorKind::InvalidInput(_)
        ));
        assert!(matches!(
            Error::locked("a.xlsx").kind(),
            ErrorKind::Locked(_)
        ));
    }

    #[test]
    fn io_error_converts_and_is_the_source() {
        let io = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");
        let e: Error = io.into();
        assert!(matches!(e.kind(), ErrorKind::Io(_)));
        assert!(e.source().is_some());
        assert!(e.to_string().contains("denied"));
        assert!(Error::corrupt("x").source().is_none());
    }
}
