//! Streaming XML reader.
//!
//! [`XmlReader`] walks a byte slice and yields [`Event`]s that borrow from it.
//! It checks well-formedness as far as OOXML needs (matching end tags, one
//! root, bounded depth, unique attributes) but does not validate against a
//! schema or resolve namespaces: names are the qualified names as written.

use super::escape::unescape_xml;
use crate::{Error, Limits, Result};
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

/// One step of the document, borrowing from the input.
///
/// Text and CDATA are raw: run [`unescape_xml`] on `Text` to resolve entities.
#[derive(Debug, Clone)]
pub(crate) enum Event<'a> {
    /// `<name ...>`
    Start(Tag<'a>),
    /// `<name .../>`
    Empty(Tag<'a>),
    /// `</name>`: the qualified name. The end tag's byte range is
    /// `position()` before and after the `next()` call that returned it.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "callers track depth; the reader's tests read the name"
        )
    )]
    End(&'a [u8]),
    /// Character data between tags, raw (entities not resolved), never empty.
    /// Outside the root element it is whitespace only.
    Text(&'a [u8]),
    /// The content of `<![CDATA[ ... ]]>`, without the delimiters.
    CData(&'a [u8]),
    /// `<!-- ... -->`
    Comment,
    /// `<?xml ...?>` or `<!DOCTYPE ...>` (skipped; see [`XmlReader`]).
    Decl,
    /// Any other processing instruction.
    Pi,
}

/// A start or empty-element tag.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tag<'a> {
    /// Qualified name as written (`x:sheet`); see [`local_name`].
    pub(crate) name: &'a [u8],
    /// Everything between the name and the closing `>` (or `/>`), unparsed.
    pub(crate) attrs_raw: &'a [u8],
    /// Offset of the opening `<` in the slice given to [`XmlReader::new`].
    pub(crate) start: usize,
    /// Offset just past the closing `>`: `src[start..end]` is the whole tag.
    pub(crate) end: usize,
}

impl<'a> Tag<'a> {
    /// Iterates the attributes as `(qualified name, unescaped value)`.
    ///
    /// Lazy: nothing is parsed or allocated until asked. Duplicate names, a
    /// missing `=` or quote, and `<` in a value are `Corrupt` errors, after
    /// which the iterator ends.
    pub(crate) fn attrs(&self) -> Attrs<'a> {
        Attrs {
            raw: self.attrs_raw,
            pos: 0,
            tag_start: self.start,
            done: false,
            seen: [&[]; INLINE_SEEN],
            seen_len: 0,
            overflow: None,
        }
    }
}

/// An attribute of a tag: its qualified name, the absolute byte range of its
/// raw value (between the quotes) and the quote character.
pub(crate) struct RawAttr<'a> {
    pub(crate) start: usize,
    pub(crate) name: &'a [u8],
    pub(crate) value: Range<usize>,
    pub(crate) quote: u8,
}

/// The attributes of `tag` with raw value positions, after validating them.
pub(crate) fn raw_attrs<'a>(tag: &Tag<'a>) -> Result<Vec<RawAttr<'a>>> {
    for a in tag.attrs() {
        a?;
    }
    let bad = || {
        Error::corrupt(format!(
            "malformed attributes in the tag at byte {}",
            tag.start
        ))
    };
    let raw = tag.attrs_raw;
    let base = tag.start + 1 + tag.name.len();
    let ws = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n');
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while raw.get(i).is_some_and(ws) {
            i += 1;
        }
        if i >= raw.len() {
            return Ok(out);
        }
        let name_start = i;
        while raw.get(i).is_some_and(|b| !ws(b) && *b != b'=') {
            i += 1;
        }
        let name = &raw[name_start..i];
        while raw.get(i).is_some_and(ws) {
            i += 1;
        }
        if raw.get(i) != Some(&b'=') {
            return Err(bad());
        }
        i += 1;
        while raw.get(i).is_some_and(ws) {
            i += 1;
        }
        let quote = match raw.get(i) {
            Some(&q @ (b'"' | b'\'')) => q,
            _ => return Err(bad()),
        };
        let start = i + 1;
        let len = raw
            .get(start..)
            .and_then(|r| r.iter().position(|&b| b == quote))
            .ok_or_else(bad)?;
        out.push(RawAttr {
            start: base + name_start,
            name,
            value: base + start..base + start + len,
            quote,
        });
        i = start + len + 1;
    }
}

