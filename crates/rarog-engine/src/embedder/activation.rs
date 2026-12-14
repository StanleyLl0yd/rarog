use super::{NavigationError, NavigationStartOutcome, View, html_ancestor_path};
use rarog_compositor::DisplayListRevision;
use rarog_dom::{ElementData, NodeId};
use rarog_platform::{
    PointerAction, PointerButton, PointerButtons, PointerInputEvent, PointerKind,
};
use rarog_types::Point;
use rarog_url::WebUrl;

pub(super) struct ActivationPress {
    pointer: u64,
    target: PaintedTarget,
}

#[derive(PartialEq, Eq)]
struct PaintedTarget {
    node: NodeId,
    generation: u64,
    revision: DisplayListRevision,
}

impl View {
    /// Drop a pending click when the embedder can no longer use the presented frame.
    pub fn cancel_pointer_activation(&mut self) {
        self.activation_press = None;
    }

    pub(super) fn painted_link_target(&self, point: Point) -> Option<WebUrl> {
        let (_, element) = self.painted_pointer_target(point)?;
        self.link_target(self.session.as_ref()?.document(), element)
    }

    fn painted_pointer_target(&self, point: Point) -> Option<(NodeId, &ElementData)> {
        let (node, element) = self.painted_activation_path(point)?.find(|(_, element)| {
            matches!(
                element.tag_name.as_str(),
                "a" | "button" | "input" | "label" | "option" | "select" | "textarea"
            )
        })?;
        matches!(element.tag_name.as_str(), "a" | "button").then_some((node, element))
    }

    fn painted_target_at(&self, point: Point) -> Option<PaintedTarget> {
        let session = self.painted_session()?;
        let (node, _) = self.painted_pointer_target(point)?;
        Some(PaintedTarget {
            node,
            generation: session.document().generation(),
            revision: session.display_list_revision(),
        })
    }

    pub(super) fn activation_target(&self, node: NodeId) -> Option<(WebUrl, Option<NodeId>)> {
        let document = self.session.as_ref()?.document();
        let mut path = html_ancestor_path(document, node);
        let (id, element) = path.next()?;
        match element.tag_name.as_str() {
            "a" => Some((self.link_target(document, element)?, None)),
            "button" => {
                let form = path.find(|(_, element)| element.tag_name.as_str() == "form")?;
                Some((self.live_form_target(form, (id, element))?, Some(form.0)))
            }
            _ => None,
        }
    }

    pub(super) fn handle_activation_pointer(
        &mut self,
        event: &PointerInputEvent,
        runtime: Option<&mut dyn rarog_script::DocumentScriptRuntime>,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        if event.kind != PointerKind::Mouse
            || self
                .activation_press
                .as_ref()
                .is_some_and(|press| press.pointer != event.pointer_id)
        {
            return Ok(None);
        }
        if event.validate().is_err()
            || event.modifiers.shift
            || event.modifiers.control
            || event.modifiers.alt
            || event.modifiers.meta
        {
            self.cancel_pointer_activation();
            return Ok(None);
        }
        let primary = event.button == Some(PointerButton::Primary);
        let held = event.buttons.contains(PointerButtons::PRIMARY);
        let point = Point {
            x: event.position.x,
            y: event.position.y,
        };
        match event.action {
            PointerAction::Down if primary => {
                self.activation_press = if held {
                    self.painted_target_at(point).map(|target| ActivationPress {
                        pointer: event.pointer_id,
                        target,
                    })
                } else {
                    None
                };
            }
            PointerAction::Move => {
                if self.activation_press.as_ref().is_some_and(|press| {
                    !held || self.painted_target_at(point).as_ref() != Some(&press.target)
                }) {
                    self.cancel_pointer_activation();
                }
            }
            PointerAction::Up if primary => {
                let Some(press) = self.activation_press.take() else {
                    return Ok(None);
                };
                if !held && self.painted_target_at(point).as_ref() == Some(&press.target) {
                    return self.activate_element(press.target.node, runtime);
                }
            }
            PointerAction::Cancel | PointerAction::Leave => self.cancel_pointer_activation(),
            _ => {}
        }
        Ok(None)
    }
}
