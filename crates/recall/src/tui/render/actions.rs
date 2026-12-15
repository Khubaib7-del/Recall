//! Rendering of the shared approval action bar.
//!
//! The bar is the only place a dialog's actions are drawn, so the pointer
//! geometry in [`crate::tui::actions`] is the same for rendering and clicks.

use crate::tui::actions::{self, ActionBar};
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// Draw the bar inside `area` (its top-left is the bar's origin).
pub fn draw(frame: &mut Frame, area: Rect, bar: &ActionBar, theme: &Theme) {
    if bar.is_empty() || area.height == 0 || area.width == 0 {
        return;
    }
    for button_area in actions::layout(&bar.buttons, area.width) {
        if button_area.y >= area.height {
            continue;
        }
        let Some(button) = bar.buttons.get(button_area.index) else {
            continue;
        };
        let focused = bar.focus == button_area.index;
        let hovered = bar.hover == Some(button_area.index);
        let style = if !button.is_enabled() {
            Style::default().fg(theme.muted)
        } else if focused {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else {
            Style::default().fg(theme.text)
        };
        // The focus marker is textual, so monochrome terminals keep it.
        let marker = if focused { "▸" } else { " " };
        let text = format!("[{marker}{} ]", button.action.label());
        let width = button_area
            .width
            .min(area.width.saturating_sub(button_area.x));
        let rect = Rect {
            x: area.x + button_area.x,
            y: area.y + button_area.y,
            width,
            height: 1,
        };
        frame.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::actions::{ActionButton, ApprovalAction};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(bar: &ActionBar, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 4)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, frame.area(), bar, &Theme::graphite()))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn every_action_has_a_label_and_a_state_marker() {
        let mut bar = ActionBar::new(vec![
            ActionButton::enabled(ApprovalAction::Reject),
            ActionButton::enabled(ApprovalAction::VerifyChange),
            ActionButton::disabled(ApprovalAction::Continue, "pending"),
        ]);
        let text = screen(&bar, 70);
        assert!(text.contains("[▸Reject ]"), "{text}");
        assert!(text.contains("[ Verify this change ]"), "{text}");
        assert!(text.contains("[ Continue ]"), "{text}");
        bar.move_by(1);
        let text = screen(&bar, 70);
        assert!(text.contains("[▸Verify this change ]"), "{text}");
        assert!(
            text.contains("[ Reject ]"),
            "the unfocused button keeps its plain label"
        );
    }

    #[test]
    fn a_narrow_bar_wraps_and_stays_readable() {
        let bar = ActionBar::new(vec![
            ActionButton::enabled(ApprovalAction::IncludeAll),
            ActionButton::enabled(ApprovalAction::ExcludeAll),
            ActionButton::enabled(ApprovalAction::RejectAll),
            ActionButton::enabled(ApprovalAction::Continue),
        ]);
        let text = screen(&bar, 24);
        assert!(text.contains("Include"), "{text}");
        assert!(text.contains("Continue"), "{text}");
    }
}
