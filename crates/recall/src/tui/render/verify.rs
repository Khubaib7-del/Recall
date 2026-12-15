//! Owner approval of one verification program.
//!
//! Presentation only: the decision is reduced in [`crate::tui::app`], the
//! program is host-selected, and the engine runs nothing until the answer
//! reaches the verification gate.

use crate::tui::app::{AppState, VerificationPrompt};
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

/// Hard word-wrap by character count, preserving every character.
fn wrap(lines: &[String], width: u16) -> Vec<String> {
    let width = width.max(1) as usize;
    let mut wrapped = Vec::new();
    for line in lines {
        if line.is_empty() {
            wrapped.push(String::new());
            continue;
        }
        let mut current = String::new();
        for character in line.chars() {
            if current.chars().count() >= width {
                wrapped.push(std::mem::take(&mut current));
            }
            current.push(character);
        }
        wrapped.push(current);
    }
    wrapped
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    if state.isolation.is_some() {
        draw_isolation(frame, state, theme, area);
        return;
    }
    let Some(prompt) = &state.verification else {
        return;
    };
    let rect = layout::patch_rect(area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            format!(
                " Approve verification · {} · {} ",
                prompt.approval.profile,
                prompt.approval.stage.label()
            ),
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let options = VerificationPrompt::OPTIONS.len();
    let rows = inner.height.saturating_sub(options as u16 + 2) as usize;
    let all = wrap(&prompt.display_lines(), inner.width);
    let max_scroll = all.len().saturating_sub(rows);
    let scroll = prompt.scroll.min(max_scroll);
    let mut lines: Vec<Line> = all
        .iter()
        .skip(scroll)
        .take(rows)
        .map(|text| Line::from(Span::styled(text.clone(), Style::default().fg(theme.text))))
        .collect();
    while lines.len() < rows {
        lines.push(Line::from(""));
    }
    for (index, (label, _)) in VerificationPrompt::OPTIONS.iter().enumerate() {
        let selected = index == prompt.selected;
        lines.push(Line::from(Span::styled(
            format!(" [{}] {label}", index + 1),
            if selected {
                Style::default()
                    .fg(theme.ink)
                    .bg(theme.peach)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            },
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            " y allow once · a session · s skip · n deny · Enter confirm · PgUp/PgDn scroll · {}/{} ",
            scroll + 1,
            max_scroll + 1
        ),
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

/// The separate informed opt-in for unconfined execution.
fn draw_isolation(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
    let Some(prompt) = &state.isolation else {
        return;
    };
    let rect = layout::patch_rect(area);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.rose))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            " Unconfined execution · separate decision ",
            Style::default().fg(theme.rose).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let options = crate::tui::app::IsolationPrompt::OPTIONS.len();
    let rows = inner.height.saturating_sub(options as u16 + 2) as usize;
    let all = wrap(&prompt.display_lines(), inner.width);
    let max_scroll = all.len().saturating_sub(rows);
    let scroll = prompt.scroll.min(max_scroll);
    let mut lines: Vec<Line> = all
        .iter()
        .skip(scroll)
        .take(rows)
        .map(|text| Line::from(Span::styled(text.clone(), Style::default().fg(theme.text))))
        .collect();
    while lines.len() < rows {
        lines.push(Line::from(""));
    }
    for (index, (label, _)) in crate::tui::app::IsolationPrompt::OPTIONS.iter().enumerate() {
        let selected = index == prompt.selected;
        lines.push(Line::from(Span::styled(
            format!(" [{}] {label}", index + 1),
            if selected {
                Style::default()
                    .fg(theme.ink)
                    .bg(theme.peach)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.muted)
            },
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            " y allow unconfined · n keep confined · Enter confirm · PgUp/PgDn scroll · {}/{} ",
            scroll + 1,
            max_scroll + 1
        ),
        Style::default().fg(theme.muted),
    )));
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_runtime::{
        EnvironmentPolicy, ExecutionOperation, ExecutionRequest, IsolationPolicy, ProcessLimits,
    };
    use crate::verification::{VerificationApproval, VerificationCapability};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::path::PathBuf;

    fn prompt() -> VerificationPrompt {
        let limits = ProcessLimits::defaults();
        let isolation = IsolationPolicy::confined();
        let request = ExecutionRequest::new(
            "recall-demo-workspace",
            "snapshot-digest",
            PathBuf::from("C:/tools/cargo.exe"),
            vec![String::from("check"), String::from("--offline")],
            PathBuf::from("C:/tmp/snapshot/work"),
            EnvironmentPolicy::allowlist_only().with("CARGO_HOME", "C:/tools/cargo"),
            limits.clone(),
            isolation.clone(),
            ExecutionOperation::TypeCheck,
        )
        .with_stdin_bytes(None)
        .with_effective_environment("effective");
        VerificationPrompt::new(
            7,
            VerificationApproval {
                workspace: String::from("recall-demo"),
                profile: String::from("rust-cargo"),
                stage: VerificationCapability::Check,
                program: PathBuf::from("C:/tools/cargo.exe"),
                arguments: vec![String::from("check"), String::from("--offline")],
                environment_names: vec![String::from("CARGO_HOME")],
                limits,
                isolation,
                isolation_mode: crate::verification::IsolationMode::TrustedHost,
                unconfined: false,
                isolation_capabilities: crate::process_runtime::isolation_capabilities(),
                snapshot_digest: String::from("snapshot-digest"),
                snapshot_files: 3,
                snapshot_bytes: 128,
                selected: vec![(String::from("src/lib.rs"), String::from("digest"))],
                request_fingerprint: request.fingerprint(),
            },
        )
    }

    fn screen(width: u16, height: u16) -> String {
        let mut state = AppState::new(true, width, height);
        state.verification = Some(prompt());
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

    #[test]
    fn shows_the_exact_program_and_its_guarantees() {
        let text = screen(100, 30);
        assert!(text.contains("cargo.exe"), "{text}");
        assert!(text.contains("check"), "{text}");
        assert!(text.contains("CARGO_HOME"), "{text}");
        assert!(text.contains("src/lib.rs"), "{text}");
        assert!(text.contains("Allow once"), "{text}");
        assert!(text.contains("Deny"), "{text}");
    }

    #[test]
    fn renders_at_every_supported_size() {
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let text = screen(width, height);
            assert!(text.contains("Approve verification"), "{width}x{height}");
            assert!(text.contains("Allow once"), "{width}x{height}");
            assert!(text.contains("Deny"), "{width}x{height}");
        }
    }
}
