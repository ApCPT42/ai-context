use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde_json::{Value, json};

use crate::converters::{Converted, OutputFile, artifact, write_csv};
use crate::error::ConvertError;
use crate::staging::sanitize_stem;

#[derive(Debug, Clone)]
struct XmlElement {
    name: String,
    attributes: Vec<XmlAttribute>,
    children: Vec<XmlNode>,
}

#[derive(Debug, Clone)]
struct XmlAttribute {
    name: String,
    value: String,
}

#[derive(Debug, Clone)]
enum XmlNode {
    Element(XmlElement),
    Text(String),
}

/// Keep the XML text and a loss-aware tree. Repeated simple child elements
/// also become a CSV table. DOCTYPE is rejected so external entities are
/// never resolved.
pub(crate) fn convert(source_stem: &str, text: &str) -> Result<Converted, ConvertError> {
    let root = parse_root(text)?;

    let tree = json!({
        "schema_version": 1,
        "root": node_to_json(&XmlNode::Element(root.clone())),
    });
    let mut tree_bytes =
        serde_json::to_vec_pretty(&tree).map_err(|error| ConvertError::InvalidXml {
            message: error.to_string(),
        })?;
    tree_bytes.push(b'\n');

    let mut converted = Converted {
        files: vec![
            OutputFile {
                path: "metadata/source.xml".to_string(),
                bytes: ensure_utf8_declaration(text).into_bytes(),
            },
            OutputFile {
                path: "metadata/xml_tree.json".to_string(),
                bytes: tree_bytes,
            },
        ],
        artifacts: vec![
            artifact("xml", "metadata/source.xml"),
            artifact("xml_tree", "metadata/xml_tree.json"),
        ],
        warnings: Vec::new(),
        summary: vec![format!("XML root: <{}>.", root.name)],
    };

    if let Some(rows) = table_from_root(&root) {
        let data_rows = rows.len() - 1;
        let columns = rows[0].len();
        let path = format!("tables/{}.csv", sanitize_stem(source_stem));
        converted.files.push(OutputFile {
            path: path.clone(),
            bytes: write_csv(&rows)?,
        });
        converted.artifacts.push(artifact("table", &path));
        converted
            .summary
            .push(format!("Table: {data_rows} rows, {columns} columns."));
    }

    Ok(converted)
}

fn parse_root(text: &str) -> Result<XmlElement, ConvertError> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().check_end_names = true;

    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => stack.push(build_element(&event)?),
            Ok(Event::Empty(event)) => {
                attach(
                    &mut stack,
                    &mut root,
                    XmlNode::Element(build_element(&event)?),
                )?;
            }
            Ok(Event::End(_)) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| invalid_xml("unexpected end tag"))?;
                attach(&mut stack, &mut root, XmlNode::Element(element))?;
            }
            Ok(Event::Text(event)) => {
                let value = event
                    .unescape()
                    .map_err(|error| invalid_xml(&error.to_string()))?
                    .trim()
                    .to_string();
                if !value.is_empty() {
                    attach(&mut stack, &mut root, XmlNode::Text(value))?;
                }
            }
            Ok(Event::CData(event)) => {
                let value = String::from_utf8_lossy(&event).trim().to_string();
                if !value.is_empty() {
                    attach(&mut stack, &mut root, XmlNode::Text(value))?;
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(ConvertError::UnsafeXml {
                    message:
                        "DOCTYPE declarations are not allowed; external entities are never resolved."
                            .to_string(),
                });
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(invalid_xml(&error.to_string())),
        }
    }

    if !stack.is_empty() {
        return Err(invalid_xml("unclosed element"));
    }
    root.ok_or_else(|| invalid_xml("no root element"))
}

