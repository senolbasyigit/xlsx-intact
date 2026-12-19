//! Hyperlinks and comments (notes) of a worksheet.
//!
//! A comment lives in three places: its text in the comments part
//! (§18.7), its box in a legacy VML drawing, and `<legacyDrawing>` in the
//! sheet, which names the drawing. Existing parts are patched; what they
//! hold besides the comment in question stays byte for byte.

use super::layout::{append_to_list, remove_from_list};
use super::{MAIN_NS, Workbook, Worksheet, WorksheetMut, part_context, rel_is};
use crate::limits::Budget;
use crate::model::span::overlap;
use crate::model::{CellRef, IntoCellRef, MAX_COLS, MAX_ROWS};
use crate::package::Relationships;
use crate::sheet::parse_range;
use crate::sheet::shell::{PartEdit, REL_NAMESPACES, Shell};
use crate::xml::tree::{Elem, insert_child, set_attrs, splice, without};
use crate::xml::{decode_ooxml_x, encode_ooxml_x, escape_attr, escape_text, is_xml_char};
use crate::{Error, Limits, Result};

/// Links Excel allows on one sheet.
const MAX_LINKS: usize = 65_530;
/// Longest URL Excel accepts.
const MAX_URL: usize = 2_079;
/// Longest screen tip.
const MAX_TOOLTIP: usize = 255;
/// Longest comment, as long as a cell's text.
const MAX_COMMENT: usize = 32_767;

const V_NS: &str = "urn:schemas-microsoft-com:vml";
const O_NS: &str = "urn:schemas-microsoft-com:office:office";
const X_NS: &str = "urn:schemas-microsoft-com:office:excel";
/// The shape type every comment box refers to.
const SHAPE_TYPE: &str = concat!(
    r#"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" "#,
    r#"path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/>"#,
    r#"<v:path gradientshapeok="t" o:connecttype="rect"/></v:shapetype>"#
);

/// Where a hyperlink leads: a web address, e-mail or file, or a place in
/// the workbook. Text converts to a link to that address.
///
/// ```
/// use xlsx_intact::{Link, Workbook};
///
/// let mut wb = Workbook::new();
/// wb.add_sheet("Özet 2026")?;
/// wb.sheet_mut("Sheet1")?
///     .set("A1", "Site")?
///     .set_hyperlink("A1", "https://example.com")?
///     .set("A2", "Özet")?
///     .set_hyperlink("A2", Link::to_cell("Özet 2026", "B3").tooltip("Özete git"))?;
/// let links = wb.sheet("Sheet1")?.hyperlinks()?;
/// assert_eq!(links[0].1.url.as_deref(), Some("https://example.com"));
/// assert_eq!(links[1].1.location.as_deref(), Some("'Özet 2026'!B3"));
/// # Ok::<(), xlsx_intact::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Link {
    /// The address outside the workbook, such as `https://example.com` or
    /// `mailto:a@example.com`; `None` for a link into the workbook.
    pub url: Option<String>,
    /// A place in the target: `Sheet2!A1` or a defined name in this
    /// workbook, or the part of a web address after `#`.
    pub location: Option<String>,
    /// The text shown when the mouse rests on the link.
    pub tooltip: Option<String>,
}

impl Link {
    /// A link to an address with a scheme: `https:`, `mailto:`, `file:`...
    #[must_use]
    pub fn url(url: &str) -> Self {
        let (url, location) = match url.split_once('#') {
            Some((u, l)) if !u.is_empty() => (u, (!l.is_empty()).then(|| l.to_owned())),
            _ => (url, None),
        };
        Link {
            url: Some(url.to_owned()),
            location,
            tooltip: None,
        }
    }

    /// A link to a cell or range of a sheet of the same workbook.
    #[must_use]
    pub fn to_cell(sheet: &str, at: &str) -> Self {
        Link {
            location: Some(format!("{}!{at}", super::defined::quoted(sheet))),
            ..Link::default()
        }
    }

    /// Sets the screen tip.
    #[must_use]
    pub fn tooltip(mut self, text: &str) -> Self {
        self.tooltip = Some(text.to_owned());
        self
    }
}

impl From<&str> for Link {
    fn from(url: &str) -> Self {
        Link::url(url)
    }
}

impl From<String> for Link {
    fn from(url: String) -> Self {
        Link::url(&url)
    }
}

impl From<&String> for Link {
    fn from(url: &String) -> Self {
        Link::url(url)
    }
}

/// A cell comment (a "note" in current Excel versions). Text converts to a
/// comment without an author.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Comment {
    /// The text; lines are separated by `\n`.
    pub text: String,
    /// Who wrote it; Excel shows it in the status bar. May be empty.
    pub author: String,
}

impl Comment {
    /// A comment with this text and no author.
    #[must_use]
    pub fn new(text: &str) -> Self {
        Comment {
            text: text.to_owned(),
            author: String::new(),
        }
    }

