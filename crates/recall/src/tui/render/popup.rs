//! Reusable popup/list component for autocomplete menus.
//!
//! One implementation serves slash commands today and file mentions, model
//! selection, skills, MCP tools or session search later. It renders fully
//! opaque (no conversation text bleeds through), at one uniform width, with
//! aligned columns, bounded height and internal scrolling.

use crate::tui::theme::Theme;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

/// Widest the popup gets; narrower terminals shrink it.
pub const MAX_WIDTH: u16 = 52;
/// Most item rows shown at once; the rest scroll.
pub const MAX_ITEMS: usize = 8;
/// Fixed label column so names and descriptions align on every row.
pub const LABEL_WIDTH: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupItem {
    pub label: String,
    pub description: String,
    pub enabled: bool,
}

impl PopupItem {
    pub fn new(label: &str, description: &str) -> Self {
        Self {
            label: label.to_string(),
            description: description.to_string(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Popup {
    pub title: String,
    pub query: String,
    pub items: Vec<PopupItem>,
    pub selected: usize,
    pub hover: Option<usize>,
    /// First visible item; kept in sync with the selection.
    pub scroll: usize,
}

impl Popup {
    pub fn new(title: &str, items: Vec<PopupItem>) -> Self {
        Self {
            title: title.to_string(),
            query: String::new(),
            items,
            selected: 0,
            hover: None,
            scroll: 0,
        }
    }

    pub fn visible_rows(&self) -> usize {
        self.items.len().min(MAX_ITEMS)
    }

    /// Keep the selection inside the visible window.
    pub fn sync_scroll(&mut self) {
        let rows = self.visible_rows();
        if rows == 0 {
            self.scroll = 0;
            return;
        }
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + rows {
            self.scroll = self.selected + 1 - rows;
        }
        self.scroll = self.scroll.min(self.items.len().saturating_sub(rows));
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let len = self.items.len() as isize;
        self.selected = ((self.selected as isize + delta).rem_euclid(len)) as usize;
        self.sync_scroll();
    }

    /// Scroll the item window without moving the selection (mouse wheel).
    pub fn scroll_by(&mut self, delta: isize) {
        let rows = self.visible_rows();
        let max = self.items.len().saturating_sub(rows) as isize;
        self.scroll = ((self.scroll as isize + delta).clamp(0, max)) as usize;
    }

    pub fn selected_item(&self) -> Option<&PopupItem> {
        self.items.get(self.selected)
    }
}

/// Geometry: anchored directly above `anchor_y`, horizontally centered on the
/// anchor, height from the visible rows plus borders and the query row.
pub fn popup_rect(width: u16, anchor_y: u16, popup: &Popup) -> Rect {
    let rows = popup.visible_rows().max(1) as u16;
    let height = (rows + 3).min(anchor_y.saturating_sub(1)).max(3);
    let box_width = MAX_WIDTH.min(width.saturating_sub(4)).max(20);
    let x = width.saturating_sub(box_width) / 2;
    let y = anchor_y.saturating_sub(height);
    Rect {
        x,
        y,
        width: box_width,
        height,
    }
}

/// Popup geometry inside a conversation column: the column may start after a
/// docked sidebar, so the horizontal offset is applied here, once, for both
/// drawing and hit-testing.
pub fn popup_rect_in(conversation: Rect, anchor_y: u16, popup: &Popup) -> Rect {
    let rect = popup_rect(conversation.width, anchor_y, popup);
    Rect {
        x: rect.x + conversation.x,
        ..rect
    }
}

/// Which item row is under the pointer.
pub fn item_at(rect: Rect, popup: &Popup, column: u16, row: u16) -> Option<usize> {
    if column < rect.x || column >= rect.x + rect.width || row < rect.y + 2 {
        return None;
    }
    if row >= rect.y + rect.height.saturating_sub(1) {
        return None;
    }
    let index = popup.scroll + (row - rect.y - 2) as usize;
    if index < popup.items.len() {
        Some(index)
    } else {
        None
    }
}

/// Draw the popup. Every cell of its rectangle is written, so nothing behind
/// it can show through.
pub fn draw(frame: &mut Frame, popup: &Popup, rect: Rect, theme: &Theme) {
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.iris))
        .style(Style::default().bg(theme.slate))
        .title(Span::styled(
            format!(" {} ", popup.title),
            Style::default().fg(theme.peach),
        ));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mut lines = Vec::new();
    if !popup.query.is_empty() || popup.items.len() != 1 {
        lines.push(Line::from(vec![
            Span::styled(" /", Style::default().fg(theme.iris)),
            Span::styled(popup.query.clone(), Style::default().fg(theme.text)),
        ]));
    }
    let rows = inner.height.saturating_sub(1).max(1) as usize;
    let visible = popup.items.iter().skip(popup.scroll).take(rows);
    for (offset, item) in visible.enumerate() {
        let index = popup.scroll + offset;
        let selected = index == popup.selected;
        let hovered = popup.hover == Some(index);
        let base = if selected {
            Style::default()
                .fg(theme.ink)
                .bg(theme.peach)
                .add_modifier(Modifier::BOLD)
        } else if hovered {
            Style::default().fg(theme.ink).bg(theme.iris)
        } else if item.enabled {
            Style::default().fg(theme.text).bg(theme.slate)
        } else {
            Style::default().fg(theme.muted).bg(theme.slate)
        };
        let label = format!(" {:<width$} ", item.label, width = LABEL_WIDTH);
        let description_width = (inner.width as usize).saturating_sub(label.chars().count());
        let description: String = item
            .description
            .chars()
            .take(description_width)
            .collect::<String>();
        let pad = description_width.saturating_sub(description.chars().count());
        lines.push(Line::from(vec![
            Span::styled(label, base),
            Span::styled(
                description,
                base.remove_modifier(Modifier::BOLD)
                    .add_modifier(Modifier::DIM),
            ),
            Span::styled(" ".repeat(pad), base),
        ]));
    }
    // Fill the remaining rows with the popup background.
    while lines.len() < inner.height as usize {
        lines.push(Line::from(Span::styled(
            " ".repeat(inner.width as usize),
            Style::default().bg(theme.slate),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.slate)),
        inner,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn items(count: usize) -> Vec<PopupItem> {
        (0..count)
            .map(|index| PopupItem::new(&format!("/cmd{index}"), "does something"))
            .collect()
    }

    /// One string per terminal row, built cell by cell (symbols are not
    /// fixed-width in bytes).
    fn draw_with_background(popup: &Popup, width: u16, height: u16, anchor_y: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| {
                // Conversation-like content behind the popup.
                let background: Vec<Line> = (0..height)
                    .map(|row| Line::from(format!("CONVERSATIONROW{row} background text")))
                    .collect();
                frame.render_widget(Paragraph::new(background), frame.area());
                draw(
                    frame,
                    popup,
                    popup_rect(width, anchor_y, popup),
                    &Theme::graphite(),
                );
            })
            .expect("draw");
        let cells = &terminal.backend().buffer().content;
        cells
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect()
    }

    #[test]
    fn renders_opaque_at_uniform_width_with_aligned_columns() {
        let popup = Popup::new("commands", items(3));
        let rect = popup_rect(100, 30, &popup);
        let lines = draw_with_background(&popup, 100, 30, 30);
        for row in rect.y..rect.y + rect.height {
            let cells: Vec<char> = lines[row as usize].chars().collect();
            let inside: String = cells[rect.x as usize..(rect.x + rect.width) as usize]
                .iter()
                .collect();
            assert!(
                !inside.contains("CONVERSATION") && !inside.contains("background"),
                "row {row} bleeds through inside the popup: {inside:?}"
            );
        }
        let command_rows: Vec<&String> =
            lines.iter().filter(|line| line.contains("/cmd")).collect();
        assert_eq!(command_rows.len(), 3);
        let positions: Vec<usize> = command_rows
            .iter()
            .map(|row| row.find("does something").unwrap())
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] == pair[1]),
            "descriptions align: {positions:?}"
        );
        assert!(lines.iter().all(|line| line.chars().count() == 100));
    }

