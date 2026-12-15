//! Recovery prompt: interrupted tasks, their real state and explicit actions.

use crate::tui::app::AppState;
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    let Some(prompt) = &state.recovery else {
        return;
    };
    let rect = crate::tui::layout::recovery_rect(area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.peach))
        .title(" Recovery · interrupted tasks ")
        .style(Style::default().bg(theme.slate));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let muted = Style::default().fg(theme.muted);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let rows = crate::tui::layout::recovery_list_rows(rect);
    for (index, entry) in prompt.entries.iter().take(rows).enumerate() {
        let selected = index == prompt.selected;
        let marker = if selected { "▸" } else { " " };
        let style = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.text)
        };
        lines.push(Line::from(Span::styled(
            format!(
                "{marker} {} · {} · {}",
                entry.proposal_id,
                entry.phase.label(),
                entry.status.label()
            ),
            style,
        )));
    }
    if prompt.entries.len() > rows {
        lines.push(Line::from(Span::styled(
            format!("  … {} more", prompt.entries.len() - rows),
            muted,
        )));
    }
    lines.push(Line::from(""));
    if let Some(entry) = prompt.selected_entry() {
        lines.push(Line::from(Span::styled(
            format!("last stage · {}", entry.last_completed),
            Style::default().fg(theme.iris),
        )));
        lines.push(Line::from(Span::styled(
            format!("status · {}", entry.status.label()),
            Style::default().fg(theme.text),
        )));
        for patch in &entry.patches {
            lines.push(Line::from(Span::styled(
                format!("  {} · {}", patch.path, patch.state.label()),
                muted,
            )));
        }
        for receipt in &entry.receipts {
            lines.push(Line::from(Span::styled(
                format!(
                    "  receipt · {} · {}",
                    receipt.path,
                    short(&receipt.new_digest)
                ),
                Style::default().fg(theme.mint),
            )));
        }
        if prompt.details {
            for line in wrap(&entry.note, inner.width.saturating_sub(2) as usize) {
                lines.push(Line::from(Span::styled(line, muted)));
            }
        } else {
            lines.push(Line::from(Span::styled(
                "Inspect shows why and the next safe step.",
                muted,
            )));
        }
    } else {
        lines.push(Line::from(Span::styled("nothing selected", muted)));
    }

    // The action bar owns the last inner row; the text area stops above it.
    let text_area = Rect {
        height: inner.height.saturating_sub(1),
        ..inner
    };
    let visible = text_area.height as usize;
    let scroll = prompt.scroll.min(lines.len().saturating_sub(visible));
    let shown: Vec<Line<'static>> = lines.into_iter().skip(scroll).collect();
    frame.render_widget(Paragraph::new(shown), text_area);
    crate::tui::render::actions::draw(
        frame,
        crate::tui::layout::recovery_bar_rect(rect),
        &prompt.bar,
        theme,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::{CheckpointPhase, RecoveryInspection, RecoveryStatus};
    use crate::tui::app::{self, AppEvent, Key, RecoveryPrompt};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn entry() -> RecoveryInspection {
        RecoveryInspection {
            run_id: String::from("run-1"),
            proposal_id: String::from("patch-1"),
            phase: CheckpointPhase::Applying,
            status: RecoveryStatus::NeedsReconciliation,
            last_completed: String::from("write started; completion unknown"),
            patches: Vec::new(),
            receipts: Vec::new(),
            note: String::from("every approved byte is already on disk"),
        }
    }

    fn screen(state: &AppState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite(), frame.area()))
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
    fn the_prompt_shows_stage_status_and_actions() {
        let mut state = AppState::new(true, 100, 30);
        state.recovery = Some(RecoveryPrompt::new(vec![entry()]));
        app::reduce(&mut state, AppEvent::Key(Key::Char('i')));
        let text = screen(&state);
        assert!(text.contains("Recovery"), "{text}");
        assert!(text.contains("last stage"), "{text}");
        assert!(text.contains("write uncertain"), "{text}");
        assert!(text.contains("Inspect"), "{text}");
        assert!(text.contains("Resume safely"), "{text}");
        assert!(text.contains("Dismiss"), "{text}");
    }

    #[test]
    fn the_action_bar_is_clickable() {
        let mut state = AppState::new(true, 100, 30);
        state.connection = crate::tui::app::ConnectionView::stored();
        app::enter_chat(&mut state);
        state.recovery = Some(RecoveryPrompt::new(vec![entry()]));
        let rect = crate::tui::layout::recovery_rect(ratatui::layout::Rect::new(0, 0, 100, 30));
        let bar = crate::tui::layout::recovery_bar_rect(rect);
        let area =
            crate::tui::actions::layout(&state.recovery.as_ref().unwrap().bar.buttons, bar.width)
                .into_iter()
                .find(|area| area.index == 2)
                .expect("the Dismiss button");
        let effects = app::reduce(
            &mut state,
            AppEvent::Mouse {
                column: bar.x + area.x + 1,
                row: bar.y + area.y,
                pressed: true,
            },
        );
        assert!(effects.is_empty());
        assert!(
            state.recovery.is_none(),
            "the click dismissed the last entry and closed the prompt"
        );
    }
}