    /// Sets the author.
    #[must_use]
    pub fn by(mut self, author: &str) -> Self {
        self.author = author.to_owned();
        self
    }
}

impl From<&str> for Comment {
    fn from(text: &str) -> Self {
        Comment::new(text)
    }
}

impl From<String> for Comment {
    fn from(text: String) -> Self {
        Comment::new(&text)
    }
}

impl From<&String> for Comment {
    fn from(text: &String) -> Self {
        Comment::new(text)
    }
}

/// Checks a URL and escapes what a relationship target cannot hold.
fn check_url(url: &str) -> Result<String> {
    let bad = |why: &str| {
        let shown: String = url.chars().take(64).collect();
        Err(Error::invalid_input(format!("link '{shown}': {why}")))
    };
    let scheme = url.split_once(':').map_or("", |(s, _)| s);
    // One letter would be a drive: `C:\...` needs `file:///`.
    if scheme.len() < 2
        || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    {
        return bad("an address needs a scheme such as https:, mailto: or file:///");
    }
    if url.chars().any(|c| c.is_control() || !is_xml_char(c)) {
        return bad("it contains a control character");
    }
    let mut out = String::with_capacity(url.len());
    // `http://[::1]:80/`: the brackets of an address are part of the host.
    let host = url.find("://").map_or(0, |i| i + 3);
    let host_end = url[host..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| host + i);
    for (i, c) in url.char_indices() {
        let hex = |n: usize| {
            url.as_bytes()
                .get(i + n)
                .is_some_and(|b| b.is_ascii_hexdigit())
        };
        match c {
            '[' | ']' if host > 0 && (host..host_end).contains(&i) => out.push(c),
            ' ' | '"' | '<' | '>' | '[' | ']' | '`' | '^' | '{' | '}' => {
                out.push_str(&format!("%{:02X}", u32::from(c)));
            }
            '%' if !(hex(1) && hex(2)) => out.push_str("%25"),
            c => out.push(c),
        }
    }
    if out.encode_utf16().count() > MAX_URL {
        return bad("it is longer than Excel's limit of 2079 characters");
    }
    Ok(out)
}

fn check_text(what: &str, text: &str, max: usize) -> Result<()> {
    let len = text.encode_utf16().count();
    if len > max {
        return Err(Error::invalid_input(format!(
            "{what} of {len} characters is longer than Excel's limit of {max}"
        )));
    }
    if !text.chars().all(is_xml_char) {
        return Err(Error::invalid_input(format!(
            "{what} contains an invalid XML character"
        )));
    }
    Ok(())
}

impl Workbook {
    /// The relationships of sheet `i`, pending ones included.
    fn sheet_rels(&self, i: usize) -> Result<Relationships> {
        match &self.shells[i] {
            Some(shell) => Ok(shell.rels.clone()),
            None => self.pkg.rels(self.worksheet_part(i)?),
        }
    }

    /// Refuses to edit `part` for sheet `i` when another sheet uses it too.
    pub(super) fn check_not_shared(&self, i: usize, part: &str) -> Result<()> {
        for j in (0..self.sheets.len()).filter(|j| *j != i) {
            let Ok(sheet) = self.worksheet_part(j) else {
                continue;
            };
            let rels = self.sheet_rels(j)?;
            let shared = rels.items.iter().filter(|r| !r.external).any(|r| {
                self.pkg
                    .checked_target(sheet, &r.target)
                    .is_ok_and(|t| t.eq_ignore_ascii_case(part))
            });
            if shared {
                return Err(Error::unsupported(format!(
                    "sheet '{}' uses the same part",
                    self.sheets[j].name
                ))
                .context(part_context(part)));
            }
        }
        Ok(())
    }

    /// The comments part of sheet `i`: pending, else stored.
    fn comments_xml(&self, i: usize) -> Result<Option<(Vec<u8>, String)>> {
        if let Some(c) = self.shells[i].as_ref().and_then(|s| s.comments.as_ref()) {
            return Ok(Some((c.xml.clone(), c.part.clone().unwrap_or_default())));
        }
        let sheet = self.worksheet_part(i)?;
        let rels = self.pkg.rels(sheet)?;
        let Some(rel) = rels
            .items
            .iter()
            .find(|r| !r.external && rel_is(&r.rel_type, "comments"))
        else {
            return Ok(None);
        };
        let part = self.pkg.checked_target(sheet, &rel.target)?;
        Ok(self.pkg.part(&part)?.map(|x| (x.into_owned(), part)))
    }
}

/// The text of a `<comment>`: its plain or rich text, without phonetics.
fn comment_text(c: &Elem) -> String {
    let Some(text) = c.child("text") else {
        return String::new();
    };
    let mut out = String::new();
    for part in &text.children {
        match part.local() {
            "t" => out.push_str(&part.text),
            "r" => out.extend(part.all("t").map(|t| t.text.as_str())),
            _ => {}
        }
    }
    decode_ooxml_x(&out).replace("\r\n", "\n")
}

