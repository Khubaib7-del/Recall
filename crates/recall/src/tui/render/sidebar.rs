//! Conversation sidebar: search, grouped recent sessions, and session
//! actions. Docked on wide terminals, an overlay drawer on narrow ones.
//!
//! Only implemented actions are shown. Settings and Account appear once they
//! exist - not as dead controls.

use crate::session_store::{HistoryMode, StoredSession};
use crate::tui::app::{AppState, SidebarMode};
use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

pub use crate::tui::layout::{MIN_CONVERSATION_WIDTH, SIDEBAR_WIDTH as DOCKED_WIDTH};

/// Header row of the New chat entry (below the brand row).
pub const NEW_CHAT_ROW: u16 = 1;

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

/// First row of the conversation list (brand, new-chat and search rows plus
/// one blank row). Shared by drawing and hit-testing.
pub const LIST_TOP: u16 = 4;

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

/// Bucket for an update timestamp relative to `now` (both seconds), by
/// calendar day so a late-night session is never called "Today" just because
/// it is less than 24 hours old. Future timestamps (clock skew) are Unknown.
pub fn bucket(updated_at: i64, now: i64) -> Bucket {
    let day = |seconds: i64| seconds.div_euclid(DAY);
    let days = day(now) - day(updated_at);
    match days {
        0 => Bucket::Today,
        1 => Bucket::Yesterday,
        2..=7 => Bucket::PreviousSevenDays,
        8.. => Bucket::Older,
        _ => Bucket::Unknown,
    }
}

/// One painted row of the session list: a date label or a session (by index
/// into the filtered list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarRow {
    Label(Bucket),
    Session(usize),
}

/// Rows for a sorted session list, grouped by date. Labels are emitted once
/// per bucket change, so a label always belongs to the sessions under it.
pub fn grouped_rows(sessions: &[&StoredSession], now: i64) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let mut current: Option<Bucket> = None;
    for (index, session) in sessions.iter().enumerate() {
        let bucket = bucket(session.updated_at, now);
        if current != Some(bucket) {
            current = Some(bucket);
            if !matches!(bucket, Bucket::Unknown) {
                rows.push(SidebarRow::Label(bucket));
            }
        }
        rows.push(SidebarRow::Session(index));
    }
    rows
}

/// The rows currently shown for the app state.
pub fn sidebar_rows(state: &AppState) -> Vec<SidebarRow> {
    grouped_rows(&state.filtered_sessions(), now_seconds())
}

/// Rows the sidebar list can show, given the screen height and chrome.
pub fn list_rows(state: &AppState) -> usize {
    state.height.saturating_sub(7) as usize
}

/// Largest useful scroll offset for the current list.
pub fn max_scroll(state: &AppState) -> usize {
    sidebar_rows(state)
        .len()
        .saturating_sub(list_rows(state).max(1))
}

/// Session index under the pointer, following scroll and date labels. Labels
/// are not selectable, so a click on one does nothing rather than selecting a
/// neighbouring session.
pub fn session_row_at(state: &AppState, column: u16, row: u16) -> Option<usize> {
    let rect = sidebar_rect(state, Rect::new(0, 0, state.width, state.height));
    if column >= rect.width || row < rect.y + LIST_TOP {
        return None;
    }
    let offset = (row - rect.y - LIST_TOP) as usize;
    if offset >= list_rows(state) {
        return None;
    }
    match sidebar_rows(state).get(state.sidebar_scroll + offset) {
        Some(SidebarRow::Session(index)) => Some(*index),
        _ => None,
    }
}

/// Whether the pointer is on the search/filter row, which is also the mouse
/// clear action for an applied filter.
pub fn search_row_at(state: &AppState, column: u16, row: u16) -> bool {
    let rect = sidebar_rect(state, Rect::new(0, 0, state.width, state.height));
    column < rect.width.saturating_sub(1) && row == rect.y + NEW_CHAT_ROW + 1
}

