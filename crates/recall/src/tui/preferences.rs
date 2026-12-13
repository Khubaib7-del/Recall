//! Local preferences, persisted as simple `key=value` text.
//!
//! Precedence is explicit and documented: an environment override wins, then
//! the saved file, then the default. Nothing here is sent anywhere.

use crate::session_store::HistoryMode;
use std::path::{Path, PathBuf};

/// Where the interactive workspace starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupPreference {
    /// The workspace home screen (default).
    Home,
    /// Straight into the current directory.
    CurrentDirectory,
    /// The most recently used project.
    PreviousWorkspace,
}

impl StartupPreference {
    pub fn label(self) -> &'static str {
        match self {
            StartupPreference::Home => "workspace home",
            StartupPreference::CurrentDirectory => "current directory",
            StartupPreference::PreviousWorkspace => "previous workspace",
        }
    }

    pub fn next(self) -> Self {
        match self {
            StartupPreference::Home => StartupPreference::CurrentDirectory,
            StartupPreference::CurrentDirectory => StartupPreference::PreviousWorkspace,
            StartupPreference::PreviousWorkspace => StartupPreference::Home,
        }
    }
}

fn parse_startup(value: &str) -> Option<StartupPreference> {
    match value.trim().to_ascii_lowercase().as_str() {
        "home" => Some(StartupPreference::Home),
        "current" | "current-directory" | "cwd" => Some(StartupPreference::CurrentDirectory),
        "previous" | "previous-workspace" | "last" => Some(StartupPreference::PreviousWorkspace),
        _ => None,
    }
}

fn env_startup() -> Option<StartupPreference> {
    std::env::var("RECALL_STARTUP")
        .ok()
        .and_then(|value| parse_startup(&value))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preferences {
    pub reduced_motion: bool,
    pub history: HistoryMode,
    pub startup: StartupPreference,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            reduced_motion: false,
            history: HistoryMode::Local,
            startup: StartupPreference::Home,
        }
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

fn parse_history(value: &str) -> Option<HistoryMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "local" | "on" | "1" | "true" => Some(HistoryMode::Local),
        "session-only" | "off" | "0" | "false" => Some(HistoryMode::SessionOnly),
        _ => None,
    }
}

fn env_reduced_motion() -> Option<bool> {
    std::env::var("RECALL_REDUCED_MOTION")
        .ok()
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn env_history() -> Option<HistoryMode> {
    std::env::var("RECALL_HISTORY")
        .ok()
        .and_then(|value| parse_history(&value))
}

impl Preferences {
    /// Saved preferences live beside the other configuration.
    pub fn path() -> PathBuf {
        crate::platform::PlatformPaths::resolve()
            .config_dir
            .join("preferences.conf")
    }

    /// Parse `key=value` lines. Unknown keys and unparsable values are
    /// ignored, so an old or hand-edited file never breaks startup.
    pub fn parse(text: &str) -> Self {
        let mut preferences = Preferences::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "reduced_motion" => {
                    if let Some(parsed) = parse_bool(value) {
                        preferences.reduced_motion = parsed;
                    }
                }
                "history" => {
                    if let Some(parsed) = parse_history(value) {
                        preferences.history = parsed;
                    }
                }
                "startup" => {
                    if let Some(parsed) = parse_startup(value) {
                        preferences.startup = parsed;
                    }
                }
                _ => {}
            }
        }
        preferences
    }

    pub fn render(&self) -> String {
        format!(
            "reduced_motion={}\nhistory={}\nstartup={}\n",
            self.reduced_motion,
            match self.history {
                HistoryMode::Local => "local",
                HistoryMode::SessionOnly => "session-only",
            },
            match self.startup {
                StartupPreference::Home => "home",
                StartupPreference::CurrentDirectory => "current",
                StartupPreference::PreviousWorkspace => "previous",
            }
        )
    }

    /// Read the file, or defaults when it is missing or unreadable.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(path, self.render()).map_err(|error| error.to_string())
    }

    /// Effective preferences: environment, then the saved file, then defaults.
    pub fn resolve() -> Self {
        let saved = Self::load(&Self::path());
        Self {
            reduced_motion: env_reduced_motion().unwrap_or(saved.reduced_motion),
            history: env_history().unwrap_or(saved.history),
            startup: env_startup().unwrap_or(saved.startup),
        }
    }

    /// Which saved values an environment variable overrides:
    /// `(history, reduced motion)`.
    pub fn env_overridden() -> (bool, bool) {
        (env_history().is_some(), env_reduced_motion().is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_text() {
        for preferences in [
            Preferences {
                reduced_motion: true,
                history: HistoryMode::SessionOnly,
                startup: StartupPreference::PreviousWorkspace,
            },
            Preferences {
                reduced_motion: false,
                history: HistoryMode::Local,
                startup: StartupPreference::Home,
            },
        ] {
            assert_eq!(Preferences::parse(&preferences.render()), preferences);
        }
    }

    #[test]
    fn unknown_or_malformed_lines_are_ignored() {
        let parsed = Preferences::parse(
            "history=session-only\ntheme=dark\nreduced_motion=maybe\nnot a pair\n",
        );
        assert_eq!(parsed.history, HistoryMode::SessionOnly);
        assert!(!parsed.reduced_motion);
    }

    #[test]
    fn missing_file_falls_back_to_defaults() {
        let path = std::env::temp_dir().join("recall-preferences-does-not-exist.conf");
        assert_eq!(Preferences::load(&path), Preferences::default());
    }

    #[test]
    fn save_then_load_round_trips_on_disk() {
        let dir = std::env::temp_dir().join(format!("recall-prefs-{}", std::process::id()));
        let path = dir.join("preferences.conf");
        let preferences = Preferences {
            reduced_motion: true,
            history: HistoryMode::SessionOnly,
            startup: StartupPreference::CurrentDirectory,
        };
        preferences.save(&path).unwrap();
        assert_eq!(Preferences::load(&path), preferences);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn aliases_are_understood() {
        assert_eq!(parse_bool("ON"), Some(true));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_history("0"), Some(HistoryMode::SessionOnly));
        assert_eq!(parse_history("true"), Some(HistoryMode::Local));
        assert_eq!(parse_history("sometimes"), None);
    }

    #[test]
    fn startup_preference_round_trips_and_cycles() {
        for startup in [
            StartupPreference::Home,
            StartupPreference::CurrentDirectory,
            StartupPreference::PreviousWorkspace,
        ] {
            let preferences = Preferences {
                startup,
                ..Preferences::default()
            };
            assert_eq!(Preferences::parse(&preferences.render()).startup, startup);
            assert_eq!(startup.next().next().next(), startup);
        }
        assert_eq!(
            parse_startup("cwd"),
            Some(StartupPreference::CurrentDirectory)
        );
        assert_eq!(
            parse_startup("last"),
            Some(StartupPreference::PreviousWorkspace)
        );
        assert_eq!(parse_startup("elsewhere"), None);
    }
}
