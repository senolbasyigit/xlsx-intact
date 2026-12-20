//! Worksheet drawings, shared with the chart writer.
use super::{Shell, Workbook, Worksheet, WorksheetMut, rel_is};
use crate::package::{Relationship, Relationships};
use crate::sheet::shell::PartEdit;
use crate::xml::{
    escape_attr, escape_text, is_xml_char,
    tree::{Elem, insert_child, set_attrs, splice},
};
use crate::{CellRef, Error, IntoCellRange, IntoCellRef, Result, Rgb};
use std::collections::HashSet;
const DRAW: &str = "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
const ART: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const DRAW_CT: &str = "application/vnd.openxmlformats-officedocument.drawing+xml";

/// A top-left cell and size in pixels at 96 dpi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    /// Cell the drawing moves with.
    pub at: CellRef,
    /// X offset in pixels.
    pub x: u32,
    /// Y offset in pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}
impl Anchor {
    /// Position a drawing at the corner of a cell.
    pub fn new(at: impl IntoCellRef, width: u32, height: u32) -> Result<Self> {
        let a = Self {
            at: at.into_cell_ref()?,
            x: 0,
            y: 0,
            width,
            height,
        };
        a.check()?;
        Ok(a)
    }
    /// Offset from the cell's upper left.
    pub fn offset(mut self, x: u32, y: u32) -> Self {
        self.x = x;
        self.y = y;
        self
    }
    fn check(self) -> Result<()> {
        CellRef::new(self.at.row, self.at.col)?;
        if self.width == 0
            || self.height == 0
            || [self.x, self.y, self.width, self.height]
                .into_iter()
                .any(|v| v > 1_000_000)
        {
            return Err(Error::invalid_input("invalid drawing size or offset"));
        }
        Ok(())
    }
    fn wrap(self, obj: &str) -> String {
        let emu = |v| u64::from(v) * 9525u64;
        format!(
            r#"<xdr:oneCellAnchor xmlns:xdr="{DRAW}" xmlns:a="{ART}" xmlns:r="{REL}"><xdr:from><xdr:col>{}</xdr:col><xdr:colOff>{}</xdr:colOff><xdr:row>{}</xdr:row><xdr:rowOff>{}</xdr:rowOff></xdr:from><xdr:ext cx="{}" cy="{}"/>{obj}<xdr:clientData/></xdr:oneCellAnchor>"#,
            self.at.col,
            emu(self.x),
            self.at.row,
            emu(self.y),
            emu(self.width),
            emu(self.height)
        )
    }
}
/// Geometry of a worksheet shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    /// Rectangle.
    Rectangle,
    /// Arrow pointing right.
    Arrow,
    /// Text without a filled background.
    TextBox,
}
/// A worksheet shape, optionally bound to a macro in this workbook.
#[derive(Clone, Debug)]
pub struct Shape {
    /// Geometry.
    pub kind: ShapeKind,
    /// Caption.
    pub text: String,
    /// Background color.
    pub fill: Rgb,
    /// Text color.
    pub color: Rgb,
    /// Existing procedure name in the workbook.
    pub macro_name: Option<String>,
}
impl Shape {
    /// Create a shape with a caption.
    pub fn new(kind: ShapeKind, text: &str) -> Self {
        Self {
            kind,
            text: text.into(),
            fill: Rgb(36, 87, 147),
            color: if kind == ShapeKind::TextBox {
                Rgb(0, 0, 0)
            } else {
                Rgb(255, 255, 255)
            },
            macro_name: None,
        }
    }
    /// Associate an existing macro without running it.
    pub fn assign_macro(mut self, name: &str) -> Self {
        self.macro_name = Some(name.into());
        self
    }
}
/// A picture, chart or shape, identified within its drawing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrawingInfo {
    /// Non-visual drawing id.
    pub id: u32,
    /// Name in Excel's selection pane.
    pub name: String,
    /// Element type, such as pic, sp or graphicFrame.
    pub kind: String,
    /// Top-left cell when attached to a worksheet cell.
    pub at: Option<CellRef>,
    /// Macro assigned to this shape, if any.
    pub macro_name: Option<String>,
}
fn rgb(Rgb(r, g, b): Rgb) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}
fn check_macro(wb: &Workbook, name: &str) -> Result<()> {
    if !wb.has_vba()
        || name.len() > 255
        || !name.split('.').all(|n| {
            n.starts_with(char::is_alphabetic) && n.chars().all(|c| c == '_' || c.is_alphanumeric())
        })
    {
        return Err(Error::invalid_input(
            "expected a local macro name and a workbook with VBA",
        ));
    }
    Ok(())
}
fn check_text(s: &str) -> Result<()> {
    if s.encode_utf16().count() > 32767 || !s.chars().all(is_xml_char) {
        return Err(Error::invalid_input("invalid drawing text"));
    }
    Ok(())
}
pub(super) struct Drawing {
    pub(super) path: String,
    pub(super) data: Vec<u8>,
    pub(super) root: Elem,
    pub(super) rels: Relationships,
    shell: Option<Shell>,
}
fn visit(e: &Elem, f: &mut impl FnMut(&Elem)) {
    if e.local() == "Fallback" {
        return;
    }
    f(e);
    for c in &e.children {
        visit(c, f)
    }
}
pub(super) fn object(anchor: &Elem) -> Option<(&Elem, &Elem)> {
    for e in &anchor.children {
        if e.local() == "AlternateContent"
            && let Some(choice) = e.child("Choice")
            && let Some(obj) = object(choice)
        {
            return Some(obj);
        }
        for nv in &e.children {
            if let Some(prop) = nv.child("cNvPr") {
                return Some((e, prop));
            }
        }
    }
    None
}
impl Drawing {
    fn next_id(&self) -> Result<u32> {
        let mut used = HashSet::new();
        let mut duplicate = false;
        visit(&self.root, &mut |e| {
            if e.local() == "cNvPr"
                && let Some(n) = e.num::<u32>("id")
            {
                duplicate |= n != 0 && !used.insert(n)
            }
        });
        if duplicate {
            return Err(Error::unsupported("ambiguous drawing id"));
        }
        (1..u32::MAX)
            .find(|i| !used.contains(i))
            .ok_or_else(|| Error::limit("max_parts"))
    }
    fn next_rel(&self) -> String {
        let mut ids: HashSet<_> = self.rels.items.iter().map(|r| r.id.clone()).collect();
        visit(&self.root, &mut |e| {
            for (_, v) in &e.attrs {
                if v.starts_with("rId") {
                    ids.insert(v.clone());
                }
            }
        });
        (1..)
            .map(|i| format!("rId{i}"))
            .find(|r| !ids.contains(r))
            .unwrap_or_default()
    }
    pub(super) fn target(&self, wb: &Workbook, id: &str, kind: &str) -> Result<String> {
        let r = unique_rel(&self.rels, id, kind)?;
        let p = wb.pkg.checked_target(&self.path, &r.target)?;
        Ok(wb.pkg.stored_name(&p).unwrap_or(&p).to_owned())
    }
}
fn unique_rel<'a>(rels: &'a Relationships, id: &str, kind: &str) -> Result<&'a Relationship> {
    let mut iter = rels.items.iter().filter(|r| r.id == id);
    let r = iter
        .next()
        .ok_or_else(|| Error::corrupt("missing drawing relationship"))?;
    if iter.next().is_some()
        || r.external
        || !(rel_is(&r.rel_type, kind)
            || kind == "chartEx"
                && r.rel_type == "http://schemas.microsoft.com/office/2014/relationships/chartEx")
    {
        return Err(Error::unsupported(
            "ambiguous or external drawing relationship",
        ));
    }
    Ok(r)
}
impl Workbook {
    pub(super) fn drawing(&self, i: usize, create: bool) -> Result<Option<Drawing>> {
        let sheet = self.worksheet_part(i)?;
        let shell = self.shell_view(i)?;
        shell.guard("drawing")?;
        let (path, data, shell) = if let Some(e) = shell.elem("drawing", &self.limits)? {
            let id = Shell::rel_id(&e).ok_or_else(|| Error::corrupt("missing drawing id"))?;
            let r = unique_rel(&shell.rels, id, "drawing")?;
            let p = self.pkg.checked_target(sheet, &r.target)?;
            let path = self.pkg.stored_name(&p).unwrap_or(&p);
            if self.pkg.stored_name(path).is_some() && self.pkg.content_type(path) != Some(DRAW_CT)
            {
                return Err(Error::corrupt("wrong drawing content type"));
            }
            (path.to_owned(), self.current_part(path)?.into_owned(), None)
        } else if create {
            let mut shell = shell.into_owned();
            if shell.rels.items.len() >= self.limits.max_relationships {
                return Err(Error::limit("max_relationships"));
            }
            let (p, target) = self.allocate_part(sheet, "../drawings/drawing", ".xml")?;
            let [id, _] = shell.fresh_rel_ids()?;
            let el = format!("<{}drawing{}/>", shell.prefix, shell.rel_attr(&id));
            shell.add_rel(&id, "drawing", target, false);
            shell.put("drawing", Some(el.into_bytes()));
            (
                p,
                format!(r#"<xdr:wsDr xmlns:xdr="{DRAW}" xmlns:a="{ART}"/>"#).into_bytes(),
                Some(shell),
            )
        } else {
            return Ok(None);
        };
        let root = Elem::parse(&data, &self.limits)?;
        if root.local() != "wsDr" {
            return Err(Error::corrupt("invalid spreadsheet drawing"));
        }
        let rels = match self.pending.rels.get(&path) {
            Some(v) => v.clone(),
            None => self.pkg.rels(&path)?,
        };
        Ok(Some(Drawing {
            path,
            data,
            root,
            rels,
            shell,
        }))
    }
}
pub(super) struct Resource {
    pub(super) kind: &'static str,
    pub(super) stem: &'static str,
    pub(super) ext: &'static str,
    pub(super) ct: &'static str,
    pub(super) data: Vec<u8>,
}
impl WorksheetMut<'_> {
    pub(super) fn add_object(
        &mut self,
        anchor: Anchor,
        resource: Option<Resource>,
        render: impl FnOnce(u32, &str) -> String,
    ) -> Result<u32> {
        anchor.check()?;
        let mut d = self
            .wb
            .drawing(self.i, true)?
            .ok_or_else(|| Error::corrupt("missing drawing"))?;
        self.wb.check_not_shared(self.i, &d.path)?;
        let id = d.next_id()?;
        let rid = d.next_rel();
        let payload = anchor.wrap(&render(id, &rid));
        let data = insert_child(&d.data, &d.root, payload.as_bytes(), |e| e == "extLst");
        self.wb.check_part_size(&d.path, data.len())?;
        if let Some(res) = resource {
            if d.rels.items.len() >= self.wb.limits.max_relationships {
                return Err(Error::limit("max_relationships"));
            }
            let (path, target) = self.wb.allocate_part(&d.path, res.stem, res.ext)?;
            self.wb.check_part_size(&path, res.data.len())?;
            if res.kind == "chartEx" {
                super::chart::extended::stage_styles(self.wb, &path)?;
            }
            d.rels.items.push(Relationship {
                id: rid,
                rel_type: if res.kind == "chartEx" {
                    "http://schemas.microsoft.com/office/2014/relationships/chartEx".into()
                } else {
                    format!("{REL}/{}", res.kind)
                },
                target,
                external: false,
            });
            self.wb.pending.rels.insert(d.path.clone(), d.rels);
            self.wb.pending.put(path, res.data, res.ct);
        }
        self.wb.pending.put(d.path, data, DRAW_CT);
        if let Some(s) = d.shell {
            self.wb.shells[self.i] = Some(s)
        }
        Ok(id)
    }
    /// Embed a PNG or JPEG, without transcoding it. Returns its drawing id.
    pub fn add_image(&mut self, anchor: Anchor, bytes: &[u8], description: &str) -> Result<u32> {
        check_text(description)?;
        if bytes.len() as u64 > self.wb.limits.max_part_size {
            return Err(Error::limit("max_part_size"));
        }
        let (ext, ct) = image_format(bytes)?;
        let res = Resource {
            kind: "image",
            stem: "../media/image",
            ext,
            ct,
            data: bytes.to_owned(),
        };
        self.add_object(anchor,Some(res),|id,rid|format!(r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="{id}" name="Picture {id}" descr="{}"/><xdr:cNvPicPr><a:picLocks noChangeAspect="1"/></xdr:cNvPicPr></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>"#,escape_attr(description)))
    }
    /// Draw a shape with optional text and a local macro assignment.
    pub fn add_shape(&mut self, anchor: Anchor, shape: &Shape) -> Result<u32> {
        check_text(&shape.text)?;
        if let Some(m) = &shape.macro_name {
            check_macro(self.wb, m)?
        }
        let action = shape
            .macro_name
            .as_ref()
            .map(|m| format!(r#" macro="{m}""#))
            .unwrap_or_default();
        let geom = if shape.kind == ShapeKind::Arrow {
            "rightArrow"
        } else {
            "rect"
        };
        let textbox = shape.kind == ShapeKind::TextBox;
        let props = if textbox { r#" txBox="1""# } else { "" };
        let fill = if textbox {
            "<a:noFill/>".to_string()
        } else {
            format!(
                r#"<a:solidFill><a:srgbClr val="{}"/></a:solidFill>"#,
                rgb(shape.fill)
            )
        };
        self.add_object(anchor,None,|id,_|format!(r#"<xdr:sp{action}><xdr:nvSpPr><xdr:cNvPr id="{id}" name="Shape {id}"/><xdr:cNvSpPr{props}/></xdr:nvSpPr><xdr:spPr><a:prstGeom prst="{geom}"><a:avLst/></a:prstGeom>{fill}<a:ln><a:noFill/></a:ln></xdr:spPr><xdr:txBody><a:bodyPr anchor="ctr"/><a:lstStyle/><a:p><a:pPr algn="ctr"/><a:r><a:rPr sz="1100"><a:solidFill><a:srgbClr val="{}"/></a:solidFill></a:rPr><a:t>{}</a:t></a:r></a:p></xdr:txBody></xdr:sp>"#,rgb(shape.color),escape_text(&shape.text)))
    }
    /// Move or resize a single-cell drawing without editing its picture data.
    pub fn set_drawing_anchor(&mut self, id: u32, anchor: Anchor) -> Result<&mut Self> {
        anchor.check()?;
        let missing = || Error::not_found("drawing object");
        let d = self.wb.drawing(self.i, false)?.ok_or_else(missing)?;
        self.wb.check_not_shared(self.i, &d.path)?;
        d.next_id()?;
        let tag = d
            .root
            .children
            .iter()
            .find(|e| object(e).is_some_and(|(_, p)| p.num::<u32>("id") == Some(id)))
            .ok_or_else(missing)?;
        if tag.local() != "oneCellAnchor" {
            return Err(Error::unsupported("expected a one-cell anchor"));
        }
        let from = tag.child("from").ok_or_else(missing)?;
        let size = tag.child("ext").ok_or_else(missing)?;
        if size.start < from.end {
            return Err(Error::corrupt("misordered drawing anchor"));
        }
        let mut data = set_attrs(
            &d.data,
            size.start,
            &[
                ("cx", Some((u64::from(anchor.width) * 9525).to_string())),
                ("cy", Some((u64::from(anchor.height) * 9525).to_string())),
            ],
            &self.wb.limits,
        )?;
        let p = from.prefix();
        let coord = format!(
            "<{p}from><{p}col>{}</{p}col><{p}colOff>{}</{p}colOff><{p}row>{}</{p}row><{p}rowOff>{}</{p}rowOff></{p}from>",
            anchor.at.col,
            u64::from(anchor.x) * 9525,
            anchor.at.row,
            u64::from(anchor.y) * 9525
        );
        data = splice(&data, from.start, from.end, coord.as_bytes());
        self.wb.check_part_size(&d.path, data.len())?;
        self.wb.pending.put(d.path, data, DRAW_CT);
        Ok(self)
    }
    /// Insert a Forms button across an inclusive range, sharing the VML
    /// drawing with cell notes. VBA is never generated or executed.
    pub fn add_button(
        &mut self,
        area: impl IntoCellRange,
        caption: &str,
        action: Option<&str>,
    ) -> Result<u32> {
        check_text(caption)?;
        if let Some(m) = action {
            check_macro(self.wb, m)?
        }
        let (a, b) = self.range(area)?;
        let end = CellRef::new(b.row + 1, b.col + 1)?;
        let (part, bytes, rel) = super::links::load_vml(self.wb, self.i)?;
        let root = Elem::parse(&bytes, &self.wb.limits)?;
        if root.name != "xml"
            || root.attr("xmlns:v") != Some("urn:schemas-microsoft-com:vml")
            || root.attr("xmlns:x") != Some("urn:schemas-microsoft-com:office:excel")
            || root.attr("xmlns:o") != Some("urn:schemas-microsoft-com:office:office")
        {
            return Err(Error::unsupported("unrecognized legacy drawing namespaces"));
        }
        let mut max = u32::try_from(self.i + 1)
            .ok()
            .and_then(|n| n.checked_mul(1024))
            .ok_or_else(|| Error::limit("max_sheets"))?;
        for c in &root.children {
            for key in ["id", "o:spid"] {
                if let Some(v) = c
                    .attr(key)
                    .and_then(|v| v.strip_prefix("_x0000_s"))
                    .and_then(|s| s.parse().ok())
                {
                    max = max.max(v)
                }
            }
        }
        let id = max
            .checked_add(1)
            .ok_or_else(|| Error::unsupported("no free shape id"))?;
        let mut xml = String::new();
        if !root
            .all("shapetype")
            .any(|e| e.attr("id") == Some("_x0000_t201"))
        {
            xml.push_str(r#"<v:shapetype id="_x0000_t201" coordsize="21600,21600" o:spt="201" path="m,l,21600r21600,l21600,xe"><v:stroke joinstyle="miter"/><v:path shadowok="f" o:extrusionok="f" strokeok="f" fillok="f" o:connecttype="rect"/><o:lock v:ext="edit" shapetype="t"/></v:shapetype>"#);
        }
        let action = action
            .map(|m| format!("<x:FmlaMacro>{m}</x:FmlaMacro>"))
            .unwrap_or_default();
        xml.push_str(&format!(r##"<v:shape id="_x0000_s{id}" type="#_x0000_t201" style="position:absolute;width:100pt;height:25pt;z-index:1" o:button="t" fillcolor="buttonFace [67]" o:insetmode="auto"><v:fill color2="buttonFace [67]" o:detectmouseclick="t"/><o:lock v:ext="edit" rotation="t"/><v:textbox><div style="text-align:center"><font face="Calibri" size="220" color="#000000">{}</font></div></v:textbox><x:ClientData ObjectType="Button"><x:Anchor>{}, 0, {}, 0, {}, 0, {}, 0</x:Anchor><x:AutoFill>False</x:AutoFill>{action}<x:TextHAlign>Center</x:TextHAlign><x:TextVAlign>Center</x:TextVAlign></x:ClientData></v:shape>"##,escape_text(caption),a.col,a.row,end.col,end.row));
        let xml = insert_child(&bytes, &root, xml.as_bytes(), |_| false);
        if xml.len() as u64 > self.wb.limits.max_part_size {
            return Err(Error::limit("max_part_size"));
        }
        let limit = self.wb.limits.max_relationships;
        let s = self.wb.shell(self.i)?;
        let rel_id = if let Some(id) = rel {
            id
        } else {
            if s.rels.items.len() >= limit {
                return Err(Error::limit("max_relationships"));
            }
            let [id, _] = s.fresh_rel_ids()?;
            s.add_rel(&id, "vmlDrawing", String::new(), false);
            let v = format!("<{}legacyDrawing{}/>", s.prefix, s.rel_attr(&id));
            s.put("legacyDrawing", Some(v.into_bytes()));
            id
        };
        s.vml = Some(PartEdit { part, rel_id, xml });
        s.touch();
        Ok(id)
    }
}
impl Worksheet<'_> {
    /// Top-level objects on the sheet's DrawingML canvas.
    pub fn drawings(&self) -> Result<Vec<DrawingInfo>> {
        let Some(d) = self.wb.drawing(self.i, false)? else {
            return Ok(vec![]);
        };
        let mut result = vec![];
        for anchor in &d.root.children {
            if let Some((obj, prop)) = object(anchor) {
                let at = anchor.child("from").and_then(|f| {
                    CellRef::new(
                        f.child("row")?.text.parse().ok()?,
                        f.child("col")?.text.parse().ok()?,
                    )
                    .ok()
                });
                result.push(DrawingInfo {
                    id: prop
                        .num("id")
                        .ok_or_else(|| Error::corrupt("missing drawing id"))?,
                    name: prop.attr("name").unwrap_or_default().into(),
                    kind: obj.local().into(),
                    at,
                    macro_name: obj
                        .attr("macro")
                        .filter(|m| !m.is_empty())
                        .map(String::from),
                });
            }
        }
        Ok(result)
    }
    /// Original bytes of an embedded picture. Linked resources are never fetched.
    pub fn image_bytes(&self, id: u32) -> Result<Vec<u8>> {
        let missing = || Error::not_found("embedded picture");
        let d = self.wb.drawing(self.i, false)?.ok_or_else(missing)?;
        let pic = d
            .root
            .children
            .iter()
            .filter_map(object)
            .find(|(e, p)| e.local() == "pic" && p.num::<u32>("id") == Some(id))
            .ok_or_else(missing)?
            .0;
        let blip = pic
            .child("blipFill")
            .and_then(|e| e.child("blip"))
            .ok_or_else(missing)?;
        let rid = blip
            .attrs
            .iter()
            .find(|(k, _)| k.ends_with(":embed"))
            .ok_or_else(missing)?;
        let path = d.target(self.wb, &rid.1, "image")?;
        Ok(self.wb.current_part(&path)?.into_owned())
    }
}
fn image_format(bytes: &[u8]) -> Result<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && valid_png(&bytes[8..]) {
        return Ok((".png", "image/png"));
    }
    if bytes.starts_with(&[255, 216, 255])
        && bytes.ends_with(&[255, 217])
        && valid_jpeg(&bytes[2..])
    {
        return Ok((".jpeg", "image/jpeg"));
    }
    Err(Error::invalid_input("expected PNG or JPEG data"))
}

// Validate the container without decompressing pixel data.
fn valid_png(mut bytes: &[u8]) -> bool {
    let mut header = false;
    let mut pixels = false;
    while bytes.len() >= 12 {
        let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
        if len > bytes.len() - 12 {
            return false;
        }
        let chunk = &bytes[4..8 + len];
        if crate::codec::crc32::crc32(chunk).to_be_bytes() != bytes[8 + len..12 + len] {
            return false;
        }
        bytes = &bytes[12 + len..];
        match &chunk[..4] {
            b"IHDR" => {
                if header || len != 13 || chunk[4..8] == [0; 4] || chunk[8..12] == [0; 4] {
                    return false;
                }
                header = true;
            }
            b"IDAT" => pixels |= len > 0,
            b"IEND" => return bytes.is_empty() && len == 0 && header && pixels,
            _ => (),
        }
    }
    false
}

fn valid_jpeg(mut bytes: &[u8]) -> bool {
    let mut frame = false;
    while let Some(rest) = bytes.strip_prefix(&[255]) {
        bytes = rest;
        while bytes.first() == Some(&255) {
            bytes = &bytes[1..];
        }
        if bytes.len() < 3 {
            return false;
        }
        let marker = bytes[0];
        let len = usize::from(u16::from_be_bytes([bytes[1], bytes[2]]));
        if len < 2 || len >= bytes.len() {
            return false;
        }
        match marker {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                if len < 11
                    || bytes[4..6] == [0; 2]
                    || bytes[6..8] == [0; 2]
                    || len != 8 + 3 * usize::from(bytes[8])
                {
                    return false;
                }
                frame = true;
            }
            0xda => {
                return frame
                    && len >= 8
                    && len == 6 + 2 * usize::from(bytes[3])
                    && bytes.len() > len + 3;
            }
            0 | 0xd0..=0xd9 => return false,
            _ => (),
        }
        bytes = &bytes[1 + len..];
    }
    false
}