/// Footer hints that fit the available width. Narrow sidebars get compact
/// variants, and the final guard truncates with an ellipsis so text is never
/// silently clipped mid-word.
pub fn footer_lines(state: &AppState, width: usize) -> Vec<String> {
    let compact = width < 20;
    let hint = match state.sidebar_mode {
        SidebarMode::Browse => {
            if !state.sidebar_search.trimmed().is_empty() {
                if compact {
                    String::from(" Esc clear · ^B close")
                } else {
                    String::from(" Esc clears filter · ^B closes")
                }
            } else if compact {
                String::from(" Enter r d n")
            } else {
                // Fits the default sidebar width with every shortcut intact.
                String::from(" Enter r rename d del n new")
            }
        }
        SidebarMode::Search => {
            if compact {
                String::from(" type · Enter · Esc")
            } else {
                String::from(" filter · Enter apply · Esc")
            }
        }
        SidebarMode::Rename => {
            if compact {
                String::from(" title · Enter · Esc")
            } else {
                String::from(" new title · Enter · Esc")
            }
        }
        SidebarMode::ConfirmDelete => {
            // The exact target, fixed when the confirmation opened. The
            // action comes first so a long title cannot truncate it away.
            let title = state
                .sidebar_delete
                .as_ref()
                .map(|target| target.title.as_str())
                .unwrap_or("?");
            if compact {
                String::from(" Enter/y delete")
            } else {
                format!(" Enter/y deletes \u{201c}{title}\u{201d}")
            }
        }
    };
    let history = if compact {
        format!(
            " history: {}",
            match state.history_mode {
                HistoryMode::Local => "local",
                HistoryMode::SessionOnly => "memory",
            }
        )
    } else {
        format!(" history: {}", state.history_mode.label())
    };
    vec![fit(&hint, width), fit(&history, width)]
}

/// Files view: a lazy, expandable project tree over the authorized scope.
fn draw_files(frame: &mut Frame, state: &AppState, theme: &Theme, rect: Rect) {
    use crate::tui::app::explorer_rows;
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
        Line::from(vec![
            Span::styled(" Chats ", Style::default().fg(theme.muted)),
            Span::styled(" Files ", Style::default().fg(theme.ink).bg(theme.peach)),
        ]),
    ];
    let context = match (&state.explorer.error, state.project_access) {
        (Some(error), _) => (format!(" ! {error}"), Style::default().fg(theme.rose)),
        (None, crate::project::ProjectAccess::Trusted) => (
            format!(" {}", state.project),
            Style::default().fg(theme.text),
        ),
        _ => (
            String::from(" locked - /project trust"),
            Style::default().fg(theme.peach),
        ),
    };
    lines.push(Line::from(Span::styled(context.0, context.1)));
    lines.push(Line::from(""));

    let rows = explorer_rows(&state.explorer);
    if rows.is_empty() {
        let (text, style) = if state.explorer.pending.is_some() {
            (" loading project files…", Style::default().fg(theme.muted))
        } else if state.project_access != crate::project::ProjectAccess::Trusted {
            (
                " Project inspection is locked.",
                Style::default().fg(theme.muted),
            )
        } else {
            (" No files loaded yet.", Style::default().fg(theme.muted))
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    let visible = list_rows(state);
    for (offset, row) in rows
        .iter()
        .enumerate()
        .skip(state.explorer.scroll)
        .take(visible)
    {
        let selected = offset == state.explorer.selected;
        let hovered = state.explorer.hover == Some(offset);
        let style = if selected {
            Style::default().fg(theme.ink).bg(theme.peach)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else if row.is_dir {
            Style::default().fg(theme.mint)
        } else {
            Style::default().fg(theme.text)
        };
        let marker = if row.is_dir {
            if row.expanded {
                "▾ "
            } else {
                "▸ "
            }
        } else {
            "· "
        };
        let indent = "  ".repeat(row.depth);
        let suffix = if row.is_dir { "/" } else { "" };
        let width = rect.width.saturating_sub(1) as usize;
        let text: String = format!(" {indent}{marker}{}{suffix}", row.name)
            .chars()
            .take(width)
            .collect();
        lines.push(Line::from(Span::styled(text, style)));
    }
    let footer = if state.tool_output.is_some() {
        String::from(" Esc close preview · PgUp/PgDn")
    } else {
        String::from(" Enter open · ← collapse · Tab chats")
    };
    lines.push(Line::from(Span::styled(
        footer,
        Style::default().fg(theme.muted),
    )));
    let height = rect.height as usize;
    lines.truncate(height);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.ink)),
        rect,
    );
}

fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut fitted: String = text.chars().take(width.saturating_sub(1)).collect();
    fitted.push('…');
    fitted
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

    if state.sidebar_view == crate::tui::app::SidebarView::Files {
        draw_files(frame, state, theme, rect);
        return;
    }

    // The temporary New chat entry: clearly selected when focused, marked as
    // the current conversation while it is unsaved, plain otherwise.
    let new_chat_style = if state.sidebar_new_selected {
        Style::default().fg(theme.ink).bg(theme.peach)
    } else if state.active_session.is_none() {
        Style::default().fg(theme.peach)
    } else {
        Style::default().fg(theme.mint)
    };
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
        Line::from(Span::styled(" + New chat", new_chat_style)),
    ];
    let search_active = state.sidebar_mode == SidebarMode::Search;
    let query = state.sidebar_search.trimmed();
    let search_style = if search_active {
        Style::default().fg(theme.peach)
    } else if query.is_empty() {
        Style::default().fg(theme.muted)
    } else {
        // An applied filter is its own visible state, not an empty prompt.
        Style::default().fg(theme.mint)
    };
    let cursor = if search_active { "▏" } else { "" };
    let clear = if query.is_empty() { "" } else { " ×" };
    lines.push(Line::from(Span::styled(
        format!(" / {}{cursor}{clear}", state.sidebar_search.text()),
        search_style,
    )));

    let filtered = state.filtered_sessions();
    if filtered.is_empty() {
        lines.push(Line::from(""));
        if query.is_empty() {
            lines.push(Line::from(Span::styled(
                " No conversations yet.",
                Style::default().fg(theme.muted),
            )));
            lines.push(Line::from(Span::styled(
                " Ask something to start one.",
                Style::default().fg(theme.muted),
            )));
        } else {
            // Emptiness caused by the filter is stated as such: the stored
            // conversations are not gone.
            lines.push(Line::from(Span::styled(
                format!(" No results for \u{201c}{query}\u{201d}."),
                Style::default().fg(theme.muted),
            )));
            lines.push(Line::from(Span::styled(
                " Esc or × clears the filter.",
                Style::default().fg(theme.muted),
            )));
        }
    } else {
        let rows = sidebar_rows(state);
        let visible = list_rows(state);
        for (offset, sidebar_row) in rows
            .into_iter()
            .skip(state.sidebar_scroll)
            .take(visible)
            .enumerate()
        {
            let row_area = Rect {
                x: rect.x,
                y: rect.y + LIST_TOP + offset as u16,
                width: rect.width.saturating_sub(1),
                height: 1,
            };
            if let SidebarRow::Label(label) = sidebar_row {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(" {}", label.label()),
                        Style::default().fg(theme.muted),
                    ))),
                    row_area,
                );
                continue;
            }
            let SidebarRow::Session(session_index) = sidebar_row else {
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
    let footer = footer_lines(state, rect.width.saturating_sub(1) as usize);
    frame.render_widget(
        Paragraph::new(
            footer
                .into_iter()
                .map(|line| Line::from(Span::styled(line, Style::default().fg(theme.muted))))
                .collect::<Vec<_>>(),
        ),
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
        let now = now_seconds();
        state.sessions = (0..5)
            .map(|index| StoredSession {
                id: format!("s{index}"),
                project: String::from("recall"),
                title: format!("chat {index}"),
                model: String::from("m"),
                created_at: 0,
                // Two today, three older: an interleaved date label.
                updated_at: if index < 2 { now } else { now - 30 * DAY },
            })
            .collect();
        assert_eq!(
            session_row_at(&state, 5, 4),
            None,
            "date label is not a row"
        );
        assert_eq!(session_row_at(&state, 5, 5), Some(0));
        assert_eq!(session_row_at(&state, 5, 6), Some(1));
        assert_eq!(session_row_at(&state, 5, 7), None, "second date label");
        assert_eq!(
            session_row_at(&state, 5, 8),
            Some(2),
            "the session after a label keeps its own index"
        );
        assert_eq!(session_row_at(&state, 5, 3), None, "header rows excluded");
        assert_eq!(session_row_at(&state, 5, 40), None);
        assert_eq!(session_row_at(&state, 99, 5), None, "outside the sidebar");
    }

    #[test]
    fn hit_testing_follows_the_scroll_offset() {
        let mut state = AppState::new(true, 140, 18);
        state.sidebar_open = true;
        state.sessions = (0..10)
            .map(|index| StoredSession {
                id: format!("s{index}"),
                project: String::from("recall"),
                title: format!("chat {index}"),
                model: String::from("m"),
                created_at: 0,
                updated_at: 0,
            })
            .collect();
        // All sessions share one "Older" label: row 0 is the label.
        assert_eq!(session_row_at(&state, 5, LIST_TOP), None);
        assert_eq!(session_row_at(&state, 5, LIST_TOP + 1), Some(0));
        state.sidebar_scroll = 3;
        assert_eq!(
            session_row_at(&state, 5, LIST_TOP + 1),
            Some(3),
            "pointer maps through the scroll offset"
        );
    }

    #[test]
    fn scrolling_is_bounded_by_the_list_length() {
        let mut state = AppState::new(true, 140, 18);
        state.sidebar_open = true;
        assert_eq!(max_scroll(&state), 0, "empty list cannot scroll");
        state.sessions = (0..30)
            .map(|index| StoredSession {
                id: format!("s{index}"),
                project: String::from("recall"),
                title: format!("chat {index}"),
                model: String::from("m"),
                created_at: 0,
                updated_at: 0,
            })
            .collect();
        // 11 visible rows, one label + 30 sessions = 31 rows.
        assert_eq!(list_rows(&state), 11);
        assert_eq!(max_scroll(&state), 31 - 11);
    }

    #[test]
    fn buckets_use_calendar_days_not_elapsed_hours() {
        // Just after midnight, a session from 23:50 the previous evening is
        // 10 minutes old but belongs to yesterday.
        let midnight = 100 * DAY;
        assert_eq!(bucket(midnight - 600, midnight), Bucket::Yesterday);
        assert_eq!(
            bucket(midnight - DAY - 600, midnight),
            Bucket::PreviousSevenDays
        );
    }

    #[test]
    fn footer_hints_fit_narrow_sidebars() {
        let mut state = AppState::new(true, 80, 24);
        for mode in [
            SidebarMode::Browse,
            SidebarMode::Search,
            SidebarMode::Rename,
            SidebarMode::ConfirmDelete,
        ] {
            state.sidebar_mode = mode;
            for width in 8..=30usize {
                for line in footer_lines(&state, width) {
                    assert!(
                        line.chars().count() <= width,
                        "{mode:?} at {width}: {line:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn new_chat_entry_is_visually_selected() {
        use crate::tui::theme::Theme;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.sidebar_open = true;
        let theme = Theme::graphite();
        let row_cell = |state: &AppState| {
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
            terminal
                .draw(|frame| draw(frame, state, &theme))
                .expect("draw");
            terminal.backend().buffer().content[100 + 2].clone()
        };
        let plain = row_cell(&state);
        state.sidebar_new_selected = true;
        let selected = row_cell(&state);
        assert_ne!(plain.bg, selected.bg);
        assert_eq!(selected.bg, theme.peach);
    }

    #[test]
    fn active_selected_and_hovered_rows_are_distinct() {
        use crate::tui::theme::Theme;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.sidebar_open = true;
        state.sessions = (0..3)
            .map(|index| StoredSession {
                id: format!("s{index}"),
                project: String::from("recall"),
                title: format!("chat {index}"),
                model: String::from("m"),
                created_at: 0,
                updated_at: 0,
            })
            .collect();
        state.active_session = Some(state.sessions[0].clone());
        state.sidebar_selected = 1;
        state.sidebar_hover = Some(2);
        let theme = Theme::graphite();
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &state, &theme))
            .expect("draw");
        let content = &terminal.backend().buffer().content;
        // Label row is LIST_TOP; sessions follow.
        let cell = |row: u16| content[row as usize * 100 + 2].clone();
        let active = cell(LIST_TOP + 1);
        let selected = cell(LIST_TOP + 2);
        let hovered = cell(LIST_TOP + 3);
        assert_eq!(active.fg, theme.peach);
        assert_ne!(active.bg, theme.peach, "active is not the selected fill");
        assert_eq!(selected.bg, theme.peach, "selected is filled");
        assert_eq!(hovered.bg, theme.iris, "hover is its own color");
    }

    #[test]
    fn filtered_emptiness_is_stated_as_a_filter_not_an_empty_history() {
        use crate::tui::text::TextBuffer;
        use crate::tui::theme::Theme;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;
        let mut state = AppState::new(true, 100, 30);
        state.screen = crate::tui::app::Screen::Chat;
        state.sidebar_open = true;
        state.sessions = vec![StoredSession {
            id: String::from("s0"),
            project: String::from("recall"),
            title: String::from("kept conversation"),
            model: String::from("m"),
            created_at: 0,
            updated_at: 0,
        }];
        state.sidebar_search = TextBuffer::with_text("absent");
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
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
        assert!(text.contains("No results for"), "{text}");
        assert!(
            !text.contains("No conversations yet"),
            "a filter is not an empty history: {text}"
        );
        // The visible × row is the mouse clear action.
        assert!(search_row_at(&state, 5, NEW_CHAT_ROW + 1));
        assert!(!search_row_at(&state, 5, NEW_CHAT_ROW));
    }

    #[test]
    fn overlay_sidebar_is_opaque_over_the_conversation() {
        use crate::tui::app::{ChatRole, Screen, TranscriptEntry};
        use crate::tui::theme::Theme;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut state = AppState::new(true, 80, 24);
        state.screen = Screen::Chat;
        state.sidebar_open = true;
        state
            .transcript
            .push(TranscriptEntry::new(ChatRole::User, "VISIBLECONVERSATION"));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        let mut cache = super::super::chat::TranscriptCache::default();
        terminal
            .draw(|frame| super::super::draw(frame, &state, &Theme::graphite(), &mut cache))
            .expect("draw");
        let content = &terminal.backend().buffer().content;
        let rect = sidebar_rect(&state, Rect::new(0, 0, 80, 24));
        assert_eq!(rect.width, 30, "overlay drawer");
        for row in 0..rect.height {
            let row_start = row as usize * 80;
            let text: String = content[row_start..row_start + rect.width as usize]
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(
                !text.contains("VISIBLE") && !text.contains("CONVERSATION"),
                "row {row} bleeds through: {text:?}"
            );
        }
    }
}