/// Attribute names remembered without allocating, for the duplicate check.
const INLINE_SEEN: usize = 8;

/// Iterator returned by [`Tag::attrs`].
#[derive(Debug)]
pub(crate) struct Attrs<'a> {
    raw: &'a [u8],
    pos: usize,
    tag_start: usize,
    done: bool,
    seen: [&'a [u8]; INLINE_SEEN],
    seen_len: usize,
    /// Takes over from `seen` once a tag has many attributes, so a hostile
    /// tag cannot make the duplicate check quadratic.
    overflow: Option<HashSet<&'a [u8]>>,
}

type Attr<'a> = (&'a [u8], Cow<'a, str>);

impl<'a> Attrs<'a> {
    fn err(&self, what: &str) -> Error {
        Error::corrupt(format!("{what} in the tag at byte {}", self.tag_start))
    }

    /// Records `name`; returns whether it was already there.
    fn is_duplicate(&mut self, name: &'a [u8]) -> bool {
        if let Some(set) = &mut self.overflow {
            return !set.insert(name);
        }
        if self.seen[..self.seen_len].contains(&name) {
            return true;
        }
        if self.seen_len < INLINE_SEEN {
            self.seen[self.seen_len] = name;
            self.seen_len += 1;
        } else {
            let mut set: HashSet<&'a [u8]> = self.seen.iter().copied().collect();
            set.insert(name);
            self.overflow = Some(set);
        }
        false
    }

    fn parse_one(&mut self) -> Result<Option<Attr<'a>>> {
        let raw = self.raw;
        let mut i = skip_ws(raw, self.pos);
        if i >= raw.len() {
            return Ok(None);
        }
        if i == self.pos && self.pos > 0 {
            return Err(self.err("missing whitespace between attributes"));
        }
        let name_start = i;
        while i < raw.len() && !is_ws(raw[i]) && raw[i] != b'=' {
            i += 1;
        }
        let name = &raw[name_start..i];
        if !is_valid_name(name) {
            return Err(self.err("invalid attribute name"));
        }
        i = skip_ws(raw, i);
        if raw.get(i) != Some(&b'=') {
            return Err(self.err("attribute without '='"));
        }
        i = skip_ws(raw, i + 1);
        let quote = match raw.get(i) {
            Some(&q @ (b'"' | b'\'')) => q,
            _ => return Err(self.err("attribute value is not quoted")),
        };
        let value_start = i + 1;
        let Some(len) = raw[value_start..].iter().position(|&b| b == quote) else {
            return Err(self.err("unterminated attribute value"));
        };
        let value = &raw[value_start..value_start + len];
        if value.contains(&b'<') {
            return Err(self.err("'<' in an attribute value"));
        }
        self.pos = value_start + len + 1;
        if self.is_duplicate(name) {
            return Err(self.err(&format!(
                "duplicate attribute '{}'",
                String::from_utf8_lossy(name)
            )));
        }
        let value = unescape_xml(value)
            .map_err(|e| e.context(format!("attribute at tag byte {}", self.tag_start)))?;
        Ok(Some((name, value)))
    }
}

impl<'a> Iterator for Attrs<'a> {
    type Item = Result<Attr<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.parse_one() {
            Ok(Some(attr)) => Some(Ok(attr)),
            Ok(None) => {
                self.done = true;
                None
            }
            Err(e) => {
                self.done = true;
                Some(Err(e))
            }
        }
    }
}

/// Streaming reader over a byte slice.
///
/// Input is UTF-8; a leading BOM is skipped (a UTF-16 BOM is `Unsupported`).
/// All offsets (`Tag::start`, `Tag::end`, [`position`](Self::position)) are
/// relative to the slice passed to [`new`](Self::new), BOM included, so they
/// can be used to splice the original bytes. Text is not decoded here; invalid
/// UTF-8 surfaces as `Corrupt` when [`unescape_xml`] runs on it. The XML
/// declaration and a `<!DOCTYPE>` without entity definitions are reported as
/// [`Event::Decl`] and skipped; a DOCTYPE defining entities is `Unsupported`,
/// so entity-expansion attacks cannot occur. After the first error the reader
/// keeps returning errors.
#[derive(Debug)]
pub(crate) struct XmlReader<'a> {
    src: &'a [u8],
    pos: usize,
    max_depth: usize,
    /// Qualified names of the open elements.
    stack: Vec<&'a [u8]>,
    seen_root: bool,
    failed: bool,
}

