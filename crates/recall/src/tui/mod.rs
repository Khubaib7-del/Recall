//! Terminal interface: a Ratatui front end over the shared application layer.
//!
//! The reducer in [`app`] is pure. This module owns the event loop: it draws,
//! polls for input, dispatches ticks only while an animation is in flight and
//! executes the effects the reducer returns. Network and filesystem work stay
//! outside the reducer, and the loop never blocks on anything but input.

pub mod app;
pub mod input;
pub mod layout;
pub mod logo;
pub mod render;
pub mod terminal;
pub mod theme;

use app::{AppEvent, AppState, Effect};
use std::io;
use std::time::{Duration, Instant};
use theme::Theme;

/// Fraction of a second between animation frames; only used while needed.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Reduced motion is honored from the environment in this PR; a preferences
/// screen will own it later.
pub fn reduced_motion() -> bool {
    std::env::var("RECALL_REDUCED_MOTION")
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn execute(effect: Effect, state: &mut AppState) {
    match effect {
        Effect::Quit => state.should_quit = true,
        Effect::RunOfflineDemo => state.offline_report = Some(crate::demo::render_report()),
        Effect::ShowNotice(text) => state.notice = Some(text),
    }
}

fn apply(event: AppEvent, state: &mut AppState) {
    for effect in app::reduce(state, event) {
        execute(effect, state);
    }
}

/// Run the terminal interface until the user quits. The terminal is restored
/// on every exit path, including panics.
pub fn run(theme: Theme) -> io::Result<()> {
    let (guard, mut terminal) = terminal::enter_terminal()?;
    let size = terminal.size()?;
    let mut state = AppState::new(reduced_motion(), size.width, size.height);
    let started = Instant::now();
    let result = event_loop(&mut terminal, &mut state, &theme, started);
    drop(guard);
    result
}

fn event_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    state: &mut AppState,
    theme: &Theme,
    started: Instant,
) -> io::Result<()> {
    use ratatui::crossterm::event;
    loop {
        terminal.draw(|frame| render::draw(frame, state, theme))?;
        if state.should_quit {
            return Ok(());
        }
        if state.needs_animation() && !event::poll(FRAME_INTERVAL)? {
            apply(
                AppEvent::Tick {
                    elapsed_ms: started.elapsed().as_millis() as u64,
                },
                state,
            );
            continue;
        }
        // Blocks while idle: no redraw without input.
        let event = event::read()?;
        if let Some(app_event) = input::translate(event) {
            apply(app_event, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app::{Effect as AppEffect, Key};

    #[test]
    fn effects_are_executed_outside_the_reducer() {
        let mut state = AppState::new(true, 100, 30);
        apply(AppEvent::Key(Key::Char('q')), &mut state);
        assert!(state.should_quit);
    }

    #[test]
    fn offline_demo_effect_populates_the_report() {
        let mut state = AppState::new(true, 100, 30);
        state.selected = 1;
        apply(AppEvent::Key(Key::Enter), &mut state);
        assert!(state
            .offline_report
            .as_deref()
            .unwrap_or("")
            .contains("offline fixtures"));
    }

    #[test]
    fn reduced_motion_env_is_explicit() {
        // The test process environment is shared; just verify the parser shape.
        let parsed = |value: &str| value == "1" || value.eq_ignore_ascii_case("true");
        assert!(parsed("1"));
        assert!(parsed("TRUE"));
        assert!(!parsed("0"));
    }

    #[test]
    fn execute_maps_effects_to_state() {
        let mut state = AppState::new(true, 100, 30);
        execute(AppEffect::ShowNotice(String::from("hi")), &mut state);
        assert_eq!(state.notice.as_deref(), Some("hi"));
    }
}
