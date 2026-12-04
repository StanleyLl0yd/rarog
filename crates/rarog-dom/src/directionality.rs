use crate::{Document, ElementData, Namespace, NodeId, NodeKind};
use unicode_bidi::{BidiClass, bidi_class};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Directionality {
    LeftToRight,
    RightToLeft,
}

use Directionality::{LeftToRight, RightToLeft};

impl Document {
    /// HTML directionality of an element, independent of CSS writing direction.
    pub fn directionality(&self, mut id: NodeId) -> Option<Directionality> {
        let mut node = self.node(id)?;
        let NodeKind::Element(element) = &node.kind else {
            return None;
        };
        let mut element = element;
        loop {
            match dir_attribute(element) {
                Some("ltr") => return Some(LeftToRight),
                Some("rtl") => return Some(RightToLeft),
                Some("auto") => return self.cached_auto_directionality(id),
                _ if html_tag(element, "bdi") => {
                    return self.cached_auto_directionality(id);
                }
                _ if html_tag(element, "input") && input_type(element, "tel") => {
                    return Some(LeftToRight);
                }
                _ => {}
            }

            let Some(parent) = node.parent else {
                return Some(LeftToRight);
            };
            id = parent;
            node = self.node(id)?;
            let NodeKind::Element(parent_element) = &node.kind else {
                return Some(LeftToRight);
            };
            element = parent_element;
        }
    }

    fn cached_auto_directionality(&self, id: NodeId) -> Option<Directionality> {
        // Inheriting descendants share the same first-strong scan. Explicit direction
        // and bdi also stop an enclosing auto scan from traversing that subtree.
        self.auto_directionalities
            .get_or_init(|| {
                self.nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, node)| {
                        let NodeKind::Element(element) = &node.kind else {
                            return None;
                        };
                        let dir = dir_attribute(element);
                        if dir == Some("auto") || (dir.is_none() && html_tag(element, "bdi")) {
                            let id = NodeId::from_index(index);
                            Some((id, self.auto_directionality(id, element)))
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .get(&id)
            .copied()
    }

    fn auto_directionality(&self, id: NodeId, element: &ElementData) -> Directionality {
        // The current DOM represents initial form values only.
        if html_tag(element, "textarea") {
            return self
                .children(id)
                .unwrap_or_default()
                .iter()
                .filter_map(|child| self.node(*child))
                .find_map(|child| match &child.kind {
                    NodeKind::Text(text) => first_strong(text),
                    _ => None,
                })
                .unwrap_or(LeftToRight);
        }
        if html_tag(element, "input")
            && !NON_TEXT_INPUT_TYPES
                .iter()
                .any(|ty| input_type(element, ty))
        {
            return element
                .attributes
                .get("value")
                .and_then(|value| first_strong(value))
                .unwrap_or(LeftToRight);
        }

        let mut descendants = vec![self.children(id).unwrap_or_default().iter()];
        while let Some(children) = descendants.last_mut() {
            let Some(child) = children.next().and_then(|child| self.node(*child)) else {
                descendants.pop();
                continue;
            };
            match &child.kind {
                NodeKind::Text(text) => {
                    if let Some(direction) = first_strong(text) {
                        return direction;
                    }
                }
                NodeKind::Element(element) if !excludes_auto_text(element) => {
                    descendants.push(child.children.iter());
                }
                _ => {}
            }
        }
        LeftToRight
    }
}

const NON_TEXT_INPUT_TYPES: &[&str] = &[
    "date",
    "month",
    "week",
    "time",
    "datetime-local",
    "number",
    "range",
    "color",
    "checkbox",
    "radio",
    "file",
    "image",
];

fn input_type(element: &ElementData, value: &str) -> bool {
    element
        .attributes
        .get("type")
        .is_some_and(|ty| ty.eq_ignore_ascii_case(value))
}

fn html_tag(element: &ElementData, name: &str) -> bool {
    element.namespace == Namespace::Html && element.tag_name.as_str() == name
}

fn dir_attribute(element: &ElementData) -> Option<&'static str> {
    if element.namespace != Namespace::Html {
        return None;
    }
    let value = element.attributes.get("dir")?;
    ["ltr", "rtl", "auto"]
        .into_iter()
        .find(|direction| value.eq_ignore_ascii_case(direction))
}

fn excludes_auto_text(element: &ElementData) -> bool {
    dir_attribute(element).is_some()
        || (element.namespace == Namespace::Html
            && matches!(
                element.tag_name.as_str(),
                "bdi" | "script" | "style" | "textarea"
            ))
}

fn first_strong(text: &str) -> Option<Directionality> {
    text.chars()
        .find_map(|character| match bidi_class(character) {
            BidiClass::L => Some(LeftToRight),
            BidiClass::R | BidiClass::AL => Some(RightToLeft),
            _ => None,
        })
}
