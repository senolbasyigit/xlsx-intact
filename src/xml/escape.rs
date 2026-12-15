//! Entity escapes and the OOXML `_xHHHH_` escape.
//!
//! Two unrelated escapes live here. XML entities (`&amp;`, `&#x15F;`) are part
//! of XML itself. `_xHHHH_` is an OOXML convention for characters XML 1.0
//! cannot carry at all (most control characters) and for `\r`, which XML
//! parsers normalize away; it appears in shared strings and similar text.

use crate::{Error, Result};
use std::borrow::Cow;
use std::fmt::Write as _;

/// Resolves the entity and character references in raw XML text or an
/// attribute value.
///
/// Supports `&amp; &lt; &gt; &quot; &apos;` and `&#NN;` / `&#xHH;`. Anything
/// else is [`Corrupt`](crate::ErrorKind::Corrupt): unknown named references
/// (no DTD entities exist here), unterminated references, and numeric
/// references that are not a non-zero Unicode scalar value. Invalid UTF-8 is
/// `Corrupt` too, never silently replaced. Returns a borrow when there is
/// nothing to resolve.
///
/// Line endings are not normalized: a literal `\r\n` stays as written.
pub(crate) fn unescape_xml(raw: &[u8]) -> Result<Cow<'_, str>> {
    let s = std::str::from_utf8(raw).map_err(|e| {
        Error::corrupt(format!(
            "invalid UTF-8 in XML text (valid up to byte {})",
            e.valid_up_to()
        ))
    })?;
    let Some(first) = s.find('&') else {
        return Ok(Cow::Borrowed(s));
    };
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..first]);
    let mut rest = &s[first..];
    loop {
        // `rest` starts with '&'.
        let Some(semi) = rest.find(';') else {
            return Err(Error::corrupt("unterminated entity reference"));
        };
        out.push(resolve_reference(&rest[1..semi])?);
        rest = &rest[semi + 1..];
        match rest.find('&') {
            Some(i) => {
                out.push_str(&rest[..i]);
                rest = &rest[i..];
            }
            None => {
                out.push_str(rest);
                return Ok(Cow::Owned(out));
            }
        }
    }
}

/// Resolves the text between `&` and `;`.
fn resolve_reference(name: &str) -> Result<char> {
    match name {
        "amp" => return Ok('&'),
        "lt" => return Ok('<'),
        "gt" => return Ok('>'),
        "quot" => return Ok('"'),
        "apos" => return Ok('\''),
        _ => {}
    }
    let bad = || {
        let shown: String = name.chars().take(16).collect();
        Error::corrupt(format!("invalid entity reference '&{shown};'"))
    };
    let (digits, radix) = match name.strip_prefix('#') {
        Some(hex) if hex.starts_with('x') => (&hex[1..], 16),
        Some(dec) => (dec, 10),
        None => return Err(bad()),
    };
    // Eight digits always fit a u32; longer runs (even zero-padded) are noise.
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(bad());
    }
    let n = u32::from_str_radix(digits, radix).map_err(|_| bad())?;
    match char::from_u32(n) {
        Some(c) if c != '\0' => Ok(c),
        _ => Err(bad()),
    }
}

/// Escapes text content: `&`, `<`, `>` and `\r` (as `&#13;`, so it survives
/// line-ending normalization). Characters XML 1.0 cannot represent are not
/// handled here; pass such strings through [`encode_ooxml_x`] first.
pub(crate) fn escape_text(s: &str) -> Cow<'_, str> {
    escape(s, false)
}

/// Escapes a double-quoted attribute value: like [`escape_text`] plus `"`, and
/// tab and line feed as character references so attribute-value
/// normalization keeps them.
pub(crate) fn escape_attr(s: &str) -> Cow<'_, str> {
    escape(s, true)
}

fn escape(s: &str, attr: bool) -> Cow<'_, str> {
    let special = |b: u8| match b {
        b'&' | b'<' | b'>' | b'\r' => true,
        b'"' | b'\t' | b'\n' => attr,
        _ => false,
    };
    let Some(first) = s.bytes().position(special) else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len() + 8);
    out.push_str(&s[..first]);
    for c in s[first..].chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' if attr => out.push_str("&#9;"),
            '\n' if attr => out.push_str("&#10;"),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// Parses `_xHHHH_` at `b[i..]` (exactly four hex digits, either case, a
/// lowercase `x`) and returns the UTF-16 code unit.
fn parse_escape(b: &[u8], i: usize) -> Option<u16> {
    let e = b.get(i..i + 7)?;
    if e[0] != b'_' || e[1] != b'x' || e[6] != b'_' {
        return None;
    }
    let mut unit = 0u16;
    for &d in &e[2..6] {
        unit = unit << 4 | (d as char).to_digit(16)? as u16;
    }
    Some(unit)
}

