//! Minimal XML DOM for deployment control files (`Control\Applications.xml` etc.).
//!
//! These documents are flat, workbench-owned lists. Parsing into a DOM and
//! writing the whole document back preserves unknown elements and attributes,
//! which is what lets the UI edit a share without dropping fields it does not
//! know about. Task-sequence *bodies* use the typed `rdt-core` model instead.

use quick_xml::events::{BytesStart, Event};
use quick_xml::XmlVersion;
use quick_xml::{Reader, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    before: String,
    after: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Element(Element),
    Text(String),
    Markup(String),
}

impl Element {
    pub fn new(name: &str) -> Self {
        Element {
            name: name.to_string(),
            attrs: Vec::new(),
            children: Vec::new(),
            before: String::new(),
            after: String::new(),
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: &str, value: &str) {
        match self.attrs.iter_mut().find(|(k, _)| k == name) {
            Some((_, v)) => *v = value.to_string(),
            None => self.attrs.push((name.to_string(), value.to_string())),
        }
    }

    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find_map(|n| match n {
            Node::Element(e) if e.name == name => Some(e),
            _ => None,
        })
    }

    pub fn child_text(&self, name: &str) -> String {
        self.child(name).map(Element::text).unwrap_or_default()
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter_map(move |n| match n {
            Node::Element(e) if e.name == name => Some(e),
            _ => None,
        })
    }

    /// Existing child, or a new empty one appended at the end.
    pub fn ensure_child(&mut self, name: &str) -> &mut Element {
        let index = self
            .children
            .iter()
            .position(|n| matches!(n, Node::Element(e) if e.name == name));
        if let Some(index) = index {
            return match &mut self.children[index] {
                Node::Element(e) => e,
                _ => unreachable!(),
            };
        }
        self.children.push(Node::Element(Element::new(name)));
        match self.children.last_mut() {
            Some(Node::Element(e)) => e,
            _ => unreachable!(),
        }
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for node in &self.children {
            if let Node::Text(t) = node {
                out.push_str(t);
            }
        }
        out.trim().to_string()
    }

    pub fn set_text(&mut self, value: &str) {
        self.children.retain(|n| !matches!(n, Node::Text(_)));
        if !value.is_empty() {
            self.children.push(Node::Text(value.to_string()));
        }
    }

    pub fn set_child_text(&mut self, name: &str, value: &str) {
        self.ensure_child(name).set_text(value);
    }

    pub fn set_child_list(&mut self, name: &str, values: &[String]) {
        let mut insert_at = None;
        let mut kept: Vec<Node> = Vec::with_capacity(self.children.len() + values.len());
        for node in self.children.drain(..) {
            if matches!(&node, Node::Element(e) if e.name == name) {
                insert_at.get_or_insert(kept.len());
                continue;
            }
            kept.push(node);
        }
        let fallback = kept
            .iter()
            .position(|n| matches!(n, Node::Element(e) if e.name == "UninstallKey" || e.name == "Reboot"))
            .unwrap_or(kept.len());
        let at = insert_at.unwrap_or(fallback);
        for (offset, value) in values.iter().enumerate() {
            let mut element = Element::new(name);
            element.set_text(value);
            kept.insert(at + offset, Node::Element(element));
        }
        self.children = kept;
    }

    pub fn write(&self) -> String {
        let mut writer = Writer::new(Vec::new());
        writer
            .write_event(Event::Decl(quick_xml::events::BytesDecl::new(
                "1.0",
                Some("utf-8"),
                None,
            )))
            .expect("writing to a Vec cannot fail");
        writer.get_mut().extend_from_slice(self.before.as_bytes());
        write_element(self, &mut writer);
        writer.get_mut().extend_from_slice(self.after.as_bytes());
        let bytes = writer.into_inner();
        let mut out = String::from_utf8(bytes).expect("XML is UTF-8");
        out.push('\n');
        out
    }
}

fn write_element(element: &Element, writer: &mut Writer<Vec<u8>>) {
    let mut start = BytesStart::new(element.name.as_str());
    for (name, value) in &element.attrs {
        // Bypass Attribute's From<(&str, &str)> escaping so escape_attr runs once
        // and also escapes \r, \n and \t.
        start.push_attribute(quick_xml::events::attributes::Attribute {
            key: quick_xml::name::QName(name.as_str()),
            value: std::borrow::Cow::Owned(escape_attr(value)),
        });
    }

    if element.children.is_empty() {
        writer
            .write_event(Event::Empty(start))
            .expect("writing to a Vec cannot fail");
        return;
    }

    writer
        .write_event(Event::Start(start))
        .expect("writing to a Vec cannot fail");
    // Between elements white space is layout: as references it would end up in one long line. Alone in
    // an element it is a value, and a reader would turn a plain CR LF into LF.
    let mixed = element.children.iter().any(|node| !matches!(node, Node::Text(_)));
    for node in &element.children {
        match node {
            Node::Element(child) => write_element(child, writer),
            Node::Text(text) => write_text(text, mixed, writer),
            Node::Markup(text) => writer.get_mut().extend_from_slice(text.as_bytes()),
        }
    }
    writer
        .write_event(Event::End(quick_xml::events::BytesEnd::new(element.name.as_str())))
        .expect("writing to a Vec cannot fail");
}

