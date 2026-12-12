//! A small multiline text buffer with a cursor.
//!
//! Pure and testable: the composer state lives here, not in a widget, so the
//! reducer can edit it and the renderer only reads it.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextBuffer {
    chars: Vec<char>,
    cursor: usize,
}

impl TextBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_text(text: &str) -> Self {
        let mut buffer = Self::new();
        buffer.insert(text);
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

    /// Insert text at the cursor. `\r\n` and `\r` are normalized to `\n`;
    /// other control characters are dropped.
    pub fn insert(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for character in normalized.chars().filter(|c| !c.is_control() || *c == '\n') {
            self.chars.insert(self.cursor, character);
            self.cursor += 1;
        }
    }

    pub fn newline(&mut self) {
        self.insert("\n");
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.chars.remove(self.cursor - 1);
            self.cursor -= 1;
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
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

    /// Cursor is on the first line.
    pub fn at_first_line(&self) -> bool {
        self.line_start() == 0
    }

    /// Cursor is on the last line.
    pub fn at_last_line(&self) -> bool {
        self.line_end() == self.chars.len()
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// Move one visual line up, keeping the column where possible.
    pub fn move_up(&mut self) {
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
    }

    /// Move one visual line down, keeping the column where possible.
    pub fn move_down(&mut self) {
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
    }

    pub fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
    }

    /// Lines of the buffer for rendering.
    pub fn lines(&self) -> Vec<String> {
        self.text().split('\n').map(str::to_string).collect()
    }

    /// Cursor position as (line, column) in characters.
    pub fn cursor_position(&self) -> (usize, usize) {
        let text = self.text();
        let before = &text[..self.cursor];
        let line = before.chars().filter(|c| *c == '\n').count();
        let column = before.chars().rev().take_while(|c| *c != '\n').count();
        (line, column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
