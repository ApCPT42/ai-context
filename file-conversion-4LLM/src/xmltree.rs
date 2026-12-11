//! Small read-only XML tree built with `quick-xml`.
//!
//! DOCX and PPTX store text in ordered XML parts. A tree keeps the order of
//! runs, paragraphs, and tables. Names and attributes are compared by their
//! local part, so namespace prefixes do not matter.

use quick_xml::Reader;
use quick_xml::events::Event;

#[derive(Debug, Default)]
pub(crate) struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

#[derive(Debug)]
pub(crate) enum Node {
    Element(Element),
    Text(String),
}

impl Element {
    fn new(name: String, attrs: Vec<(String, String)>) -> Self {
        Self {
            name,
            attrs,
            children: Vec::new(),
        }
    }

    /// First direct child with this local name.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find_map(|node| match node {
            Node::Element(element) if element.name == name => Some(element),
            _ => None,
        })
    }

    /// Direct children with this local name, in document order.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter_map(move |node| match node {
            Node::Element(element) if element.name == name => Some(element),
            _ => None,
        })
    }

    /// Attribute by exact name (`r:id`) or by local name (`id`).
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .or_else(|| {
                self.attrs
                    .iter()
                    .find(|(key, _)| key.rsplit(':').next() == Some(name))
            })
            .map(|(_, value)| value.as_str())
    }

    /// Attribute by local name only, when two prefixed names can collide.
    pub fn attr_local(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key.rsplit(':').next() == Some(name))
            .map(|(_, value)| value.as_str())
    }

    /// All descendant text, in document order.
    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for node in &self.children {
            match node {
                Node::Text(text) => out.push_str(text),
                Node::Element(element) => element.collect_text(out),
            }
        }
    }

    /// Visit every element in document order.
    pub fn walk<'a>(&'a self, visit: &mut impl FnMut(&'a Element)) {
        visit(self);
        for node in &self.children {
            if let Node::Element(element) = node {
                element.walk(visit);
            }
        }
    }
}

/// Parse an XML document into a tree. The returned element is a virtual root
/// named `#document`; its only element child is the document element.
pub(crate) fn parse(xml: &str) -> Result<Element, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut root = Element::default();
    root.name = "#document".to_string();
    let mut stack: Vec<Element> = Vec::new();
    let mut saw_root = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                stack.push(element_from(&event)?);
            }
            Ok(Event::Empty(event)) => {
                let element = element_from(&event)?;
                attach(&mut stack, &mut root, element);
            }
            Ok(Event::End(_)) => {
                let element = stack.pop().ok_or_else(|| "unexpected end tag".to_string())?;
                attach(&mut stack, &mut root, element);
            }
            Ok(Event::Text(event)) => {
                let value = event
                    .unescape()
                    .map_err(|error| format!("invalid text: {error}"))?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(value.into_owned()));
                }
            }
            Ok(Event::CData(event)) => {
                let value = String::from_utf8_lossy(event.as_ref()).into_owned();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(Node::Text(value));
                }
            }
            Ok(Event::DocType(_)) => {
                return Err("DOCTYPE is not allowed".to_string());
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
        saw_root = true;
    }

    if !saw_root || root.children.is_empty() {
        return Err("the document is empty".to_string());
    }
    if !stack.is_empty() {
        return Err("the document has unclosed elements".to_string());
    }
    Ok(root)
}

fn attach(stack: &mut Vec<Element>, root: &mut Element, element: Element) {
    match stack.last_mut() {
        Some(parent) => parent.children.push(Node::Element(element)),
        None => root.children.push(Node::Element(element)),
    }
}

fn element_from(event: &quick_xml::events::BytesStart<'_>) -> Result<Element, String> {
    let name = local_name(event.name().as_ref())?;
    let mut attrs = Vec::new();
    for attribute in event.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let key = std::str::from_utf8(attribute.key.as_ref())
            .map_err(|_| "XML attribute name is not UTF-8".to_string())?
            .to_string();
        let value = attribute
            .unescape_value()
            .map_err(|error| error.to_string())?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(Element::new(name, attrs))
}

fn local_name(raw: &[u8]) -> Result<String, String> {
    let name = std::str::from_utf8(raw).map_err(|_| "XML name is not UTF-8".to_string())?;
    Ok(name.rsplit(':').next().unwrap_or(name).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_text_and_attributes() {
        let root = parse(
            r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Halo</w:t></w:r><w:r><w:t xml:space="preserve"> dunia</w:t></w:r></w:p></w:body></w:document>"#,
        )
        .unwrap();
        let body = root.child("document").unwrap().child("body").unwrap();
        let paragraph = body.child("p").unwrap();
        assert_eq!(paragraph.text(), "Halo dunia");
        let run = paragraph.children_named("r").nth(1).unwrap();
        let text = run.child("t").unwrap();
        assert_eq!(text.attr("space"), Some("preserve"));
        assert_eq!(text.attr("xml:space"), Some("preserve"));
    }

    #[test]
    fn rejects_doctype() {
        assert!(parse("<!DOCTYPE html><html></html>").is_err());
    }
}
