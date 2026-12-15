//! The shared string table (`xl/sharedStrings.xml`, ECMA-376 Part 1 §18.4).

use crate::xml::{
    Event, XmlReader, XmlWriter, decode_ooxml_x, encode_ooxml_x, local_name, unescape_xml,
};
use crate::{Error, Limits, Result};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone)]
struct Counter {
    unique: bool,
    start: usize,
    value: Range<usize>,
}

/// The workbook's shared strings: cells of type `s` hold an index into it.
///
/// Parsed entries are kept as their original `<si>` bytes, so rich text,
/// phonetic runs and anything else inside an entry survive [`to_xml`]
/// unchanged; only entries added by [`intern`] are generated.
///
/// [`to_xml`]: Self::to_xml
/// [`intern`]: Self::intern
#[derive(Debug, Clone)]
pub(crate) struct SharedStrings {
    /// Plain text of every entry: parsed ones first, then interned ones.
    items: Vec<String>,
    /// Number of entries that came from the parsed part.
    parsed: usize,
    /// Source bytes and insertion point just after the last original entry.
    source: Arc<Vec<u8>>,
    insert: usize,
    counters: Vec<Counter>,
    prefix: String,
    original_count: Option<u32>,
    delta: i64,
    /// Entry count and reference delta at the last successful save.
    saved: (usize, i64),
    /// Text → index, for plain entries only (first one wins). Rich entries
    /// are never reused: their formatting would leak into the new cell.
    lookup: HashMap<String, usize>,
}

/// Where the parser is inside the current `<si>`.
#[derive(Default)]
struct Entry {
    text: String,
    /// Raw text of the `<t>` being read, before `_xHHHH_` decoding.
    t: String,
    rich: bool,
}

impl SharedStrings {
    /// An empty table, for a workbook without a shared strings part.
    pub(crate) fn empty() -> Self {
        SharedStrings {
            items: Vec::new(),
            parsed: 0,
            source: Arc::default(),
            insert: 0,
            counters: Vec::new(),
            prefix: String::new(),
            original_count: Some(0),
            delta: 0,
            saved: (0, 0),
            lookup: HashMap::new(),
        }
    }

    /// Parses the part. Rich-text runs (`<r><t>`) are concatenated, phonetic
    /// runs (`<rPh>`) and properties are skipped, `_xHHHH_` escapes decoded.
    ///
    /// # Errors
    ///
    /// `Corrupt` for malformed XML or a root other than `sst`;
    /// `LimitExceeded` past `limits.max_xml_depth`. The caller adds the part
    /// name as context.
    pub(crate) fn parse(xml: &[u8], limits: &Limits) -> Result<Self> {
        let mut r = XmlReader::new(xml, limits);
        let mut s = SharedStrings::empty();
        s.original_count = None;
        s.source = Arc::new(xml.to_vec());
        // Local names of the open elements; [0] is the root.
        let mut stack: Vec<&[u8]> = Vec::new();
        let mut entry: Option<Entry> = None;
        while let Some(ev) = r.next()? {
            match ev {
                Event::Start(tag) | Event::Empty(tag) => {
                    let empty = matches!(ev, Event::Empty(_));
                    let name = local_name(tag.name);
                    if !stack.is_empty() {
                        for a in tag.attrs() {
                            a?;
                        }
                    }
                    match stack.len() {
                        0 => {
                            s.read_root(&tag, name)?;
                            s.insert = tag.end;
                            if empty {
                                let mut expanded = xml[..tag.end - 2].to_vec();
                                expanded.extend_from_slice(b">");
                                s.insert = expanded.len();
                                expanded.extend_from_slice(b"</");
                                expanded.extend_from_slice(tag.name);
                                expanded.push(b'>');
                                expanded.extend_from_slice(&xml[tag.end..]);
                                s.source = Arc::new(expanded);
                            }
                        }
                        1 if name == b"si" => entry = Some(Entry::default()),
                        2 if name == b"r" => {
                            if let Some(e) = entry.as_mut() {
                                e.rich = true;
                            }
                        }
                        _ => {}
                    }
                    stack.push(name);
                    if empty {
                        s.close(&mut stack, &mut entry, tag.end);
                    }
                }
                Event::End(_) => s.close(&mut stack, &mut entry, r.position()),
                Event::Text(raw) => {
                    if let Some(e) = entry.as_mut().filter(|_| in_text(&stack)) {
                        e.t.push_str(&unescape_xml(raw)?);
                    }
                }
                Event::CData(raw) => {
                    if let Some(e) = entry.as_mut().filter(|_| in_text(&stack)) {
                        let text = std::str::from_utf8(raw)
                            .map_err(|_| Error::corrupt("CDATA is not valid UTF-8"))?;
                        e.t.push_str(text);
                    }
                }
                Event::Comment | Event::Decl | Event::Pi => {}
            }
        }
        if s.insert == 0 {
            return Err(Error::corrupt("shared strings part has no root element"));
        }
        s.parsed = s.items.len();
        s.mark_saved();
        Ok(s)
    }

