//! A small multiline text buffer with a cursor, selection and undo history.
//!
//! Pure and testable: the composer state lives here, not in a widget, so the
//! reducer can edit it and the renderer only reads it. All operations are
//! Unicode-safe (indices are char indices).

/// What kind of edit produced a change; consecutive edits of the same kind
/// coalesce into one undo step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Insert,
    Delete,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    chars: Vec<char>,
    cursor: usize,
    anchor: Option<usize>,
    kind: EditKind,
}

const MAX_UNDO: usize = 200;

/// Split `text` into chunks of at most `width` terminal cells each.
///
/// The concatenation of the chunks is exactly `text` - nothing is dropped,
/// shortened or replaced - so wrapping a line never hides part of it. Wide
/// characters count their real display width, combining marks count zero, and
/// control characters (tabs) count one cell so they cannot inflate a line.
/// `width` 0 is the only case that cannot wrap and returns the text whole.
pub fn wrap_cells(text: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    if width == 0 || text.is_empty() {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut used = 0usize;
    for character in text.chars() {
        let cells = character.width().unwrap_or(1);
        if used + cells > width && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push(character);
        used += cells;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextBuffer {
    chars: Vec<char>,
    cursor: usize,
    /// Fixed end of the selection; the cursor is the moving end.
    anchor: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_kind: Option<EditKind>,
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_text(text: &str) -> Self {
        let mut buffer = Self::new();
        buffer.insert(text);
        buffer.undo.clear();
        buffer.redo.clear();
        buffer
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn trimmed(&self) -> String {
        self.text().trim().to_string()
    }

    // ---- Selection ----

    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    /// Ordered (start, end) of the selection, if any.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            return None;
        }
        Some((anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection()?;
        Some(self.chars[start..end].iter().collect())
    }

    pub fn has_selection(&self) -> bool {
        self.selection().is_some()
    }

    pub fn select_all(&mut self) {
        if self.chars.is_empty() {
            return;
        }
        self.anchor = Some(0);
        self.cursor = self.chars.len();
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    /// Extend the selection to the cursor's new position, keeping the anchor.
    fn extending(&mut self, target: usize) {
        if self.anchor.is_none() {
            self.anchor = Some(self.cursor);
        }
        self.cursor = target;
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    // ---- Undo ----

    fn snapshot(&mut self, kind: EditKind) {
        if self.last_kind == Some(kind) && kind == EditKind::Insert {
            return; // coalesce consecutive typing
        }
        self.undo.push(Snapshot {
            chars: self.chars.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
            kind,
        });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.last_kind = Some(kind);
    }

    fn restore(&mut self, snapshot: Snapshot) -> Snapshot {
        let current = Snapshot {
            chars: self.chars.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
            kind: snapshot.kind,
        };
        self.chars = snapshot.chars;
        self.cursor = snapshot.cursor;
        self.anchor = snapshot.anchor;
        current
    }

    pub fn undo(&mut self) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        let current = self.restore(snapshot);
        self.redo.push(current);
        self.last_kind = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        let current = self.restore(snapshot);
        self.undo.push(current);
        self.last_kind = None;
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    // ---- Editing ----

    /// Remove the selection, if any, and return whether something was removed.
    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        self.chars.drain(start..end);
        self.cursor = start;
        self.anchor = None;
        true
    }

    /// Insert text at the cursor (typing or paste), replacing any selection.
    /// `\r\n` and `\r` are normalized to `\n`; ordinary control characters are
    /// dropped, but tabs and newlines are kept exactly (pasted indentation is
    /// the user's text).
    pub fn insert(&mut self, text: &str) {
        self.snapshot(EditKind::Insert);
        self.delete_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for character in normalized
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        {
            self.chars.insert(self.cursor, character);
            self.cursor += 1;
        }
    }

    pub fn newline(&mut self) {
        self.snapshot(EditKind::Insert);
        self.delete_selection();
        self.chars.insert(self.cursor, '\n');
        self.cursor += 1;
        self.last_kind = Some(EditKind::Other);
    }

    pub fn backspace(&mut self) {
        self.snapshot(EditKind::Delete);
        if self.delete_selection() {
            return;
        }
        if self.cursor > 0 {
            self.chars.remove(self.cursor - 1);
            self.cursor -= 1;
        }
    }

    pub fn delete(&mut self) {
        self.snapshot(EditKind::Delete);
        if self.delete_selection() {
            return;
        }
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    /// Delete the word before the cursor (or the selection).
    pub fn delete_word_back(&mut self) {
        self.snapshot(EditKind::Delete);
        if self.delete_selection() {
            return;
        }
        let target = self.previous_word_start(self.cursor);
        self.chars.drain(target..self.cursor);
        self.cursor = target;
    }

    /// Delete the word after the cursor (or the selection).
    pub fn delete_word_forward(&mut self) {
        self.snapshot(EditKind::Delete);
        if self.delete_selection() {
            return;
        }
        let target = self.next_word_end(self.cursor);
        self.chars.drain(self.cursor..target);
    }

    // ---- Movement ----

    fn is_word(chars: &[char], index: usize) -> bool {
        chars
            .get(index)
            .map(|c| c.is_alphanumeric() || *c == '_')
            .unwrap_or(false)
    }

    fn previous_word_start(&self, from: usize) -> usize {
        let mut index = from;
        while index > 0 && !Self::is_word(&self.chars, index - 1) {
            index -= 1;
        }
        while index > 0 && Self::is_word(&self.chars, index - 1) {
            index -= 1;
        }
        index
    }

    fn next_word_end(&self, from: usize) -> usize {
        let mut index = from;
        while index < self.chars.len() && !Self::is_word(&self.chars, index) {
            index += 1;
        }
        while index < self.chars.len() && Self::is_word(&self.chars, index) {
            index += 1;
        }
        index
    }

    pub fn move_left(&mut self) {
        self.anchor = None;
        self.cursor = self.cursor.saturating_sub(1);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn move_right(&mut self) {
        self.anchor = None;
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
        self.last_kind = Some(EditKind::Other);
    }

    pub fn move_word_left(&mut self) {
        self.anchor = None;
        self.cursor = self.previous_word_start(self.cursor);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn move_word_right(&mut self) {
        self.anchor = None;
        self.cursor = self.next_word_end(self.cursor);
        self.last_kind = Some(EditKind::Other);
    }

    fn line_start(&self) -> usize {
        self.chars[..self.cursor]
            .iter()
            .rposition(|c| *c == '\n')
            .map(|index| index + 1)
            .unwrap_or(0)
    }

    fn line_end(&self) -> usize {
        self.chars[self.cursor..]
            .iter()
            .position(|c| *c == '\n')
            .map(|index| self.cursor + index)
            .unwrap_or(self.chars.len())
    }

    pub fn home(&mut self) {
        self.anchor = None;
        self.cursor = self.line_start();
        self.last_kind = Some(EditKind::Other);
    }

    pub fn end(&mut self) {
        self.anchor = None;
        self.cursor = self.line_end();
        self.last_kind = Some(EditKind::Other);
    }

    pub fn draft_start(&mut self) {
        self.anchor = None;
        self.cursor = 0;
        self.last_kind = Some(EditKind::Other);
    }

    pub fn draft_end(&mut self) {
        self.anchor = None;
        self.cursor = self.chars.len();
        self.last_kind = Some(EditKind::Other);
    }

    /// Move one visual line up, keeping the column where possible.
    pub fn move_up(&mut self) {
        self.anchor = None;
        let start = self.line_start();
        if start == 0 {
            return;
        }
        let column = self.cursor - start;
        let previous_end = start - 1;
        let previous_start = self.chars[..previous_end]
            .iter()
            .rposition(|c| *c == '\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        self.cursor = (previous_start + column).min(previous_end);
        self.last_kind = Some(EditKind::Other);
    }

    /// Move one visual line down, keeping the column where possible.
    pub fn move_down(&mut self) {
        self.anchor = None;
        let end = self.line_end();
        if end >= self.chars.len() {
            return;
        }
        let column = self.cursor - self.line_start();
        let next_start = end + 1;
        let next_end = self.chars[next_start..]
            .iter()
            .position(|c| *c == '\n')
            .map(|index| next_start + index)
            .unwrap_or(self.chars.len());
        self.cursor = (next_start + column).min(next_end);
        self.last_kind = Some(EditKind::Other);
    }

    // ---- Shift-extending variants ----

    pub fn extend_left(&mut self) {
        let target = self.cursor.saturating_sub(1);
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_right(&mut self) {
        let target = if self.cursor < self.chars.len() {
            self.cursor + 1
        } else {
            self.cursor
        };
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_word_left(&mut self) {
        let target = self.previous_word_start(self.cursor);
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_word_right(&mut self) {
        let target = self.next_word_end(self.cursor);
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_home(&mut self) {
        let target = self.line_start();
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_end(&mut self) {
        let target = self.line_end();
        self.extending(target);
        self.last_kind = Some(EditKind::Other);
    }

    pub fn extend_up(&mut self) {
        let before = self.cursor;
        let anchor = self.anchor;
        self.move_up();
        self.anchor = anchor.or(Some(before));
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    pub fn extend_down(&mut self) {
        let before = self.cursor;
        let anchor = self.anchor;
        self.move_down();
        self.anchor = anchor.or(Some(before));
        if self.anchor == Some(self.cursor) {
            self.anchor = None;
        }
    }

    /// Move the cursor to a char index (mouse click), clearing the selection
    /// or extending it when `extend` is set.
    pub fn set_cursor(&mut self, index: usize, extend: bool) {
        let index = index.min(self.chars.len());
        if extend {
            self.extending(index);
        } else {
            self.anchor = None;
            self.cursor = index;
        }
        self.last_kind = Some(EditKind::Other);
    }

    /// Char index for a (logical line, char column) position.
    pub fn index_at(&self, line: usize, column: usize) -> usize {
        let mut index = 0;
        let mut current = 0;
        while current < line {
            match self.chars[index..].iter().position(|c| *c == '\n') {
                Some(offset) => {
                    index += offset + 1;
                    current += 1;
                }
                None => return self.chars.len(),
            }
        }
        let line_len = self.chars[index..]
            .iter()
            .position(|c| *c == '\n')
            .unwrap_or(self.chars.len() - index);
        index + column.min(line_len)
    }

    /// Cursor is on the first line.
    pub fn at_first_line(&self) -> bool {
        self.line_start() == 0
    }

    /// Cursor is on the last line.
    pub fn at_last_line(&self) -> bool {
        self.line_end() == self.chars.len()
    }

    /// Start of the word containing the index, and its end (double-click).
    pub fn word_at(&self, index: usize) -> Option<(usize, usize)> {
        let index = index.min(self.chars.len());
        let inside = index < self.chars.len() && Self::is_word(&self.chars, index);
        let probe = if inside {
            index
        } else if index > 0 && Self::is_word(&self.chars, index - 1) {
            index - 1
        } else {
            return None;
        };
        let mut start = probe;
        while start > 0 && Self::is_word(&self.chars, start - 1) {
            start -= 1;
        }
        let mut end = probe;
        while end < self.chars.len() && Self::is_word(&self.chars, end) {
            end += 1;
        }
        Some((start, end))
    }

    pub fn select_word_at(&mut self, index: usize) {
        if let Some((start, end)) = self.word_at(index) {
            self.anchor = Some(start);
            self.cursor = end;
        }
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.anchor = None;
        self.undo.clear();
        self.redo.clear();
        self.last_kind = None;
    }

    /// Lines of the buffer for rendering.
    pub fn lines(&self) -> Vec<String> {
        self.text().split('\n').map(str::to_string).collect()
    }

    /// Cursor position as (line, column) in characters.
    pub fn cursor_position(&self) -> (usize, usize) {
        let before = &self.chars[..self.cursor];
        let line = before.iter().filter(|c| **c == '\n').count();
        let column = before.iter().rev().take_while(|c| **c != '\n').count();
        (line, column)
    }

    /// First char index of a logical line.
    pub fn line_base(&self, line: usize) -> usize {
        let mut base = 0;
        for (index, text) in self.lines().iter().enumerate() {
            if index == line {
                return base;
            }
            base += text.chars().count() + 1;
        }
        self.chars.len()
    }

    /// The one visual layout of the composer: soft-wrapped rows at the real
    /// inner width, the cursor's row and display column, and the scroll offset
    /// that keeps the cursor visible. Rendering, cursor placement, selection,
    /// scrolling and mouse hit-testing all use this.
    pub fn visual_layout(&self, width: u16, max_rows: u16) -> ComposerLayout {
        let width = width.max(1) as usize;
        let lines = self.lines();
        let mut rows: Vec<ComposerRow> = Vec::new();
        for (line, text) in lines.iter().enumerate() {
            let chars: Vec<char> = text.chars().collect();
            for (start, count) in wrap_line(&chars, width) {
                rows.push(ComposerRow {
                    text: chars[start..start + count].iter().collect(),
                    line,
                    start,
                    chars: count,
                });
            }
        }
        let (cursor_line, cursor_column) = self.cursor_position();
        let mut cursor_row = 0usize;
        let mut cursor_cells = 0usize;
        if let Some(first) = rows.iter().position(|row| row.line == cursor_line) {
            cursor_row = first;
            for (index, row) in rows.iter().enumerate().skip(first) {
                if row.line != cursor_line {
                    break;
                }
                cursor_row = index;
                if cursor_column >= row.start && cursor_column < row.start + row.chars {
                    break;
                }
            }
            let chars: Vec<char> = lines[cursor_line].chars().collect();
            let row = &rows[cursor_row];
            let end = cursor_column.min(chars.len());
            let mut column = 0usize;
            for character in &chars[row.start.min(end)..end] {
                column += char_cells(*character, column);
            }
            cursor_cells = column;
        }
        let visible_rows = rows.len().clamp(1, max_rows.max(1) as usize);
        let start_row = view_start(cursor_row, visible_rows);
        ComposerLayout {
            rows,
            cursor_row,
            cursor_column: cursor_cells.min(u16::MAX as usize) as u16,
            start_row,
            visible_rows,
        }
    }

    /// The char index at a visual position (row offset from the first visible
    /// row, display column). Used by mouse click and drag.
    pub fn index_at_visual(&self, layout: &ComposerLayout, row: usize, column: usize) -> usize {
        let visual = layout.start_row + row;
        let Some(entry) = layout.rows.get(visual) else {
            return self.chars.len();
        };
        self.index_in_row(entry, column)
    }

    /// The char index at a display column inside one visual row.
    pub fn index_in_row(&self, row: &ComposerRow, column: usize) -> usize {
        let base = self.line_base(row.line) + row.start;
        let chars: Vec<char> = self.lines()[row.line].chars().collect();
        let mut cells = 0usize;
        for offset in 0..row.chars {
            let cells_here = char_cells(chars[row.start + offset], cells);
            if cells + cells_here > column {
                return base + offset;
            }
            cells += cells_here;
        }
        base + row.chars
    }

    /// Move the cursor one visual row up (`delta < 0`) or down, keeping the
    /// display column. Used by the arrow keys so a soft-wrapped line behaves
    /// like the rows the user sees.
    pub fn move_vertical(&mut self, layout: &ComposerLayout, delta: isize, extend: bool) {
        if layout.rows.is_empty() {
            return;
        }
        let target = if delta < 0 {
            layout.cursor_row.checked_sub(delta.unsigned_abs())
        } else {
            let wanted = layout.cursor_row.saturating_add(delta as usize);
            (wanted < layout.rows.len()).then_some(wanted)
        };
        let Some(target) = target else {
            return;
        };
        let index = self.index_in_row(&layout.rows[target], layout.cursor_column as usize);
        self.set_cursor(index, extend);
    }
}

/// First visual row shown so the cursor stays visible. The single
/// implementation shared by the layout, the composer and hit-testing.
pub fn view_start(cursor_row: usize, visible_rows: usize) -> usize {
    cursor_row.saturating_sub(visible_rows.saturating_sub(1))
}

/// One visual row of the composer after soft wrapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerRow {
    /// Exact characters shown on this row.
    pub text: String,
    /// Logical line this row belongs to.
    pub line: usize,
    /// First char index within the logical line.
    pub start: usize,
    /// Number of chars on this row.
    pub chars: usize,
}

/// The shared composer layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerLayout {
    pub rows: Vec<ComposerRow>,
    /// Row index of the cursor in `rows`.
    pub cursor_row: usize,
    /// Display column of the cursor within its row.
    pub cursor_column: u16,
    /// First visible row.
    pub start_row: usize,
    /// Number of visible rows (1..=max).
    pub visible_rows: usize,
}

impl ComposerLayout {
    pub fn max_scroll(&self, visible: usize) -> usize {
        self.rows.len().saturating_sub(visible.max(1))
    }

    /// The rows currently on screen, in order.
    pub fn visible(&self) -> impl Iterator<Item = &ComposerRow> {
        self.rows
            .iter()
            .skip(self.start_row)
            .take(self.visible_rows)
    }
}

/// Display cells of one character at a given column (tabs expand to the next
/// multiple of four, combining marks take none, wide characters take two).
pub fn char_cells(character: char, column: usize) -> usize {
    use unicode_width::UnicodeWidthChar;
    match character {
        '\t' => 4 - (column % 4),
        _ => character.width().unwrap_or(1),
    }
}

/// Split one logical line into visual rows at `width` cells, preferring word
/// boundaries. Every character appears exactly once, in order: the rows are a
/// partition of the line, never an edit of it.
fn wrap_line(chars: &[char], width: usize) -> Vec<(usize, usize)> {
    let mut rows = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut used = 0usize;
        let mut end = start;
        let mut last_space: Option<usize> = None;
        while end < chars.len() {
            let cells = char_cells(chars[end], used);
            if used + cells > width && end > start {
                break;
            }
            if chars[end] == ' ' {
                last_space = Some(end);
            }
            used += cells;
            end += 1;
        }
        if end < chars.len() {
            // Prefer the word boundary nearest the end. The overflowing
            // character itself may be the space: break before it, so the next
            // row starts with it and no character is lost or duplicated.
            let break_at = if chars[end] == ' ' {
                Some(end)
            } else {
                last_space
                    .filter(|space| *space > start)
                    .map(|space| space + 1)
            };
            if let Some(at) = break_at {
                if at > start {
                    end = at;
                }
            }
        }
        rows.push((start, end - start));
        start = end;
    }
    if rows.is_empty() {
        rows.push((0, 0));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rows_preserve(layout: &ComposerLayout, buffer: &TextBuffer) {
        let lines = buffer.lines();
        for (line, text) in lines.iter().enumerate() {
            let joined: String = layout
                .rows
                .iter()
                .filter(|row| row.line == line)
                .map(|row| row.text.as_str())
                .collect();
            assert_eq!(&joined, text, "line {line} is preserved exactly");
        }
    }

    #[test]
    fn soft_wrap_partitions_every_line_without_inserting_newlines() {
        let cases = [
            "alpha beta gamma delta epsilon",
            "supercalifragilisticexpialidocious",
            "  indented\n\nempty lines\n\ttabbed\ttext",
            "日本語のテキストと😀emojiとe\u{301}combining",
        ];
        for text in cases {
            let buffer = TextBuffer::with_text(text);
            for width in [1, 2, 3, 5, 8, 13, 40, 80] {
                let layout = buffer.visual_layout(width, 8);
                assert_rows_preserve(&layout, &buffer);
                // The buffer itself never gained a newline from wrapping.
                assert_eq!(buffer.text(), text, "width {width}");
            }
        }
    }

    #[test]
    fn cursor_maps_across_wrapped_rows_and_stays_visible() {
        let mut buffer = TextBuffer::with_text("one two three four five six");
        // Move to the very start and step forward through every char.
        buffer.draft_start();
        for expected in 0..=buffer.len() {
            let layout = buffer.visual_layout(7, 2);
            assert!(layout.cursor_row >= layout.start_row, "{layout:?}");
            assert!(
                layout.cursor_row < layout.start_row + layout.visible_rows,
                "the cursor row is visible: {layout:?}"
            );
            if expected < buffer.len() {
                buffer.move_right();
            }
        }
        // The end of the text is on a later row than the start.
        buffer.draft_end();
        let end = buffer.visual_layout(7, 8);
        buffer.draft_start();
        let start = buffer.visual_layout(7, 8);
        assert!(end.cursor_row > start.cursor_row);
    }

    #[test]
    fn visual_height_is_bounded_and_scrolls_to_the_cursor() {
        let text = (0..30)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let buffer = TextBuffer::with_text(&text);
        let layout = buffer.visual_layout(40, 8);
        assert_eq!(layout.visible_rows, 8);
        assert_eq!(layout.rows.len(), 30);
        assert_eq!(layout.start_row, 22, "the last row is visible");
        assert_eq!(layout.cursor_row, 29);
    }

    #[test]
    fn mouse_columns_round_trip_through_the_shared_layout() {
        let buffer = TextBuffer::with_text("日本語 text and 😀 emoji");
        let layout = buffer.visual_layout(8, 8);
        for (row_index, row) in layout.rows.iter().enumerate() {
            let mut column = 0usize;
            for offset in 0..row.chars {
                let index = buffer.index_at_visual(&layout, row_index, column);
                let expected = buffer.line_base(row.line) + row.start + offset;
                assert_eq!(index, expected, "row {row_index} offset {offset}");
                let character = row.text.chars().nth(offset).unwrap();
                column += char_cells(character, column);
            }
        }
    }

    #[test]
    fn tabs_expand_to_the_next_stop_for_layout_but_stay_one_char() {
        let buffer = TextBuffer::with_text("a\tb");
        let layout = buffer.visual_layout(8, 8);
        assert_eq!(buffer.text(), "a\tb");
        assert_eq!(layout.rows[0].text, "a\tb");
        // 'a' is one cell, the tab fills to column 4, 'b' follows.
        assert_eq!(layout.rows.len(), 1);
        assert_eq!(layout.cursor_column, 5);
    }

    #[test]
    fn insert_and_cursor_movement() {
        let mut buffer = TextBuffer::new();
        buffer.insert("ac");
        buffer.move_left();
        buffer.insert("b");
        assert_eq!(buffer.text(), "abc");
        assert_eq!(buffer.cursor(), 2);
    }

    #[test]
    fn backspace_and_delete_respect_the_cursor() {
        let mut buffer = TextBuffer::with_text("abc");
        buffer.backspace();
        assert_eq!(buffer.text(), "ab");
        buffer.home();
        buffer.delete();
        assert_eq!(buffer.text(), "b");
        buffer.backspace();
        assert_eq!(buffer.text(), "b", "backspace at start is a no-op");
        buffer.end();
        buffer.delete();
        assert_eq!(buffer.text(), "b", "delete at end is a no-op");
    }

    #[test]
    fn multiline_paste_is_normalized() {
        let mut buffer = TextBuffer::new();
        buffer.insert("line one\r\nline two\rline three\x07");
        assert_eq!(buffer.text(), "line one\nline two\nline three");
        assert_eq!(buffer.lines().len(), 3);
    }

    #[test]
    fn vertical_movement_keeps_the_column() {
        let mut buffer = TextBuffer::with_text("abcdef\nxy\nabcdef");
        buffer.end(); // end of third line
        buffer.move_up();
        let (line, column) = buffer.cursor_position();
        assert_eq!((line, column), (1, 2), "clamped to the short line");
        buffer.move_up();
        let (line, column) = buffer.cursor_position();
        assert_eq!((line, column), (0, 2));
    }

    #[test]
    fn home_and_end_are_line_local() {
        let mut buffer = TextBuffer::with_text("one\ntwo\nthree");
        buffer.move_up(); // from end of "three" to end of "two".. clamp
        buffer.home();
        assert_eq!(buffer.cursor_position(), (1, 0));
        buffer.end();
        assert_eq!(buffer.cursor_position(), (1, 3));
    }

    #[test]
    fn clear_resets_everything() {
        let mut buffer = TextBuffer::with_text("text");
        buffer.clear();
        assert!(buffer.is_empty());
        assert_eq!(buffer.cursor(), 0);
        assert_eq!(buffer.lines(), vec![String::new()]);
        assert!(!buffer.can_undo());
    }

    #[test]
    fn unicode_cursor_moves_by_characters() {
        let mut buffer = TextBuffer::with_text("aé日🎉b");
        buffer.draft_end();
        buffer.move_left();
        buffer.move_left();
        assert_eq!(buffer.cursor(), 3, "🎉 and 日 each count as one");
        buffer.backspace();
        assert_eq!(buffer.text(), "aé🎉b");
    }

    #[test]
    fn selection_is_ordered_and_replaceable() {
        let mut buffer = TextBuffer::with_text("hello world");
        buffer.draft_end();
        for _ in 0..5 {
            buffer.extend_left();
        }
        assert_eq!(buffer.selected_text().as_deref(), Some("world"));
        buffer.insert("there");
        assert_eq!(buffer.text(), "hello there");
        assert!(!buffer.has_selection());
    }

    #[test]
    fn shift_selection_collapses_when_returning_to_the_anchor() {
        let mut buffer = TextBuffer::with_text("abc");
        buffer.set_cursor(1, false);
        buffer.extend_right();
        assert_eq!(buffer.selection(), Some((1, 2)));
        buffer.extend_left();
        assert_eq!(buffer.selection(), None);
    }

    #[test]
    fn word_navigation_and_deletion() {
        let mut buffer = TextBuffer::with_text("alpha beta_gamma  delta");
        buffer.draft_end();
        buffer.move_word_left();
        assert_eq!(buffer.cursor(), 18);
        buffer.move_word_left();
        assert_eq!(buffer.cursor(), 6);
        buffer.delete_word_forward();
        assert_eq!(buffer.text(), "alpha   delta");
        buffer.draft_end();
        buffer.delete_word_back();
        assert_eq!(buffer.text(), "alpha   ");
    }

    #[test]
    fn undo_redo_round_trips_and_coalesces_typing() {
        let mut buffer = TextBuffer::new();
        buffer.insert("a");
        buffer.insert("b");
        buffer.insert("c");
        assert_eq!(buffer.text(), "abc");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "", "consecutive typing is one undo step");
        assert!(buffer.redo());
        assert_eq!(buffer.text(), "abc");
        buffer.backspace();
        assert_eq!(buffer.text(), "ab");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "abc");
    }

    #[test]
    fn undo_restores_selection_and_cursor() {
        let mut buffer = TextBuffer::with_text("hello");
        buffer.select_all();
        buffer.delete();
        assert!(buffer.is_empty());
        buffer.undo();
        assert_eq!(buffer.text(), "hello");
        assert_eq!(buffer.selection(), Some((0, 5)));
    }

    #[test]
    fn undo_history_is_bounded() {
        let mut buffer = TextBuffer::new();
        for _ in 0..(MAX_UNDO + 50) {
            buffer.insert("x");
            buffer.move_left();
            buffer.move_right();
        }
        assert!(buffer.undo.len() <= MAX_UNDO);
    }

    #[test]
    fn index_at_maps_lines_and_columns() {
        let buffer = TextBuffer::with_text("one\ntwo\nthree");
        assert_eq!(buffer.index_at(0, 0), 0);
        assert_eq!(buffer.index_at(1, 2), 6);
        assert_eq!(buffer.index_at(2, 99), 13);
        assert_eq!(buffer.index_at(9, 0), 13);
    }

    #[test]
    fn double_click_selects_the_word() {
        let mut buffer = TextBuffer::with_text("alpha beta_gamma");
        buffer.select_word_at(8);
        assert_eq!(buffer.selected_text().as_deref(), Some("beta_gamma"));
        buffer.select_word_at(2);
        assert_eq!(buffer.selected_text().as_deref(), Some("alpha"));
    }

    #[test]
    fn set_cursor_clamps_and_can_extend() {
        let mut buffer = TextBuffer::with_text("abcdef");
        buffer.set_cursor(2, false);
        assert_eq!(buffer.cursor(), 2);
        buffer.set_cursor(99, false);
        assert_eq!(buffer.cursor(), 6);
        buffer.set_cursor(3, true);
        assert_eq!(buffer.selection(), Some((3, 6)));
    }

    #[test]
    fn wrapping_preserves_every_character() {
        for (text, width) in [
            ("", 4),
            ("short", 80),
            ("exactly-8", 8),
            ("a much longer line than the width allows", 7),
            ("日本語のテキスト", 4),
            ("e\u{301}moji 😀 and combining marks", 3),
            ("\tindented\ttabs", 5),
        ] {
            let chunks = wrap_cells(text, width);
            assert_eq!(chunks.concat(), text, "{text:?} at {width}");
            for chunk in &chunks {
                let cells: usize = chunk
                    .chars()
                    .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(1))
                    .sum();
                assert!(cells <= width.max(1), "{chunk:?} exceeds {width} cells");
            }
        }
        assert_eq!(wrap_cells("abcdef", 0), vec![String::from("abcdef")]);
    }

    #[test]
    fn wrapping_counts_wide_characters_as_two_cells() {
        assert_eq!(wrap_cells("日本語", 4), vec!["日本", "語"]);
        assert_eq!(wrap_cells("日本語", 2), vec!["日", "本", "語"]);
    }
}
