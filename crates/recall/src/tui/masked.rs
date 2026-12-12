//! A secret text buffer that can be edited but never printed.
//!
//! The API key is held as characters with a cursor. `Debug` prints only the
//! length, and rendering uses [`MaskedInput::mask`], so the value can never
//! reach a terminal buffer, a log line or a panic message through this type.

#[derive(Clone, PartialEq, Eq)]
pub struct MaskedInput {
    chars: Vec<char>,
    cursor: usize,
}

impl MaskedInput {
    pub fn new() -> Self {
        Self {
            chars: Vec::new(),
            cursor: 0,
        }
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

    /// Insert text at the cursor (typing or paste). Control characters are
    /// dropped so a pasted newline cannot break the layout or the value.
    pub fn insert(&mut self, text: &str) {
        for character in text.chars().filter(|c| !c.is_control()) {
            self.chars.insert(self.cursor, character);
            self.cursor += 1;
        }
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

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.chars.len();
    }

    /// The mask for rendering: one bullet per character, never the value.
    pub fn mask(&self) -> String {
        "•".repeat(self.chars.len())
    }

    /// Explicit access for the one place that submits a credential.
    pub fn expose(&self) -> String {
        self.chars.iter().collect()
    }

    /// Overwrite the contents with zeros and clear them.
    pub fn clear(&mut self) {
        self.chars.fill('\0');
        self.chars.clear();
        self.cursor = 0;
    }
}

impl Default for MaskedInput {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for MaskedInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "MaskedInput {{ <redacted>, {} chars }}",
            self.chars.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENTINEL: &str = "sentinel-secret-9f2a";

    #[test]
    fn typing_builds_the_value_and_moves_the_cursor() {
        let mut input = MaskedInput::new();
        input.insert("abc");
        assert_eq!(input.len(), 3);
        assert_eq!(input.cursor(), 3);
        assert_eq!(input.expose(), "abc");
    }

    #[test]
    fn editing_at_the_cursor_is_exact() {
        let mut input = MaskedInput::new();
        input.insert("ac");
        input.move_left();
        input.insert("b");
        assert_eq!(input.expose(), "abc");
        input.backspace();
        assert_eq!(input.expose(), "ac");
        input.delete();
        assert_eq!(input.expose(), "a");
    }

    #[test]
    fn paste_drops_control_characters() {
        let mut input = MaskedInput::new();
        input.insert("key-one\r\nkey-two");
        assert_eq!(input.expose(), "key-onekey-two");
    }

    #[test]
    fn debug_and_mask_never_contain_the_value() {
        let mut input = MaskedInput::new();
        input.insert(SENTINEL);
        let debug = format!("{input:?}");
        assert!(!debug.contains(SENTINEL));
        assert!(debug.contains(&format!("{} chars", SENTINEL.chars().count())));
        let mask = input.mask();
        assert!(!mask.contains(SENTINEL));
        assert_eq!(mask.chars().count(), SENTINEL.chars().count());
        assert!(mask.chars().all(|c| c == '•'));
    }

    #[test]
    fn clear_wipes_the_buffer() {
        let mut input = MaskedInput::new();
        input.insert(SENTINEL);
        input.clear();
        assert!(input.is_empty());
        assert_eq!(input.expose(), "");
        assert_eq!(input.mask(), "");
    }
}