impl<'a> XmlReader<'a> {
    /// Creates a reader; nesting deeper than `limits.max_xml_depth` fails with
    /// `LimitExceeded("max_xml_depth")`.
    pub(crate) fn new(src: &'a [u8], limits: &Limits) -> Self {
        let bom = if src.starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        XmlReader {
            src,
            pos: bom,
            max_depth: limits.max_xml_depth,
            stack: Vec::new(),
            seen_root: false,
            failed: false,
        }
    }

    /// Offset where the next event begins (just past the previous one). Call
    /// it before and after [`next`](Self::next) to get an event's byte range.
    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// Returns the next event, or `None` at the end of a complete document.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML (the message names the byte offset),
    /// `LimitExceeded` past the depth limit, `Unsupported` for entity
    /// definitions or UTF-16.
    pub(crate) fn next(&mut self) -> Result<Option<Event<'a>>> {
        if self.failed {
            return Err(Error::corrupt("XML reader used after an error"));
        }
        let r = self.next_event();
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    fn next_event(&mut self) -> Result<Option<Event<'a>>> {
        let src = self.src;
        let at = self.pos;
        if at >= src.len() {
            if let Some(open) = self.stack.last() {
                return Err(Error::corrupt(format!(
                    "unclosed element <{}> at end of input (byte {at})",
                    String::from_utf8_lossy(open)
                )));
            }
            if !self.seen_root {
                return Err(Error::corrupt("no root element"));
            }
            return Ok(None);
        }
        if at == 0 && (src.starts_with(&[0xFF, 0xFE]) || src.starts_with(&[0xFE, 0xFF])) {
            return Err(Error::unsupported("UTF-16 XML (only UTF-8 is supported)"));
        }
        if src[at] != b'<' {
            let len = src[at..]
                .iter()
                .position(|&b| b == b'<')
                .unwrap_or(src.len() - at);
            let text = &src[at..at + len];
            if self.stack.is_empty() && !text.iter().all(|&b| is_ws(b)) {
                return Err(Error::corrupt(format!(
                    "text outside the root element at byte {at}"
                )));
            }
            self.pos = at + len;
            return Ok(Some(Event::Text(text)));
        }
        let rest = &src[at..];
        match rest.get(1) {
            Some(b'/') => self.end_tag(at),
            Some(b'?') => self.processing_instruction(at),
            Some(b'!') => {
                if rest.starts_with(b"<!--") {
                    let end = find(rest, 4, b"-->").ok_or_else(|| unterminated("comment", at))?;
                    self.pos = at + end + 3;
                    Ok(Some(Event::Comment))
                } else if rest.starts_with(b"<![CDATA[") {
                    if self.stack.is_empty() {
                        return Err(Error::corrupt(format!(
                            "CDATA outside the root element at byte {at}"
                        )));
                    }
                    let end =
                        find(rest, 9, b"]]>").ok_or_else(|| unterminated("CDATA section", at))?;
                    self.pos = at + end + 3;
                    Ok(Some(Event::CData(&rest[9..end])))
                } else if rest.starts_with(b"<!DOCTYPE") && !self.seen_root {
                    self.pos = skip_doctype(src, at)?;
                    Ok(Some(Event::Decl))
                } else {
                    Err(Error::corrupt(format!("unexpected markup at byte {at}")))
                }
            }
            _ => self.start_tag(at),
        }
    }

    fn start_tag(&mut self, at: usize) -> Result<Option<Event<'a>>> {
        let src = self.src;
        let gt = find_tag_end(src, at + 1)?;
        let mut inner = &src[at + 1..gt];
        let empty = inner.ends_with(b"/");
        if empty {
            inner = &inner[..inner.len() - 1];
        }
        let name_len = inner
            .iter()
            .position(|&b| is_ws(b) || b == b'/')
            .unwrap_or(inner.len());
        let name = &inner[..name_len];
        if !is_valid_name(name) {
            return Err(Error::corrupt(format!("invalid element name at byte {at}")));
        }
        if self.stack.is_empty() {
            if self.seen_root {
                return Err(Error::corrupt(format!(
                    "more than one root element (second at byte {at})"
                )));
            }
            self.seen_root = true;
        }
        let tag = Tag {
            name,
            attrs_raw: &inner[name_len..],
            start: at,
            end: gt + 1,
        };
        self.pos = gt + 1;
        if self.stack.len() >= self.max_depth {
            return Err(Error::limit("max_xml_depth"));
        }
        if empty {
            return Ok(Some(Event::Empty(tag)));
        }
        self.stack.push(name);
        Ok(Some(Event::Start(tag)))
    }

    fn end_tag(&mut self, at: usize) -> Result<Option<Event<'a>>> {
        let src = self.src;
        let gt = src[at..]
            .iter()
            .position(|&b| b == b'>')
            .map(|i| at + i)
            .ok_or_else(|| unterminated("end tag", at))?;
        let mut name = &src[at + 2..gt];
        while let Some((&last, head)) = name.split_last() {
            if !is_ws(last) {
                break;
            }
            name = head;
        }
        let Some(open) = self.stack.pop() else {
            return Err(Error::corrupt(format!("unexpected end tag at byte {at}")));
        };
        if name != open {
            return Err(Error::corrupt(format!(
                "end tag </{}> at byte {at} does not match <{}>",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(open)
            )));
        }
        self.pos = gt + 1;
        Ok(Some(Event::End(name)))
    }

    fn processing_instruction(&mut self, at: usize) -> Result<Option<Event<'a>>> {
        let rest = &self.src[at..];
        let end = find(rest, 2, b"?>").ok_or_else(|| unterminated("processing instruction", at))?;
        let target_len = rest[2..end]
            .iter()
            .position(|&b| is_ws(b))
            .unwrap_or(end - 2);
        self.pos = at + end + 2;
        Ok(Some(if &rest[2..2 + target_len] == b"xml" {
            Event::Decl
        } else {
            Event::Pi
        }))
    }
}

