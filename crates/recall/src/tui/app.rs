//! Pure application state for the terminal interface.
//!
//! All transitions happen in [`reduce`], which returns explicit [`Effect`]s
//! for I/O. The event loop executes effects; the reducer never touches the
//! terminal, the network, the filesystem or the credential store. This keeps
//! the same application layer reusable by the desktop client later.

use crate::auth::Secret;
use crate::tui::layout;
use crate::tui::masked::MaskedInput;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Launch,
    Welcome,
    Auth,
    Offline,
}

/// Duration of one reveal step.
pub const REVEAL_STEP_MS: u64 = 80;
/// Number of reveal steps before the mark is complete.
pub const REVEAL_STAGES: usize = 10;
/// Hold on the completed mark before moving on.
pub const REVEAL_HOLD_MS: u64 = 400;
/// Total launch duration: steps plus hold.
pub const REVEAL_TOTAL_MS: u64 = REVEAL_STEP_MS * REVEAL_STAGES as u64 + REVEAL_HOLD_MS;
/// Cursor blink half-period.
pub const BLINK_INTERVAL_MS: u64 = 500;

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
    Home,
    End,
    Tab,
    BackTab,
    Backspace,
    Delete,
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
    /// Cursor blink half-period elapsed.
    Blink,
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
    /// Store the credential and return to the welcome screen. The key is a
    /// redacted wrapper; it never prints through `Debug`.
    Connect {
        key: Secret,
        save: bool,
    },
}

/// Focusable controls on the authentication screen, in tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFocus {
    Field,
    SaveToggle,
    Connect,
    Back,
}

impl AuthFocus {
    pub const ORDER: [AuthFocus; 4] = [
        AuthFocus::Field,
        AuthFocus::SaveToggle,
        AuthFocus::Connect,
        AuthFocus::Back,
    ];

    pub fn next(self) -> Self {
        let index = Self::ORDER
            .iter()
            .position(|focus| *focus == self)
            .unwrap_or(0);
        Self::ORDER[(index + 1) % Self::ORDER.len()]
    }

    pub fn previous(self) -> Self {
        let index = Self::ORDER
            .iter()
            .position(|focus| *focus == self)
            .unwrap_or(0);
        Self::ORDER[(index + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }
}

/// Two-step confirmation before a stored credential is replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStage {
    Editing,
    ConfirmReplace,
}

/// Connection state shown in headers. Never claims more than is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionView {
    pub has_credential: bool,
    pub label: String,
}

impl ConnectionView {
    pub fn offline() -> Self {
        Self {
            has_credential: false,
            label: String::from("offline"),
        }
    }

