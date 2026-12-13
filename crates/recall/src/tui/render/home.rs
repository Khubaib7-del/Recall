//! Workspace home: the current folder, every workspace action, connection
//! state and the recent-project list.
//!
//! It is a navigation surface only: no model request, no filesystem listing
//! and no authorization is performed by rendering it.

use crate::tui::app::{home_action_enabled, AppState, HOME_OPTIONS};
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

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let area = frame.area();
    let width = area.width as usize;
    let logo_rows = layout::workspace_home_logo_rows(area.height);

    if logo_rows > 0 {
        let level = GraphicsLevel::from_env(theme).unwrap_or(GraphicsLevel::Mono);
        let mark = silk::large(level, 32, None);
        let logo_area = Rect {
            x: area.width.saturating_sub(32) / 2,
            y: area.y,
            width: 32.min(area.width),
            height: mark.len() as u16,
        };
        frame.render_widget(Paragraph::new(mark), logo_area);
    }

    let title_row = area.y + logo_rows;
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
        Rect {
            x: area.x,
            y: title_row,
            width: area.width,
            height: 1,
        },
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
        Rect {
            x: area.x,
            y: title_row + 1,
            width: area.width,
            height: 1,
        },
    );

    let mut status = vec![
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
    if let Some(blocked) = &state.project_blocked {
        status.push(Span::styled(
            format!("  ·  workspace unavailable: {blocked}"),
            Style::default().fg(theme.rose),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(status)).alignment(Alignment::Center),
        Rect {
            x: area.x,
            y: title_row + 2,
            width: area.width,
            height: 1,
        },
    );

    for (index, rect) in
        layout::workspace_home_option_rects(area.width, area.height, HOME_OPTIONS.len())
            .into_iter()
            .enumerate()
    {
        let enabled = home_action_enabled(state, index);
        let label = format!(
            "{:<width$}",
            HOME_OPTIONS[index],
            width = rect.width.saturating_sub(2) as usize
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {label}"),
                option_style(
                    theme,
                    enabled,
                    index == state.selected,
                    state.home_hover == Some(index),
                ),
            ))),
            rect,
        );
    }

    // One notice row above the hint row, when there is room.
    if area.height >= 12 {
        if let Some(notice) = &state.notice {
            frame.render_widget(
                Paragraph::new(crate::tui::render::notice::line(notice, theme, area.width)),
                Rect {
                    x: area.x,
                    y: area.y + area.height - 2,
                    width: area.width,
                    height: 1,
                },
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
        Rect {
            x: area.x,
            y: area.y + area.height.saturating_sub(1),
            width: area.width,
            height: 1,
        },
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
            let availability = if entry.available { "" } else { "  [missing]" };
            let chat = entry
                .latest_chat
                .as_deref()
                .map(|title| format!("  · {title}"))
                .unwrap_or_default();
            let width = inner.width.saturating_sub(2) as usize;
            let mut text = format!(" {}  {}{}{}", entry.name, entry.root, chat, availability);
            if text.chars().count() > width {
                text = text.chars().take(width).collect();
            }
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

    #[test]
    fn every_action_and_the_folder_are_visible_at_every_size() {
        let state = AppState::new(true, 100, 30);
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let text = screen(&state, width, height);
            for option in HOME_OPTIONS {
                assert!(text.contains(option), "{width}x{height}: missing {option}");
            }
            assert!(text.contains("current folder"), "{width}x{height}");
            assert!(text.contains("connection:"), "{width}x{height}");
        }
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
