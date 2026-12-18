//! Workspace home: the current folder, every workspace action, connection
//! state and the recent-project list.
//!
//! It is a navigation surface only: no model request, no filesystem listing
//! and no authorization is performed by rendering it.

use crate::tui::app::{home_action_enabled, home_action_label, AppState, HOME_OPTIONS};
use crate::tui::layout;
use crate::tui::render::components;
use crate::tui::silk::{self, GraphicsLevel};
use crate::tui::theme::Theme;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

fn option_style(theme: &Theme, enabled: bool, selected: bool, hovered: bool) -> Style {
    if !enabled {
        Style::default().fg(theme.muted)
    } else if selected {
        Style::default()
            .fg(theme.ink)
            .bg(theme.peach)
            .add_modifier(Modifier::BOLD)
    } else if hovered {
        Style::default().fg(theme.ink).bg(theme.iris)
    } else {
        Style::default().fg(theme.text)
    }
}

/// Keep the most informative tail of a long path.
fn fit_path(path: &str, width: usize) -> String {
    if path.chars().count() <= width {
        return path.to_string();
    }
    let mut tail: String = path
        .chars()
        .rev()
        .take(width.saturating_sub(1))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    tail.insert(0, '…');
    tail
}

/// Fit a label into `width` columns, keeping its beginning.
fn fit_label(label: &str, width: usize) -> String {
    if label.chars().count() <= width {
        return label.to_string();
    }
    let mut text: String = label.chars().take(width.saturating_sub(1)).collect();
    text.push('…');
    text
}

/// The one-sentence reason from a blocked-workspace message, without the
/// surrounding guidance (the prompt already gives the next action).
fn blocked_reason(blocked: &str) -> &str {
    let rest = blocked
        .strip_prefix("refusing to inspect this location: ")
        .unwrap_or(blocked);
    rest.split(". ")
        .next()
        .unwrap_or(rest)
        .trim_end_matches('.')
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let width = area.width as usize;
    let layout = layout::workspace_home(area, HOME_OPTIONS.len());

    if layout.has_mark() {
        let level = GraphicsLevel::from_env(theme).unwrap_or(GraphicsLevel::Mono);
        let mark = silk::large(level, layout.mark.width as usize, None);
        frame.render_widget(Paragraph::new(mark), layout.mark);
    }

    let title = Line::from(vec![
        Span::styled(
            "Recall",
            Style::default()
                .fg(theme.peach)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  v{}", env!("CARGO_PKG_VERSION")),
            Style::default().fg(theme.muted),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(title).alignment(Alignment::Center),
        layout.title,
    );

    let dir = fit_path(
        &state.project_dir.display().to_string(),
        width.saturating_sub(16),
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("current folder  ", Style::default().fg(theme.muted)),
            Span::styled(dir, Style::default().fg(theme.text)),
        ]))
        .alignment(Alignment::Center),
        layout.directory,
    );

    // Credential status only: whether the workspace is usable is a separate
    // fact, shown on its own row below.
    let status = vec![
        Span::styled("connection: ", Style::default().fg(theme.muted)),
        Span::styled(
            state.connection.label.clone(),
            Style::default().fg(if state.connection.has_credential {
                theme.mint
            } else {
                theme.muted
            }),
        ),
    ];
    frame.render_widget(
        Paragraph::new(Line::from(status)).alignment(Alignment::Center),
        layout.status,
    );

    // A broad location gets one clear instruction instead of a wall of
    // disabled actions; Open folder is what the focus is on.
    if let Some(blocked) = &state.project_blocked {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Choose a project folder",
                Style::default()
                    .fg(theme.peach)
                    .add_modifier(Modifier::BOLD),
            )))
            .alignment(Alignment::Center),
            layout.prompt,
        );
        // The reason gets its own row (the notice row while it is free) so
        // neither the connection status nor the path pushes it off screen.
        if area.height >= 12 && state.notice.is_none() {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    fit_label(
                        &format!("workspace unavailable: {}", blocked_reason(blocked)),
                        width.saturating_sub(2),
                    ),
                    Style::default().fg(theme.rose),
                )))
                .alignment(Alignment::Center),
                layout.notice,
            );
        }
    }

    for (index, rect) in layout.options.iter().enumerate() {
        let enabled = home_action_enabled(state, index);
        let label = fit_label(
            &home_action_label(state, index),
            rect.width.saturating_sub(3) as usize,
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(
                    " {label:<width$}",
                    width = rect.width.saturating_sub(2) as usize
                ),
                option_style(
                    theme,
                    enabled,
                    index == state.selected,
                    state.home_hover == Some(index),
                ),
            ))),
            *rect,
        );
    }

    // One notice row above the hint row, when there is room.
    if area.height >= 12 {
        if let Some(notice) = &state.notice {
            frame.render_widget(
                Paragraph::new(crate::tui::render::notice::line(notice, theme, area.width)),
                layout.notice,
            );
        }
    }
    frame.render_widget(
        Paragraph::new(components::navigation_hint(
            &[
                ("↑/↓", "move"),
                ("Enter", "select"),
                ("Ctrl+O", "open folder"),
                ("q", "quit"),
            ],
            theme,
        ))
        .alignment(Alignment::Center),
        layout.hint,
    );

    recent::draw(frame, state, theme, area);
}