fn authors(root: &Elem) -> Vec<String> {
    root.child("authors")
        .into_iter()
        .flat_map(|a| a.all("author"))
        .map(|a| decode_ooxml_x(&a.text).into_owned())
        .collect()
}

/// The author of a comment that mirrors a threaded one ("comment" in
/// current Excel versions, as opposed to a note).
fn is_threaded(author: &str) -> bool {
    author.starts_with("tc=")
}

impl Worksheet<'_> {
    /// The hyperlinks with the range each covers, in document order.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the sheet or its relationships cannot be read.
    pub fn hyperlinks(&self) -> Result<Vec<((CellRef, CellRef), Link)>> {
        self.read_links().map_err(|e| self.context(e))
    }

    fn read_links(&self) -> Result<Vec<((CellRef, CellRef), Link)>> {
        let shell = self.shell()?;
        let Some(list) = shell.elem("hyperlinks", &self.wb.limits)? else {
            return Ok(Vec::new());
        };
        let rels = self.wb.sheet_rels(self.i)?;
        let mut budget = Budget::new(&self.wb.limits);
        let mut out = Vec::new();
        for h in list.all("hyperlink") {
            let range = h
                .attr("ref")
                .and_then(parse_range)
                .ok_or_else(|| Error::corrupt("a hyperlink has no valid ref"))?;
            let url = Shell::rel_id(h)
                .and_then(|id| rels.items.iter().find(|r| r.id == id))
                .map(|r| budget.copy(&r.target))
                .transpose()?;
            out.push((
                range,
                Link {
                    url,
                    location: h.attr("location").map(str::to_owned),
                    tooltip: h.attr("tooltip").map(str::to_owned),
                },
            ));
        }
        Ok(out)
    }

    /// The comments (notes) by cell, in document order. Threaded comments
    /// appear as the note Excel keeps for older versions.
    ///
    /// # Errors
    ///
    /// `Corrupt` when the comments part cannot be read.
    pub fn comments(&self) -> Result<Vec<(CellRef, Comment)>> {
        self.read_comments().map_err(|e| self.context(e))
    }

    fn read_comments(&self) -> Result<Vec<(CellRef, Comment)>> {
        let Some((xml, part)) = self.wb.comments_xml(self.i)? else {
            return Ok(Vec::new());
        };
        let root =
            Elem::parse(&xml, &self.wb.limits).map_err(|e| e.context(part_context(&part)))?;
        let authors = authors(&root);
        let mut budget = Budget::new(&self.wb.limits);
        let mut out = Vec::new();
        for c in root
            .child("commentList")
            .iter()
            .flat_map(|l| l.all("comment"))
        {
            let at = c
                .attr("ref")
                .and_then(|r| r.trim().parse().ok())
                .ok_or_else(|| {
                    Error::corrupt("a comment has no valid ref").context(part_context(&part))
                })?;
            let author = c.num::<usize>("authorId").and_then(|i| authors.get(i));
            let author = budget.copy(author.map_or("", String::as_str))?;
            out.push((
                at,
                Comment {
                    text: comment_text(c),
                    author,
                },
            ));
        }
        Ok(out)
    }
}

