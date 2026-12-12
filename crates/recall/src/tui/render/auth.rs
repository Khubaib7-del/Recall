//! Authentication screen: masked SubQ key entry with one primary action.
//!
//! Checked storage means the key is saved in the OS credential store;
//! unchecked means it is kept for this session only. Replacing an already
//! stored credential needs an explicit confirmation step.

use crate::tui::app::{AppState, AuthFocus, AuthStage};
use crate::tui::layout;
use crate::tui::render::components::{self, FeedbackKind};
use crate::tui::silk;
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let controls = layout::auth_control_rects(area.width, area.height);

    let brand_area = Rect {
        x: area.x,
        y: controls.field.y.saturating_sub(5),
        width: area.width,
        height: 2,
    };
    let brand = vec![Line::from(vec![
        silk::inline_mark(theme),
        Span::styled(
            " Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ),
    ])
    .alignment(Alignment::Center)];
    frame.render_widget(Paragraph::new(brand), brand_area);

    let heading_area = Rect {
        x: area.x,
        y: controls.field.y.saturating_sub(2),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(components::heading("Connect to SubQ", theme)).alignment(Alignment::Center),
        heading_area,
    );

    let focused = state.auth_focus == AuthFocus::Field;
    frame.render_widget(
        Paragraph::new(components::masked_field(
            &state.auth_input,
            focused,
            state.blink_on,
            controls.field.width as usize,
            theme,
        )),
        controls.field,
    );

    let hovered = |focus: AuthFocus| state.auth_hover == Some(focus);
    frame.render_widget(
        Paragraph::new(components::checkbox(
            &format!("Save in {}", state.credential_store_label),
            state.auth_save,
            state.auth_focus == AuthFocus::SaveToggle,
            hovered(AuthFocus::SaveToggle),
            theme,
        )),
        controls.save,
    );

    frame.render_widget(
        Paragraph::new(components::button(
            "Connect",
            state.auth_focus == AuthFocus::Connect,
            hovered(AuthFocus::Connect),
            theme,
        )),
        controls.connect,
    );
    frame.render_widget(
        Paragraph::new(components::button(
            "Back",
            state.auth_focus == AuthFocus::Back,
            hovered(AuthFocus::Back),
            theme,
        )),
        controls.back,
    );

    // Feedback gets every remaining row and always wraps, so long messages
    // are never truncated.
    let mut lines = Vec::new();
    if state.auth_stage == AuthStage::ConfirmReplace {
        lines.push(components::feedback(
            FeedbackKind::Warning,
            "A credential is already stored. Press Enter to replace it, or Esc to cancel.",
            theme,
        ));
    } else {
        if state.auth_existing {
            lines.push(components::feedback(
                FeedbackKind::Info,
                "A credential is already stored. Enter a new key to replace it, or go Back.",
                theme,
            ));
        }
        if let Some(error) = &state.auth_error {
            lines.push(components::feedback(FeedbackKind::Error, error, theme));
        } else if let Some(notice) = &state.auth_notice {
            lines.push(components::feedback(FeedbackKind::Success, notice, theme));
        } else if !state.auth_save {
            lines.push(components::feedback(
                FeedbackKind::Info,
                "Storage unchecked: the key will be kept for this session only.",
                theme,
            ));
        }
    }
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        controls.feedback,
    );

    let hint_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(components::navigation_hint(
            &[
                ("Tab", "next"),
                ("Enter", "select"),
                ("Esc", "back"),
                ("Ctrl+V", "paste"),
            ],
            theme,
        ))
        .alignment(Alignment::Center),
        hint_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::ConnectionView;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    const SENTINEL: &str = "sentinel-secret-9f2a";

    fn screen_size(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite()))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn screen(state: &AppState) -> String {
        screen_size(state, 100, 30)
    }

    fn auth_state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Auth;
        state.connection = ConnectionView::stored();
        state
    }

    #[test]
    fn controls_are_visible() {
        let text = screen(&auth_state());
        assert!(text.contains("Connect to SubQ"));
        assert!(text.contains("Save in"));
        assert!(text.contains("Connect"));
        assert!(text.contains("Back"));
        assert!(text.contains("Tab next"));
        assert!(!text.contains("Use once"), "the second action was removed");
    }

    #[test]
    fn credential_is_masked_and_never_drawn() {
        let mut state = auth_state();
        state.auth_input.insert(SENTINEL);
        let text = screen(&state);
        assert!(
            !text.contains(SENTINEL),
            "the key must never reach the buffer"
        );
        assert!(text.contains('•'));
    }

    #[test]
    fn existing_credential_is_announced() {
        let mut state = auth_state();
        state.auth_existing = true;
        assert!(screen(&state).contains("already stored"));
    }

    #[test]
    fn replacement_confirmation_replaces_the_ordinary_help() {
        let mut state = auth_state();
        state.auth_stage = AuthStage::ConfirmReplace;
        let text = screen(&state);
        assert!(text.contains("Press Enter"));
        assert!(text.contains("Esc to cancel"));
        assert!(!text.contains("Enter a new key to replace"));
    }

    #[test]
    fn long_feedback_wraps_instead_of_truncating() {
        let mut state = auth_state();
        state.auth_error = Some(String::from(
            "This is a deliberately long error message that would previously have been cut off at the fixed four-row feedback area boundary because no wrapping was applied to the paragraph",
        ));
        let text = screen(&state);
        assert!(
            text.contains("boundary"),
            "the tail of the message is visible"
        );
        assert!(text.contains("previously"));
    }

    #[test]
    fn errors_are_shown() {
        let mut state = auth_state();
        state.auth_error = Some(String::from("Enter a SubQ API key first."));
        assert!(screen(&state).contains("Enter a SubQ API key first."));
    }

    #[test]
    fn unchecked_storage_is_explained() {
        let mut state = auth_state();
        state.auth_save = false;
        assert!(screen(&state).contains("session only"));
    }

    #[test]
    fn renders_at_all_preview_sizes() {
        let state = auth_state();
        for (width, height) in [(80, 24), (100, 30), (140, 40), (61, 19)] {
            let text = screen_size(&state, width, height);
            assert!(text.contains("Connect to SubQ"), "{width}x{height}");
        }
    }
}
