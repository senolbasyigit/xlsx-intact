//! Turkish title matching.

/// Use the same dotted and dotless i rules as sheet names, but ignore
/// leading, trailing and repeated whitespace (including line breaks).
pub(super) fn fold(text: &str) -> String {
    let mut title = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    crate::workbook::fold_case(&title)
}

#[cfg(test)]
mod tests {
    use super::fold;

    #[test]
    fn fold_equates_turkish() {
        assert_eq!(fold("ASM No"), fold("asm  no"));
        assert_eq!(fold("İL"), fold("il"));
        assert_eq!(fold("IL"), fold("ıl"));
        assert_eq!(fold("Iıİi"), "iiii");
        assert_eq!(fold("I\u{307}l"), "il");
        assert_eq!(fold(" \tŞUBE\n  \u{a0}ÖLÇÜSÜ  "), "şube ölçüsü");
        assert_eq!(fold("\n  "), "");
    }
}
