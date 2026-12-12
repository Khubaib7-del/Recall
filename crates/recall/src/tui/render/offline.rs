//! Dedicated offline demo screen: a readable summary with expandable
//! technical details. The scriptable `recall demo` command is unchanged.

use crate::demo;
use crate::tui::app::AppState;
use crate::tui::layout;
use crate::tui::render::components;
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let summary = demo::summary();

    let header_area = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: 2,
    };
    let header = vec![
        components::heading("Offline demo", theme),
        components::subtitle(
            "Deterministic fixtures only: this tests the evaluator, not a model.",
            theme,
        ),
    ];
    frame.render_widget(
        Paragraph::new(header).alignment(Alignment::Center),
        header_area,
    );

    let summary_area = Rect {
        x: area.x + area.width / 6,
        y: header_area.y + 3,
        width: area.width.saturating_sub(area.width / 3),
        height: 4,
    };
    let summary_lines = vec![
        Line::from(format!(
            "{} scripted proposals graded: {} accepted, {} rejected",
            summary.proposals,
            summary.accepted,
            summary.proposals - summary.accepted
        )),
        Line::from(String::from(
            "3 histories of one caller: A and B differ only in one rule's text; C lacks the signing date and must ask.",
        )),
        Line::from(format!(
            "{} of {} fixed intervals separate local calendar days from 24-hour periods.",
            summary.separating_intervals, summary.intervals
        )),
    ];
    frame.render_widget(
        Paragraph::new(summary_lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(theme.text)),
        summary_area,
    );

    let details_area = Rect {
        x: area.x + area.width / 6,
        y: summary_area.y + summary_area.height + 1,
        width: area.width.saturating_sub(area.width / 3),
        height: area
            .height
            .saturating_sub(summary_area.y + summary_area.height + 5),
    };
    if state.offline_details {
        if let Some(report) = &state.offline_report {
            let lines: Vec<Line> = report
                .lines()
                .map(|row| Line::from(row.to_string()))
                .collect();
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(theme.muted)),
                details_area,
            );
        }
    } else {
        frame.render_widget(
            Paragraph::new(components::subtitle(
                "Technical details are hidden. Press Enter or click Show details.",
                theme,
            )),
            details_area,
        );
    }

    let (details_rect, back_rect) = layout::offline_control_rects(area.width, area.height);
    frame.render_widget(
        Paragraph::new(components::button(
            if state.offline_details {
                "Hide details"
            } else {
                "Show details"
            },
            false,
            false,
            theme,
        )),
        details_rect,
    );
    frame.render_widget(
        Paragraph::new(components::button("Back", false, false, theme)),
        back_rect,
    );

    let hint_area = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(1),
        width: area.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(components::navigation_hint(
            &[("Enter", "details"), ("Esc", "back"), ("click", "controls")],
            theme,
        ))
        .alignment(Alignment::Center),
        hint_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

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

    fn offline_state(details: bool) -> AppState {
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Offline;
        state.offline_report = Some(crate::demo::render_report());
        state.offline_details = details;
        state
    }

    #[test]
    fn summary_is_readable_without_raw_output() {
        let text = screen(&offline_state(false));
        assert!(text.contains("Offline demo"));
        assert!(text.contains("3 accepted"));
        assert!(text.contains("2 of 3 fixed intervals"));
        assert!(text.contains("Show details"));
        assert!(text.contains("Technical details are hidden"));
        assert!(
            !text.contains("case A: reuse"),
            "raw evaluator output stays hidden"
        );
    }

    #[test]
    fn details_expand_to_the_full_report() {
        let text = screen(&offline_state(true));
        assert!(text.contains("Hide details"));
        assert!(text.contains("case A: reuse"), "details show the report");
    }
}