    pub fn stored() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: stored (unverified)"),
        }
    }

    pub fn verified() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: verified"),
        }
    }

    pub fn rejected() -> Self {
        Self {
            has_credential: true,
            label: String::from("SubQ: credential rejected"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    pub screen: Screen,
    pub should_quit: bool,
    pub elapsed_ms: u64,
    pub blink_elapsed_ms: u64,
    pub blink_on: bool,
    pub reduced_motion: bool,
    pub selected: usize,
    pub hover: Option<usize>,
    pub width: u16,
    pub height: u16,
    pub notice: Option<String>,
    pub offline_report: Option<String>,
    pub offline_details: bool,
    pub auth_input: MaskedInput,
    pub auth_focus: AuthFocus,
    pub auth_stage: AuthStage,
    pub auth_hover: Option<AuthFocus>,
    pub auth_save: bool,
    pub auth_error: Option<String>,
    pub auth_notice: Option<String>,
    pub auth_existing: bool,
    pub connection: ConnectionView,
    /// Human-readable credential store name for the auth screen.
    pub credential_store_label: String,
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
            blink_elapsed_ms: 0,
            blink_on: true,
            reduced_motion,
            selected: 0,
            hover: None,
            width,
            height,
            notice: None,
            offline_report: None,
            offline_details: false,
            auth_input: MaskedInput::new(),
            auth_focus: AuthFocus::Field,
            auth_stage: AuthStage::Editing,
            auth_hover: None,
            auth_save: true,
            auth_error: None,
            auth_notice: None,
            auth_existing: false,
            connection: ConnectionView::offline(),
            credential_store_label: String::from("OS credential store"),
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

    /// Whether the loop must keep ticking for the launch reveal.
    pub fn needs_animation(&self) -> bool {
        self.screen == Screen::Launch && !self.reduced_motion && self.elapsed_ms < REVEAL_TOTAL_MS
    }

    /// Frame interval while something animates, `None` when the loop can
    /// block on input instead of redrawing.
    pub fn animation_interval(&self) -> Option<std::time::Duration> {
        if self.needs_animation() {
            Some(std::time::Duration::from_millis(16))
        } else if self.screen == Screen::Auth && !self.reduced_motion {
            // Only the cursor blinks; a slow tick is enough.
            Some(std::time::Duration::from_millis(250))
        } else {
            None
        }
    }
}

fn enter_welcome(state: &mut AppState) {
    state.screen = Screen::Welcome;
}

fn enter_offline(state: &mut AppState) {
    state.screen = Screen::Offline;
    state.offline_details = false;
    if state.offline_report.is_none() {
        state.offline_report = Some(crate::demo::render_report());
    }
}

fn enter_auth(state: &mut AppState) {
    state.screen = Screen::Auth;
    state.auth_focus = AuthFocus::Field;
    state.auth_stage = AuthStage::Editing;
    state.auth_error = None;
    state.auth_existing = state.connection.has_credential;
    state.blink_on = true;
    state.blink_elapsed_ms = 0;
}

fn leave_auth(state: &mut AppState) {
    state.screen = Screen::Welcome;
    state.auth_input.clear();
    state.auth_error = None;
    state.auth_focus = AuthFocus::Field;
    state.auth_stage = AuthStage::Editing;
}

fn submit_auth(state: &mut AppState) -> Vec<Effect> {
    if state.auth_input.is_empty() {
        state.auth_error = Some(String::from("Enter a SubQ API key first."));
        return Vec::new();
    }
    // Replacing a stored credential needs an explicit second step.
    if state.auth_save && state.auth_existing && state.auth_stage == AuthStage::Editing {
        state.auth_stage = AuthStage::ConfirmReplace;
        return Vec::new();
    }
    vec![Effect::Connect {
        key: Secret::new(state.auth_input.expose()),
        save: state.auth_save,
    }]
}

fn activate_auth(state: &mut AppState) -> Vec<Effect> {
    if state.auth_stage == AuthStage::ConfirmReplace {
        // Enter confirms the replacement; anything else is handled in reduce.
        return submit_auth(state);
    }
    match state.auth_focus {
        AuthFocus::Field | AuthFocus::Connect => submit_auth(state),
        AuthFocus::SaveToggle => {
            state.auth_save = !state.auth_save;
            Vec::new()
        }
        AuthFocus::Back => {
            leave_auth(state);
            Vec::new()
        }
    }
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
        AppEvent::Blink => {
            if state.screen == Screen::Auth && !state.reduced_motion {
                state.blink_on = !state.blink_on;
            }
            Vec::new()
        }
        AppEvent::Paste(text) => {
            if state.screen == Screen::Auth
                && state.auth_focus == AuthFocus::Field
                && state.auth_stage == AuthStage::Editing
            {
                state.auth_input.insert(&text);
                state.auth_error = None;
            }
            Vec::new()
        }
        AppEvent::MouseMove { column, row } => {
            match state.screen {
                Screen::Welcome => {
                    state.hover = layout::welcome_option_at(state.width, state.height, column, row)
                }
                Screen::Auth => {
                    state.auth_hover =
                        layout::auth_control_at(state.width, state.height, column, row)
                }
                _ => {}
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
            match state.screen {
                Screen::Launch => {
                    state.elapsed_ms = state.elapsed_ms.max(REVEAL_TOTAL_MS);
                    enter_welcome(state);
                    Vec::new()
                }
                Screen::Welcome => {
                    match layout::welcome_option_at(state.width, state.height, column, row) {
                        Some(index) => activate_welcome(state, index),
                        None => Vec::new(),
                    }
                }
                Screen::Auth => {
                    match layout::auth_control_at(state.width, state.height, column, row) {
                        Some(AuthFocus::Field) => {
                            state.auth_focus = AuthFocus::Field;
                            Vec::new()
                        }
                        Some(control) => {
                            state.auth_focus = control;
                            activate_auth(state)
                        }
                        None => Vec::new(),
                    }
                }
                Screen::Offline => {
                    if let Some(control) = layout::offline_control_at(
                        state.width,
                        state.height,
                        state.offline_details,
                        column,
                        row,
                    ) {
                        return activate_offline(state, control);
                    }
                    Vec::new()
                }
            }
        }
        AppEvent::Key(key) => match state.screen {
            Screen::Launch => {
                // Any key skips the reveal.
                state.elapsed_ms = state.elapsed_ms.max(REVEAL_TOTAL_MS);
                enter_welcome(state);
                Vec::new()
            }
            Screen::Welcome => activate_welcome_key(state, key),
            Screen::Auth => match key {
                Key::Esc => {
                    if state.auth_stage == AuthStage::ConfirmReplace {
                        state.auth_stage = AuthStage::Editing;
                    } else {
                        leave_auth(state);
                    }
                    Vec::new()
                }
                Key::CtrlC => vec![Effect::Quit],
                Key::Tab => {
                    state.auth_focus = state.auth_focus.next();
                    Vec::new()
                }
                Key::BackTab => {
                    state.auth_focus = state.auth_focus.previous();
                    Vec::new()
                }
                Key::Down => {
                    state.auth_focus = state.auth_focus.next();
                    Vec::new()
                }
                Key::Up => {
                    state.auth_focus = state.auth_focus.previous();
                    Vec::new()
                }
                Key::Enter => activate_auth(state),
                _ if state.auth_focus == AuthFocus::Field
                    && state.auth_stage == AuthStage::Editing =>
                {
                    edit_auth_field(state, key);
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Screen::Offline => match key {
                Key::Esc | Key::Backspace | Key::Char('b') => {
                    enter_welcome(state);
                    Vec::new()
                }
                Key::Enter | Key::Char(' ') => {
                    state.offline_details = !state.offline_details;
                    Vec::new()
                }
                Key::CtrlC => vec![Effect::Quit],
                _ => Vec::new(),
            },
        },
    }
}

fn activate_welcome_key(state: &mut AppState, key: Key) -> Vec<Effect> {
    match key {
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
        Key::Enter | Key::Char(' ') => activate_welcome(state, state.selected),
        Key::Esc | Key::CtrlC | Key::Char('q') => vec![Effect::Quit],
        _ => Vec::new(),
    }
}

fn activate_welcome(state: &mut AppState, index: usize) -> Vec<Effect> {
    state.selected = index;
    match index {
        0 => {
            enter_auth(state);
            Vec::new()
        }
        1 => {
            enter_offline(state);
            Vec::new()
        }
        _ => vec![Effect::Quit],
    }
}

fn activate_offline(state: &mut AppState, control: layout::OfflineControl) -> Vec<Effect> {
    match control {
        layout::OfflineControl::Details => {
            state.offline_details = !state.offline_details;
        }
        layout::OfflineControl::Back => enter_welcome(state),
    }
    Vec::new()
}

fn edit_auth_field(state: &mut AppState, key: Key) {
    match key {
        Key::Char(character) => {
            state.auth_input.insert(&character.to_string());
            state.auth_error = None;
        }
        Key::Backspace => state.auth_input.backspace(),
        Key::Delete => state.auth_input.delete(),
        Key::Left => state.auth_input.move_left(),
        Key::Right => state.auth_input.move_right(),
        Key::Home => state.auth_input.home(),
        Key::End => state.auth_input.end(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        AppState::new(false, 100, 30)
    }

    fn welcome() -> AppState {
        AppState::new(true, 100, 30)
    }

    fn auth_screen() -> AppState {
        let mut app = AppState::new(false, 100, 30);
        app.screen = Screen::Auth;
        app.connection = ConnectionView::stored();
        app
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
        assert_eq!(app.animation_interval(), None);
    }

    #[test]
    fn welcome_navigation_wraps() {
        let mut app = welcome();
        reduce(&mut app, AppEvent::Key(Key::Up));
        assert_eq!(app.selected, WELCOME_OPTIONS.len() - 1);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 0);
        reduce(&mut app, AppEvent::Key(Key::Down));
        assert_eq!(app.selected, 1);
    }

    #[test]
    fn welcome_connect_opens_auth_and_offline_opens_its_screen() {
        let mut app = welcome();
        app.selected = 0;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Auth);

        let mut app = welcome();
        app.selected = 1;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Offline);
        assert!(app
            .offline_report
            .as_deref()
            .unwrap_or("")
            .contains("offline fixtures"));
    }

    #[test]
    fn welcome_quit_returns_the_quit_effect() {
        let mut app = welcome();
        app.selected = 2;
        assert_eq!(
            reduce(&mut app, AppEvent::Key(Key::Enter)),
            vec![Effect::Quit]
        );
    }

    #[test]
    fn quit_keys_are_uniform() {
        for key in [Key::Esc, Key::CtrlC, Key::Char('q')] {
            let mut app = welcome();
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
        let mut app = welcome();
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
        let mut app = welcome();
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
        let mut app = welcome();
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
    fn auth_typing_edits_the_masked_field() {
        let mut app = auth_screen();
        for character in "abc".chars() {
            reduce(&mut app, AppEvent::Key(Key::Char(character)));
        }
        assert_eq!(app.auth_input.expose(), "abc");
        reduce(&mut app, AppEvent::Key(Key::Left));
        reduce(&mut app, AppEvent::Key(Key::Backspace));
        assert_eq!(app.auth_input.expose(), "ac");
        reduce(&mut app, AppEvent::Key(Key::Home));
        reduce(&mut app, AppEvent::Key(Key::Delete));
        assert_eq!(app.auth_input.expose(), "c");
    }

    #[test]
    fn auth_paste_inserts_text_only_in_the_field() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("pasted-key")));
        assert_eq!(app.auth_input.expose(), "pasted-key");
        app.auth_focus = AuthFocus::Connect;
        reduce(&mut app, AppEvent::Paste(String::from("-ignored")));
        assert_eq!(app.auth_input.expose(), "pasted-key");
    }

    #[test]
    fn auth_empty_submit_shows_an_error() {
        let mut app = auth_screen();
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(effects.is_empty());
        assert!(app.auth_error.as_deref().unwrap_or("").contains("Enter"));
    }

    #[test]
    fn auth_connect_returns_a_credential_effect() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(
            effects,
            vec![Effect::Connect {
                key: Secret::new("key-123"),
                save: true
            }]
        );
        // The effect's Debug output must not contain the key.
        assert!(!format!("{effects:?}").contains("key-123"));
    }

    #[test]
    fn unchecked_save_is_session_only_without_confirmation() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = false;
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(effects[0], Effect::Connect { save: false, .. }));
        assert_eq!(app.auth_stage, AuthStage::Editing);
    }

    #[test]
    fn replacing_a_stored_credential_requires_confirmation() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("new-key")));
        let first = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(first.is_empty(), "no effect before confirmation");
        assert_eq!(app.auth_stage, AuthStage::ConfirmReplace);
        // Typing is ignored while confirming.
        reduce(&mut app, AppEvent::Paste(String::from("-ignored")));
        assert_eq!(app.auth_input.expose(), "new-key");
        let confirmed = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(confirmed[0], Effect::Connect { save: true, .. }));
    }

    #[test]
    fn confirmation_can_be_cancelled_with_escape() {
        let mut app = auth_screen();
        app.auth_existing = true;
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("new-key")));
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.auth_stage, AuthStage::ConfirmReplace);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.auth_stage, AuthStage::Editing);
        assert_eq!(app.screen, Screen::Auth);
    }

    #[test]
    fn first_time_sign_in_has_no_confirmation_step() {
        let mut app = auth_screen();
        app.auth_save = true;
        reduce(&mut app, AppEvent::Paste(String::from("key-123")));
        let effects = reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(matches!(effects[0], Effect::Connect { save: true, .. }));
    }

    #[test]
    fn auth_tab_order_cycles_both_directions() {
        let mut app = auth_screen();
        assert_eq!(app.auth_focus, AuthFocus::Field);
        for expected in [
            AuthFocus::SaveToggle,
            AuthFocus::Connect,
            AuthFocus::Back,
            AuthFocus::Field,
        ] {
            reduce(&mut app, AppEvent::Key(Key::Tab));
            assert_eq!(app.auth_focus, expected);
        }
        reduce(&mut app, AppEvent::Key(Key::BackTab));
        assert_eq!(app.auth_focus, AuthFocus::Back);
    }

    #[test]
    fn auth_save_toggle_flips() {
        let mut app = auth_screen();
        app.auth_focus = AuthFocus::SaveToggle;
        assert!(app.auth_save);
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(!app.auth_save);
    }

    #[test]
    fn auth_escape_backs_out_and_clears_input() {
        let mut app = auth_screen();
        reduce(&mut app, AppEvent::Paste(String::from("secret")));
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Welcome);
        assert!(app.auth_input.is_empty());
    }

    #[test]
    fn auth_back_button_backs_out() {
        let mut app = auth_screen();
        app.auth_focus = AuthFocus::Back;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Welcome);
    }

    #[test]
    fn auth_existing_credential_is_reflected() {
        let mut app = welcome();
        app.connection = ConnectionView::stored();
        app.selected = 0;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(app.auth_existing);
    }

    #[test]
    fn auth_mouse_click_focuses_the_field_and_activates_back() {
        let mut app = auth_screen();
        let controls = layout::auth_control_rects(app.width, app.height);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: controls.field.x,
                row: controls.field.y,
                pressed: true,
            },
        );
        assert_eq!(app.auth_focus, AuthFocus::Field);
        reduce(
            &mut app,
            AppEvent::Mouse {
                column: controls.back.x,
                row: controls.back.y,
                pressed: true,
            },
        );
        assert_eq!(app.screen, Screen::Welcome);
    }

    #[test]
    fn blink_toggles_only_on_the_auth_screen_and_not_with_reduced_motion() {
        let mut app = auth_screen();
        let before = app.blink_on;
        reduce(&mut app, AppEvent::Blink);
        assert_ne!(app.blink_on, before);

        let mut still = auth_screen();
        still.reduced_motion = true;
        let before = still.blink_on;
        reduce(&mut still, AppEvent::Blink);
        assert_eq!(still.blink_on, before);

        let mut elsewhere = welcome();
        let before = elsewhere.blink_on;
        reduce(&mut elsewhere, AppEvent::Blink);
        assert_eq!(elsewhere.blink_on, before);
    }

    #[test]
    fn animation_interval_is_only_set_while_something_moves() {
        let mut app = state();
        assert!(app.animation_interval().is_some(), "launch reveal");
        app.elapsed_ms = REVEAL_TOTAL_MS;
        reduce(
            &mut app,
            AppEvent::Tick {
                elapsed_ms: REVEAL_TOTAL_MS,
            },
        );
        assert_eq!(app.screen, Screen::Welcome);
        assert_eq!(app.animation_interval(), None);
        let mut auth = auth_screen();
        assert!(auth.animation_interval().is_some(), "cursor blink");
        auth.reduced_motion = true;
        assert_eq!(auth.animation_interval(), None);
    }

    #[test]
    fn offline_details_toggle_and_back() {
        let mut app = welcome();
        app.selected = 1;
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert_eq!(app.screen, Screen::Offline);
        assert!(!app.offline_details);
        reduce(&mut app, AppEvent::Key(Key::Enter));
        assert!(app.offline_details);
        reduce(&mut app, AppEvent::Key(Key::Esc));
        assert_eq!(app.screen, Screen::Welcome);
    }

    #[test]
    fn paste_is_ignored_on_welcome() {
        let mut app = welcome();
        assert!(reduce(&mut app, AppEvent::Paste(String::from("text"))).is_empty());
        assert!(app.auth_input.is_empty());
    }
}