    fn read_root(&mut self, tag: &crate::xml::Tag<'_>, name: &[u8]) -> Result<()> {
        if name != b"sst" {
            return Err(Error::corrupt(format!(
                "shared strings root is <{}>, expected <sst>",
                String::from_utf8_lossy(&tag.name[..tag.name.len().min(64)])
            )));
        }
        self.prefix =
            String::from_utf8_lossy(&tag.name[..tag.name.len() - name.len()]).into_owned();
        for a in crate::xml::raw_attrs(tag)? {
            if matches!(a.name, b"count" | b"uniqueCount") {
                if a.name == b"count" {
                    self.original_count = unescape_xml(&self.source[a.value.clone()])?
                        .trim()
                        .parse()
                        .ok();
                }
                self.counters.push(Counter {
                    unique: a.name == b"uniqueCount",
                    start: a.start,
                    value: a.value,
                });
            }
        }
        Ok(())
    }

    fn close(&mut self, stack: &mut Vec<&[u8]>, entry: &mut Option<Entry>, end: usize) {
        let at_text = in_text(stack);
        stack.pop();
        if stack.len() == 1 {
            if let Some(e) = entry.take() {
                self.insert = end;
                if !e.rich {
                    self.lookup
                        .entry(e.text.clone())
                        .or_insert(self.items.len());
                }
                self.items.push(e.text);
            }
        } else if let Some(e) = entry.as_mut().filter(|_| at_text) {
            let t = std::mem::take(&mut e.t);
            e.text.push_str(&decode_ooxml_x(&t));
        }
    }

    pub(crate) fn remove_reference(&mut self) {
        self.delta = self.delta.saturating_sub(1);
    }

    /// The text of entry `i`, or `None` past the end.
    pub(crate) fn get(&self, i: usize) -> Option<&str> {
        self.items.get(i).map(String::as_str)
    }

    /// Returns the index of `s`, appending a plain entry when no plain entry
    /// with that text exists yet. Each call counts as one more reference in
    /// the written `count`.
    pub(crate) fn intern(&mut self, s: &str) -> usize {
        self.delta = self.delta.saturating_add(1);
        if let Some(&i) = self.lookup.get(s) {
            return i;
        }
        let i = self.items.len();
        self.items.push(s.to_owned());
        self.lookup.insert(s.to_owned(), i);
        i
    }

    /// A reused index or a removed reference may change only the count.
    pub(crate) fn is_dirty(&self) -> bool {
        self.items.len() != self.saved.0
            || (self.delta != self.saved.1 && (!self.counters.is_empty() || self.source.is_empty()))
    }

    pub(crate) fn mark_saved(&mut self) {
        self.saved = (self.items.len(), self.delta);
    }

