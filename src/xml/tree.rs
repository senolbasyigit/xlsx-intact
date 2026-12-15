//! A small element tree for parts and fragments that are edited as a whole
//! (sheet-level elements, comments, defined names), and byte splices on it.
//!
//! Every element knows its byte range in the source, so an edit replaces
//! only what it changes and everything else stays as it was written.

use super::{Event, Tag, XmlReader, escape_attr, local_name, raw_attrs, unescape_xml};
use crate::{Error, Limits, Result};

/// An element with its attributes, children and direct text.
#[derive(Debug, Clone)]
pub(crate) struct Elem {
    /// Qualified name as written.
    pub(crate) name: String,
    /// Qualified names and unescaped values.
    pub(crate) attrs: Vec<(String, String)>,
    pub(crate) children: Vec<Elem>,
    /// The element's own text and CDATA, unescaped and joined.
    pub(crate) text: String,
    /// Offset of the opening `<`.
    pub(crate) start: usize,
    /// Just past the start tag.
    pub(crate) open_end: usize,
    /// Offset of the end tag (`open_end` for an empty element).
    pub(crate) close_start: usize,
    /// Just past the element.
    pub(crate) end: usize,
    pub(crate) empty: bool,
}

impl Elem {
    fn from_tag(tag: &Tag<'_>, empty: bool) -> Result<Self> {
        let mut attrs = Vec::new();
        for a in tag.attrs() {
            let (k, v) = a?;
            attrs.push((String::from_utf8_lossy(k).into_owned(), v.into_owned()));
        }
        Ok(Elem {
            name: String::from_utf8_lossy(tag.name).into_owned(),
            attrs,
            children: Vec::new(),
            text: String::new(),
            start: tag.start,
            open_end: tag.end,
            close_start: tag.end,
            end: tag.end,
            empty,
        })
    }

    /// Parses a document, or a fragment with one root element.
    pub(crate) fn parse(xml: &[u8], limits: &Limits) -> Result<Self> {
        let mut r = XmlReader::new(xml, limits);
        let mut open: Vec<Elem> = Vec::new();
        loop {
            let before = r.position();
            let Some(ev) = r.next()? else {
                return Err(Error::corrupt("no root element"));
            };
            let done = match ev {
                Event::Start(tag) => {
                    open.push(Self::from_tag(&tag, false)?);
                    continue;
                }
                Event::Empty(tag) => Self::from_tag(&tag, true)?,
                Event::End(_) => {
                    let mut e = open
                        .pop()
                        .ok_or_else(|| Error::corrupt("unbalanced end tag"))?;
                    e.close_start = before;
                    e.end = r.position();
                    e
                }
                Event::Text(t) => {
                    if let Some(e) = open.last_mut() {
                        e.text.push_str(&unescape_xml(t)?);
                    }
                    continue;
                }
                Event::CData(t) => {
                    if let Some(e) = open.last_mut() {
                        e.text.push_str(&String::from_utf8_lossy(t));
                    }
                    continue;
                }
                _ => continue,
            };
            match open.last_mut() {
                Some(parent) => parent.children.push(done),
                None => {
                    // Reports anything malformed after the root.
                    while r.next()?.is_some() {}
                    return Ok(done);
                }
            }
        }
    }

    pub(crate) fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    /// The namespace prefix as written, including the colon, or empty.
    pub(crate) fn prefix(&self) -> &str {
        &self.name[..self.name.len() - self.local().len()]
    }

    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// An XML boolean attribute; `None` if absent or unreadable.
    pub(crate) fn flag(&self, name: &str) -> Option<bool> {
        match self.attr(name)?.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        }
    }

    pub(crate) fn num<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.attr(name)?.trim().parse().ok()
    }

    pub(crate) fn child(&self, local: &str) -> Option<&Elem> {
        self.children.iter().find(|c| c.local() == local)
    }

    pub(crate) fn all<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a Elem> {
        self.children.iter().filter(move |c| c.local() == local)
    }

    /// The text of this element and everything in it, in document order.
    /// (Mixed content is not expected: own text comes first.)
    pub(crate) fn deep_text(&self) -> String {
        let mut out = self.text.clone();
        for c in &self.children {
            out.push_str(&c.deep_text());
        }
        out
    }
}

/// `src` with the byte range `from..to` replaced.
pub(crate) fn splice(src: &[u8], from: usize, to: usize, with: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + with.len());
    out.extend_from_slice(src.get(..from).unwrap_or_default());
    out.extend_from_slice(with);
    out.extend_from_slice(src.get(to..).unwrap_or_default());
    out
}

/// `src` without the given elements of it.
pub(crate) fn without(src: &[u8], doomed: &[&Elem]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    let mut pos = 0;
    for e in doomed {
        out.extend_from_slice(src.get(pos..e.start).unwrap_or_default());
        pos = e.end;
    }
    out.extend_from_slice(src.get(pos..).unwrap_or_default());
    out
}

