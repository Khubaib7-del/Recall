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
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        KeyCode::Char('c') if control => Key::CtrlC,
        KeyCode::Char('k') if control => Key::CtrlK,
        KeyCode::Char('l') if control => Key::CtrlL,
        KeyCode::Char('b') if control => Key::CtrlB,
        KeyCode::Char('n') if control => Key::CtrlN,
        KeyCode::Char('o') if control => Key::CtrlO,
        KeyCode::Char('f') if control => Key::CtrlF,
        KeyCode::Char('e') if control => Key::CtrlE,
        KeyCode::Char('s') if control => Key::CtrlS,
        KeyCode::Char('a') if control => Key::CtrlA,
        KeyCode::Char('v') if control => Key::CtrlV,
        KeyCode::Char('x') if control => Key::CtrlX,
        KeyCode::Char('z') if control && shift => Key::CtrlShiftZ,
        KeyCode::Char('z') if control => Key::CtrlZ,
        KeyCode::Char('y') if control => Key::CtrlY,
        KeyCode::Left if control && shift => Key::CtrlShiftLeft,
        KeyCode::Right if control && shift => Key::CtrlShiftRight,
        KeyCode::Left if control => Key::CtrlLeft,
        KeyCode::Right if control => Key::CtrlRight,
        KeyCode::Left if shift => Key::ShiftLeft,
        KeyCode::Right if shift => Key::ShiftRight,
        KeyCode::Up if shift => Key::ShiftUp,
        KeyCode::Down if shift => Key::ShiftDown,
        KeyCode::Home if control => Key::CtrlHome,
        KeyCode::End if control => Key::CtrlEnd,
        KeyCode::Home if shift => Key::ShiftHome,
        KeyCode::End if shift => Key::ShiftEnd,
        KeyCode::Backspace if control => Key::CtrlBackspace,
        KeyCode::Delete if control => Key::CtrlDelete,
        KeyCode::Enter if control => Key::CtrlEnter,
        KeyCode::Enter if shift => Key::ShiftEnter,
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
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::F(1) => Key::F1,
        KeyCode::F(2) => Key::F2,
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
            MouseEventKind::Drag(MouseButton::Left) => Some(AppEvent::MouseDrag {
                column: mouse.column,
                row: mouse.row,
            }),
            MouseEventKind::Moved => Some(AppEvent::MouseMove {
                column: mouse.column,
                row: mouse.row,
            }),
            MouseEventKind::ScrollUp => Some(AppEvent::MouseScroll {
                column: mouse.column,
                row: mouse.row,
                up: true,
            }),
            MouseEventKind::ScrollDown => Some(AppEvent::MouseScroll {
                column: mouse.column,
                row: mouse.row,
                up: false,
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
    fn every_navigation_key_is_forwarded_distinctly() {
        for (code, expected) in [
            (KeyCode::PageUp, Key::PageUp),
            (KeyCode::PageDown, Key::PageDown),
            (KeyCode::Home, Key::Home),
            (KeyCode::End, Key::End),
            (KeyCode::Delete, Key::Delete),
            (KeyCode::Backspace, Key::Backspace),
        ] {
            assert_eq!(
                translate(key(code, KeyModifiers::NONE)),
                Some(AppEvent::Key(expected)),
                "{code:?}"
            );
        }
    }

    #[test]
    fn backtab_is_reverse_navigation_not_tab() {
        assert_eq!(
            translate(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Some(AppEvent::Key(Key::BackTab))
        );
        assert_eq!(
            translate(key(KeyCode::Tab, KeyModifiers::NONE)),
            Some(AppEvent::Key(Key::Tab))
        );
    }

    #[test]
    fn mouse_wheel_maps_to_scroll_events() {
        let wheel = |kind| {
            Event::Mouse(ratatui::crossterm::event::MouseEvent {
                kind,
                column: 10,
                row: 10,
                modifiers: KeyModifiers::NONE,
            })
        };
        assert_eq!(
            translate(wheel(MouseEventKind::ScrollUp)),
            Some(AppEvent::MouseScroll {
                column: 10,
                row: 10,
                up: true
            })
        );
        assert_eq!(
            translate(wheel(MouseEventKind::ScrollDown)),
            Some(AppEvent::MouseScroll {
                column: 10,
                row: 10,
                up: false
            })
        );
    }

    #[test]
    fn modifiers_reach_the_key_mapping() {
        assert_eq!(
            translate(key(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            Some(AppEvent::Key(Key::CtrlK))
        );
        assert_eq!(
            translate(key(KeyCode::Enter, KeyModifiers::ALT)),
            Some(AppEvent::Key(Key::AltEnter))
        );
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