    #[test]
    fn long_lists_scroll_and_keep_selection_visible() {
        let mut popup = Popup::new("commands", items(20));
        assert_eq!(popup.visible_rows(), MAX_ITEMS);
        popup.move_selection(9);
        assert_eq!(popup.selected, 9);
        assert_eq!(popup.scroll, 2, "selection stays inside the window");
        popup.move_selection(-9);
        assert_eq!(popup.scroll, 0);
        popup.scroll_by(5);
        assert_eq!(popup.scroll, 5, "wheel scrolls without moving selection");
        popup.scroll_by(100);
        assert_eq!(popup.scroll, 20 - MAX_ITEMS);
    }

    #[test]
    fn hit_testing_follows_scroll() {
        let mut popup = Popup::new("commands", items(20));
        popup.scroll = 5;
        let rect = popup_rect(100, 30, &popup);
        assert_eq!(item_at(rect, &popup, rect.x + 1, rect.y + 2), Some(5));
        assert_eq!(item_at(rect, &popup, rect.x + 1, rect.y + 3), Some(6));
        assert_eq!(item_at(rect, &popup, rect.x - 1, rect.y + 2), None);
        assert_eq!(item_at(rect, &popup, rect.x + 1, rect.y), None, "title row");
    }

    #[test]
    fn narrow_terminals_shrink_but_stay_usable() {
        let popup = Popup::new("commands", items(3));
        let rect = popup_rect(24, 12, &popup);
        assert!(rect.x + rect.width <= 24);
        assert!(rect.y + rect.height <= 12);
        let screen = draw_with_background(&popup, 24, 12, 12).join("\n");
        assert!(screen.contains("/cmd"));
    }

    #[test]
    fn stays_above_the_composer_anchor() {
        let popup = Popup::new("commands", items(4));
        for anchor in [5u16, 12, 30] {
            let rect = popup_rect(100, 40, &popup);
            assert!(rect.y + rect.height <= 40);
            let anchored = popup_rect(100, anchor, &popup);
            assert!(anchored.y + anchored.height <= anchor, "anchor {anchor}");
        }
    }

    #[test]
    fn selected_hover_and_plain_rows_are_distinct() {
        let theme = Theme::graphite();
        let mut popup = Popup::new("commands", items(3));
        popup.hover = Some(1);
        popup.selected = 2;
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, &popup, popup_rect(100, 30, &popup), &theme))
            .expect("draw");
        let cells = &terminal.backend().buffer().content;
        let rect = popup_rect(100, 30, &popup);
        let row_bg = |row: u16| cells[row as usize * 100 + rect.x as usize + 2].bg;
        assert_ne!(row_bg(rect.y + 2), row_bg(rect.y + 3), "plain vs hovered");
        assert_ne!(
            row_bg(rect.y + 4),
            row_bg(rect.y + 3),
            "selected vs hovered"
        );
    }
}
