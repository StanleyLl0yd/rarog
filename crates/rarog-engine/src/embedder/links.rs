use super::{NavigationError, NavigationStartOutcome, View};
use rarog_compositor::DisplayListRevision;
use rarog_dom::NodeId;
use rarog_platform::{
    PointerAction, PointerButton, PointerButtons, PointerInputEvent, PointerKind,
};
use rarog_types::Point;
use rarog_url::WebUrl;

pub(super) struct LinkPress {
    pointer: u64,
    link: PaintedLink,
}

#[derive(PartialEq, Eq)]
pub(super) struct PaintedLink {
    anchor: NodeId,
    generation: u64,
    revision: DisplayListRevision,
    pub(super) url: WebUrl,
}

impl View {
    /// Drop an armed link when the embedder can no longer use the presented frame.
    pub fn cancel_link_press(&mut self) {
        self.link_press = None;
    }

    pub(super) fn painted_link_at(&self, point: Point) -> Option<PaintedLink> {
        let session = self.painted_session()?;
        let (anchor, element) = self
            .painted_activation_path(point)?
            .take_while(|(_, element)| {
                !matches!(
                    element.tag_name.as_str(),
                    "button" | "input" | "label" | "option" | "select" | "textarea"
                )
            })
            .find(|(_, element)| element.tag_name.as_str() == "a")?;
        Some(PaintedLink {
            anchor,
            generation: session.document().generation(),
            revision: session.display_list_revision(),
            url: self.link_target(session.document(), element)?,
        })
    }

    pub(super) fn handle_link_pointer(
        &mut self,
        event: &PointerInputEvent,
    ) -> Result<Option<NavigationStartOutcome>, NavigationError> {
        if event.kind != PointerKind::Mouse
            || self
                .link_press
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
            self.cancel_link_press();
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
                self.link_press = if held {
                    self.painted_link_at(point).map(|link| LinkPress {
                        pointer: event.pointer_id,
                        link,
                    })
                } else {
                    None
                };
            }
            PointerAction::Move => {
                if self.link_press.as_ref().is_some_and(|press| {
                    !held || self.painted_link_at(point).as_ref() != Some(&press.link)
                }) {
                    self.cancel_link_press();
                }
            }
            PointerAction::Up if primary => {
                let target = self.link_press.take().and_then(|press| {
                    (!held && self.painted_link_at(point).as_ref() == Some(&press.link))
                        .then_some(press.link.url)
                });
                return self.begin_user_navigation(target);
            }
            PointerAction::Cancel | PointerAction::Leave => self.cancel_link_press(),
            _ => {}
        }
        Ok(None)
    }
}