    /// Splice new entries into the source. Omit both optional counters if
    /// the original total is unknown or the new total is out of range.
    pub(crate) fn to_xml(&self) -> Vec<u8> {
        let count = self
            .original_count
            .and_then(|n| i64::from(n).checked_add(self.delta))
            .and_then(|n| u32::try_from(n).ok());
        let unique = self.items.len().to_string();
        let p = &self.prefix;
        let (si, t) = (format!("{p}si"), format!("{p}t"));
        let mut w = XmlWriter::new();
        if self.source.is_empty() {
            w.decl();
            let mut attrs = vec![(
                "xmlns",
                "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
            )];
            let count = count.map(|n| n.to_string());
            if let Some(n) = count.as_deref() {
                attrs.push(("count", n));
                attrs.push(("uniqueCount", &unique));
            }
            w.start("sst", &attrs);
        } else {
            let mut pos = 0;
            for a in &self.counters {
                if let Some(n) = count {
                    w.raw(&self.source[pos..a.value.start]);
                    if a.unique {
                        w.raw(unique.as_bytes());
                    } else {
                        w.raw(n.to_string().as_bytes());
                    }
                    pos = a.value.end;
                } else {
                    w.raw(&self.source[pos..a.start]);
                    pos = a.value.end + 1;
                }
            }
            w.raw(&self.source[pos..self.insert]);
        }
        for s in &self.items[self.parsed..] {
            w.start(&si, &[]);
            let edge_space =
                |c: Option<char>| c.is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'));
            if edge_space(s.chars().next()) || edge_space(s.chars().last()) {
                w.start(&t, &[("xml:space", "preserve")]);
            } else {
                w.start(&t, &[]);
            }
            w.text(&encode_ooxml_x(s));
            w.end(&t);
            w.end(&si);
        }
        if self.source.is_empty() {
            w.end("sst");
        } else {
            w.raw(&self.source[self.insert..]);
        }
        w.finish()
    }
}

