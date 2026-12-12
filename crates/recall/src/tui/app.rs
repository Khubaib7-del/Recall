//! Pure application state for the terminal interface.
//!
//! All transitions happen in [`reduce`], which returns explicit [`Effect`]s
//! for I/O. The event loop executes effects; the reducer never touches the
//! terminal, the network or the filesystem. This keeps the same application
//! layer reusable by the desktop client later.

use crate::tui::layout;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Launch,
    Welcome,
}

/// Duration of one reveal step.
pub const REVEAL_STEP_MS: u64 = 80;
/// Number of reveal steps before the mark is complete.
pub const REVEAL_STAGES: usize = 10;
/// Hold on the completed mark before moving on.
pub const REVEAL_HOLD_MS: u64 = 400;
/// Total launch duration: steps plus hold.
pub const REVEAL_TOTAL_MS: u64 = REVEAL_STEP_MS * REVEAL_STAGES as u64 + REVEAL_HOLD_MS;

pub const WELCOME_OPTIONS: [&str; 3] = ["Connect SubQ", "Explore offline demo", "Quit"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Tab,
    Backspace,
    CtrlC,
    CtrlK,
    F1,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// Time advanced; carries total milliseconds since launch started.
    Tick {
        elapsed_ms: u64,
    },
    Key(Key),
    Mouse {
        column: u16,
        row: u16,
        pressed: bool,
    },
    MouseMove {
        column: u16,
        row: u16,
    },
    Paste(String),
    Resize {
        width: u16,
        height: u16,
    },
}

/// I/O the event loop must perform outside the reducer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Quit,
    RunOfflineDemo,
    ShowNotice(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    pub screen: Screen,
    pub should_quit: bool,
    pub elapsed_ms: u64,
    pub reduced_motion: bool,
    pub selected: usize,
    pub hover: Option<usize>,
    pub width: u16,
    pub height: u16,
    pub notice: Option<String>,
    pub offline_report: Option<String>,
}

impl AppState {
    pub fn new(reduced_motion: bool, width: u16, height: u16) -> Self {
        Self {
            // Reduced motion skips the reveal entirely.
            screen: if reduced_motion {
                Screen::Welcome
            } else {
                Screen::Launch
            },
            should_quit: false,
            elapsed_ms: 0,
            reduced_motion,
            selected: 0,
            hover: None,
            width,
            height,
            notice: None,
            offline_report: None,
        }
    }

    /// 0..=REVEAL_STAGES; the final value means the reveal is complete.
    pub fn reveal_stage(&self) -> usize {
        if self.reduced_motion {
            return REVEAL_STAGES;
        }
        ((self.elapsed_ms / REVEAL_STEP_MS) as usize).min(REVEAL_STAGES)
    }

    /// Fraction of the mark revealed, eased out so the rope settles instead
    /// of stopping abruptly.
    pub fn reveal_fraction(&self) -> f32 {
        let linear = self.reveal_stage() as f32 / REVEAL_STAGES as f32;
        1.0 - (1.0 - linear).powi(3)
    }

    /// Whether the loop must keep ticking (animation in flight).
    pub fn needs_animation(&self) -> bool {
        self.screen == Screen::Launch && !self.reduced_motion && self.elapsed_ms < REVEAL_TOTAL_MS
    }
}

fn enter_welcome(state: &mut AppState) {
    state.screen = Screen::Welcome;
}

/// The single transition function.
pub fn reduce(state: &mut AppState, event: AppEvent) -> Vec<Effect> {
    match event {
        AppEvent::Resize { width, height } => {
            state.width = width;
            state.height = height;
            Vec::new()
        }
        AppEvent::Tick { elapsed_ms } => {
            state.elapsed_ms = elapsed_ms;
            if state.screen == Screen::Launch && state.elapsed_ms >= REVEAL_TOTAL_MS {
                enter_welcome(state);
            }
            Vec::new()
        }
        AppEvent::Paste(_) => Vec::new(),
        AppEvent::MouseMove { column, row } => {
            if state.screen == Screen::Welcome {
                state.hover = layout::welcome_option_at(state.width, state.height, column, row);
            }
            Vec::new()
        }
        AppEvent::Mouse {
            column,
            row,
            pressed,
        } => {
            if !pressed {
                return Vec::new();
            }
            if state.screen == Screen::Launch {
                enter_welcome(state);
                return Vec::new();
            }
            if let Some(index) = layout::welcome_option_at(state.width, state.height, column, row) {
                state.selected = index;
                return activate(state);
            }
            Vec::new()
        }
        AppEvent::Key(key) => match state.screen {
            Screen::Launch => {
                // Any key skips the reveal.
                state.elapsed_ms = state.elapsed_ms.max(REVEAL_TOTAL_MS);
                enter_welcome(state);
                Vec::new()
            }
            Screen::Welcome => match key {
                Key::Up | Key::Char('k') => {
                    state.selected = state
                        .selected
                        .checked_sub(1)
                        .unwrap_or(WELCOME_OPTIONS.len() - 1);
                    Vec::new()
                }
                Key::Down | Key::Char('j') | Key::Tab => {
                    state.selected = (state.selected + 1) % WELCOME_OPTIONS.len();
                    Vec::new()
                }
                Key::Enter | Key::Char(' ') => activate(state),
                Key::Esc | Key::CtrlC | Key::Char('q') => vec![Effect::Quit],
                _ => Vec::new(),
            },
        },
    }
}