/// Decodes `_xHHHH_` escapes into the characters they stand for.
///
/// `_x000D_` becomes `\r`; `_x005F_` is an escaped underscore, so
/// `_x005F_x000D_` becomes the literal text `_x000D_`. A surrogate pair
/// written as two consecutive escapes becomes one character. A lone surrogate
/// escape (which is not a character) and anything malformed is kept as
/// written; this never fails. Returns a borrow when there is nothing to decode.
pub(crate) fn decode_ooxml_x(s: &str) -> Cow<'_, str> {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut copied = 0; // `s[..copied]` is already in `out` (once `changed`).
    let mut changed = false;
    let mut i = 0;
    while i < b.len() {
        // `_` is ASCII, so `i` is a char boundary whenever it matches.
        let Some(unit) = (b[i] == b'_').then(|| parse_escape(b, i)).flatten() else {
            i += 1;
            continue;
        };
        let (ch, len) = if (0xD800..0xDC00).contains(&unit) {
            match parse_escape(b, i + 7) {
                Some(low) if (0xDC00..0xE000).contains(&low) => (
                    char::from_u32(
                        0x10000 + ((unit as u32 - 0xD800) << 10) + (low as u32 - 0xDC00),
                    ),
                    14,
                ),
                _ => (None, 7),
            }
        } else {
            (char::from_u32(unit as u32), 7)
        };
        match ch {
            Some(c) => {
                changed = true;
                out.push_str(&s[copied..i]);
                out.push(c);
                i += len;
                copied = i;
            }
            // A lone surrogate stays literal; skip it whole so its trailing
            // underscore cannot start another escape.
            None => i += len,
        }
    }
    if !changed {
        return Cow::Borrowed(s);
    }
    out.push_str(&s[copied..]);
    Cow::Owned(out)
}

/// Whether `encode_ooxml_x` writes `c` as an escape: control characters XML
/// 1.0 cannot carry, `\r` (which parsers normalize; Excel writes `_x000D_`),
/// and U+FFFE / U+FFFF. Tab and line feed are written as they are.
fn needs_escape(c: char) -> bool {
    c == '\r' || !is_xml_char(c)
}

/// XML 1.0 Char production (Rust chars already exclude surrogates).
pub(crate) fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
}

/// Encodes characters XML cannot carry as `_xHHHH_` (uppercase hex), so
/// [`decode_ooxml_x`] restores them. A literal that already looks like an
/// escape has its underscore written as `_x005F_`, which keeps the round trip
/// exact. Returns a borrow when nothing needs encoding.
pub(crate) fn encode_ooxml_x(s: &str) -> Cow<'_, str> {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut copied = 0;
    let mut changed = false;
    for (i, c) in s.char_indices() {
        let unit = if needs_escape(c) {
            c as u32 as u16 // Always below U+10000 (see `needs_escape`).
        } else if c == '_' && looks_like_escape(s, b, i) {
            0x5F
        } else {
            continue;
        };
        changed = true;
        out.push_str(&s[copied..i]);
        // Writing to a String cannot fail.
        let _ = write!(out, "_x{unit:04X}_");
        copied = i + c.len_utf8();
    }
    if !changed {
        return Cow::Borrowed(s);
    }
    out.push_str(&s[copied..]);
    Cow::Owned(out)
}

