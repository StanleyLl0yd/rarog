use rarog_platform::{
    KeyState, KeyValue, KeyboardInputEvent, ModifierState, PhysicalKey, PlatformInputEvent,
    PlatformPoint, PointerAction, PointerButton, PointerButtons, PointerInputEvent, PointerKind,
    TextInputEvent,
};
use winit::event::{ElementState, Ime, MouseButton, WindowEvent};
use winit::keyboard::{Key, NamedKey};

const MAX_INPUT_TEXT_BYTES: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct WindowInput {
    cursor: Option<PlatformPoint>,
    primary_down: bool,
    modifiers: ModifierState,
    composing: bool,
}

impl WindowInput {
    pub(super) fn translate(&mut self, event: &WindowEvent) -> [Option<PlatformInputEvent>; 2] {
        let input = match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = PlatformPoint {
                    x: position.x as f32,
                    y: position.y as f32,
                }
                .validate()
                .ok();
                self.pointer(PointerAction::Move)
            }
            WindowEvent::CursorLeft { .. } => self.cancel_pointer(PointerAction::Leave),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                self.primary_down = *state == ElementState::Pressed;
                let action = if self.primary_down {
                    PointerAction::Down
                } else {
                    PointerAction::Up
                };
                self.pointer(action)
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let state = modifiers.state();
                self.modifiers = ModifierState {
                    shift: state.shift_key(),
                    control: state.control_key(),
                    alt: state.alt_key(),
                    meta: state.super_key(),
                    ..ModifierState::default()
                };
                None
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                return self.key_events(
                    &event.logical_key,
                    event.state,
                    event.repeat,
                    event.text.as_deref(),
                );
            }
            WindowEvent::Ime(Ime::Preedit(text, _)) if text.is_empty() => self.end_composition(),
            WindowEvent::Ime(Ime::Preedit(_, _)) if !self.composing => {
                self.composing = true;
                Some(PlatformInputEvent::Text(TextInputEvent::CompositionStart))
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                return [self.end_composition(), commit(text)];
            }
            WindowEvent::Ime(Ime::Disabled) => self.end_composition(),
            WindowEvent::Focused(false) => {
                self.modifiers = ModifierState::default();
                return [
                    self.cancel_pointer(PointerAction::Cancel),
                    self.end_composition(),
                ];
            }
            _ => None,
        };
        [input, None]
    }

    fn key_events(
        &self,
        key: &Key,
        state: ElementState,
        repeat: bool,
        text: Option<&str>,
    ) -> [Option<PlatformInputEvent>; 2] {
        let translated = self.key(key, state, repeat, text);
        if (!self.composing || state == ElementState::Released)
            && (matches!(key, Key::Named(NamedKey::Space))
                || matches!(key, Key::Character(value) if value == " "))
        {
            let space = KeyboardInputEvent {
                state: if state == ElementState::Pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                physical_key: PhysicalKey::Unidentified,
                key: KeyValue::Character(" ".into()),
                repeat,
                modifiers: self.modifiers,
            };
            return [Some(PlatformInputEvent::Keyboard(space)), translated];
        }
        [translated, None]
    }

    fn key(
        &self,
        key: &Key,
        state: ElementState,
        repeat: bool,
        text: Option<&str>,
    ) -> Option<PlatformInputEvent> {
        let name = match key {
            Key::Named(NamedKey::ArrowLeft) => Some("ArrowLeft"),
            Key::Named(NamedKey::ArrowRight) => Some("ArrowRight"),
            Key::Named(NamedKey::Backspace) => Some("Backspace"),
            Key::Named(NamedKey::Delete) => Some("Delete"),
            Key::Named(NamedKey::Enter) => Some("Enter"),
            Key::Named(NamedKey::Tab) => Some("Tab"),
            Key::Named(NamedKey::Escape) => Some("Escape"),
            _ => None,
        };
        if let Some(name) = name {
            return Some(PlatformInputEvent::Keyboard(KeyboardInputEvent {
                state: if state == ElementState::Pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                },
                physical_key: PhysicalKey::Unidentified,
                key: KeyValue::Named(name.into()),
                repeat,
                modifiers: self.modifiers,
            }));
        }
        if state != ElementState::Pressed
            || self.composing
            || self.modifiers.meta
            || self.modifiers.control != self.modifiers.alt
        {
            return None;
        }
        text.and_then(commit)
    }

    fn pointer(&self, action: PointerAction) -> Option<PlatformInputEvent> {
        Some(PlatformInputEvent::Pointer(PointerInputEvent {
            action,
            kind: PointerKind::Mouse,
            pointer_id: 1,
            position: self.cursor?,
            button: matches!(action, PointerAction::Down | PointerAction::Up)
                .then_some(PointerButton::Primary),
            buttons: PointerButtons::from_bits(if self.primary_down {
                PointerButtons::PRIMARY
            } else {
                0
            }),
            pressure: None,
            modifiers: self.modifiers,
        }))
    }

    fn cancel_pointer(&mut self, action: PointerAction) -> Option<PlatformInputEvent> {
        self.primary_down = false;
        let event = self.pointer(action);
        self.cursor = None;
        event
    }

    fn end_composition(&mut self) -> Option<PlatformInputEvent> {
        std::mem::take(&mut self.composing).then(|| {
            PlatformInputEvent::Text(TextInputEvent::CompositionEnd {
                text: String::new(),
            })
        })
    }
}