fn build_element(event: &BytesStart<'_>) -> Result<XmlElement, ConvertError> {
    let name = String::from_utf8_lossy(event.name().as_ref()).into_owned();
    let mut attributes = Vec::new();
    for attribute in event.attributes() {
        let attribute = attribute.map_err(|error| invalid_xml(&error.to_string()))?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        let value = attribute
            .unescape_value()
            .map_err(|error| invalid_xml(&error.to_string()))?
            .into_owned();
        attributes.push(XmlAttribute { name: key, value });
    }
    Ok(XmlElement {
        name,
        attributes,
        children: Vec::new(),
    })
}

fn attach(
    stack: &mut [XmlElement],
    root: &mut Option<XmlElement>,
    node: XmlNode,
) -> Result<(), ConvertError> {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
        return Ok(());
    }

    match node {
        XmlNode::Element(element) => {
            if root.is_some() {
                return Err(invalid_xml("multiple root elements"));
            }
            *root = Some(element);
            Ok(())
        }
        XmlNode::Text(_) => Err(invalid_xml("text outside the root element")),
    }
}

fn node_to_json(node: &XmlNode) -> Value {
    match node {
        XmlNode::Element(element) => {
            let mut object = serde_json::Map::new();
            object.insert("type".to_string(), Value::String("element".to_string()));
            object.insert("name".to_string(), Value::String(element.name.clone()));
            if !element.attributes.is_empty() {
                object.insert(
                    "attributes".to_string(),
                    Value::Array(
                        element
                            .attributes
                            .iter()
                            .map(|attribute| {
                                json!({"name": attribute.name, "value": attribute.value})
                            })
                            .collect(),
                    ),
                );
            }
            if !element.children.is_empty() {
                object.insert(
                    "children".to_string(),
                    Value::Array(element.children.iter().map(node_to_json).collect()),
                );
            }
            Value::Object(object)
        }
        XmlNode::Text(value) => json!({"type": "text", "value": value}),
    }
}

