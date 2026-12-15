//! The XML of a new, empty worksheet.

use crate::xml::XmlWriter;

const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A minimal worksheet part (ECMA-376 Part 1 §18.3.1.99) that Excel opens
/// without repair: the elements Excel itself writes for a blank sheet, in
/// schema order.
pub(crate) fn empty_sheet_xml() -> Vec<u8> {
    let mut w = XmlWriter::new();
    w.decl();
    w.start("worksheet", &[("xmlns", MAIN_NS), ("xmlns:r", REL_NS)]);
    w.empty("dimension", &[("ref", "A1")]);
    w.start("sheetViews", &[]);
    w.empty("sheetView", &[("workbookViewId", "0")]);
    w.end("sheetViews");
    w.empty("sheetFormatPr", &[("defaultRowHeight", "15")]);
    w.empty("sheetData", &[]);
    w.empty(
        "pageMargins",
        &[
            ("left", "0.7"),
            ("right", "0.7"),
            ("top", "0.75"),
            ("bottom", "0.75"),
            ("header", "0.3"),
            ("footer", "0.3"),
        ],
    );
    w.end("worksheet");
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;
    use crate::model::{SharedStrings, Styles};
    use crate::sheet::SheetReader;

    #[test]
    fn empty_sheet_is_valid() {
        let xml = empty_sheet_xml();
        let sst = SharedStrings::parse(
            br#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"/>"#,
            &Limits::default(),
        )
        .unwrap();
        let styles = Styles::new_default();
        let cells: Vec<_> = SheetReader::new(&xml, &sst, &styles, &Limits::default()).collect();
        assert!(cells.is_empty(), "{cells:?}");
        let s = String::from_utf8(xml).unwrap();
        assert!(s.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>"));
        for part in [
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#,
            r#"<dimension ref="A1"/>"#,
            r#"<sheetViews><sheetView workbookViewId="0"/></sheetViews>"#,
            r#"<sheetFormatPr defaultRowHeight="15"/>"#,
            r#"<sheetData/>"#,
            r#"<pageMargins left="0.7" right="0.7" top="0.75" bottom="0.75" header="0.3" footer="0.3"/>"#,
            "</worksheet>",
        ] {
            assert!(s.contains(part), "missing {part} in {s}");
        }
    }
}