/// Recent projects overlay, reusing the existing project registry.
pub mod recent {
    use super::*;

    pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme, area: Rect) {
        let Some(recent) = &state.recent else {
            return;
        };
        let rect = layout::recent_rect(area.width, area.height, recent.entries.len().max(1));
        frame.render_widget(Clear, rect);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.iris))
            .style(Style::default().bg(theme.slate))
            .title(Span::styled(
                " Recent projects ",
                Style::default().fg(theme.peach),
            ));
        let inner = block.inner(rect);
        frame.render_widget(block, rect);
        let mut lines = vec![Line::from(Span::styled(
            " Enter open · d forget reference · Esc back",
            Style::default().fg(theme.muted),
        ))];
        if recent.loading {
            lines.push(Line::from(Span::styled(
                " loading…",
                Style::default().fg(theme.muted),
            )));
        } else if recent.entries.is_empty() {
            lines.push(Line::from(Span::styled(
                " no recent projects yet",
                Style::default().fg(theme.muted),
            )));
        }
        let rows = inner.height.saturating_sub(1) as usize;
        for (index, entry) in recent
            .entries
            .iter()
            .enumerate()
            .skip(recent.scroll)
            .take(rows)
        {
            let selected = index == recent.selected;
            let style = if selected {
                Style::default()
                    .fg(theme.ink)
                    .bg(theme.peach)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(if entry.available {
                    theme.text
                } else {
                    theme.muted
                })
            };
            let width = inner.width.saturating_sub(2) as usize;
            // Each part gets its own budget: the path keeps its tail and the
            // availability marker is never the thing that is cut off.
            let availability = if entry.available { "" } else { " [missing]" };
            let chat = entry
                .latest_chat
                .as_deref()
                .map(|title| format!(" · {title}"))
                .unwrap_or_default();
            let prefix = format!(" {}  ", entry.name);
            let suffix = format!("{chat}{availability}");
            let budget = width.saturating_sub(prefix.chars().count() + suffix.chars().count());
            let text = format!("{prefix}{}{suffix}", fit_path(&entry.root, budget));
            let text = fit_label(&text, width);
            lines.push(Line::from(Span::styled(text, style)));
        }
        frame.render_widget(
            Paragraph::new(lines).style(Style::default().bg(theme.slate)),
            inner,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::{RecentProject, RecentState};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn screen(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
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

    fn rows(state: &AppState, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, state, &Theme::graphite()))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|row| {
                (0..width)
                    .map(|column| buffer[(column, row)].symbol())
                    .collect::<String>()
            })
            .collect()
    }

    #[test]
    fn every_action_and_the_folder_are_visible_at_every_size() {
        let state = AppState::new(true, 100, 30);
        for (width, height) in [
            (61, 19),
            (80, 24),
            (100, 30),
            (120, 35),
            (140, 40),
            (180, 50),
        ] {
            let text = screen(&state, width, height);
            for (index, option) in HOME_OPTIONS.iter().enumerate() {
                let label = crate::tui::app::home_action_label(&state, index);
                let shown = text.contains(&label) || text.contains(option);
                assert!(shown, "{width}x{height}: missing {option}");
            }
            assert!(text.contains("current folder"), "{width}x{height}");
            assert!(text.contains("connection:"), "{width}x{height}");
            // No action ever lands on the hint row.
            let lines = rows(&state, width, height);
            let hint = lines.last().expect("a hint row");
            for option in HOME_OPTIONS {
                assert!(
                    !hint.contains(option),
                    "{width}x{height}: {option} on the hint row"
                );
            }
        }
    }

    #[test]
    fn the_continue_action_names_the_project() {
        let mut state = AppState::new(true, 100, 30);
        state.project = String::from("my-app");
        state.project_blocked = None;
        assert_eq!(
            crate::tui::app::home_action_label(&state, 0),
            "Continue in my-app"
        );
        let text = screen(&state, 100, 30);
        assert!(text.contains("Continue in my-app"), "{text}");
    }

    #[test]
    fn a_broad_location_explains_and_focuses_open_folder() {
        let mut state = AppState::new(true, 100, 30);
        state.project_blocked = Some(String::from("it is your home directory"));
        state.selected = 0;
        crate::tui::app::enter_home(&mut state);
        assert_eq!(state.selected, 1, "Open folder is focused");
        let text = screen(&state, 100, 30);
        assert!(text.contains("Choose a project folder"), "{text}");
        assert!(text.contains("workspace unavailable"));
        // Settings, connection and help stay reachable.
        assert!(text.contains("Settings"));
        assert!(text.contains("Manage connection"));
        assert!(text.contains("Help"));
    }

    #[test]
    fn broad_locations_disable_workspace_actions_and_explain() {
        let mut state = AppState::new(true, 100, 30);
        state.project_blocked = Some(String::from("it is your home directory"));
        let text = screen(&state, 100, 30);
        assert!(text.contains("workspace unavailable"));
        assert!(text.contains("it is your home directory"));
        assert!(!home_action_enabled(&state, 0));
        assert!(
            home_action_enabled(&state, 1),
            "opening a folder still works"
        );
        assert!(!home_action_enabled(&state, 3));
    }

    #[test]
    fn the_broad_location_reason_has_its_own_row_at_the_minimum_size() {
        let mut state = AppState::new(true, 100, 30);
        state.project_blocked = Some(String::from(
            "refusing to inspect this location: it is your home directory. \
             Open Recall inside a project directory.",
        ));
        crate::tui::app::enter_home(&mut state);
        let text = screen(&state, 61, 19);
        assert!(text.contains("connection:"), "{text}");
        assert!(text.contains("Choose a project folder"), "{text}");
        assert!(text.contains("it is your home directory"), "{text}");
    }

    #[test]
    fn long_paths_keep_their_tail() {
        let fitted = fit_path(
            r"C:\Users\someone\projects\a very long project name\src",
            24,
        );
        assert!(fitted.starts_with('…'));
        assert!(fitted.ends_with("src"));
        assert_eq!(fitted.chars().count(), 24);
    }

    #[test]
    fn recent_projects_overlay_renders_entries_and_duplicates() {
        let mut state = AppState::new(true, 100, 30);
        state.recent = Some(RecentState {
            entries: vec![
                RecentProject {
                    id: String::from("p-1"),
                    name: String::from("myapp"),
                    root: String::from("/work/one/myapp"),
                    last_seen: 2,
                    available: true,
                    latest_chat: Some(String::from("Fix the parser")),
                },
                RecentProject {
                    id: String::from("p-2"),
                    name: String::from("myapp"),
                    root: String::from("/work/two/myapp"),
                    last_seen: 1,
                    available: false,
                    latest_chat: None,
                },
            ],
            selected: 0,
            scroll: 0,
            loading: false,
        });
        let text = screen(&state, 100, 30);
        assert!(text.contains("/work/one/myapp"));
        assert!(text.contains("/work/two/myapp"), "paths disambiguate names");
        assert!(text.contains("Fix the parser"));
        assert!(text.contains("[missing]"));
    }
}