impl WorksheetMut<'_> {
    /// Makes the cell a hyperlink, replacing the one it has. The cell's
    /// value and format stay: write the text to show with
    /// [`set`](Self::set), and style it if it should look like a link.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference; an address without a scheme, with
    /// control characters or over 2 079 characters; a link without a target;
    /// a screen tip over 255 characters; more than 65 530 links on the
    /// sheet; or a cell inside a link that covers several cells (remove that
    /// one first). `Corrupt` when the sheet cannot be read.
    pub fn set_hyperlink(
        &mut self,
        at: impl IntoCellRef,
        link: impl Into<Link>,
    ) -> Result<&mut Self> {
        let at = self.at(at)?;
        let link = link.into();
        let edit = |shell: &mut Shell, limits: &Limits| {
            let url = link.url.as_deref().map(check_url).transpose()?;
            let location = link.location.as_deref().filter(|l| !l.is_empty());
            if url.is_none() && location.is_none() {
                return Err(Error::invalid_input("the link has no target"));
            }
            check_text("link location", location.unwrap_or_default(), MAX_URL)?;
            let tooltip = link.tooltip.as_deref().unwrap_or_default();
            check_text("screen tip", tooltip, MAX_TOOLTIP)?;
            shell.guard("hyperlinks")?;
            let links = shell.elem("hyperlinks", limits)?;
            let mut count = 0;
            for h in links.iter().flat_map(|l| l.all("hyperlink")) {
                count += 1;
                let range = h.attr("ref").and_then(parse_range);
                if range.is_some_and(|r| r.0 != r.1 && overlap(r, (at, at))) {
                    return Err(Error::invalid_input(
                        "the cell is inside a link that covers several cells; remove it first",
                    ));
                }
            }
            if count >= MAX_LINKS {
                return Err(Error::invalid_input(format!(
                    "the sheet already has {count} links (Excel's limit is {MAX_LINKS})"
                )));
            }
            // Before anything changes: an unreadable sheet has no free id.
            let [id, _] = shell.fresh_rel_ids()?;
            drop_links(shell, at, limits)?;
            let mut xml = format!(r#"<{}hyperlink ref="{at}""#, shell.prefix);
            if let Some(url) = url {
                shell.add_rel(&id, "hyperlink", url, true);
                xml.push_str(&shell.rel_attr(&id));
            }
            for (name, value) in [("location", location), ("tooltip", link.tooltip.as_deref())] {
                if let Some(v) = value {
                    xml.push_str(&format!(" {name}=\"{}\"", escape_attr(v)));
                }
            }
            xml.push_str("/>");
            append_to_list(shell, "hyperlinks", "hyperlink", &xml, limits)
        };
        self.edit_shell(|s, l| edit(s, l).map_err(|e| e.context(format!("cell {at}"))))?;
        Ok(self)
    }

    /// Removes the hyperlink of the cell (the whole link when it covers
    /// several cells). A cell without one is left alone.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference; `Corrupt` when the sheet cannot
    /// be read.
    pub fn remove_hyperlink(&mut self, at: impl IntoCellRef) -> Result<&mut Self> {
        let at = self.at(at)?;
        self.edit_shell(|shell, limits| drop_links(shell, at, limits))?;
        Ok(self)
    }

    /// Puts a comment (a "note" in current Excel versions) on the cell,
    /// replacing the one it has. It shows when the mouse rests on the cell.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a bad reference, text over 32 767 characters or an
    /// author over 255, or characters XML cannot hold; `Unsupported` when
    /// the cell has a threaded comment, or the sheet's legacy drawing is not
    /// well-formed XML (some old files); `Corrupt` when the sheet's parts
    /// cannot be read.
    pub fn set_comment(
        &mut self,
        at: impl IntoCellRef,
        comment: impl Into<Comment>,
    ) -> Result<&mut Self> {
        let at = self.at(at)?;
        let c = comment.into();
        let checked = check_text("comment", &c.text, MAX_COMMENT)
            .and_then(|()| check_text("comment author", &c.author, 255));
        checked.map_err(|e| self.cell_error(at, e))?;
        self.edit_comments(at, Some(&c))
    }

    /// Removes the comment of the cell. A cell without one is left alone.
    ///
    /// # Errors
    ///
    /// As for [`set_comment`](Self::set_comment).
    pub fn remove_comment(&mut self, at: impl IntoCellRef) -> Result<&mut Self> {
        let at = self.at(at)?;
        if self.wb.comments_xml(self.i)?.is_none() {
            return Ok(self);
        }
        self.edit_comments(at, None)
    }

    fn edit_comments(&mut self, at: CellRef, comment: Option<&Comment>) -> Result<&mut Self> {
        let edit = |wb: &mut Workbook, i: usize| {
            let text = load_comments(wb, i)?;
            let vml = load_vml(wb, i)?;
            let limits = wb.limits.clone();
            let ctx = |e: Error, p: &Option<String>| {
                e.context(part_context(p.as_deref().unwrap_or("comments")))
            };
            let new_text = match comment {
                Some(c) => put_comment(&text.1, at, c, &limits),
                None => drop_comment(&text.1, at, &limits),
            }
            .map_err(|e| ctx(e, &text.0))?;
            let Some(new_text) = new_text else {
                return Ok(());
            };
            let new_vml = edit_shape(&vml.1, at, comment, i, &limits).map_err(|e| {
                // Only this part may be something other than XML by design.
                let e = match e.kind() {
                    crate::ErrorKind::Corrupt(m) => Error::unsupported(format!(
                        "the sheet's legacy drawing is not well-formed XML ({m})"
                    )),
                    _ => e,
                };
                ctx(e, &vml.0)
            })?;
            let shell = wb.shell(i)?;
            let [text_id, vml_id] = shell.fresh_rel_ids()?;
            let rel_id = text.2.unwrap_or_else(|| {
                shell.add_rel(&text_id, "comments", String::new(), false);
                text_id
            });
            shell.comments = Some(PartEdit {
                part: text.0,
                rel_id,
                xml: new_text,
            });
            let rel_id = match vml.2 {
                Some(id) => id,
                None => {
                    shell.add_rel(&vml_id, "vmlDrawing", String::new(), false);
                    let attr = shell.rel_attr(&vml_id);
                    let xml = format!("<{}legacyDrawing{attr}/>", shell.prefix);
                    shell.put("legacyDrawing", Some(xml.into_bytes()));
                    vml_id
                }
            };
            shell.vml = Some(PartEdit {
                part: vml.0,
                rel_id,
                xml: new_vml,
            });
            shell.touch();
            Ok(())
        };
        edit(self.wb, self.i).map_err(|e| self.cell_error(at, e))?;
        Ok(self)
    }
}

