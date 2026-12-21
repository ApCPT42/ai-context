//! Read text from SmartArt diagram data parts (`dgm:dataModel`).
//!
//! SmartArt nodes live in `dgm:ptLst`. A node is a `dgm:pt` with type `node`
//! or no type. Layout points (`doc`, `parTrans`, `sibTrans`, `pres`) carry no
//! user text and are skipped.

use crate::xmltree::{self, Element, Node};

/// Extract the text of each SmartArt node, in data model order. Multiple
/// paragraphs in one node are joined with a space.
pub(crate) fn parse_diagram(xml: &str) -> Result<Vec<String>, String> {
    let root = xmltree::parse(xml)?;
    let model = root
        .child("dataModel")
        .ok_or_else(|| "the part has no diagram data model".to_string())?;
    let points = model
        .child("ptLst")
        .ok_or_else(|| "the diagram has no points".to_string())?;
    let mut nodes = Vec::new();
    for point in points.children_named("pt") {
        let kind = point.attr("type").unwrap_or("node");
        if kind != "node" {
            continue;
        }
        let Some(body) = point.child("t") else {
            continue;
        };
        let mut paragraphs = Vec::new();
        for paragraph in body.children_named("p") {
            let text = paragraph_text(paragraph);
            let text = text.trim();
            if !text.is_empty() {
                paragraphs.push(text.to_string());
            }
        }
        if !paragraphs.is_empty() {
            nodes.push(paragraphs.join(" "));
        }
    }
    Ok(nodes)
}

fn paragraph_text(paragraph: &Element) -> String {
    let mut out = String::new();
    for node in &paragraph.children {
        let Node::Element(element) = node else {
            continue;
        };
        match element.name.as_str() {
            "r" | "fld" => out.push_str(&element.text()),
            "br" => out.push(' '),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_node_text_and_skips_layout_points() {
        let xml = r#"<dgm:dataModel xmlns:dgm="d" xmlns:a="a"><dgm:ptLst>
<dgm:pt modelId="doc" type="doc"><dgm:t><a:p><a:endParaRPr lang="en-US"/></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="one"><dgm:t><a:bodyPr/><a:p><a:r><a:t>Alpha</a:t></a:r></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="trans" type="parTrans"><dgm:t><a:p><a:r><a:t>Bukan node</a:t></a:r></a:p></dgm:t></dgm:pt>
<dgm:pt modelId="two" type="node"><dgm:t><a:p><a:r><a:t>Beta</a:t></a:r></a:p><a:p><a:r><a:t>kedua</a:t></a:r></a:p></dgm:t></dgm:pt>
</dgm:ptLst></dgm:dataModel>"#;
        assert_eq!(
            parse_diagram(xml).unwrap(),
            vec!["Alpha".to_string(), "Beta kedua".to_string()]
        );
    }

    #[test]
    fn reads_field_text_and_rejects_non_diagram_parts() {
        let xml = r#"<dgm:dataModel xmlns:dgm="d" xmlns:a="a"><dgm:ptLst>
<dgm:pt modelId="one"><dgm:t><a:p><a:r><a:t>Nilai </a:t></a:r><a:fld><a:t>42</a:t></a:fld></a:p></dgm:t></dgm:pt>
</dgm:ptLst></dgm:dataModel>"#;
        assert_eq!(parse_diagram(xml).unwrap(), vec!["Nilai 42".to_string()]);
        assert!(parse_diagram("<dgm:layoutDef/>").is_err());
        assert!(parse_diagram("<broken").is_err());
    }
}