fn write_text(text: &str, mixed: bool, writer: &mut Writer<Vec<u8>>) {
    let layout = mixed && text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let escaped = if layout { text.to_string() } else { escape_text(text) };
    writer
        .write_event(Event::Text(quick_xml::events::BytesText::from_escaped(escaped)))
        .expect("writing to a Vec cannot fail");
}

/// Parse a control document. The root element is not validated here.
pub fn parse(input: &str) -> Result<Element, String> {
    let mut reader = Reader::from_str(input);
    let mut before = String::new();
    reader.config_mut().trim_text(false);

    let mut stack: Vec<Element> = Vec::new();
    let mut text = String::new();
    let mut root: Option<Element> = None;

    loop {
        let offset = reader.buffer_position() as usize;
        match reader
            .read_event()
            .map_err(|e| format!("invalid XML at byte {}: {e}", reader.buffer_position()))?
        {
            Event::Start(start) => {
                attach_text(&mut stack, &mut text);
                stack.push(element_start(&start)?);
            }
            Event::Empty(start) => {
                attach_text(&mut stack, &mut text);
                let element = element_start(&start)?;
                attach(&mut stack, &mut root, element);
            }
            Event::End(_) => {
                let mut element = stack.pop().ok_or("unexpected closing tag")?;
                append_text(&mut element, &mut text);
                attach(&mut stack, &mut root, element);
            }
            Event::Text(value) => {
                let decoded = quick_xml::escape::unescape(value.as_ref()).map_err(|e| format!("invalid text: {e}"))?;
                text.push_str(&decoded);
            }
            Event::CData(value) => {
                text.push_str(&value);
            }
            Event::GeneralRef(reference) => {
                let name = reference.as_ref();
                // &amp; &lt; &gt; &quot; &apos; first: left as text they would be escaped again on every save.
                if let Some(decoded) = quick_xml::escape::resolve_xml_entity(name) {
                    text.push_str(decoded);
                } else if let Some(decoded) = decode_reference(name) {
                    text.push(decoded);
                } else {
                    return Err(format!("unknown XML entity &{name};"));
                }
            }
            Event::DocType(ref dtd) if dtd.as_ref().contains("<!ENTITY") => {
                return Err("XML entity declarations are unsupported".into());
            }
            Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {
                let raw = &input[offset..reader.buffer_position() as usize];
                if let Some(parent) = stack.last_mut() {
                    append_text(parent, &mut text);
                    parent.children.push(Node::Markup(raw.to_string()));
                } else if let Some(root) = &mut root {
                    root.after.push_str(raw);
                } else {
                    before.push_str(raw);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    roxmltree::Document::parse_with_options(
        input,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let mut doc = root.ok_or_else(|| "empty document".to_string())?;
    doc.before = before;
    Ok(doc)
}

fn element_start(start: &BytesStart<'_>) -> Result<Element, String> {
    let name = start.name().as_ref().to_string();
    let mut element = Element::new(&name);
    for attr in start.attributes() {
        let attr = attr.map_err(|e| format!("invalid attribute: {e}"))?;
        let key = attr.key.as_ref();
        let value = attr
            .normalized_value(XmlVersion::Explicit1_0)
            .map_err(|e| format!("invalid attribute value: {e}"))?;
        element.attrs.push((key.to_string(), value.into_owned()));
    }
    Ok(element)
}

fn decode_reference(name: &str) -> Option<char> {
    let numeric = name.strip_prefix('#')?;
    let code = match numeric.strip_prefix('x').or_else(|| numeric.strip_prefix('X')) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => numeric.parse::<u32>().ok()?,
    };
    char::from_u32(code)
}

fn attach(stack: &mut [Element], root: &mut Option<Element>, element: Element) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(Node::Element(element)),
        None => *root = Some(element),
    }
}

fn attach_text(stack: &mut [Element], text: &mut String) {
    if let Some(parent) = stack.last_mut() {
        append_text(parent, text);
    } else {
        text.clear();
    }
}

fn append_text(element: &mut Element, text: &mut String) {
    if !text.is_empty() {
        element.children.push(Node::Text(std::mem::take(text)));
    }
}

fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            '\n' => out.push_str("&#xA;"),
            _ => out.push(c),
        }
    }
    out
}

