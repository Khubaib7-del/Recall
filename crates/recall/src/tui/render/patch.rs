//! Owner review of a prepared edit proposal.
//!
//! The overlay shows the exact diff of every patch and one decision per patch.
//! It is presentation only: keys are reduced in [`crate::tui::app`], and the
//! engine applies nothing until the decisions are sent back.

use crate::tui::app::{AppState, PatchDisplayKind};
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

fn line_style(kind: PatchDisplayKind, selected: bool, theme: &Theme) -> Style {
    match kind {
        PatchDisplayKind::Section if selected => Style::default()
            .fg(theme.ink)
            .bg(theme.peach)
            .add_modifier(Modifier::BOLD),
        PatchDisplayKind::Section => Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        PatchDisplayKind::Hunk => Style::default().fg(theme.iris),
        PatchDisplayKind::Context => Style::default().fg(theme.muted),
        PatchDisplayKind::Added => Style::default().fg(theme.mint),
        PatchDisplayKind::Removed => Style::default().fg(theme.rose),
        PatchDisplayKind::Note => Style::default().fg(theme.peach),
    }
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    let Some(prompt) = &state.patch_review else {
        return;
    };
    let rect = layout::patch_rect(area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            if prompt.is_final() {
                format!(
                    " Final review in {} · {} ",
                    prompt.workspace(),
                    prompt
                        .final_request
                        .as_ref()
                        .map(|request| request.context.title())
                        .unwrap_or_default()
                )
            } else {
                format!(" Review changes in {} ", prompt.workspace())
            },
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let rows = prompt.body_rows(area.width, area.height);
    // Wrapped to the panel width: a long line occupies several rows instead of
    // being clipped, so scrolling reaches every character.
    let all = prompt.wrapped_lines(inner.width);
    let max_scroll = all.len().saturating_sub(rows);
    let scroll = prompt.scroll.min(max_scroll);
    let mut lines: Vec<Line> = Vec::new();
    for line in all.iter().skip(scroll).take(rows) {
        let selected = line.patch == prompt.selected && line.kind == PatchDisplayKind::Section;
        let hovered = prompt.hover_patch == Some(line.patch)
            && line.kind == PatchDisplayKind::Section
            && line.patch != usize::MAX;
        let mut style = line_style(line.kind, selected, theme);
        if hovered && !selected {
            style = style.bg(theme.user_bg);
        }
        lines.push(Line::from(Span::styled(line.text.clone(), style)));
    }
    while lines.len() < rows {
        lines.push(Line::from(""));
    }
    // One readable status row: file position, live counts, the reason a
    // focused action is disabled and any risk warning.
    let mut parts = vec![format!(
        "{}/{}",
        prompt.selected + 1,
        prompt.patch_count().max(1)
    )];
    if prompt.patch_count() > 1 {
        parts.push(format!("{} included", prompt.included_count()));
        parts.push(format!("{} pending", prompt.pending_count()));
    } else {
        parts.push(prompt.decision_label(0).to_lowercase());
    }
    if let Some(reason) = prompt.bar.focused_disabled_reason() {
        parts.push(format!(
            "{} unavailable: {reason}",
            prompt
                .bar
                .focused()
                .map(|button| button.action.label())
                .unwrap_or_default()
        ));
    } else if prompt.patch_count() > 1 && prompt.pending_count() > 0 {
        parts.push(String::from("Enter needs a choice for every file"));
    }
    if prompt.bar.hover.is_some() {
        if let Some(reason) = prompt
            .bar
            .hovered()
            .and_then(|button| button.disabled.as_deref())
        {
            parts.push(format!("hovered unavailable: {reason}"));
        }
    }
    if let Some(warning) = prompt
        .final_request
        .as_ref()
        .and_then(|request| request.context.warnings.first())
    {
        parts.push(format!("WARNING: {warning}"));
    }
    // Two different quantities, never one countdown: the owner's decision
    // time is wall time (it counts up against the bounded review allowance),
    // while the engine's execution allowance does not drain while the owner
    // decides, because the engine extends its deadline by exactly that wait.
    let allowance = crate::agent::REVIEW_ALLOWANCE.as_millis() as u64;
    let deciding = state.elapsed_ms.saturating_sub(prompt.opened_ms);
    parts.push(format!(
        "review {}/{}",
        super::chat::format_remaining(deciding.min(allowance)),
        super::chat::format_remaining(allowance)
    ));
    if let Some(remaining) = super::chat::execution_remaining_ms(state) {
        parts.push(format!(
            "run {} left",
            super::chat::format_remaining(remaining)
        ));
    }
    parts.push(format!("scroll {}/{}", scroll + 1, max_scroll + 1));
    lines.push(Line::from(Span::styled(
        format!(" {} ", parts.join(" · ")),
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );

    let bar_height = crate::tui::actions::row_count(&prompt.bar.buttons, inner.width);
    let bar = Rect {
        x: inner.x,
        y: inner.y + inner.height.saturating_sub(bar_height),
        width: inner.width,
        height: bar_height,
    };
    crate::tui::render::actions::draw(frame, bar, &prompt.bar, theme);
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::patch_review::PatchReviewRequest;
    use crate::tools::edit::{DiffLine, DiffLineKind};
    use crate::tui::app::PatchReviewPrompt;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn prompt() -> PatchReviewPrompt {
        PatchReviewPrompt::new(
            1,
            PatchReviewRequest::new("demo", crate::tools::edit::sample_proposal("render")),
        )
    }

    fn screen_with_progress(
        prompt: PatchReviewPrompt,
        elapsed_ms: u64,
        last_event_ms: u64,
        remaining_ms: u64,
        width: u16,
        height: u16,
    ) -> String {
        let mut state = AppState::new(true, width, height);
        state.elapsed_ms = elapsed_ms;
        state.agent_last_event_ms = last_event_ms;
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 1,
            remaining_ms: Some(remaining_ms),
            detail: String::from("reading src/lib.rs"),
        });
        state.patch_review = Some(prompt);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &state, &Theme::graphite(), frame.area()))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn screen_with(prompt: PatchReviewPrompt, width: u16, height: u16) -> String {
        let mut state = AppState::new(true, width, height);
        state.patch_review = Some(prompt);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &state, &Theme::graphite(), frame.area()))
            .expect("draw");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn screen(prompt: PatchReviewPrompt, width: u16, height: u16) -> String {
        screen_with(prompt, width, height)
    }

    #[test]
    fn shows_the_diff_and_the_decision_state() {
        let text = screen(prompt(), 100, 30);
        assert!(text.contains("Review changes in demo"), "{text}");
        assert!(text.contains("a.txt"));
        assert!(text.contains("-old a"));
        assert!(text.contains("+new a"));
        assert!(text.contains("pending"));
        // Two files: inclusion controls, bulk actions and a live count.
        assert!(text.contains("Include all eligible"), "{text}");
        assert!(text.contains("Reject all"), "{text}");
        assert!(text.contains("Continue"), "{text}");
        assert!(text.contains("2 pending"), "{text}");
    }

    #[test]
    fn renders_at_every_supported_size() {
        for (width, height) in [
            (61, 19),
            (80, 24),
            (100, 30),
            (120, 35),
            (140, 40),
            (180, 50),
        ] {
            let text = screen(prompt(), width, height);
            assert!(text.contains("a.txt"), "{width}x{height}");
            assert!(text.contains("Reject all"), "{width}x{height}");
            assert!(text.contains("Continue"), "{width}x{height}");
        }
    }

    #[test]
    fn a_long_line_is_wrapped_not_clipped() {
        let mut prompt = prompt();
        let tail = "TAIL-OF-THE-VERY-LONG-LINE";
        let long = format!("+{}", "x".repeat(400)) + tail;
        prompt.request.proposal.patches[0].diff.push(DiffLine {
            kind: DiffLineKind::Added,
            text: long.clone(),
        });
        // Wrapping preserves the exact text across rows.
        let wrapped = prompt
            .wrapped_lines(80)
            .into_iter()
            .map(|row| row.text)
            .collect::<Vec<_>>();
        assert!(
            wrapped.iter().any(|row| row.contains(tail)),
            "the tail is reachable"
        );
        assert!(wrapped.concat().contains(&long));
        // At the end of the scroll, the tail is on screen.
        prompt.scroll = prompt.max_scroll(80, 24);
        let text = screen_with(prompt, 80, 24);
        assert!(text.contains(tail), "{text}");
    }

    #[test]
    fn unicode_and_narrow_terminals_keep_every_character() {
        let mut prompt = prompt();
        let unicode = String::from("+日本語のテキストと😀emoji");
        prompt.request.proposal.patches[0].diff.push(DiffLine {
            kind: DiffLineKind::Added,
            text: unicode.clone(),
        });
        for width in [40, 61, 80] {
            let rows: Vec<String> = prompt
                .wrapped_lines(width)
                .into_iter()
                .map(|row| row.text)
                .collect();
            assert!(
                rows.concat().contains(&unicode),
                "width {width} keeps the exact text"
            );
            // Rendering at a narrow size never panics and shows the section.
            let text = screen_with(prompt.clone(), width, 19);
            assert!(text.contains("a.txt"), "width {width}");
        }
    }

    #[test]
    fn a_truncated_preview_refuses_approval() {
        let prompt = PatchReviewPrompt::new(
            2,
            PatchReviewRequest::new(
                "demo",
                crate::tools::edit::sample_truncated_proposal("render-truncated"),
            ),
        );
        assert!(!prompt.can_approve(0), "the truncated patch");
        assert!(prompt.can_approve(1), "the complete patch");
        // The disabled action exists and explains itself when focused.
        let mut focused = prompt.clone();
        focused.bar.focus = focused.bar.len() - 1;
        let text = screen_with(focused, 100, 30);
        assert!(text.contains("unavailable"), "{text}");
        assert!(text.contains("truncated"), "{text}");
    }

    #[test]
    fn the_final_review_shows_the_evidence_history_and_warnings() {
        let proposal = crate::tools::edit::sample_proposal("render-final");
        let count = proposal.patch_count();
        let request = crate::agent::patch_review::FinalReviewRequest {
            workspace: String::from("demo"),
            proposal,
            context: crate::agent::patch_review::FinalReviewContext {
                outcome: crate::verification::VerificationOutcome::Passed,
                failure: None,
                verified: true,
                unverified: false,
                evidence_digest: String::from("0123456789abcdef"),
                verified_selection: (0..count).collect(),
                stage_lines: vec![String::from("build: passed · build passed · 1.0s")],
                diagnostic_lines: vec![String::from("src/lib.rs:1:1: a warning")],
                attempt_lines: vec![String::from("attempt 1 · patch-old · failed")],
                warnings: vec![String::from("execution was NOT confined")],
            },
        };
        let prompt = PatchReviewPrompt::final_review(3, request);
        for (width, height) in [
            (61, 19),
            (80, 24),
            (100, 30),
            (120, 35),
            (140, 40),
            (180, 50),
        ] {
            let text = screen_with(prompt.clone(), width, height);
            assert!(text.contains("Final review"), "{width}x{height}");
            assert!(text.contains("attempt 1"), "{width}x{height}");
            assert!(text.contains("NOT confined"), "{width}x{height}");
        }
    }

    #[test]
    fn the_footer_separates_owner_decision_time_from_the_execution_allowance() {
        // 30 s into the review, 20 s of which passed since the last engine
        // report: the owner's clock counts up in wall time, the run allowance
        // is held because the engine extends the deadline by the wait.
        let text = screen_with_progress(prompt(), 30_000, 10_000, 90_000, 180, 50);
        assert!(text.contains("review 30s/10m 00s"), "{text}");
        assert!(text.contains("run 1m 30s left"), "{text}");
    }

    #[test]
    fn the_run_allowance_ages_again_once_the_owner_is_not_deciding() {
        let mut prompt = prompt();
        prompt.opened_ms = 0;
        let mut state = AppState::new(true, 140, 40);
        state.elapsed_ms = 40_000;
        state.agent_last_event_ms = 10_000;
        state.agent_progress = Some(crate::agent::ProgressUpdate {
            request: 1,
            remaining_ms: Some(90_000),
            detail: String::new(),
        });
        // With no prompt open, 30 s of quiet time are charged.
        assert_eq!(
            super::super::chat::execution_remaining_ms(&state),
            Some(60_000)
        );
        state.patch_review = Some(prompt);
        assert_eq!(
            super::super::chat::execution_remaining_ms(&state),
            Some(90_000),
            "the decision wait is not charged"
        );
    }
}