fn commit(text: &str) -> Option<PlatformInputEvent> {
    (!text.is_empty() && text.len() <= MAX_INPUT_TEXT_BYTES && !text.chars().any(char::is_control))
        .then(|| PlatformInputEvent::Text(TextInputEvent::Commit { text: text.into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_preserves_shift_and_ignores_the_translated_tab_character() {
        let mut input = WindowInput::default();
        input.modifiers.shift = true;
        assert!(matches!(
            input.key(&Key::Named(NamedKey::Tab), ElementState::Pressed, false, Some("\t")),
            Some(PlatformInputEvent::Keyboard(KeyboardInputEvent {
                key: KeyValue::Named(name),
                modifiers: ModifierState { shift: true, .. },
                ..
            })) if name == "Tab"
        ));
    }

    #[test]
    fn editing_keys_and_printable_text_use_distinct_input_events() {
        let mut input = WindowInput::default();
        let event = input
            .key(
                &Key::Named(NamedKey::Backspace),
                ElementState::Pressed,
                true,
                Some("\u{8}"),
            )
            .unwrap();
        assert!(matches!(event, PlatformInputEvent::Keyboard(key)
            if key.key == KeyValue::Named("Backspace".into()) && key.repeat));
        assert!(matches!(
            input.key_events(&Key::Named(NamedKey::Delete), ElementState::Pressed, false, Some("\u{7f}")),
            [Some(PlatformInputEvent::Keyboard(key)), None] if key.key == KeyValue::Named("Delete".into())
        ));
        assert!(matches!(
            input.key(&Key::Character("é".into()), ElementState::Pressed, false, Some("é")),
            Some(PlatformInputEvent::Text(TextInputEvent::Commit { text })) if text == "é"
        ));
        input.modifiers.control = true;
        assert!(
            input
                .key(
                    &Key::Character("a".into()),
                    ElementState::Pressed,
                    false,
                    Some("a")
                )
                .is_none()
        );
    }

    #[test]
    fn space_preserves_text_once_and_reports_release() {
        let mut input = WindowInput::default();
        for key in [Key::Named(NamedKey::Space), Key::Character(" ".into())] {
            assert!(matches!(
                input.key_events(&key, ElementState::Pressed, false, Some(" ")),
                [Some(PlatformInputEvent::Keyboard(event)), Some(PlatformInputEvent::Text(TextInputEvent::Commit { text }))]
                    if event.state == KeyState::Pressed && event.key == KeyValue::Character(" ".into()) && text == " "
            ));
            assert!(matches!(
                input.key_events(&key, ElementState::Released, false, None),
                [Some(PlatformInputEvent::Keyboard(event)), None] if event.state == KeyState::Released
            ));
        }
        input.composing = true;
        assert_eq!(
            input.key_events(
                &Key::Named(NamedKey::Space),
                ElementState::Pressed,
                false,
                Some(" ")
            ),
            [None, None]
        );
    }

    #[test]
    fn committing_ime_text_ends_composition_first() {
        let mut input = WindowInput::default();
        assert!(matches!(
            input.translate(&WindowEvent::Ime(Ime::Preedit("候".into(), None))),
            [
                Some(PlatformInputEvent::Text(TextInputEvent::CompositionStart)),
                None
            ]
        ));
        assert!(matches!(
            input.translate(&WindowEvent::Ime(Ime::Commit("候補".into()))),
            [Some(PlatformInputEvent::Text(TextInputEvent::CompositionEnd { .. })),
             Some(PlatformInputEvent::Text(TextInputEvent::Commit { text }))] if text == "候補"
        ));
    }
}