fn activate(state: &mut AppState) -> Vec<Effect> {
    match state.selected {
        0 => vec![Effect::ShowNotice(String::from(
            "Sign-in arrives with the TUI auth screen (PR B). For now use `recall` for the session.",
        ))],
        1 => vec![Effect::RunOfflineDemo],
        _ => vec![Effect::Quit],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::new(false, 100, 30)
    }

    #[test]
    fn launch_advances_smoothly_and_auto_enters_welcome() {
        let mut app = state();
        assert_eq!(app.reveal_stage(), 0);
        assert!(app.needs_animation());
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_STEP_MS * 5,
            },
        );
        assert_eq!(app.reveal_stage(), 5);
        assert!(app.reveal_fraction() > 0.5, "eased fraction runs ahead");
        assert_eq!(app.screen, Screen::Launch);
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_TOTAL_MS,
            },
        );
        assert_eq!(app.reveal_stage(), REVEAL_STAGES);
        assert_eq!(app.screen, Screen::Welcome);
        assert!(!app.needs_animation());
    }

    #[test]
    fn reveal_fraction_is_monotonic_and_capped() {
        let mut app = state();
        let mut previous = app.reveal_fraction();
        for step in 1..=12u64 {
            app.elapsed_ms = step * REVEAL_STEP_MS;
            let current = app.reveal_fraction();
            assert!(current >= previous);
            previous = current;
        }
        assert_eq!(previous, 1.0);
    }

    #[test]
    fn any_key_skips_the_reveal() {
        let mut app = state();
        reduce(&mut app, AppEvent::Key(Key::Char('x')));
        assert_eq!(app.screen, Screen::Welcome);
    }

    #[test]
    fn reduced_motion_starts_revealed() {
        let app = AppState::new(true, 100, 30);
        assert_eq!(app.reveal_stage(), REVEAL_STAGES);
        assert_eq!(app.screen, Screen::Welcome);
        assert!(!app.needs_animation());
    }

    #[test]
    fn welcome_navigation_wraps() {
        let mut app = state();
        app.screen = Screen::Welcome;
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert_eq!(app.selected, WELCOME_OPTIONS.len() - 1);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 0);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn activating_options_returns_explicit_effects() {
        let mut app = state();
        app.screen = Screen::Welcome;
        app.selected = 1;
        assert_eq!(
            reduce(&mut app, AppEvent::Key(Key::Enter)),
            vec![Effect::RunOfflineDemo]
        );
        app.selected = 2;
        assert_eq!(
            reduce(&mut app, AppEvent::Key(Key::Enter)),
            vec![Effect::Quit]
        );
        app.selected = 0;
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(&effects[0], Effect::ShowNotice(text) if text.contains("PR B")));
    }

    #[test]
    fn quit_keys_are_uniform() {
        for key in [Key::Esc, Key::CtrlC, Key::Char('q')] {
            let mut app = state();
            app.screen = Screen::Welcome;
            assert_eq!(reduce(&mut app, AppEvent::Key(key)), vec![Effect::Quit]);
        }
    }

    #[test]
    fn resize_is_stored_and_ignored_otherwise() {
        let mut app = state();
        assert!(reduce(
            &mut app,
            AppEvent::Resize {
                width: 40,
                height: 10
            }
        )
        .is_empty());
        assert_eq!((app.width, app.height), (40, 10));
    }

    #[test]
    fn mouse_click_selects_and_activates_an_option() {
        let mut app = state();
        app.screen = Screen::Welcome;
        let rects = layout::welcome_option_rects(app.width, app.height);
        let target = rects[2];
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: target.x + 1,
                row: target.y,
                pressed: true,
            },
        );
        assert_eq!(app.selected, 2);
        assert_eq!(effects, vec![Effect::Quit]);
    }

    #[test]
    fn click_outside_options_does_nothing() {
        let mut app = state();
        app.screen = Screen::Welcome;
        let effects = reduce(
            &mut app,
            AppEvent::Mouse {
                column: 0,
                row: 0,
                pressed: true,
            },
        );
        assert!(effects.is_empty());
        assert_eq!(app.selected, 0);
    }

    #[test]
    fn mouse_move_tracks_hover() {
        let mut app = state();
        app.screen = Screen::Welcome;
        let rect = layout::welcome_option_rects(app.width, app.height)[1];
        reduce(
            &mut app,
            AppEvent::MouseMove {
                column: rect.x,
                row: rect.y,
            },
        );
        assert_eq!(app.hover, Some(1));
        reduce(&mut app, AppEvent::MouseMove { column: 0, row: 0 });
        assert_eq!(app.hover, None);
    }

    #[test]
    fn paste_is_ignored_before_a_text_field_exists() {
        let mut app = state();
        assert!(reduce(&mut app, AppEvent::Paste(String::from("text"))).is_empty());
    }
}