/// For people: only what would read as markup is escaped.
pub(crate) fn escape_plain(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Whether two elements differ in nothing but white space between elements and the order of attributes.
pub(crate) fn same_content(a: &Element, b: &Element) -> bool {
    let attrs = |e: &Element| {
        let mut attrs = e.attrs.clone();
        attrs.sort();
        attrs
    };
    let parts = |e: &Element| -> Vec<Node> {
        let blank = |node: &Node| matches!(node, Node::Text(text) if text.trim().is_empty());
        e.children.iter().filter(|node| !blank(node)).cloned().collect()
    };
    let (left, right) = (parts(a), parts(b));
    a.name == b.name
        && attrs(a) == attrs(b)
        && left.len() == right.len()
        && left.iter().zip(&right).all(|pair| match pair {
            (Node::Element(a), Node::Element(b)) => same_content(a, b),
            (Node::Text(a), Node::Text(b)) => a.trim() == b.trim(),
            (a, b) => a == b,
        })
}

/// Reject characters illegal in XML 1.0 so saving cannot corrupt a control file.
pub fn reject_control_chars(value: &str) -> Result<(), String> {
    if let Some(ch) = value.chars().find(|&c| {
        let code = c as u32;
        (code < 0x20 && !matches!(c, '\t' | '\n' | '\r')) || matches!(code, 0xFFFE | 0xFFFF)
    }) {
        return Err(format!("text contains illegal XML 1.0 character U+{:04X}", ch as u32));
    }
    Ok(())
}

/// Validate all names, attributes and text nodes in `element` for XML 1.0 characters.
pub fn validate_element(element: &Element) -> Result<(), String> {
    for (k, v) in &element.attrs {
        reject_control_chars(k)?;
        reject_control_chars(v)?;
    }
    for node in &element.children {
        match node {
            Node::Element(child) => validate_element(child)?,
            Node::Text(text) | Node::Markup(text) => reject_control_chars(text)?,
        }
    }
    Ok(())
}

pub(crate) fn escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#xD;"),
            '\n' => out.push_str("&#xA;"),
            '\t' => out.push_str("&#x9;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_tree_and_unknown_attrs() {
        let xml = r#"<applications version="1"><application guid="{A}" hide="False"><Name>7-Zip</Name><Dependency>{B}</Dependency></application></applications>"#;
        let doc = parse(xml).unwrap();
        assert_eq!(doc.name, "applications");
        assert_eq!(doc.attr("version"), Some("1"));
        let app = doc.child("application").unwrap();
        assert_eq!(app.attr("guid"), Some("{A}"));
        assert_eq!(app.child_text("Name"), "7-Zip");

        let again = parse(&doc.write()).unwrap();
        assert_eq!(doc, again);
    }

    #[test]
    fn preserves_crlf_as_character_references() {
        let xml = r#"<root><Comments>line1&#xD;&#xA;line2</Comments></root>"#;
        let doc = parse(xml).unwrap();
        assert_eq!(doc.child_text("Comments"), "line1\r\nline2");
        let written = doc.write();
        assert!(written.contains("&#xD;&#xA;"), "{written}");
        assert_eq!(parse(&written).unwrap(), doc);
    }

    #[test]
    fn named_entities_are_read_back_so_saving_does_not_escape_them_twice() {
        let mut doc = Element::new("applications");
        let command = r#"cmd.exe /c echo "a" & echo 'b' > %PUBLIC%\out.txt < nul"#;
        doc.set_child_text("CommandLine", command);
        let mut written = doc.write();
        for _ in 0..3 {
            let read = parse(&written).unwrap();
            assert_eq!(read.child_text("CommandLine"), command);
            written = read.write();
        }
        assert_eq!(written.matches("&amp;").count(), 1, "{written}");
    }

    #[test]
    fn empty_elements_and_text_are_supported() {
        let doc = parse(r#"<a><b /><c> x </c></a>"#).unwrap();
        assert_eq!(doc.child_text("b"), "");
        assert_eq!(doc.child_text("c"), "x");
        assert!(doc.write().contains("<b/>"));
    }

    #[test]
    fn attributes_escape_once_and_reject_control_chars() {
        let mut doc = Element::new("root");
        let val = "a & \"b\" <c> >\r\n\td";
        doc.set_attr("note", val);
        let mut written = doc.write();
        for _ in 0..3 {
            let read = parse(&written).unwrap();
            // XML 1.0 preserves char-referenced \r, \n and \t across round-trips.
            assert_eq!(read.attr("note"), Some(val));
            written = read.write();
        }
        assert_eq!(written.matches("&amp;").count(), 1, "{written}");
        assert!(written.contains("&#xD;&#xA;&#x9;"), "{written}");
        assert!(reject_control_chars("ok\t\r\n").is_ok());
        assert!(reject_control_chars("bad\x00char").is_err());
        assert!(reject_control_chars("bad\x08char").is_err());
    }

    #[test]
    fn rejects_broken_xml() {
        assert!(parse("<a><b></a>").is_err());
        assert!(parse("").is_err());
        assert!(parse("<a/><b/>").is_err());
        assert!(parse("<a>&unknown;</a>").is_err());
        assert!(parse("<!DOCTYPE a [<!ENTITY x 'test'>]><a>&x;</a>").is_err());
        let custom = "<?site test?><!DOCTYPE a><a> before <b/> after <!--keep--></a><?end done?>";
        assert!(parse(custom).unwrap().write().contains(custom));
    }
}