/// Whether the `_` at `i` begins `_xHHHH` that the decoder would take for an
/// escape once the closing `_` is there: either the text has it, or the next
/// character is one this encoder escapes (its output starts with `_`).
fn looks_like_escape(s: &str, b: &[u8], i: usize) -> bool {
    let Some(head) = b.get(i..i + 6) else {
        return false;
    };
    head[1] == b'x'
        && head[2..].iter().all(u8::is_ascii_hexdigit)
        && s[i + 6..]
            .chars()
            .next()
            .is_some_and(|n| n == '_' || needs_escape(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn is_corrupt<T>(r: crate::Result<T>) -> bool {
        matches!(r, Err(ref e) if matches!(e.kind(), ErrorKind::Corrupt(_)))
    }

    #[test]
    fn unescape_borrows_when_there_is_nothing_to_do() {
        let r = unescape_xml("plain ş text".as_bytes()).unwrap();
        assert!(matches!(r, Cow::Borrowed("plain ş text")));
    }

    #[test]
    fn unescape_resolves_named_and_numeric_references() {
        let r = unescape_xml(b"&amp;&lt;&gt;&quot;&apos; &#65;&#x41;&#x15F;&#128512;!").unwrap();
        assert_eq!(r, "&<>\"' AAş\u{1F600}!");
    }

    #[test]
    fn unescape_rejects_bad_references() {
        for bad in [
            &b"&foo;"[..],
            b"&amp",
            b"&;",
            b"&#;",
            b"&#x;",
            b"&#0;",
            b"&#xD800;",
            b"&#xDFFF;",
            b"&#x110000;",
            b"&#99999999999;",
            b"&#12a;",
            b"&#+65;",
            b"&#X41;",
            b"&AMP;",
        ] {
            assert!(
                is_corrupt(unescape_xml(bad)),
                "{:?} should be Corrupt",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn unescape_rejects_invalid_utf8() {
        assert!(is_corrupt(unescape_xml(b"ok \xFF\xFE")));
        assert!(is_corrupt(unescape_xml(b"&amp; \xC3")));
    }

    #[test]
    fn escape_text_and_attr() {
        assert_eq!(escape_text("<a & b>"), "&lt;a &amp; b&gt;");
        assert!(matches!(escape_text("plain"), Cow::Borrowed(_)));
        assert_eq!(escape_text("a\r\nb\t\"'"), "a&#13;\nb\t\"'");
        assert_eq!(
            escape_attr("say \"hi\" <&>\t\n\r'"),
            "say &quot;hi&quot; &lt;&amp;&gt;&#9;&#10;&#13;'"
        );
        assert!(matches!(escape_attr("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn escape_then_unescape_roundtrips() {
        let s = "a<b>&c\"d'e\r\nf\tg ş";
        assert_eq!(unescape_xml(escape_text(s).as_bytes()).unwrap(), s);
        assert_eq!(unescape_xml(escape_attr(s).as_bytes()).unwrap(), s);
    }

    #[test]
    fn decode_basic_escapes() {
        assert_eq!(decode_ooxml_x("a_x000D_b"), "a\rb");
        assert_eq!(decode_ooxml_x("_x000d__x0009_"), "\r\t");
        assert_eq!(decode_ooxml_x("_x005F_x000D_"), "_x000D_");
        assert_eq!(decode_ooxml_x("ş_x0041_ş"), "şAş");
        assert!(matches!(
            decode_ooxml_x("no escapes _x00 _xZZZZ_"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn decode_leaves_malformed_sequences_alone() {
        for s in [
            "_x000D", "_x00D_", "_x000G_", "x000D_", "_X000D_", "_x000D", "_ _",
        ] {
            assert_eq!(decode_ooxml_x(s), s);
        }
    }

    #[test]
    fn decode_surrogates() {
        assert_eq!(decode_ooxml_x("_xD83D__xDE00_"), "\u{1F600}");
        assert_eq!(decode_ooxml_x("_xd83d__xde00_!"), "\u{1F600}!");
        // Lone surrogates stay as written, and later escapes still decode.
        assert_eq!(decode_ooxml_x("_xD83D_"), "_xD83D_");
        assert_eq!(decode_ooxml_x("_xDE00_"), "_xDE00_");
        assert_eq!(decode_ooxml_x("_xD83D__x0041_"), "_xD83D_A");
        assert_eq!(decode_ooxml_x("_xD83D__xD83D__xDE00_"), "_xD83D_\u{1F600}");
    }

    #[test]
    fn encode_escapes_controls_and_lookalikes() {
        assert_eq!(encode_ooxml_x("a\u{1}b"), "a_x0001_b");
        assert_eq!(encode_ooxml_x("\u{FFFE}\u{FFFF}"), "_xFFFE__xFFFF_");
        assert_eq!(encode_ooxml_x("tab\tnl\n"), "tab\tnl\n");
        assert_eq!(encode_ooxml_x("a\rb"), "a_x000D_b");
        assert_eq!(encode_ooxml_x("_x000D_"), "_x005F_x000D_");
        assert_eq!(encode_ooxml_x("snake_case_x1"), "snake_case_x1");
        assert_eq!(encode_ooxml_x("\u{1F600}ş"), "\u{1F600}ş");
        assert!(matches!(encode_ooxml_x("plain_text"), Cow::Borrowed(_)));
    }

    #[test]
    fn x_escape_roundtrip() {
        let cases = [
            "a\rb_x000D_",
            "_x0041\u{1}",
            "_x0041_",
            "__x0041__",
            "_x005F_x005F_",
            "\u{0}\u{8}\u{B}\u{C}\u{1F}x\u{FFFE}",
            "plain ş \u{1F600} _",
            "",
        ];
        for s in cases {
            let enc = encode_ooxml_x(s);
            assert_eq!(decode_ooxml_x(&enc), s, "via {enc:?}");
            assert!(
                !enc.chars()
                    .any(|c| c.is_control() && !matches!(c, '\t' | '\n')),
                "encoded text must be XML-safe: {enc:?}"
            );
        }
    }
}
