//! Terminal-native folder picker.
//!
//! It browses the local filesystem for the *user*, one directory at a time.
//! That is navigation, not model-authorized project inspection: no project
//! tools, trust or provider consent are involved, and the metadata never enters
//! model context. Browsing and committing are separate: only the explicit
//! "Open this folder" button (or Enter on the action row) selects a workspace.

use crate::tui::app::{AppState, PickerEntryKind};
use crate::tui::layout;
use crate::tui::render::components;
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
    let layout = layout::picker_layout(area.width, area.height);
    frame.render_widget(Clear, layout.rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            " Open project folder ",
            Style::default().fg(theme.peach),
        ));
    frame.render_widget(block, layout.rect);

    // Path field: the exact location on screen, editable and pasteable.
    let path_style = if picker.editing_path {
        Style::default().fg(theme.peach)
    } else {
        Style::default().fg(theme.text)
    };
    let cursor = if picker.editing_path { "▏" } else { "" };
    let field_width = layout.path.width.saturating_sub(7) as usize;
    let path_text = if picker.editing_path {
        let full = picker.path_input.text();
        let cursor_index = picker.path_input.cursor();
        let before: String = full.chars().take(cursor_index).collect();
        let after: String = full.chars().skip(cursor_index).collect();
        // Keep the caret's neighborhood visible in a long path.
        let tail = components::fit_tail(&format!("{before}{cursor}{after}"), field_width);
        tail
    } else {
        components::fit_tail(&picker.current.display().to_string(), field_width)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" path  ", Style::default().fg(theme.muted)),
            Span::styled(path_text, path_style),
        ])),
        layout.path,
    );

    // Listing rows.
    let mut lines = Vec::new();
    for (offset, entry) in picker
        .entries
        .iter()
        .enumerate()
        .skip(picker.scroll)
        .take(layout.list.height as usize)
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
        let width = layout.list.width.saturating_sub(2) as usize;
        let text: String = format!(" {marker}{label}").chars().take(width).collect();
        lines.push(Line::from(Span::styled(text, style)));
    }
    if picker.loading {
        lines.push(Line::from(Span::styled(
            " loading…",
            Style::default().fg(theme.muted),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        layout.list,
    );

    // Fixed buttons: committing a folder is always one visible click away.
    frame.render_widget(
        Paragraph::new(Span::styled(
            "[ Open this folder ]",
            Style::default().fg(theme.mint).add_modifier(Modifier::BOLD),
        )),
        layout.open,
    );
    frame.render_widget(
        Paragraph::new(Span::styled("[ Cancel ]", Style::default().fg(theme.muted))),
        layout.cancel,
    );

    // Footer: inline error (navigation stays available) or the key hints.
    let (footer, footer_style) = if let Some(error) = &picker.error {
        (format!(" ⚠ {error}"), Style::default().fg(theme.rose))
    } else if picker.editing_path {
        (
            String::from(" Enter go to path · Ctrl+V paste · Esc back to the list"),
            Style::default().fg(theme.muted),
        )
    } else {
        (
            String::from(" Enter open · Tab path · wheel scrolls · Esc cancel"),
            Style::default().fg(theme.muted),
        )
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            footer
                .chars()
                .take(layout.footer.width as usize)
                .collect::<String>(),
            footer_style,
        ))
        .style(Style::default().bg(theme.slate)),
        layout.footer,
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
        for (width, height) in [
            (61, 19),
            (80, 24),
            (100, 30),
            (120, 35),
            (140, 40),
            (180, 50),
        ] {
            let text = screen(&state, width, height);
            assert!(text.contains("src/"), "{width}x{height}");
            assert!(text.contains("Open this folder"), "{width}x{height}");
            assert!(text.contains("Cancel"), "{width}x{height}");
        }
    }

    #[test]
    fn errors_are_shown_instead_of_hiding_the_listing() {
        let mut state = state();
        state.picker.as_mut().unwrap().error = Some(String::from("permission denied"));
        let text = screen(&state, 100, 30);
        assert!(text.contains("permission denied"));
        assert!(text.contains(".."), "parent navigation stays available");
        assert!(text.contains("Open this folder"));
    }

    #[test]
    fn a_long_path_keeps_its_tail() {
        let mut state = state();
        let long = format!(r"D:\Projects\{}\Website", "very-long-segment\\".repeat(8));
        state.picker.as_mut().unwrap().current = std::path::PathBuf::from(&long);
        let text = screen(&state, 80, 24);
        assert!(text.contains("Website"), "{text}");
        assert!(text.contains('…'), "{text}");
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
