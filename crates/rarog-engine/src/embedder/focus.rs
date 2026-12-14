use super::{
    EngineError, NavigationError, NavigationStartOutcome, View, html_ancestor_path, html_elements,
};
use crate::{focus_box, focused_fragment};
use rarog_compositor::FrameCause;
use rarog_dom::{Document, NodeId};
use rarog_types::{Point, Size};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub(super) struct KeyboardFocus {
    pub(super) node: NodeId,
    reveal: bool,
    is_button: bool,
    space_pressed: bool,
}

impl View {
    pub(super) fn move_keyboard_focus(&mut self, reverse: bool) {
        let Some(session) = self
            .painted_session()
            .filter(|_| self.document_url().is_some())
        else {
            return;
        };
        let document = session.document();
        let mut laid_out = BTreeSet::new();
        let mut fragments = vec![&session.layout().fragments.root];
        while let Some(fragment) = fragments.pop() {
            if let Some(node) = fragment.dom_node.filter(|_| focus_box(fragment)) {
                laid_out.insert(node);
            }
            fragments.extend(&fragment.children);
        }

        let mut targets = Vec::new();
        for (index, (node, element)) in html_elements(document).enumerate() {
            if !laid_out.contains(&node) {
                continue;
            }
            let attrs = &element.attributes;
            let tabindex = attrs
                .get("tabindex")
                .and_then(|value| value.trim().parse::<i32>().ok())
                .unwrap_or_default();
            if tabindex < 0 {
                continue;
            }
            let eligible = match element.tag_name.as_str() {
                "a" => attrs.contains_key("href") && !attrs.contains_key("download"),
                "button" if self.scripted_button(node) => true,
                "button" => {
                    let mut path = html_ancestor_path(document, node);
                    !attrs.contains_key("disabled")
                        && !attrs.contains_key("form")
                        && attrs
                            .get("type")
                            .is_none_or(|value| value.eq_ignore_ascii_case("submit"))
                        && !path.clone().any(|(_, ancestor)| {
                            matches!(
                                ancestor.tag_name.as_str(),
                                "fieldset" | "datalist" | "select"
                            )
                        })
                        && path
                            .find(|(_, ancestor)| ancestor.tag_name.as_str() == "form")
                            .is_some_and(|(_, form)| {
                                form.attributes
                                    .get("method")
                                    .is_none_or(|value| value.eq_ignore_ascii_case("get"))
                            })
                }
                "input" => self.keyboard_text_target(node, element).is_some(),
                _ => false,
            };
            if eligible && focus_ancestry_is_visible(document, node) {
                targets.push(((tabindex == 0, tabindex, index), node, element));
            }
        }
        targets.sort_unstable_by_key(|target| target.0);
        if reverse {
            targets.reverse();
        }
        let current = self
            .keyboard_focus
            .map(|focus| focus.node)
            .or_else(|| self.keyboard_text_position());
        let next = current
            .and_then(|current| targets.iter().position(|(_, node, _)| *node == current))
            .map_or(0, |index| (index + 1) % targets.len());
        let Some((_, node, element)) = targets.get(next) else {
            return;
        };
        let text = self.keyboard_text_target(*node, element);
        self.keyboard_focus = Some(KeyboardFocus {
            node: *node,
            reveal: true,
            is_button: element.tag_name.as_str() == "button",
            space_pressed: false,
        });
        self.cancel_pointer_activation();
        self.cancel_text_drag();
        self.set_form_text_focus(text);
        self.request_frame(FrameCause::SceneChange);
    }

    /// Cancel a pending Space gesture on Host focus loss without removing DOM focus.
    pub fn cancel_keyboard_activation(&mut self) {
        if let Some(focus) = &mut self.keyboard_focus {
            focus.space_pressed = false;
        }
    }

    pub(super) fn space_activates_button(
        &mut self,
        key: &rarog_platform::KeyboardInputEvent,
    ) -> bool {
        let Some(focus) = self.keyboard_focus else {
            return false;
        };
        let modifiers = key.modifiers;
        if modifiers.shift || modifiers.control || modifiers.alt || modifiers.meta {
            self.cancel_keyboard_activation();
            return false;
        }
        if key.state == rarog_platform::KeyState::Released {
            self.cancel_keyboard_activation();
            return focus.space_pressed && !key.repeat;
        }
        if !key.repeat {
            let space_pressed = focus.is_button && self.painted_focus_target().is_some();
            self.keyboard_focus = Some(KeyboardFocus {
                space_pressed,
                ..focus
            });
        }
        false
    }

    fn painted_focus_target(&self) -> Option<NodeId> {
        let focus = self.keyboard_focus?;
        let session = self.painted_session()?;
        focused_fragment(&session.layout().fragments, focus.node)?;
        focus_ancestry_is_visible(session.document(), focus.node).then_some(focus.node)
    }

    pub(super) fn activate_keyboard_focus(
        &mut self,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        match self.painted_focus_target() {
            Some(node) => self.activate_element(node, runtime),
            None => Ok(None),
        }
    }

    pub(super) fn reveal_keyboard_focus(&mut self, viewport: Size) -> Result<(), EngineError> {
        let Some(focus) = self.keyboard_focus.filter(|focus| focus.reveal) else {
            return Ok(());
        };
        let rect = self
            .session
            .as_ref()
            .and_then(|session| focused_fragment(&session.layout().fragments, focus.node))
            .map(|fragment| fragment.boxes.border_box);
        if let Some(rect) = rect {
            let offset = self.root_scroll_offset();
            let target = Point {
                x: reveal_offset(offset.x, viewport.width, rect.origin.x, rect.size.width),
                y: reveal_offset(offset.y, viewport.height, rect.origin.y, rect.size.height),
            };
            if target != offset {
                let tree = self
                    .scroll_tree
                    .as_mut()
                    .ok_or(EngineError::NoActiveRenderSession)?;
                let delta = tree.scroll_to(tree.root(), target)?;
                self.pending_scroll_damage.rects.extend(delta.damage);
            }
        }
        self.keyboard_focus = Some(KeyboardFocus {
            reveal: false,
            ..focus
        });
        Ok(())
    }
}

fn focus_ancestry_is_visible(document: &Document, node: NodeId) -> bool {
    !html_ancestor_path(document, node).any(|(_, element)| {
        element.attributes.contains_key("hidden") || element.attributes.contains_key("inert")
    })
}

fn reveal_offset(offset: f32, viewport: f32, start: f32, length: f32) -> f32 {
    if start < offset || (length >= viewport && start > offset) {
        start
    } else if length < viewport {
        offset.max(start + length - viewport)
    } else {
        offset
    }
}
