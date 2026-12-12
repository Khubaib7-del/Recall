//! Terminal lifecycle: enter the alternate screen and always restore it.
//!
//! Restoration runs on normal exit, on early return and on panic (through a
//! panic hook installed when the terminal is entered). The guard takes an
//! injectable restore closure so the drop behavior is unit-testable without a
//! real terminal.

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::Terminal;
use std::io::{self, Stdout};

/// Runs one restore action exactly once, on drop.
pub struct RestoreGuard {
    restore: Option<Box<dyn FnMut() + Send>>,
}

impl RestoreGuard {
    pub fn new(restore: impl FnMut() + Send + 'static) -> Self {
        Self {
            restore: Some(Box::new(restore)),
        }
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        if let Some(mut restore) = self.restore.take() {
            restore();
        }
    }
}

/// Best-effort terminal restoration. Ignored errors are intentional: this
/// also runs while a panic unwinds.
pub fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste,
        Show
    );
}

/// Enter the alternate screen with raw mode, mouse and bracketed paste.
///
/// The returned guard restores the terminal when dropped, and a panic hook
/// restores it before the panic message is printed.
pub fn enter_terminal() -> io::Result<(RestoreGuard, Terminal<CrosstermBackend<Stdout>>)> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let guard = RestoreGuard::new(restore_terminal);
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous_hook(info);
    }));
    let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    Ok((guard, terminal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn restore_runs_once_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&flag);
        let guard = RestoreGuard::new(move || seen.store(true, Ordering::SeqCst));
        assert!(!flag.load(Ordering::SeqCst));
        drop(guard);
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn restore_runs_during_unwind() {
        let flag = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&flag);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = RestoreGuard::new(move || seen.store(true, Ordering::SeqCst));
            panic!("simulated failure inside the terminal");
        }));
        assert!(result.is_err());
        assert!(flag.load(Ordering::SeqCst), "guard restored during unwind");
    }
}
