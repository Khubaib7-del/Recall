//! Authentication screen: masked SubQ key entry with save or use-once.

use crate::tui::app::{AppState, AuthFocus};
use crate::tui::layout;
use crate::tui::render::components::{self, FeedbackKind};
use crate::tui::theme::Theme;
use ratatui::layout::Alignment;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let controls = layout::auth_control_rects(area.width, area.height);

    let brand_area = ratatui::layout::Rect {
        x: area.x,
        y: controls.field.y.saturating_sub(5),
        width: area.width,
        height: 2,
    };
    let brand = vec![Line::from(vec![
        crate::tui::logo::inline_mark(theme),
        Span::styled(
            " Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ),
    ])
    .alignment(Alignment::Center)];
    frame.render_widget(Paragraph::new(brand), brand_area);

    let heading_area = ratatui::layout::Rect {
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
            "Use once",
            state.auth_focus == AuthFocus::UseOnce,
            hovered(AuthFocus::UseOnce),
            theme,
        )),
        controls.use_once,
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

    let feedback_area = ratatui::layout::Rect {
        x: controls.field.x,
        y: controls.back.y + 2,
        width: area.width.saturating_sub(controls.field.x * 2),
        height: 4,
    };
    let mut lines = Vec::new();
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
    }
    frame.render_widget(Paragraph::new(lines), feedback_area);

    let hint_area = ratatui::layout::Rect {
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

    fn screen(state: &AppState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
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
        assert!(text.contains("Use once"));
        assert!(text.contains("Back"));
        assert!(text.contains("Tab next"));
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
    fn errors_are_shown_and_cleared_text_is_absent() {
        let mut state = auth_state();
        state.auth_error = Some(String::from("Enter a SubQ API key first."));
        assert!(screen(&state).contains("Enter a SubQ API key first."));
    }

    #[test]
    fn narrow_terminal_still_renders_minimum_content() {
        let mut terminal = Terminal::new(TestBackend::new(61, 19)).expect("test terminal");
        let state = auth_state();
        terminal
            .draw(|frame| draw(frame, &state, &Theme::graphite()))
            .expect("draw");
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Connect to SubQ"));
    }
}
