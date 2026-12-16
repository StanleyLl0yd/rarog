use crate::{Document, ElementData, Namespace, NodeId, NodeKind};
use std::collections::BTreeMap;

/// Resolves native disabled state for HTML buttons, inputs, selects and textareas.
/// Reuse within a traversal to avoid rescanning a fieldset's children for each control.
pub struct DisabledFormControls<'a> {
    document: &'a Document,
    first_legends: BTreeMap<NodeId, Option<NodeId>>,
}

impl<'a> DisabledFormControls<'a> {
    pub fn new(document: &'a Document) -> Self {
        Self {
            document,
            first_legends: BTreeMap::new(),
        }
    }

    pub fn contains(&mut self, node: NodeId) -> bool {
        let Some(element) = html_element(self.document, node) else {
            return false;
        };
        if !matches!(
            element.tag_name.as_str(),
            "button" | "input" | "select" | "textarea"
        ) {
            return false;
        }
        if element.attributes.contains_key("disabled") {
            return true;
        }

        let mut branch = node;
        while let Some(parent) = self.document.node(branch).and_then(|node| node.parent) {
            if html_element(self.document, parent).is_some_and(|element| {
                element.tag_name.as_str() == "fieldset"
                    && element.attributes.contains_key("disabled")
            }) {
                if !is_legend(self.document, branch) {
                    return true;
                }
                let first_legend = self.first_legends.entry(parent).or_insert_with(|| {
                    self.document
                        .children(parent)
                        .unwrap_or(&[])
                        .iter()
                        .copied()
                        .find(|&child| is_legend(self.document, child))
                });
                if *first_legend != Some(branch) {
                    return true;
                }
            }
            branch = parent;
        }
        false
    }
}

fn html_element(document: &Document, node: NodeId) -> Option<&ElementData> {
    match &document.node(node)?.kind {
        NodeKind::Element(element) if element.namespace == Namespace::Html => Some(element),
        _ => None,
    }
}

fn is_legend(document: &Document, node: NodeId) -> bool {
    html_element(document, node).is_some_and(|element| element.tag_name.as_str() == "legend")
}