/// Removes the links that cover `at`, with their relationships.
fn drop_links(shell: &mut Shell, at: CellRef, limits: &Limits) -> Result<()> {
    let gone = remove_from_list(shell, "hyperlinks", "hyperlink", limits, |h| {
        h.attr("ref")
            .and_then(parse_range)
            .is_some_and(|r| overlap(r, (at, at)))
    })?;
    for h in &gone {
        if let Some(id) = Shell::rel_id(h) {
            shell.release_rel(id);
        }
    }
    Ok(())
}

/// A part of the sheet: its stored name (`None` when new), content and
/// relationship id (`None` when there is none yet).
type SheetPart = (Option<String>, Vec<u8>, Option<String>);

fn load_comments(wb: &mut Workbook, i: usize) -> Result<SheetPart> {
    if let Some(c) = &wb.shell(i)?.comments {
        return Ok((c.part.clone(), c.xml.clone(), Some(c.rel_id.clone())));
    }
    let sheet = wb.worksheet_part(i)?.to_owned();
    let rel = wb
        .shell(i)?
        .rels
        .items
        .iter()
        .find(|r| !r.external && rel_is(&r.rel_type, "comments"));
    if let Some((id, target)) = rel.map(|r| (r.id.clone(), r.target.clone())) {
        let part = wb.pkg.checked_target(&sheet, &target)?;
        let xml = wb.pkg.part(&part)?.ok_or_else(|| {
            Error::corrupt("the comments part is missing").context(part_context(&part))
        })?;
        let xml = xml.into_owned();
        wb.check_not_shared(i, &part)?;
        return Ok((Some(part), xml, Some(id)));
    }
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n\
         <comments xmlns=\"{MAIN_NS}\"><authors></authors><commentList></commentList></comments>"
    );
    Ok((None, xml.into_bytes(), None))
}

pub(super) fn load_vml(wb: &mut Workbook, i: usize) -> Result<SheetPart> {
    let limits = wb.limits.clone();
    let sheet = wb.worksheet_part(i)?.to_owned();
    let shell = wb.shell(i)?;
    if let Some(v) = &shell.vml {
        return Ok((v.part.clone(), v.xml.clone(), Some(v.rel_id.clone())));
    }
    shell.guard("legacyDrawing")?;
    let drawing = shell.elem("legacyDrawing", &limits)?;
    if let Some(id) = drawing.as_ref().and_then(Shell::rel_id) {
        let target = shell
            .rels
            .items
            .iter()
            .find(|r| r.id == id && !r.external && rel_is(&r.rel_type, "vmlDrawing"))
            .map(|r| r.target.clone())
            .ok_or_else(|| Error::corrupt("the legacy drawing has no relationship"))?;
        let part = wb.pkg.checked_target(&sheet, &target)?;
        let xml = wb.pkg.part(&part)?.ok_or_else(|| {
            Error::corrupt("the legacy drawing part is missing").context(part_context(&part))
        })?;
        let xml = xml.into_owned();
        wb.check_not_shared(i, &part)?;
        return Ok((Some(part), xml, Some(id.to_owned())));
    }
    let xml = format!(
        "<xml xmlns:v=\"{V_NS}\" xmlns:o=\"{O_NS}\" xmlns:x=\"{X_NS}\">\
         <o:shapelayout v:ext=\"edit\"><o:idmap v:ext=\"edit\" data=\"{}\"/></o:shapelayout>\
         {SHAPE_TYPE}</xml>",
        i + 1
    );
    Ok((None, xml.into_bytes(), None))
}

/// The `<comment>` of the cell and its author, checked to be a note.
fn find_comment(root: &Elem, at: CellRef) -> Result<Option<&Elem>> {
    let found = root.child("commentList").and_then(|l| {
        l.all("comment")
            .find(|c| c.attr("ref").and_then(|r| r.trim().parse().ok()) == Some(at))
    });
    let author = found.and_then(|c| c.num::<usize>("authorId"));
    if let Some(i) = author
        && authors(root).get(i).is_some_and(|a| is_threaded(a))
    {
        return Err(Error::unsupported(
            "the cell has a threaded comment, which cannot be edited yet",
        ));
    }
    Ok(found)
}

/// The comments part without the comment of the cell; `None` when the cell
/// has none.
fn drop_comment(xml: &[u8], at: CellRef, limits: &Limits) -> Result<Option<Vec<u8>>> {
    let root = Elem::parse(xml, limits)?;
    if root.local() != "comments" {
        return Err(Error::corrupt("the root element is not <comments>"));
    }
    Ok(find_comment(&root, at)?.map(|c| without(xml, &[c])))
}

