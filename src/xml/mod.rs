//! Streaming XML reader, writer and the escapes OOXML needs.
//!
//! The reader borrows the input slice and hands out zero-copy events; it
//! reports exact byte offsets so the sheet patcher can splice the original
//! bytes. It handles the XML subset that OOXML parts use: UTF-8, elements,
//! attributes, text, CDATA, comments and processing instructions. Entity
//! definitions (DTD) are rejected, so entity-expansion attacks are impossible.

mod escape;
mod reader;
pub(crate) mod tree;
mod writer;

pub(crate) use escape::{
    decode_ooxml_x, encode_ooxml_x, escape_attr, escape_text, is_xml_char, unescape_xml,
};
pub(crate) use reader::{Event, RawAttr, Tag, XmlReader, local_name, raw_attrs};
pub(crate) use writer::XmlWriter;