/// `src` with `xml` inserted as a child of `parent`: before the first child
/// that `is_after` accepts, else at the end.
pub(crate) fn insert_child(
    src: &[u8],
    parent: &Elem,
    xml: &[u8],
    is_after: impl Fn(&str) -> bool,
) -> Vec<u8> {
    if parent.empty {
        let mut b = src
            .get(parent.start..parent.end)
            .unwrap_or_default()
            .to_vec();
        b.truncate(b.len().saturating_sub(2));
        b.push(b'>');
        b.extend_from_slice(xml);
        b.extend_from_slice(format!("</{}>", parent.name).as_bytes());
        return splice(src, parent.start, parent.end, &b);
    }
    let at = parent
        .children
        .iter()
        .find(|c| is_after(c.local()))
        .map_or(parent.close_start, |c| c.start);
    splice(src, at, at, xml)
}

/// `src` with attributes of the start tag at offset `at` set (`Some`) or
/// removed (`None`). Other attributes keep their bytes; values are replaced
/// in place; new attributes follow the last one.
///
/// # Errors
///
/// `Corrupt` when there is no well-formed start tag at `at`.
pub(crate) fn set_attrs(
    src: &[u8],
    at: usize,
    sets: &[(&str, Option<String>)],
    limits: &Limits,
) -> Result<Vec<u8>> {
    let slice = src.get(at..).unwrap_or_default();
    let mut r = XmlReader::new(slice, limits);
    let (tag, empty) = match r.next()? {
        Some(Event::Start(t)) => (t, false),
        Some(Event::Empty(t)) => (t, true),
        _ => return Err(Error::corrupt("expected an element")),
    };
    let attrs = raw_attrs(&tag)?;
    let mut out = src.get(..at).unwrap_or_default().to_vec();
    out.push(b'<');
    out.extend_from_slice(tag.name);
    for a in &attrs {
        let set = sets.iter().find(|(n, _)| n.as_bytes() == a.name);
        let value = match set {
            Some((_, None)) => continue,
            Some((_, Some(v))) => escape_attr(v).into_owned().into_bytes(),
            None => slice.get(a.value.clone()).unwrap_or_default().to_vec(),
        };
        // `escape_attr` escapes `"` but not `'`, so a new value goes in
        // double quotes whatever was there.
        let quote = if set.is_some() { b'"' } else { a.quote };
        out.push(b' ');
        out.extend_from_slice(a.name);
        out.push(b'=');
        out.push(quote);
        out.extend_from_slice(&value);
        out.push(quote);
    }
    for (name, value) in sets {
        if let Some(v) = value
            && !attrs.iter().any(|a| a.name == name.as_bytes())
        {
            out.extend_from_slice(format!(" {name}=\"{}\"", escape_attr(v)).as_bytes());
        }
    }
    out.extend_from_slice(if empty { b"/>" } else { b">" });
    out.extend_from_slice(slice.get(tag.end..).unwrap_or_default());
    Ok(out)
}

/// The prefix (including the colon) that `attrs` bind to one of `namespaces`.
pub(crate) fn bound_prefix(attrs: &[(String, String)], namespaces: &[&str]) -> Option<String> {
    attrs.iter().find_map(|(k, v)| {
        let p = k.strip_prefix("xmlns:")?;
        namespaces.contains(&v.as_str()).then(|| format!("{p}:"))
    })
}

/// Whether the local name of `name` is `local`.
pub(crate) fn is(name: &[u8], local: &str) -> bool {
    local_name(name) == local.as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Elem {
        Elem::parse(s.as_bytes(), &Limits::default()).unwrap()
    }

    #[test]
    fn tree_keeps_ranges_and_text() {
        let src = "<x:a k='1 &amp; 2'><b/>t<c><![CDATA[<z>]]></c></x:a>";
        let a = parse(src);
        assert_eq!((a.local(), a.prefix()), ("a", "x:"));
        assert_eq!(a.attr("k"), Some("1 & 2"));
        assert_eq!(a.text, "t");
        assert_eq!(a.deep_text(), "t<z>");
        let c = a.child("c").unwrap();
        assert_eq!(&src[c.start..c.end], "<c><![CDATA[<z>]]></c>");
        assert_eq!(&src[c.open_end..c.close_start], "<![CDATA[<z>]]>");
        assert!(Elem::parse(b"<a><b></a>", &Limits::default()).is_err());
        assert!(Elem::parse(b"", &Limits::default()).is_err());
    }

    #[test]
    fn splices_leave_the_rest_alone() {
        let src = "<a><b/> <d q='x'/></a>";
        let a = parse(src);
        let s = |v: Vec<u8>| String::from_utf8(v).unwrap();
        assert_eq!(
            s(insert_child(src.as_bytes(), &a, b"<c/>", |n| n == "d")),
            "<a><b/> <c/><d q='x'/></a>"
        );
        assert_eq!(
            s(insert_child(b"<a/>", &parse("<a/>"), b"<c/>", |_| false)),
            "<a><c/></a>"
        );
        assert_eq!(
            s(without(src.as_bytes(), &[a.child("b").unwrap()])),
            "<a> <d q='x'/></a>"
        );
        let l = Limits::default();
        assert_eq!(
            s(set_attrs(
                b"<a x='1' y='2' z='\"'>t</a>",
                0,
                &[
                    ("x", None),
                    ("y", Some("<3\"".into())),
                    ("n", Some("4".into()))
                ],
                &l
            )
            .unwrap()),
            "<a y=\"&lt;3&quot;\" z='\"' n=\"4\">t</a>"
        );
    }
}