fn unterminated(what: &str, at: usize) -> Error {
    Error::corrupt(format!("unterminated {what} at byte {at}"))
}

/// Offset of the first `needle` in `hay[from..]`, relative to `hay`.
fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| from + i)
}

/// Finds the `>` that ends the tag whose body starts at `from`, ignoring `>`
/// inside quoted attribute values. A `<` anywhere inside the tag is an error.
fn find_tag_end(src: &[u8], from: usize) -> Result<usize> {
    let mut quote = 0u8;
    for (i, &b) in src[from..].iter().enumerate() {
        match b {
            b'<' => {
                return Err(Error::corrupt(format!(
                    "'<' inside a tag at byte {}",
                    from + i
                )));
            }
            b'"' | b'\'' if quote == 0 => quote = b,
            b if b == quote => quote = 0,
            b'>' if quote == 0 => return Ok(from + i),
            _ => {}
        }
    }
    Err(unterminated("tag", from - 1))
}

/// Skips `<!DOCTYPE ...>` starting at `at`; returns the offset past it.
/// An internal subset defining entities is `Unsupported`.
fn skip_doctype(src: &[u8], at: usize) -> Result<usize> {
    let mut i = at + 9;
    let mut quote = 0u8;
    let mut subset = false;
    while i < src.len() {
        let b = src[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = b,
                b'[' => subset = true,
                b']' => subset = false,
                b'>' if !subset => return Ok(i + 1),
                b'<' if subset => {
                    let rest = &src[i..];
                    if rest.starts_with(b"<!--") {
                        let end =
                            find(rest, 4, b"-->").ok_or_else(|| unterminated("comment", i))?;
                        i += end + 3;
                        continue;
                    }
                    if rest.starts_with(b"<!ENTITY") {
                        return Err(Error::unsupported(format!(
                            "entity definition in the DOCTYPE at byte {i}"
                        )));
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    Err(unterminated("DOCTYPE", at))
}

/// The name without its namespace prefix: `x:sheet` becomes `sheet`.
pub(crate) fn local_name(qname: &[u8]) -> &[u8] {
    match qname.iter().rposition(|&b| b == b':') {
        Some(i) => &qname[i + 1..],
        None => qname,
    }
}

/// XML whitespace.
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && is_ws(b[i]) {
        i += 1;
    }
    i
}

/// A name must start like an XML name (letter, `_`, `:` or non-ASCII) and
/// contain no quote, `=`, `&` or other markup characters.
fn is_valid_name(n: &[u8]) -> bool {
    let Some(&first) = n.first() else {
        return false;
    };
    (first.is_ascii_alphabetic() || matches!(first, b'_' | b':') || first >= 0x80)
        && !n.iter().any(|&b| {
            matches!(
                b,
                b'"' | b'\'' | b'=' | b'&' | b'<' | b'>' | b'/' | b'!' | b'?'
            ) || b < 0x20
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorKind, Limits};

    const WORKBOOK: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/><sheet name="A &amp; B" sheetId="2" r:id="rId2"></sheet></sheets><!-- note --><x><![CDATA[<raw>]]></x></workbook>"#;

    fn limits() -> Limits {
        Limits::default()
    }

    fn describe(src: &[u8]) -> crate::Result<Vec<String>> {
        let mut r = XmlReader::new(src, &limits());
        let mut out = Vec::new();
        while let Some(ev) = r.next()? {
            out.push(match ev {
                Event::Start(t) => format!("S:{}", String::from_utf8_lossy(t.name)),
                Event::Empty(t) => format!("Empty:{}", String::from_utf8_lossy(t.name)),
                Event::End(n) => format!("E:{}", String::from_utf8_lossy(n)),
                Event::Text(t) => format!("T:{}", String::from_utf8_lossy(t)),
                Event::CData(t) => format!("C:{}", String::from_utf8_lossy(t)),
                Event::Comment => "Comment".into(),
                Event::Decl => "Decl".into(),
                Event::Pi => "Pi".into(),
            });
        }
        Ok(out)
    }

    fn attrs_of(tag: &Tag<'_>) -> Vec<(String, String)> {
        tag.attrs()
            .map(|a| {
                let (k, v) = a.unwrap();
                (String::from_utf8(k.to_vec()).unwrap(), v.into_owned())
            })
            .collect()
    }

    fn first_tag_attrs(src: &[u8]) -> crate::Result<Vec<(String, String)>> {
        let mut r = XmlReader::new(src, &limits());
        while let Some(ev) = r.next()? {
            if let Event::Start(t) | Event::Empty(t) = ev {
                return t
                    .attrs()
                    .map(|a| {
                        a.map(|(k, v)| (String::from_utf8(k.to_vec()).unwrap(), v.into_owned()))
                    })
                    .collect();
            }
        }
        panic!("no tag");
    }

    fn is_corrupt<T>(r: crate::Result<T>) -> bool {
        matches!(r, Err(ref e) if matches!(e.kind(), ErrorKind::Corrupt(_)))
    }

    #[test]
    fn reads_workbook_xml_events() {
        let got = describe(WORKBOOK).unwrap();
        assert_eq!(
            got,
            [
                "Decl",
                "T:\n",
                "S:workbook",
                "S:sheets",
                "Empty:sheet",
                "S:sheet",
                "E:sheet",
                "E:sheets",
                "Comment",
                "S:x",
                "C:<raw>",
                "E:x",
                "E:workbook",
            ]
        );

        let mut r = XmlReader::new(WORKBOOK, &limits());
        let mut sheets = Vec::new();
        while let Some(ev) = r.next().unwrap() {
            if let Event::Start(t) | Event::Empty(t) = ev
                && t.name == b"sheet"
            {
                sheets.push(attrs_of(&t));
            }
        }
        let kv = |a: &[(&str, &str)]| -> Vec<(String, String)> {
            a.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(
            sheets,
            [
                kv(&[("name", "Sheet1"), ("sheetId", "1"), ("r:id", "rId1")]),
                kv(&[("name", "A & B"), ("sheetId", "2"), ("r:id", "rId2")]),
            ]
        );
    }

    #[test]
    fn attr_values_are_unescaped() {
        let a = first_tag_attrs(br#"<a name="A &amp; B &#x15F;"/>"#).unwrap();
        assert_eq!(a, [("name".to_string(), "A & B ş".to_string())]);
    }

    #[test]
    fn attr_values_without_escapes_borrow() {
        let mut r = XmlReader::new(br#"<a k="plain"/>"#, &limits());
        let Some(Event::Empty(t)) = r.next().unwrap() else {
            panic!()
        };
        let (_, v) = t.attrs().next().unwrap().unwrap();
        assert!(matches!(v, std::borrow::Cow::Borrowed("plain")));
    }

    #[test]
    fn attr_syntax_variants() {
        let a = first_tag_attrs(b"<a  x = '1'\ty=\"it's\"\n z='say \"hi\"' w=\"a>b\" />").unwrap();
        let kv: Vec<(&str, &str)> = a.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            kv,
            [("x", "1"), ("y", "it's"), ("z", "say \"hi\""), ("w", "a>b")]
        );
        assert!(first_tag_attrs(b"<a/>").unwrap().is_empty());
        assert!(first_tag_attrs(b"<a >").unwrap().is_empty());
    }

    #[test]
    fn attr_errors_are_corrupt() {
        for bad in [
            &br#"<a x="1" x="2"/>"#[..],
            br#"<a x="1" y="2" x='3'/>"#,
            br#"<a x="<"/>"#,
            b"<a x=1/>",
            b"<a x/>",
            b"<a x=/>",
            br#"<a x="1"y="2"/>"#,
            br#"<a ="1"/>"#,
            b"<a b\"c\"/>",
            br#"<a x="&bogus;"/>"#,
            br#"<a x="1/>"#,
            br#"<a x="1" ></a ></a>"#,
        ] {
            assert!(
                is_corrupt(first_tag_attrs(bad).and_then(|_| describe(bad))),
                "{:?} should be Corrupt",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn many_attributes_with_a_duplicate_are_caught() {
        let mut s = String::from("<a");
        for i in 0..40 {
            s.push_str(&format!(" k{i}=\"v\""));
        }
        s.push_str("/>");
        assert_eq!(first_tag_attrs(s.as_bytes()).unwrap().len(), 40);
        s.truncate(s.len() - 2);
        s.push_str(" k3=\"v\"");
        s.push_str("/>");
        assert!(is_corrupt(first_tag_attrs(s.as_bytes())));
    }

    #[test]
    fn attrs_iterator_stops_after_an_error() {
        let mut r = XmlReader::new(br#"<a x="1" x="2" y="3"/>"#, &limits());
        let Some(Event::Empty(t)) = r.next().unwrap() else {
            panic!()
        };
        let mut it = t.attrs();
        assert!(it.next().unwrap().is_ok());
        assert!(it.next().unwrap().is_err());
        assert!(it.next().is_none());
    }

    #[test]
    fn position_points_at_tag_start() {
        let src = b"<?xml version=\"1.0\"?>\n<r a=\"1\"><c x=\">\"/><d>t</d></r>";
        let mut r = XmlReader::new(src, &limits());
        let mut seen = Vec::new();
        loop {
            let before = r.position();
            let Some(ev) = r.next().unwrap() else { break };
            let after = r.position();
            match ev {
                Event::Start(t) | Event::Empty(t) => {
                    assert_eq!(src[t.start], b'<');
                    assert_eq!(src[t.end - 1], b'>');
                    assert_eq!((before, after), (t.start, t.end));
                    seen.push(String::from_utf8_lossy(&src[t.start..t.end]).into_owned());
                }
                Event::End(n) => {
                    let text = &src[before..after];
                    assert_eq!(text[0], b'<');
                    assert_eq!(text[1], b'/');
                    assert_eq!(
                        text,
                        format!("</{}>", String::from_utf8_lossy(n)).as_bytes()
                    );
                    seen.push(String::from_utf8_lossy(text).into_owned());
                }
                _ => {}
            }
        }
        assert_eq!(r.position(), src.len());
        assert_eq!(seen, ["<r a=\"1\">", "<c x=\">\"/>", "<d>", "</d>", "</r>"]);
    }

    #[test]
    fn bom_is_skipped_and_offsets_stay_relative_to_the_input() {
        let mut src = vec![0xEF, 0xBB, 0xBF];
        src.extend_from_slice(b"<a><b/></a>");
        let mut r = XmlReader::new(&src, &limits());
        assert_eq!(r.position(), 3);
        let Some(Event::Start(t)) = r.next().unwrap() else {
            panic!()
        };
        assert_eq!((t.start, t.end), (3, 6));
        assert_eq!(src[t.start], b'<');
    }

    #[test]
    fn utf16_input_is_unsupported() {
        let mut r = XmlReader::new(b"\xFF\xFE<\0a\0/\0>\0", &limits());
        let e = r.next().unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::Unsupported(_)));
    }

    #[test]
    fn rejects_excess_depth() {
        let l = Limits {
            max_xml_depth: 256,
            ..Limits::default()
        };
        let mut s = String::new();
        for _ in 0..300 {
            s.push_str("<a>");
        }
        let mut r = XmlReader::new(s.as_bytes(), &l);
        let err = loop {
            match r.next() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("expected an error"),
                Err(e) => break e,
            }
        };
        assert!(matches!(
            err.kind(),
            ErrorKind::LimitExceeded("max_xml_depth")
        ));
    }

    #[test]
    fn depth_exactly_at_the_limit_is_fine() {
        let l = Limits {
            max_xml_depth: 5,
            ..Limits::default()
        };
        let ok = "<a><a><a><a><a/></a></a></a></a>";
        let mut r = XmlReader::new(ok.as_bytes(), &l);
        while r.next().unwrap().is_some() {}
        let deep = "<a><a><a><a><a><a></a></a></a></a></a></a>";
        let mut r = XmlReader::new(deep.as_bytes(), &l);
        let err = loop {
            match r.next() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("expected an error"),
                Err(e) => break e,
            }
        };
        assert!(matches!(
            err.kind(),
            ErrorKind::LimitExceeded("max_xml_depth")
        ));
    }

    #[test]
    fn rejects_unclosed_tag() {
        assert!(is_corrupt(describe(b"<a><b></b>")));
        assert!(is_corrupt(describe(b"<a")));
        assert!(is_corrupt(describe(b"<a x=\"1\"")));
        assert!(is_corrupt(describe(b"<a><!-- never closed")));
        assert!(is_corrupt(describe(b"<a><![CDATA[ never")));
        assert!(is_corrupt(describe(b"<?xml version=\"1.0\"")));
        assert!(is_corrupt(describe(b"<a></a")));
        assert!(is_corrupt(describe(b"")));
        assert!(is_corrupt(describe(b"<?xml version=\"1.0\"?>")));
    }

    #[test]
    fn rejects_mismatched_end() {
        assert!(is_corrupt(describe(b"<a><b></a></b>")));
        assert!(is_corrupt(describe(b"<a></b>")));
        assert!(is_corrupt(describe(b"<a:x></x>")));
        assert!(is_corrupt(describe(b"</a>")));
        assert!(is_corrupt(describe(b"<a></a></a>")));
        let msg = describe(b"<a></b>").unwrap_err().to_string();
        assert!(msg.contains("byte 3"), "{msg}");
    }

    #[test]
    fn end_tag_may_have_trailing_whitespace() {
        assert_eq!(describe(b"<a></a \n>").unwrap(), ["S:a", "E:a"]);
    }

    #[test]
    fn rejects_content_outside_the_root() {
        assert!(is_corrupt(describe(b"junk<a/>")));
        assert!(is_corrupt(describe(b"<a/>junk")));
        assert!(is_corrupt(describe(b"<a/><b/>")));
        assert!(is_corrupt(describe(b"<a></a><a></a>")));
        assert!(is_corrupt(describe(b"<![CDATA[x]]><a/>")));
        assert_eq!(
            describe(b" \r\n<a/>\n\t").unwrap(),
            ["T: \r\n", "Empty:a", "T:\n\t"]
        );
    }

    #[test]
    fn rejects_bad_markup() {
        for bad in [
            &b"<>"[..],
            b"< a/>",
            b"<1a/>",
            b"<a<b>/>",
            b"<a>x<</a>",
            b"<a><!bogus></a>",
            b"<a><!doctype x></a>",
            b"<a><!DOCTYPE a></a>",
        ] {
            assert!(
                is_corrupt(describe(bad)),
                "{:?} should be Corrupt",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn text_comment_cdata_and_pi() {
        assert_eq!(
            describe(b"<a>x &amp; y<!-- c --><?pi data?><![CDATA[<z>&]]>tail</a>").unwrap(),
            [
                "S:a",
                "T:x &amp; y",
                "Comment",
                "Pi",
                "C:<z>&",
                "T:tail",
                "E:a"
            ]
        );
        assert_eq!(
            describe(b"<?xml version=\"1.0\"?><?xml-stylesheet href=\"a\"?><a/>").unwrap(),
            ["Decl", "Pi", "Empty:a"]
        );
        assert_eq!(
            describe(b"<a><![CDATA[]]></a>").unwrap(),
            ["S:a", "C:", "E:a"]
        );
    }

    #[test]
    fn doctype_without_entities_is_skipped() {
        let got = describe(b"<!DOCTYPE a SYSTEM \"a>b.dtd\"><a/>").unwrap();
        assert_eq!(got, ["Decl", "Empty:a"]);
        let got = describe(
            b"<!DOCTYPE a [ <!ELEMENT a (#PCDATA)> <!-- <!ENTITY x \"y\"> --> <!ATTLIST a b CDATA \"]>\"> ]><a/>",
        )
        .unwrap();
        assert_eq!(got, ["Decl", "Empty:a"]);
    }

    #[test]
    fn doctype_with_entity_is_unsupported() {
        let bombs: [&[u8]; 2] = [
            b"<!DOCTYPE a [<!ENTITY x \"y\">]><a>&x;</a>",
            b"<!DOCTYPE lolz [<!ENTITY lol \"lol\"><!ENTITY lol2 \"&lol;&lol;\">]><lolz>&lol2;</lolz>",
        ];
        for bomb in bombs {
            let e = describe(bomb).unwrap_err();
            assert!(matches!(e.kind(), ErrorKind::Unsupported(_)), "{e}");
        }
        assert!(is_corrupt(describe(b"<!DOCTYPE a [ <!ELEMENT a ANY>")));
        assert!(is_corrupt(describe(b"<!DOCTYPE a")));
    }

    #[test]
    fn reader_is_unusable_after_an_error() {
        let mut r = XmlReader::new(b"<a></b>", &limits());
        assert!(r.next().unwrap().is_some());
        assert!(r.next().is_err());
        assert!(r.next().is_err());
    }

    #[test]
    fn local_name_drops_the_prefix() {
        assert_eq!(local_name(b"x:sheet"), b"sheet");
        assert_eq!(local_name(b"sheet"), b"sheet");
        assert_eq!(local_name(b"a:b:c"), b"c");
        assert_eq!(local_name(b""), b"");
        assert_eq!(local_name(b"a:"), b"");
    }

    #[test]
    fn prefixed_names_are_reported_qualified() {
        assert_eq!(
            describe(b"<x:a><x:b/></x:a>").unwrap(),
            ["S:x:a", "Empty:x:b", "E:x:a"]
        );
    }

    /// Small deterministic generator, so the fuzz run needs no dependency.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[test]
    fn mutated_input_never_panics() {
        const INTERESTING: &[u8] = b"<>/\"'&;=!?-[] \n\x00\xFF:#x";
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let (mut ok, mut failed) = (0, 0);
        for _ in 0..1000 {
            let mut doc = WORKBOOK.to_vec();
            for _ in 0..1 + rng.below(4) {
                if doc.is_empty() {
                    break;
                }
                let at = rng.below(doc.len());
                match rng.below(5) {
                    0 => doc[at] = rng.next() as u8,
                    1 => doc[at] = INTERESTING[rng.below(INTERESTING.len())],
                    2 => {
                        let n = 1 + rng.below(8);
                        doc.drain(at..(at + n).min(doc.len()));
                    }
                    3 => {
                        let b = INTERESTING[rng.below(INTERESTING.len())];
                        doc.insert(at, b);
                    }
                    _ => doc.truncate(at),
                }
            }
            let l = Limits {
                max_xml_depth: 8,
                ..Limits::default()
            };
            let mut r = XmlReader::new(&doc, &l);
            let mut steps = 0;
            let outcome = loop {
                steps += 1;
                assert!(steps <= doc.len() + 2, "reader must make progress");
                match r.next() {
                    Ok(Some(Event::Start(t) | Event::Empty(t))) => {
                        for a in t.attrs() {
                            if a.is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Some(Event::Text(t))) => {
                        let _ = crate::xml::unescape_xml(t);
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break true,
                    Err(_) => break false,
                }
            };
            if outcome {
                ok += 1;
            } else {
                failed += 1;
            }
        }
        assert!(ok > 0 && failed > 0, "ok={ok} failed={failed}");
    }
}
