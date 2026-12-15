//! XML writer.

use super::escape::{escape_attr, escape_text};

/// Builds an XML document in memory.
///
/// Names are written as given (callers pass fixed element and attribute
/// names); attribute values and text are escaped. Text that may contain
/// characters XML cannot carry should go through
/// [`encode_ooxml_x`](super::encode_ooxml_x) first.
#[derive(Debug, Default)]
pub(crate) struct XmlWriter {
    buf: Vec<u8>,
}

impl XmlWriter {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Writes the XML declaration, followed by CRLF as Excel does.
    pub(crate) fn decl(&mut self) {
        self.buf.extend_from_slice(
            b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n",
        );
    }

    /// Writes `<name attr="value" ...>`.
    pub(crate) fn start(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.open(name, attrs);
        self.buf.push(b'>');
    }

    /// Writes `<name attr="value" .../>`.
    pub(crate) fn empty(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.open(name, attrs);
        self.buf.extend_from_slice(b"/>");
    }

    /// Writes `</name>`.
    pub(crate) fn end(&mut self, name: &str) {
        self.buf.extend_from_slice(b"</");
        self.buf.extend_from_slice(name.as_bytes());
        self.buf.push(b'>');
    }

    /// Writes escaped text content.
    pub(crate) fn text(&mut self, s: &str) {
        self.buf.extend_from_slice(escape_text(s).as_bytes());
    }

    /// Writes bytes as they are (already-serialized XML).
    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Returns the bytes written so far.
    pub(crate) fn finish(self) -> Vec<u8> {
        self.buf
    }

    fn open(&mut self, name: &str, attrs: &[(&str, &str)]) {
        self.buf.push(b'<');
        self.buf.extend_from_slice(name.as_bytes());
        for (k, v) in attrs {
            self.buf.push(b' ');
            self.buf.extend_from_slice(k.as_bytes());
            self.buf.extend_from_slice(b"=\"");
            self.buf.extend_from_slice(escape_attr(v).as_bytes());
            self.buf.push(b'"');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_escapes() {
        let mut w = XmlWriter::new();
        w.text("<a & b>");
        assert_eq!(w.finish(), b"&lt;a &amp; b&gt;");
    }

    #[test]
    fn writes_a_document() {
        let mut w = XmlWriter::new();
        w.decl();
        w.start("sst", &[("xmlns", "urn:x"), ("count", "1")]);
        w.start("si", &[]);
        w.start("t", &[("xml:space", "preserve")]);
        w.text(" a & b ");
        w.end("t");
        w.end("si");
        w.empty("x", &[("v", "\"q\" <1>")]);
        w.raw(b"<raw/>");
        w.end("sst");
        let out = String::from_utf8(w.finish()).unwrap();
        assert_eq!(
            out,
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
             <sst xmlns=\"urn:x\" count=\"1\"><si><t xml:space=\"preserve\"> a &amp; b </t></si>\
             <x v=\"&quot;q&quot; &lt;1&gt;\"/><raw/></sst>"
        );
    }

    #[test]
    fn output_is_readable_by_our_reader() {
        use crate::Limits;
        use crate::xml::{Event, XmlReader};
        let mut w = XmlWriter::new();
        w.start("a", &[("k", "v & \"w\"\n")]);
        w.text("x<y");
        w.end("a");
        let bytes = w.finish();
        let mut r = XmlReader::new(&bytes, &Limits::default());
        let Some(Event::Start(t)) = r.next().unwrap() else {
            panic!()
        };
        let (k, v) = t.attrs().next().unwrap().unwrap();
        assert_eq!((k, &*v), (&b"k"[..], "v & \"w\"\n"));
        let Some(Event::Text(text)) = r.next().unwrap() else {
            panic!()
        };
        assert_eq!(crate::xml::unescape_xml(text).unwrap(), "x<y");
    }
}
