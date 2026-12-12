//! Conversation sidebar: search, grouped recent sessions, and session
//! actions. Docked on wide terminals, an overlay drawer on narrow ones.
//!
//! Only implemented actions are shown. Settings and Account appear once they
//! exist - not as dead controls.

use crate::session_store::StoredSession;
use crate::tui::app::{AppState, SidebarMode};
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

pub use crate::tui::layout::{MIN_CONVERSATION_WIDTH, SIDEBAR_WIDTH as DOCKED_WIDTH};

pub fn sidebar_width(state: &AppState) -> u16 {
    crate::tui::layout::sidebar_rect_for(state.width, state.height, state.sidebar_docked()).width
}

/// The conversation area that remains after the sidebar, within the actual
/// frame (which the renderer knows, and which may differ from the last
/// resize event in tests).
pub fn conversation_area(state: &AppState, frame: Rect) -> Rect {
    if state.sidebar_open && state.sidebar_docked() {
        let sidebar = sidebar_width(state).min(frame.width);
        Rect {
            x: frame.x + sidebar,
            y: frame.y,
            width: frame.width.saturating_sub(sidebar),
            height: frame.height,
        }
    } else {
        frame
    }
}

pub fn sidebar_rect(state: &AppState, frame: Rect) -> Rect {
    Rect {
        x: frame.x,
        y: frame.y,
        width: sidebar_width(state).min(frame.width),
        height: frame.height,
    }
}

/// One day in seconds, for the date buckets.
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Today,
    Yesterday,
    PreviousSevenDays,
    Older,
    Unknown,
}

impl Bucket {
    pub fn label(self) -> &'static str {
        match self {
            Bucket::Today => "Today",
            Bucket::Yesterday => "Yesterday",
            Bucket::PreviousSevenDays => "Previous 7 days",
            Bucket::Older => "Older",
            Bucket::Unknown => "",
        }
    }
}

/// Bucket for an update timestamp relative to `now` (both seconds).
/// Timestamps in the future (clock skew) count as Today.
pub fn bucket(updated_at: i64, now: i64) -> Bucket {
    if updated_at > now + DAY {
        return Bucket::Unknown;
    }
    let age = (now - updated_at).max(0) / DAY;
    match age {
        0 => Bucket::Today,
        1 => Bucket::Yesterday,
        2..=7 => Bucket::PreviousSevenDays,
        _ => Bucket::Older,
    }
}

/// Rows the sidebar list can show, given the screen height and chrome.
pub fn list_rows(state: &AppState) -> usize {
    state.height.saturating_sub(7) as usize
}

/// Session row under the pointer (0-based within the filtered list).
pub fn session_row_at(state: &AppState, column: u16, row: u16) -> Option<usize> {
    let rect = sidebar_rect(state, Rect::new(0, 0, state.width, state.height));
    if column >= rect.width || row < 5 {
        return None;
    }
    let index = state.sidebar_scroll + (row - 5) as usize;
    if index < state.filtered_sessions().len() {
        Some(index)
    } else {
        None
    }
}