fn table_from_root(root: &XmlElement) -> Option<Vec<Vec<String>>> {
    let rows: Vec<&XmlElement> = root
        .children
        .iter()
        .filter_map(|node| match node {
            XmlNode::Element(element) => Some(element),
            XmlNode::Text(_) => None,
        })
        .collect();
    let first = rows.first()?;
    if rows
        .iter()
        .any(|row| row.name.as_str() != first.name.as_str())
    {
        return None;
    }
    if rows.iter().any(|row| {
        row.children.iter().any(|child| match child {
            XmlNode::Element(element) => element
                .children
                .iter()
                .any(|grandchild| matches!(grandchild, XmlNode::Element(_))),
            XmlNode::Text(_) => false,
        })
    }) {
        return None;
    }

    let mut columns: Vec<String> = Vec::new();
    for row in &rows {
        for attribute in &row.attributes {
            let column = format!("@{}", attribute.name);
            if !columns.iter().any(|existing| existing == &column) {
                columns.push(column);
            }
        }
        for child in &row.children {
            if let XmlNode::Element(element) = child
                && !columns.iter().any(|existing| existing == &element.name)
            {
                columns.push(element.name.clone());
            }
        }
        let has_text = row
            .children
            .iter()
            .any(|child| matches!(child, XmlNode::Text(value) if !value.is_empty()));
        if has_text && !columns.iter().any(|column| column == "#text") {
            columns.push("#text".to_string());
        }
    }
    if columns.is_empty() {
        return None;
    }

    let mut table = Vec::with_capacity(rows.len() + 1);
    table.push(columns.clone());
    for row in rows {
        let mut values = Vec::with_capacity(columns.len());
        for column in &columns {
            let value = if let Some(attribute_name) = column.strip_prefix('@') {
                row.attributes
                    .iter()
                    .find(|attribute| attribute.name == attribute_name)
                    .map(|attribute| attribute.value.clone())
                    .unwrap_or_default()
            } else if column == "#text" {
                row.children
                    .iter()
                    .filter_map(|child| match child {
                        XmlNode::Text(value) => Some(value.as_str()),
                        XmlNode::Element(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                row.children
                    .iter()
                    .filter_map(|child| match child {
                        XmlNode::Element(element) if &element.name == column => {
                            Some(element_text(element))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            values.push(value);
        }
        table.push(values);
    }
    Some(table)
}

fn element_text(element: &XmlElement) -> String {
    element
        .children
        .iter()
        .filter_map(|child| match child {
            XmlNode::Text(value) => Some(value.as_str()),
            XmlNode::Element(_) => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn invalid_xml(message: &str) -> ConvertError {
    ConvertError::InvalidXml {
        message: message.to_string(),
    }
}

/// The saved copy is UTF-8, so its declaration must not claim UTF-16.
fn ensure_utf8_declaration(text: &str) -> String {
    if !text.starts_with("<?xml") {
        return text.to_string();
    }
    let Some(end) = text.find("?>") else {
        return text.to_string();
    };
    let declaration = &text[..end + 2];
    let rest = &text[end + 2..];
    format!("{}{rest}", rewrite_encoding(declaration))
}

fn rewrite_encoding(declaration: &str) -> String {
    let lower = declaration.to_ascii_lowercase();
    let Some(position) = lower.find("encoding") else {
        return declaration.to_string();
    };
    let after = &declaration[position + "encoding".len()..];
    let Some(rest) = after.trim_start().strip_prefix('=') else {
        return declaration.to_string();
    };
    let rest = rest.trim_start();
    let Some(quote) = rest.chars().next().filter(|value| *value == '"' || *value == '\'') else {
        return declaration.to_string();
    };
    let Some(end) = rest[1..].find(quote) else {
        return declaration.to_string();
    };
    let after_value = &rest[1 + end + 1..];
    format!(
        "{}encoding=\"UTF-8\"{after_value}",
        &declaration[..position]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_encoding_but_keeps_version() {
        assert_eq!(
            ensure_utf8_declaration(r#"<?xml version="1.0" encoding="UTF-16"?><a/>"#),
            r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#
        );
        assert_eq!(
            ensure_utf8_declaration(r#"<?xml version="1.0"?><a/>"#),
            r#"<?xml version="1.0"?><a/>"#
        );
    }

    #[test]
    fn table_needs_repeated_simple_rows() {
        let root = XmlElement {
            name: "rows".to_string(),
            attributes: Vec::new(),
            children: vec![
                XmlNode::Element(XmlElement {
                    name: "row".to_string(),
                    attributes: vec![XmlAttribute {
                        name: "id".to_string(),
                        value: "1".to_string(),
                    }],
                    children: vec![XmlNode::Element(XmlElement {
                        name: "name".to_string(),
                        attributes: Vec::new(),
                        children: vec![XmlNode::Text("Budi".to_string())],
                    })],
                }),
                XmlNode::Element(XmlElement {
                    name: "row".to_string(),
                    attributes: vec![XmlAttribute {
                        name: "id".to_string(),
                        value: "2".to_string(),
                    }],
                    children: vec![XmlNode::Element(XmlElement {
                        name: "name".to_string(),
                        attributes: Vec::new(),
                        children: vec![XmlNode::Text("Ani".to_string())],
                    })],
                }),
            ],
        };
        let table = table_from_root(&root).unwrap();
        assert_eq!(table[0], vec!["@id", "name"]);
        assert_eq!(table[1], vec!["1", "Budi"]);
        assert_eq!(table[2], vec!["2", "Ani"]);
    }

    #[test]
    fn nested_rows_are_not_forced_into_csv() {
        let root = XmlElement {
            name: "rows".to_string(),
            attributes: Vec::new(),
            children: vec![XmlNode::Element(XmlElement {
                name: "row".to_string(),
                attributes: Vec::new(),
                children: vec![XmlNode::Element(XmlElement {
                    name: "nested".to_string(),
                    attributes: Vec::new(),
                    children: vec![XmlNode::Element(XmlElement {
                        name: "deep".to_string(),
                        attributes: Vec::new(),
                        children: Vec::new(),
                    })],
                })],
            })],
        };
        assert!(table_from_root(&root).is_none());
    }
}
