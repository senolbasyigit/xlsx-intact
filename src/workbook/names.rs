//! Excel's rules for sheet names.

use crate::{Error, Result};

/// Characters Excel does not allow in a sheet name.
const FORBIDDEN: [char; 7] = [':', '\\', '/', '?', '*', '[', ']'];

/// Longest sheet name Excel accepts, in UTF-16 code units (Excel counts a
/// character outside the Basic Multilingual Plane, such as an emoji, as two).
const MAX_LEN: usize = 31;

/// Characters a sheet name cannot hold: control characters (XML 1.0 cannot
/// represent most C0 ones, and Excel rejects tab and line breaks in names)
/// and the noncharacters U+FFFE and U+FFFF, which XML 1.0 excludes.
fn is_unusable(c: char) -> bool {
    c.is_control() || !crate::xml::is_xml_char(c)
}

/// Case-folded form used to compare sheet names. Excel compares names
/// without regard to case. This fold is deliberately broad so that it never
/// misses a pair Excel would call equal: `I`, `ı`, `İ` and `i` all fold to
/// `i` (a combining dot above, U+0307, right after them is dropped), so
/// Turkish and default casing both match; every other character takes
/// Unicode's default lowercase mapping.
pub(super) fn fold(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut after_i = false;
    for c in name.chars() {
        if after_i && c == '\u{307}' {
            after_i = false;
            continue;
        }
        after_i = matches!(c, 'I' | 'ı' | 'İ' | 'i');
        if after_i {
            out.push('i');
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// Checks `name` against Excel's rules: 1 to 31 characters, no control
/// characters or U+FFFE/U+FFFF, none of `: \ / ? * [ ]`, no `'` at either end, not
/// `History` (reserved by Excel), and not equal (ignoring case) to any of
/// `existing`.
///
/// # Errors
///
/// `InvalidInput` naming the rule that was broken.
pub(super) fn validate<'a>(name: &str, mut existing: impl Iterator<Item = &'a str>) -> Result<()> {
    // Unprintable characters are shown as U+FFFD so the message stays clean.
    let shown: String = name
        .chars()
        .take(40)
        .map(|c| if is_unusable(c) { '\u{FFFD}' } else { c })
        .collect();
    let bad = |why: &str| Err(Error::invalid_input(format!("sheet name '{shown}': {why}")));
    if name.is_empty() {
        return bad("empty");
    }
    if name.encode_utf16().count() > MAX_LEN {
        return bad("longer than 31 characters (Excel counts characters such as emoji as two)");
    }
    if let Some(c) = name.chars().find(|&c| is_unusable(c)) {
        return bad(&format!(
            "contains U+{:04X} (control characters, line breaks and U+FFFE/U+FFFF are not allowed)",
            u32::from(c)
        ));
    }
    if let Some(c) = name.chars().find(|c| FORBIDDEN.contains(c)) {
        return bad(&format!("contains '{c}' (not allowed: : \\ / ? * [ ])"));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return bad("starts or ends with an apostrophe");
    }
    let folded = fold(name);
    // Excel reserves this name (for its change history) and refuses it.
    if folded == "history" {
        return bad("'History' is reserved by Excel");
    }
    if existing.any(|e| fold(e) == folded) {
        return bad("a sheet with this name already exists (names ignore case)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn rules() {
        let have = ["Sheet1", "Personel İzin"];
        for bad in [
            "personel izin",
            "PERSONEL IZIN",
            "personel ızin",
            "History",
            "HISTORY",
        ] {
            assert!(validate(bad, have.into_iter()).is_err(), "{bad}");
        }
        for ok in [
            "Personel",
            "Ali'nin",
            "a b",
            "Ş",
            "History1",
            &"ğ".repeat(31),
        ] {
            validate(ok, have.into_iter()).unwrap();
        }
        for bad in [
            "",
            "SHEET1",
            "personel i\u{307}zin",
            "'a",
            "a'",
            "a[1]",
            &"ğ".repeat(32),
        ] {
            let err = validate(bad, have.into_iter()).unwrap_err();
            assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{bad:?}");
        }
    }

    #[test]
    fn turkish_i_forms_fold_together() {
        for (a, b) in [
            ("İzin", "izin"),
            ("İZİN", "izin"),
            ("ızın", "IZIN"),
            ("Izin", "i\u{307}zin"),
            ("ŞUBAT", "şubat"),
        ] {
            assert_eq!(fold(a), fold(b), "{a} {b}");
        }
        assert_ne!(fold("Ö"), fold("O"));
        assert_eq!(fold("a\u{307}"), "a\u{307}");
    }

    #[test]
    fn length_counts_utf16_units() {
        validate(&"𝔸".repeat(15), std::iter::empty()).unwrap();
        validate(&format!("{}a", "𝔸".repeat(15)), std::iter::empty()).unwrap();
        let err = validate(&"𝔸".repeat(16), std::iter::empty()).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{err}");
        validate(&"ğ".repeat(31), std::iter::empty()).unwrap();
    }

    #[test]
    fn rejects_characters_xml_or_excel_cannot_take() {
        for (bad, code) in [
            ("a\u{1}b", "U+0001"),
            ("a\tb", "U+0009"),
            ("a\nb", "U+000A"),
            ("a\rb", "U+000D"),
            ("\u{0}", "U+0000"),
            ("a\u{7f}", "U+007F"),
            ("a\u{85}", "U+0085"),
            ("a\u{FFFE}", "U+FFFE"),
            ("a\u{FFFF}", "U+FFFF"),
        ] {
            let err = validate(bad, std::iter::empty()).unwrap_err();
            assert!(matches!(err.kind(), ErrorKind::InvalidInput(_)), "{bad:?}");
            let msg = err.to_string();
            assert!(msg.contains(code), "{bad:?}: {msg}");
            // the message itself stays free of the raw character
            assert!(!msg.chars().any(|c| c.is_control()), "{msg:?}");
        }
    }
}
