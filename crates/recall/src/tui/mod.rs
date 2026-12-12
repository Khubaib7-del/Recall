//! Terminal interface: a Ratatui front end over the shared application layer.
//!
//! The reducer in [`app`] is pure. This module owns the event loop: it draws,
//! polls for input, dispatches ticks only while something animates and
//! executes the effects the reducer returns. Network, filesystem and
//! credential work stay outside the reducer, and the loop never blocks on
//! anything but input.

pub mod app;
pub mod input;
pub mod layout;
pub mod logo;
pub mod masked;
pub mod render;
pub mod terminal;
pub mod theme;

use crate::auth::{AuthState, CredentialStatus, SaveChoice};
use app::{AppEvent, AppState, Effect, Screen};
use std::io;
use std::time::Instant;
use theme::Theme;

/// Reduced motion is honored from the environment in this PR; a preferences
/// screen will own it later.
pub fn reduced_motion() -> bool {
    std::env::var("RECALL_REDUCED_MOTION")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Map the credential service's status to what the header may claim.
pub fn connection_from(auth: &AuthState) -> app::ConnectionView {
    match auth.status() {
        CredentialStatus::Absent => app::ConnectionView::offline(),
        CredentialStatus::Present => app::ConnectionView::stored(),
        CredentialStatus::Verified => app::ConnectionView::verified(),
        CredentialStatus::Rejected => app::ConnectionView::rejected(),
        CredentialStatus::TemporarilyUnavailable => app::ConnectionView::stored(),
    }
}

fn execute(effect: Effect, state: &mut AppState, auth: &mut AuthState) {
    match effect {
        Effect::Quit => state.should_quit = true,
        Effect::Connect { key, save } => {
            let choice = if save {
                SaveChoice::Save
            } else {
                SaveChoice::Once
            };
            let result = auth.login(key.expose(), choice);
            match result {
                Ok(()) => {
                    state.auth_notice =
                        Some(format!("Credential saved via {}.", auth.store_label()));
                }
                Err(_) => {
                    // Never plaintext: fall back to session-only and say so.
                    match auth.login(key.expose(), SaveChoice::Once) {
                        Ok(()) => {
                            state.auth_notice = Some(String::from(
                                "OS credential store unavailable; the key is kept for this session only.",
                            ));
                        }
                        Err(error) => state.auth_error = Some(error),
                    }
                }
            }
            if state.auth_error.is_none() {
                state.screen = Screen::Welcome;
                state.auth_input.clear();
                state.auth_existing = true;
            }
            state.connection = connection_from(auth);
        }
    }
}

fn apply(event: AppEvent, state: &mut AppState, auth: &mut AuthState) {
    for effect in app::reduce(state, event) {
        execute(effect, state, auth);
    }
}

/// Run the terminal interface until the user quits. The terminal is restored
/// on every exit path, including panics.
pub fn run(theme: Theme) -> io::Result<()> {
    let (guard, mut terminal) = terminal::enter_terminal()?;
    let size = terminal.size()?;
    let mut auth = AuthState::resolve();
    let mut state = AppState::new(reduced_motion(), size.width, size.height);
    state.connection = connection_from(&auth);
    state.credential_store_label = auth.store_label().to_string();
    let started = Instant::now();
    let result = event_loop(&mut terminal, &mut state, &mut auth, &theme, started);
    drop(guard);
    result
}

fn event_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    auth: &mut AuthState,
    theme: &Theme,
    started: Instant,
) -> io::Result<()> {
    use ratatui::crossterm::event;
    loop {
        terminal.draw(|frame| render::draw(frame, state, theme))?;
        if state.should_quit {
            return Ok(());
        }
        if let Some(interval) = state.animation_interval() {
            if !event::poll(interval)? {
                let tick = if state.screen == Screen::Auth {
                    AppEvent::Blink
                } else {
                    AppEvent::Tick {
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    }
                };
                apply(tick, state, auth);
                continue;
            }
        }
        // Blocks while idle: no redraw without input.
        let event = event::read()?;
        if let Some(app_event) = input::translate(event) {
            apply(app_event, state, auth);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::FakeStore;
    use crate::auth::Secret;

    #[test]
    fn effects_are_executed_outside_the_reducer() {
        let mut state = AppState::new(true, 100, 30);
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        apply(AppEvent::Key(app::Key::Char('q')), &mut state, &mut auth);
        assert!(state.should_quit);
    }

    #[test]
    fn connect_effect_saves_and_returns_to_welcome() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        state.auth_input.insert("key-123");
        let mut auth = AuthState::with_fake(FakeStore::default(), None);
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
        );
        assert_eq!(state.screen, Screen::Welcome);
        assert!(state.auth_input.is_empty(), "input is cleared after use");
        assert!(state.connection.has_credential);
        assert!(state.auth_notice.as_deref().unwrap_or("").contains("saved"));
    }

    #[test]
    fn connect_effect_falls_back_to_session_only_when_store_fails() {
        let mut state = AppState::new(true, 100, 30);
        state.screen = Screen::Auth;
        let mut auth = AuthState::with_fake(FakeStore::failing(), None);
        execute(
            Effect::Connect {
                key: Secret::new("key-123"),
                save: true,
            },
            &mut state,
            &mut auth,
        );
        assert_eq!(state.screen, Screen::Welcome);
        assert!(state.connection.has_credential);
        assert!(state
            .auth_notice
            .as_deref()
            .unwrap_or("")
            .contains("session only"));
        assert_eq!(auth.key(), Some("key-123"));
    }

    #[test]
    fn connection_view_maps_credential_status() {
        let mut auth = AuthState::with_fake(FakeStore::with("k"), None);
        assert_eq!(connection_from(&auth), app::ConnectionView::stored());
        auth.record_provider_result(&Ok(()));
        assert_eq!(connection_from(&auth), app::ConnectionView::verified());
        auth.record_provider_result(&Err(crate::provider::ProviderError::Unauthorized));
        assert_eq!(connection_from(&auth), app::ConnectionView::rejected());
        let empty = AuthState::with_fake(FakeStore::default(), None);
        assert_eq!(connection_from(&empty), app::ConnectionView::offline());
    }

    #[test]
    fn reduced_motion_env_is_explicit() {
        let parsed = |value: &str| value == "1" || value.eq_ignore_ascii_case("true");
        assert!(parsed("1"));
        assert!(parsed("TRUE"));
        assert!(!parsed("0"));
    }
}