/// One row per session or per date label, tagged so selection stays attached
/// to a session even when labels are interleaved.
fn grouped_rows(sessions: &[&StoredSession], now: i64) -> Vec<(Option<usize>, Option<Bucket>)> {
    let mut rows = Vec::new();
    let mut current: Option<Bucket> = None;
    for (index, session) in sessions.iter().enumerate() {
        let bucket = bucket(session.updated_at, now);
        if current != Some(bucket) {
            current = Some(bucket);
            if !matches!(bucket, Bucket::Unknown) {
                rows.push((None, Some(bucket)));
            }
        }
        rows.push((Some(index), None));
    }
    rows
}

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    if !state.sidebar_open {
        return;
    }
    let rect = sidebar_rect(state, frame.area());
    if !state.sidebar_docked() {
        // Overlay drawer: opaque, never lets the conversation show through.
        frame.render_widget(Clear, rect);
    }
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(Style::default().fg(theme.slate))
        .style(Style::default().bg(theme.ink));
    frame.render_widget(block, rect);

    let mut lines = vec![
        Line::from(vec![
            Span::styled("∞ ", Style::default().fg(theme.iris)),
            Span::styled(
                "Recall",
                Style::default()
                    .fg(theme.peach)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(Span::styled(" + New chat", Style::default().fg(theme.mint))),
    ];
    let search_style = if state.sidebar_mode == SidebarMode::Search {
        Style::default().fg(theme.peach)
    } else {
        Style::default().fg(theme.muted)
    };
    lines.push(Line::from(Span::styled(
        format!(" / {}", state.sidebar_search.text()),
        search_style,
    )));

    let filtered = state.filtered_sessions();
    if filtered.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " No conversations yet.",
            Style::default().fg(theme.muted),
        )));
        lines.push(Line::from(Span::styled(
            " Ask something to start one.",
            Style::default().fg(theme.muted),
        )));
    } else {
        let now = now_seconds();
        let rows = grouped_rows(&filtered, now);
        let visible = list_rows(state);
        for (offset, (session_index, label)) in rows
            .into_iter()
            .skip(state.sidebar_scroll)
            .take(visible)
            .enumerate()
        {
            let row_area = Rect {
                x: rect.x,
                y: rect.y + 4 + offset as u16,
                width: rect.width.saturating_sub(1),
                height: 1,
            };
            if let Some(label) = label {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(" {}", label.label()),
                        Style::default().fg(theme.muted),
                    ))),
                    row_area,
                );
                continue;
            }
            let Some(session_index) = session_index else {
                continue;
            };
            let Some(session) = filtered.get(session_index) else {
                continue;
            };
            let is_active = state
                .active_session
                .as_ref()
                .map(|active| active.id == session.id)
                .unwrap_or(false);
            let is_selected = session_index == state.sidebar_selected;
            let is_hovered = state.sidebar_hover == Some(session_index);
            let style = if is_selected {
                Style::default().fg(theme.ink).bg(theme.peach)
            } else if is_hovered {
                Style::default().fg(theme.ink).bg(theme.iris)
            } else if is_active {
                Style::default().fg(theme.peach)
            } else {
                Style::default().fg(theme.text)
            };
            let marker = if is_active { "▸" } else { " " };
            let title: String = session
                .title
                .chars()
                .take(rect.width.saturating_sub(4) as usize)
                .collect();
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(format!("{marker} {title}"), style))),
                row_area,
            );
        }
    }
    let header_height = lines.len() as u16;
    frame.render_widget(
        Paragraph::new(lines),
        Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width.saturating_sub(1),
            height: header_height,
        },
    );
    let footer = match state.sidebar_mode {
        SidebarMode::Browse => " Enter open · r rename · d delete",
        SidebarMode::Search => " type to filter · Enter apply · Esc",
        SidebarMode::Rename => " new title · Enter save · Esc",
        SidebarMode::ConfirmDelete => " Enter/y delete · any key cancels",
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(footer, Style::default().fg(theme.muted))),
            Line::from(Span::styled(
                format!(" history: {}", state.history_mode.label()),
                Style::default().fg(theme.muted),
            )),
        ]),
        Rect {
            x: rect.x,
            y: rect.y + rect.height.saturating_sub(3),
            width: rect.width.saturating_sub(1),
            height: 2,
        },
    );
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_follow_the_calendar_windows() {
        let now = 1_000_000;
        assert_eq!(bucket(now, now), Bucket::Today);
        assert_eq!(bucket(now - DAY, now), Bucket::Yesterday);
        assert_eq!(bucket(now - 3 * DAY, now), Bucket::PreviousSevenDays);
        assert_eq!(bucket(now - 7 * DAY, now), Bucket::PreviousSevenDays);
        assert_eq!(bucket(now - 8 * DAY, now), Bucket::Older);
        assert_eq!(bucket(now + 5 * DAY, now), Bucket::Unknown);
    }

    #[test]
    fn docked_only_with_room_for_the_conversation() {
        let mut state = AppState::new(true, 140, 40);
        assert!(state.sidebar_docked());
        assert_eq!(
            conversation_area(&state, Rect::new(0, 0, 140, 40)).width,
            140,
            "closed: full width"
        );
        state.sidebar_open = true;
        let area = conversation_area(&state, Rect::new(0, 0, 140, 40));
        assert_eq!(area.width, 140 - DOCKED_WIDTH);
        assert!(area.width >= MIN_CONVERSATION_WIDTH);

        let mut narrow = AppState::new(true, 80, 24);
        narrow.sidebar_open = true;
        assert!(!narrow.sidebar_docked());
        assert_eq!(
            conversation_area(&narrow, Rect::new(0, 0, 80, 24)).width,
            80,
            "overlay does not shrink chat"
        );
    }

    #[test]
    fn row_hit_testing_matches_the_list() {
        let mut state = AppState::new(true, 140, 40);
        state.sidebar_open = true;
        state.sessions = (0..5)
            .map(|index| StoredSession {
                id: format!("s{index}"),
                project: String::from("recall"),
                title: format!("chat {index}"),
                model: String::from("m"),
                created_at: 0,
                updated_at: 0,
            })
            .collect();
        assert_eq!(session_row_at(&state, 5, 5), Some(0));
        assert_eq!(session_row_at(&state, 5, 7), Some(2));
        assert_eq!(
            session_row_at(&state, 5, 4),
            None,
            "header rows are excluded"
        );
        assert_eq!(session_row_at(&state, 5, 20), None);
        assert_eq!(session_row_at(&state, 99, 5), None, "outside the sidebar");
    }
}
