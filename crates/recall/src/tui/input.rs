//! Translate terminal events into application events.
//!
//! This is the only module that knows about crossterm event types; the app
//! layer stays pure and testable.

use crate::tui::app::{AppEvent, Key};
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};

pub fn map_key(key: KeyEvent) -> Key {
    let control = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Char('c') if control => Key::CtrlC,
        KeyCode::Char('k') if control => Key::CtrlK,
        KeyCode::Char(character) => Key::Char(character),
        KeyCode::Enter
            if key
                .modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) =>
        {
            Key::AltEnter
        }
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Tab | KeyCode::BackTab => Key::Tab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::F(1) => Key::F1,
        _ => Key::Unknown,
    }
}

/// Returns `None` for events the interface does not act on (key releases,
/// mouse moves, focus changes).
pub fn translate(event: Event) -> Option<AppEvent> {
    match event {
        Event::Key(key) if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) => {
            Some(AppEvent::Key(map_key(key)))
        }
        Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => Some(AppEvent::Mouse {
                column: mouse.column,
                row: mouse.row,
                pressed: true,
            }),
            MouseEventKind::Up(MouseButton::Left) => Some(AppEvent::Mouse {
                column: mouse.column,
                row: mouse.row,
                pressed: false,
            }),
            MouseEventKind::Moved => Some(AppEvent::MouseMove {
                column: mouse.column,
                row: mouse.row,
            }),
            _ => None,
        },
        Event::Paste(text) => Some(AppEvent::Paste(text)),
        Event::Resize(width, height) => Some(AppEvent::Resize { width, height }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn control_keys_map_to_commands() {
        assert_eq!(
            translate(key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(AppEvent::Key(Key::CtrlC))
        );
        assert_eq!(
            translate(key(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            Some(AppEvent::Key(Key::CtrlK))
        );
    }

    #[test]
    fn plain_characters_are_text() {
        assert_eq!(
            translate(key(KeyCode::Char('j'), KeyModifiers::NONE)),
            Some(AppEvent::Key(Key::Char('j')))
        );
        assert_eq!(
            translate(key(KeyCode::Enter, KeyModifiers::NONE)),
            Some(AppEvent::Key(Key::Enter))
        );
    }

    #[test]
    fn paste_and_resize_are_forwarded() {
        assert_eq!(
            translate(Event::Paste(String::from("cargo test"))),
            Some(AppEvent::Paste(String::from("cargo test")))
        );
        assert_eq!(
            translate(Event::Resize(80, 24)),
            Some(AppEvent::Resize {
                width: 80,
                height: 24
            })
        );
    }

    #[test]
    fn key_release_is_ignored() {
        let release = Event::Key(KeyEvent {
            kind: KeyEventKind::Release,
            ..KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)
        });
        assert_eq!(translate(release), None);
    }

    #[test]
    fn left_click_maps_to_a_pressed_mouse_event() {
        let click = Event::Mouse(ratatui::crossterm::event::MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 5,
            row: 7,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            translate(click),
            Some(AppEvent::Mouse {
                column: 5,
                row: 7,
                pressed: true
            })
        );
    }
}
