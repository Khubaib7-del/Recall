//! Terminal-native folder picker.
//!
//! It browses the local filesystem for the *user*, one directory at a time.
//! That is navigation, not model-authorized project inspection: no project
//! tools, trust or provider consent are involved, and the metadata never enters
//! model context.

use crate::tui::app::{AppState, PickerEntryKind};
use crate::tui::layout;
use crate::tui::theme::Theme;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

pub fn draw(frame: &mut Frame, state: &AppState, theme: &Theme) {
    let Some(picker) = &state.picker else {
        return;
    };
    let area = frame.area();
    let rect = layout::picker_rect(area.width, area.height);
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            " Open project folder ",
            Style::default().fg(theme.peach),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let path_style = if picker.editing_path {
        Style::default().fg(theme.peach)
    } else {
        Style::default().fg(theme.text)
    };
    let cursor = if picker.editing_path { "▏" } else { "" };
    let path_text = if picker.editing_path {
        picker.path_input.text()
    } else {
        picker.current.display().to_string()
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" path  ", Style::default().fg(theme.muted)),
            Span::styled(format!("{path_text}{cursor}"), path_style),
        ]),
        Line::from(""),
    ];
    let rows = layout::picker_list_rows(area.width, area.height);
    for (offset, entry) in picker
        .entries
        .iter()
        .enumerate()
        .skip(picker.scroll)
        .take(rows)
    {
        let selected = offset == picker.selected;
        let hovered = picker.hover == Some(offset);
        let style = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else {
            match entry.kind {
                PickerEntryKind::Parent | PickerEntryKind::Drive => {
                    Style::default().fg(theme.muted)
                }
                PickerEntryKind::Action => Style::default().fg(theme.mint),
                PickerEntryKind::Directory => Style::default().fg(theme.text),
            }
        };
        let (marker, label) = match entry.kind {
            PickerEntryKind::Parent => ("↑ ", entry.name.clone()),
            PickerEntryKind::Drive => ("⏷ ", entry.name.clone()),
            PickerEntryKind::Action => ("→ ", entry.name.clone()),
            PickerEntryKind::Directory => ("▸ ", format!("{}/", entry.name)),
        };
        let width = inner.width.saturating_sub(2) as usize;
        let text: String = format!(" {marker}{label}").chars().take(width).collect();
        lines.push(Line::from(Span::styled(text, style)));
    }
    let footer = if let Some(error) = &picker.error {
        format!(" ⚠ {error}")
    } else if picker.editing_path {
        String::from(" Enter go to path · Esc back to the list")
    } else if picker.loading {
        String::from(" loading…")
    } else {
        String::from(" Enter open · Tab type a path · Backspace up · o use folder · Esc cancel")
    };
    let footer_style = if picker.error.is_some() {
        Style::default().fg(theme.rose)
    } else {
        Style::default().fg(theme.muted)
    };
    let footer_width = inner.width as usize;
    lines.push(Line::from(Span::styled(
        footer.chars().take(footer_width).collect::<String>(),
        footer_style,
    )));
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::app::{PickerEntry, PickerState};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn state() -> AppState {
        let mut state = AppState::new(true, 100, 30);
        let mut picker = PickerState::new(std::path::PathBuf::from(r"D:\Projects\Website"));
        picker.entries = vec![
            PickerEntry {
                name: String::from(".."),
                path: std::path::PathBuf::from(r"D:\Projects"),
                kind: PickerEntryKind::Parent,
            },
            PickerEntry {
                name: String::from("src"),
                path: std::path::PathBuf::from(r"D:\Projects\Website\src"),
                kind: PickerEntryKind::Directory,
            },
            PickerEntry {
                name: String::from("Use this folder"),
                path: std::path::PathBuf::from(r"D:\Projects\Website"),
                kind: PickerEntryKind::Action,
            },
        ];
        picker.selected = 1;
        state.picker = Some(picker);
        state.screen = crate::tui::app::Screen::Picker;
        state
    }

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
    fn shows_the_location_entries_and_hints() {
        let text = screen(&state(), 100, 30);
        assert!(text.contains("Website"));
        assert!(text.contains("src/"));
        assert!(text.contains("Use this folder"));
        assert!(text.contains("Esc cancel"));
    }

    #[test]
    fn renders_at_every_supported_size() {
        let state = state();
        for (width, height) in [(61, 19), (80, 24), (100, 30), (140, 40)] {
            let text = screen(&state, width, height);
            assert!(text.contains("src/"), "{width}x{height}");
        }
    }

    #[test]
    fn errors_are_shown_instead_of_hiding_the_listing() {
        let mut state = state();
        state.picker.as_mut().unwrap().error = Some(String::from("permission denied"));
        let text = screen(&state, 100, 30);
        assert!(text.contains("permission denied"));
        assert!(text.contains(".."), "parent navigation stays available");
    }

    #[test]
    fn unicode_and_spaces_render() {
        let mut state = state();
        state.picker.as_mut().unwrap().entries.push(PickerEntry {
            name: String::from("données 日本"),
            path: std::path::PathBuf::from(r"D:\Projects\Website\données 日本"),
            kind: PickerEntryKind::Directory,
        });
        let text = screen(&state, 100, 30);
        // Wide characters occupy two cells, so assert on the text pieces
        // instead of the exact concatenated row.
        assert!(text.contains("données"), "{text}");
        assert_eq!(text.matches('日').count(), 1, "{text}");
        assert_eq!(text.matches('本').count(), 1, "{text}");
    }
}