/// Whether text at this point belongs to the entry: `si/t` or `si/r/t`.
fn in_text(stack: &[&[u8]]) -> bool {
    matches!(stack, [_, b"si", b"t"] | [_, b"si", b"r", b"t"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture_part;

    const NS: &str = r#"xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main""#;

    fn sst(items: &str) -> Vec<u8> {
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><sst {NS} count="9" uniqueCount="2">{items}</sst>"#)
            .into_bytes()
    }

    const RICH: &str =
        r#"<si><r><t>Ah</t></r><r><t xml:space="preserve">met </t></r><rPh><t>x</t></rPh></si>"#;

    #[test]
    fn rich_text_runs_concatenate() {
        let s = SharedStrings::parse(&sst(RICH), &Limits::default()).unwrap();
        assert_eq!(s.get(0), Some("Ahmet "));
        assert_eq!(s.get(1), None);
    }

    #[test]
    fn x_escape_is_decoded() {
        let s =
            SharedStrings::parse(&sst("<si><t>a_x000D_b</t></si>"), &Limits::default()).unwrap();
        assert_eq!(s.get(0), Some("a\rb"));
    }

    #[test]
    fn entities_cdata_and_phonetic_props() {
        let xml = sst(
            "<si><t>a&amp;<![CDATA[<b>]]></t><phoneticPr fontId=\"1\"/></si><si/><si><t/></si>",
        );
        let s = SharedStrings::parse(&xml, &Limits::default()).unwrap();
        assert_eq!(s.get(0), Some("a&<b>"));
        assert_eq!(s.get(1), Some(""));
        assert_eq!(s.get(2), Some(""));
    }

    #[test]
    fn intern_reuses_index() {
        let mut s = SharedStrings::parse(
            &sst(&format!("<si><t>a</t></si><si><t>b</t></si>{RICH}")),
            &Limits::default(),
        )
        .unwrap();
        assert!(!s.is_dirty());
        assert_eq!(s.intern("b"), 1);
        assert!(s.is_dirty()); // count changed, even though the index was reused
        s.remove_reference();
        assert!(!s.is_dirty());
        assert_eq!(s.intern("c"), 3);
        assert_eq!(s.intern("c"), 3);
        assert_eq!(s.get(3), Some("c"));
        // Rich entries are never reused, even when their text matches.
        assert_eq!(s.intern("Ahmet "), 4);
        assert!(s.is_dirty());
    }

    #[test]
    fn untouched_rich_entries_survive_to_xml() {
        let src = sst(&format!("{RICH}<si><t>b</t></si>"));
        let mut s = SharedStrings::parse(&src, &Limits::default()).unwrap();
        assert_eq!(s.intern("new"), 2);
        let out = s.to_xml();
        let text = String::from_utf8(out.clone()).unwrap();
        let pos_rich = text.find(RICH).expect("rich entry kept verbatim");
        let pos_b = text.find("<si><t>b</t></si>").unwrap();
        assert!(pos_rich < pos_b);
        assert!(text.contains(r#"uniqueCount="3""#), "{text}");
        // count: original 9 + one intern call.
        assert!(text.contains(r#"count="10""#), "{text}");
        let again = SharedStrings::parse(&out, &Limits::default()).unwrap();
        assert_eq!(again.get(0), Some("Ahmet "));
        assert_eq!(again.get(1), Some("b"));
        assert_eq!(again.get(2), Some("new"));
    }

    #[test]
    fn new_entries_are_escaped_and_preserve_space() {
        let mut s = SharedStrings::parse(&sst(""), &Limits::default()).unwrap();
        let tricky = " a<b>&\"c\r_x000D_ ";
        assert_eq!(s.intern(tricky), 0);
        let out = s.to_xml();
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains(r#"xml:space="preserve""#), "{text}");
        let again = SharedStrings::parse(&out, &Limits::default()).unwrap();
        assert_eq!(again.get(0), Some(tricky));
        // A new reference and a new entry.
        assert!(
            text.contains(r#"count="10""#) && text.contains(r#"uniqueCount="1""#),
            "{text}"
        );
    }

    #[test]
    fn prefixed_root_keeps_its_namespace() {
        let xml = br#"<x:sst xmlns:x="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><x:si><x:t>a</x:t></x:si></x:sst>"#;
        let mut s = SharedStrings::parse(xml, &Limits::default()).unwrap();
        assert_eq!(s.get(0), Some("a"));
        s.intern("b");
        let out = String::from_utf8(s.to_xml()).unwrap();
        assert!(out.contains("<x:si><x:t>b</x:t></x:si></x:sst>"), "{out}");
        let again = SharedStrings::parse(out.as_bytes(), &Limits::default()).unwrap();
        assert_eq!(again.get(1), Some("b"));
    }

    #[test]
    fn parses_fixture() {
        let xml = fixture_part("styled.xlsx", "xl/sharedStrings.xml");
        let s = SharedStrings::parse(&xml, &Limits::default()).unwrap();
        assert_eq!(s.get(0), Some("Bold"));
        assert_eq!(s.get(3), Some("Yes"));
    }

    #[test]
    fn rejects_wrong_root() {
        assert!(SharedStrings::parse(b"<styleSheet/>", &Limits::default()).is_err());
        assert!(SharedStrings::parse(b"", &Limits::default()).is_err());
    }

    #[test]
    fn malformed_input_never_panics() {
        let mut xml = fixture_part("basic.xlsx", "xl/sharedStrings.xml");
        xml.extend_from_slice(RICH.as_bytes()); // trailing garbage after the root
        let full = sst(&format!("{RICH}<si><t>x_x0041_</t></si>"));
        for src in [&xml, &full] {
            for cut in 0..src.len() {
                if let Ok(mut s) = SharedStrings::parse(&src[..cut], &Limits::default()) {
                    s.intern("z");
                    let _ = SharedStrings::parse(&s.to_xml(), &Limits::default());
                }
            }
        }
    }
}