/// The comments part with the comment of the cell added or replaced.
fn put_comment(
    xml: &[u8],
    at: CellRef,
    comment: &Comment,
    limits: &Limits,
) -> Result<Option<Vec<u8>>> {
    let root = Elem::parse(xml, limits)?;
    if root.local() != "comments" {
        return Err(Error::corrupt("the root element is not <comments>"));
    }
    let p = root.prefix().to_owned();
    let mut xml = xml.to_vec();
    find_comment(&root, at)?;
    let known = authors(&root);
    let author = match known.iter().position(|a| *a == comment.author) {
        Some(i) => i,
        None => {
            let name = encode_ooxml_x(&comment.author);
            let el = format!("<{p}author>{}</{p}author>", escape_text(&name));
            xml = match root.child("authors") {
                Some(a) => insert_child(&xml, a, el.as_bytes(), |_| false),
                None => {
                    let el = format!("<{p}authors>{el}</{p}authors>");
                    insert_child(&xml, &root, el.as_bytes(), |_| true)
                }
            };
            known.len()
        }
    };
    let text = encode_ooxml_x(&comment.text).into_owned();
    let text = format!(
        concat!(
            "<{p}text><{p}r><{p}rPr><{p}sz val=\"9\"/><{p}color indexed=\"81\"/>",
            "<{p}rFont val=\"Tahoma\"/><{p}family val=\"2\"/></{p}rPr>",
            "<{p}t xml:space=\"preserve\">{t}</{p}t></{p}r></{p}text>"
        ),
        p = p,
        t = escape_text(&text)
    );
    let root = Elem::parse(&xml, limits)?;
    // A replaced comment keeps its own attributes (its id, its shape).
    if let Some(old) = find_comment(&root, at)? {
        xml = match old.child("text") {
            Some(t) => splice(&xml, t.start, t.end, text.as_bytes()),
            None => insert_child(&xml, old, text.as_bytes(), |_| true),
        };
        let sets = [("authorId", Some(author.to_string()))];
        return set_attrs(&xml, old.start, &sets, limits).map(Some);
    }
    let el = format!(r#"<{p}comment ref="{at}" authorId="{author}">{text}</{p}comment>"#);
    xml = match root.child("commentList") {
        Some(l) => insert_child(&xml, l, el.as_bytes(), |_| false),
        None => {
            let el = format!("<{p}commentList>{el}</{p}commentList>");
            insert_child(&xml, &root, el.as_bytes(), |n| n != "authors")
        }
    };
    Ok(Some(xml))
}

/// Adds the comment box of the cell to the VML drawing or removes it. An
/// existing box stays as it is when the comment is only replaced.
fn edit_shape(
    xml: &[u8],
    at: CellRef,
    comment: Option<&Comment>,
    sheet: usize,
    limits: &Limits,
) -> Result<Vec<u8>> {
    let root = Elem::parse(xml, limits)?;
    if root.name != "xml" {
        return Err(Error::corrupt("the root element is not <xml>"));
    }
    let is_box = |s: &&Elem| {
        s.local() == "shape"
            && s.child("ClientData").is_some_and(|d| {
                let n = |name| {
                    d.child(name)
                        .and_then(|c| c.text.trim().parse::<u32>().ok())
                };
                d.attr("ObjectType") == Some("Note")
                    && n("Row") == Some(at.row)
                    && n("Column") == Some(u32::from(at.col))
            })
    };
    let old: Vec<_> = root.children.iter().filter(is_box).collect();
    let Some(comment) = comment else {
        return Ok(without(xml, &old));
    };
    if !old.is_empty() {
        return Ok(xml.to_vec());
    }
    let ids = root
        .children
        .iter()
        .filter_map(|s| s.attr("id")?.strip_prefix("_x0000_s")?.parse::<u32>().ok());
    let id = ids.max().map_or_else(
        || {
            let block = root
                .child("shapelayout")
                .and_then(|l| l.child("idmap"))
                .and_then(|m| {
                    m.attr("data")?
                        .split(',')
                        .next()?
                        .trim()
                        .parse::<u32>()
                        .ok()
                })
                .unwrap_or(u32::try_from(sheet + 1).unwrap_or(1));
            block.saturating_mul(1024).saturating_add(1)
        },
        |n| n.saturating_add(1),
    );
    let mut new = String::new();
    let has_type = root
        .children
        .iter()
        .any(|s| s.local() == "shapetype" && s.attr("id") == Some("_x0000_t202"));
    if !has_type {
        new.push_str(SHAPE_TYPE);
    }
    new.push_str(&shape(at, &comment.text, id));
    // Our names need these prefixes, which every writer of such drawings
    // declares on the root.
    for (prefix, ns) in [("xmlns:v", V_NS), ("xmlns:o", O_NS), ("xmlns:x", X_NS)] {
        if root.attr(prefix) != Some(ns) {
            return Err(Error::unsupported(
                "the sheet's legacy drawing uses unusual namespace prefixes",
            ));
        }
    }
    Ok(insert_child(xml, &root, new.as_bytes(), |_| false))
}

/// A comment box right of the cell, tall enough for `text`.
fn shape(at: CellRef, text: &str, id: u32) -> String {
    // About 24 characters fit on a line and one line in a row.
    let lines: usize = text
        .split('\n')
        .map(|l| l.chars().count().div_ceil(24).max(1))
        .sum();
    let height = u32::try_from(lines.clamp(4, 20)).unwrap_or(4) + 1;
    let top = at.row.saturating_sub(1).min(MAX_ROWS - 1 - height);
    let left = (at.col + 1).min(MAX_COLS - 4);
    format!(
        concat!(
            r##"<v:shape id="_x0000_s{id}" type="#_x0000_t202" style="position:absolute;"##,
            r##"margin-left:59.25pt;margin-top:1.5pt;width:144pt;height:{h}pt;z-index:1;"##,
            r##"visibility:hidden" fillcolor="#ffffe1" o:insetmode="auto">"##,
            r##"<v:fill color2="#ffffe1"/><v:shadow color="black" obscured="t"/>"##,
            r##"<v:path o:connecttype="none"/><v:textbox style="mso-direction-alt:auto">"##,
            r##"<div style="text-align:left"></div></v:textbox><x:ClientData ObjectType="Note">"##,
            r##"<x:MoveWithCells/><x:SizeWithCells/>"##,
            r##"<x:Anchor>{l}, 15, {t}, 10, {r}, 15, {b}, 4</x:Anchor><x:AutoFill>False</x:AutoFill>"##,
            r##"<x:Row>{row}</x:Row><x:Column>{col}</x:Column></x:ClientData></v:shape>"##
        ),
        id = id,
        h = height * 15,
        l = left,
        t = top,
        r = left + 3,
        b = top + height,
        row = at.row,
        col = at.col
    )
}

impl Shell {
    /// Adds relationship `id` of transitional type `kind`.
    pub(super) fn add_rel(&mut self, id: &str, kind: &str, target: String, external: bool) {
        self.rels.items.push(crate::package::Relationship {
            id: id.to_owned(),
            rel_type: format!("{}/{kind}", REL_NAMESPACES[0]),
            target,
            external,
        });
        self.touch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ErrorKind, Workbook};

    fn reopen(wb: &mut Workbook) -> Workbook {
        Workbook::from_bytes(wb.to_bytes().unwrap()).unwrap()
    }

    fn part(wb: &Workbook, name: &str) -> String {
        String::from_utf8(wb.pkg.part(name).unwrap().expect(name).into_owned()).unwrap()
    }

    const SHEET: &str = "xl/worksheets/sheet1.xml";

    #[test]
    fn urls_are_checked_and_escaped() {
        assert_eq!(
            check_url("https://a.b/ç d?x=%20%zz&y=[1]").unwrap(),
            "https://a.b/ç%20d?x=%20%25zz&y=%5B1%5D"
        );
        check_url("mailto:a@b.c").unwrap();
        for bad in [
            "",
            "example.com",
            "C:\\x.xlsx",
            "http://a\nb",
            "://x",
            "1a:x",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        assert!(check_url(&format!("http://{}", "x".repeat(2100))).is_err());
    }

    #[test]
    fn hyperlinks_round_trip() {
        let mut wb = Workbook::new();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.set_hyperlink("A1", "https://example.com/a?b=1&c=2#bölüm")
            .unwrap()
            .set_hyperlink("B2", Link::to_cell("Ali'nin", "C3").tooltip("\"git\""))
            .unwrap()
            .set_hyperlink("A1", "https://example.com/yeni")
            .unwrap();
        for bad in [Link::default(), "yok".into(), Link::url("#x")] {
            assert!(matches!(
                s.set_hyperlink("D1", bad).unwrap_err().kind(),
                ErrorKind::InvalidInput(_)
            ));
        }
        let pending = wb.sheet("Sheet1").unwrap().hyperlinks().unwrap();
        let wb = reopen(&mut wb);
        let links = wb.sheet("Sheet1").unwrap().hyperlinks().unwrap();
        assert_eq!(links, pending);
        assert_eq!(links.len(), 2);
        assert_eq!(
            links[0].1,
            Link::to_cell("Ali'nin", "C3").tooltip("\"git\"")
        );
        assert_eq!(links[0].1.location.as_deref(), Some("'Ali''nin'!C3"));
        assert_eq!(links[1].1, Link::url("https://example.com/yeni"));
        let rels = wb.pkg.rels(SHEET).unwrap();
        assert_eq!(rels.items.len(), 1, "the replaced link's target is gone");
        let mut wb = wb;
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.remove_hyperlink("A1").unwrap();
        s.remove_hyperlink("B2").unwrap();
        s.remove_hyperlink("Z9").unwrap();
        let wb = reopen(&mut wb);
        assert!(!part(&wb, SHEET).contains("hyperlink"));
        assert!(wb.pkg.rels(SHEET).unwrap().items.is_empty());
    }

    #[test]
    fn links_over_ranges_are_not_split() {
        let src = r#"<worksheet><sheetData/><hyperlinks><hyperlink ref="A1:B2" location="X!A1"/></hyperlinks></worksheet>"#;
        let mut wb = Workbook::new();
        wb.pkg.set_part(SHEET, src.into(), None).unwrap();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        assert!(s.set_hyperlink("B1", "https://a.b").is_err());
        s.remove_hyperlink("B1").unwrap();
        s.set_hyperlink("B1", "https://a.b").unwrap();
        // The root declares no prefix for the relationship id.
        let wb = reopen(&mut wb);
        assert!(part(&wb, SHEET).contains(r#"officeDocument/2006/relationships" r:id="rId1"/>"#));
        let links = wb.sheet("Sheet1").unwrap().hyperlinks().unwrap();
        assert_eq!(links[0].1, Link::url("https://a.b"));
    }

    #[test]
    fn comments_in_a_new_workbook() {
        let mut wb = Workbook::new();
        wb.add_sheet("İki").unwrap();
        for sheet in ["Sheet1", "İki"] {
            wb.sheet_mut(sheet)
                .unwrap()
                .set_comment("B2", Comment::new("Kontrol <et>\nikinci").by("Şenol"))
                .unwrap()
                .set_comment("XFD1048576", "son")
                .unwrap();
        }
        let wb = reopen(&mut wb);
        for (sheet, n) in [("Sheet1", 1), ("İki", 2)] {
            let got = wb.sheet(sheet).unwrap().comments().unwrap();
            assert_eq!(
                got,
                [
                    (
                        "B2".parse().unwrap(),
                        Comment::new("Kontrol <et>\nikinci").by("Şenol")
                    ),
                    ("XFD1048576".parse().unwrap(), Comment::new("son")),
                ]
            );
            let vml = part(&wb, &format!("xl/drawings/vmlDrawing{n}.vml"));
            assert_eq!(vml.matches("<v:shape ").count(), 2);
            assert!(
                vml.contains(&format!("_x0000_s{}\"", n * 1024 + 1)),
                "{vml}"
            );
        }
        assert!(part(&wb, SHEET).contains(r#"<legacyDrawing r:id="rId2"/>"#));
    }

    #[test]
    fn excel_comments_are_patched() {
        let bytes = crate::test_support::fixture_bytes("rich.xlsx");
        let mut wb = Workbook::from_bytes(bytes).unwrap();
        let old = part(&wb, "xl/drawings/vmlDrawing1.vml");
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.set_comment("B1", Comment::new("yeni").by("Ayşe"))
            .unwrap()
            .set_comment("C5", "ek")
            .unwrap();
        let mut wb = reopen(&mut wb);
        let got = wb.sheet("Sheet1").unwrap().comments().unwrap();
        assert_eq!(got[0].1, Comment::new("yeni").by("Ayşe"));
        assert_eq!(got[1], ("C5".parse().unwrap(), Comment::new("ek")));
        let text = part(&wb, "xl/comments1.xml");
        assert!(text.contains("xr:uid=\"{C15D3EF3"), "{text}");
        assert!(text.contains("<author>Yazar</author><author>Ayşe</author><author></author>"));
        let vml = part(&wb, "xl/drawings/vmlDrawing1.vml");
        assert!(vml.starts_with(old.strip_suffix("</xml>").unwrap()));
        assert!(vml.contains("_x0000_s1026"));
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        s.remove_comment("B1")
            .unwrap()
            .remove_comment("Q9")
            .unwrap();
        let wb = reopen(&mut wb);
        assert_eq!(wb.sheet("Sheet1").unwrap().comments().unwrap().len(), 1);
        assert!(!part(&wb, "xl/drawings/vmlDrawing1.vml").contains("_x0000_s1025"));
    }

    #[test]
    fn threaded_and_broken_comments_are_refused() {
        let bytes = crate::test_support::fixture_bytes("rich.xlsx");
        let mut wb = Workbook::from_bytes(bytes.clone()).unwrap();
        let text = part(&wb, "xl/comments1.xml").replace(">Yazar<", ">tc={1}<");
        wb.pkg
            .set_part("xl/comments1.xml", text.into(), None)
            .unwrap();
        let mut s = wb.sheet_mut("Sheet1").unwrap();
        for r in [s.remove_comment("B1").err(), s.set_comment("B1", "x").err()] {
            assert!(matches!(r.unwrap().kind(), ErrorKind::Unsupported(_)));
        }
        s.set_comment("B2", "x").unwrap();

        let mut wb = Workbook::from_bytes(bytes).unwrap();
        let vml = part(&wb, "xl/drawings/vmlDrawing1.vml").replace("</div>", "<br></div>");
        wb.pkg
            .set_part("xl/drawings/vmlDrawing1.vml", vml.into(), None)
            .unwrap();
        let e = wb
            .sheet_mut("Sheet1")
            .unwrap()
            .set_comment("B2", "x")
            .unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::Unsupported(_)), "{e}");
        assert!(wb.shells[0].as_ref().unwrap().comments.is_none());
    }
}
