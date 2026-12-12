//! Clipboard access behind a small interface.
//!
//! Terminals also deliver their own paste events; this is for explicit
//! Ctrl+V / Ctrl+C and for copying code blocks. Unavailable clipboards fail
//! gracefully with a message, never a panic.

use std::fmt;

pub trait Clipboard {
    fn get_text(&mut self) -> Result<String, String>;
    fn set_text(&mut self, text: &str) -> Result<(), String>;
}

/// System clipboard through `arboard`. Construction is lazy: a headless or
/// locked session fails on first use, not at startup.
pub struct SystemClipboard {
    inner: Option<arboard::Clipboard>,
}

impl SystemClipboard {
    pub fn new() -> Self {
        Self { inner: None }
    }

    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard, String> {
        if self.inner.is_none() {
            self.inner = Some(arboard::Clipboard::new().map_err(|error| {
                format!(
                    "clipboard unavailable: {}",
                    short_reason(&error.to_string())
                )
            })?);
        }
        self.inner
            .as_mut()
            .ok_or_else(|| String::from("clipboard unavailable"))
    }
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

/// Error text is bounded and never contains clipboard content.
fn short_reason(reason: &str) -> String {
    reason.chars().take(80).collect()
}

impl Clipboard for SystemClipboard {
    fn get_text(&mut self) -> Result<String, String> {
        self.clipboard()?
            .get_text()
            .map_err(|error| format!("paste failed: {}", short_reason(&error.to_string())))
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        self.clipboard()?
            .set_text(text.to_string())
            .map_err(|error| format!("copy failed: {}", short_reason(&error.to_string())))
    }
}

/// Scripted clipboard for tests, including failure modes.
#[derive(Debug, Default)]
pub struct FakeClipboard {
    pub text: Option<String>,
    pub fail_get: bool,
    pub fail_set: bool,
    pub writes: Vec<String>,
}

impl FakeClipboard {
    pub fn with(text: &str) -> Self {
        Self {
            text: Some(text.to_string()),
            ..Self::default()
        }
    }

    pub fn failing() -> Self {
        Self {
            fail_get: true,
            fail_set: true,
            ..Self::default()
        }
    }
}

impl Clipboard for FakeClipboard {
    fn get_text(&mut self) -> Result<String, String> {
        if self.fail_get {
            return Err(String::from("clipboard unavailable"));
        }
        self.text
            .clone()
            .ok_or_else(|| String::from("clipboard is empty"))
    }

    fn set_text(&mut self, text: &str) -> Result<(), String> {
        if self.fail_set {
            return Err(String::from("clipboard unavailable"));
        }
        self.text = Some(text.to_string());
        self.writes.push(text.to_string());
        Ok(())
    }
}

impl fmt::Debug for SystemClipboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemClipboard")
            .field("initialized", &self.inner.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_round_trips_and_records_writes() {
        let mut clipboard = FakeClipboard::with("initial");
        assert_eq!(clipboard.get_text().unwrap(), "initial");
        clipboard.set_text("copied").unwrap();
        assert_eq!(clipboard.get_text().unwrap(), "copied");
        assert_eq!(clipboard.writes, vec![String::from("copied")]);
    }

    #[test]
    fn failures_are_graceful_messages() {
        let mut clipboard = FakeClipboard::failing();
        assert!(clipboard.get_text().unwrap_err().contains("unavailable"));
        assert!(clipboard.set_text("x").unwrap_err().contains("unavailable"));
    }

    #[test]
    fn empty_clipboard_is_reported_not_panicked() {
        let mut clipboard = FakeClipboard::default();
        assert!(clipboard.get_text().unwrap_err().contains("empty"));
    }

    #[test]
    fn multibyte_and_multiline_text_round_trips_exactly() {
        let text = "line one\n日本語\n  indented\r\n🎉";
        let mut clipboard = FakeClipboard::default();
        clipboard.set_text(text).unwrap();
        assert_eq!(clipboard.get_text().unwrap(), text);
    }
}
