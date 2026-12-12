//! Platform paths and conventions.
//!
//! One engine, three operating systems. Directories follow each platform's
//! convention and can be overridden for tests and portable installs. No path
//! separator, home directory or shell is hardcoded.

use std::path::PathBuf;

/// Where Recall keeps configuration and durable data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

/// Operating system family used for path conventions. Injectable so each
/// convention is testable from any host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    MacOs,
    Unix,
}

impl TargetOs {
    /// The host this binary was compiled for.
    pub fn current() -> Self {
        if cfg!(windows) {
            TargetOs::Windows
        } else if cfg!(target_os = "macos") {
            TargetOs::MacOs
        } else {
            TargetOs::Unix
        }
    }
}

impl PlatformPaths {
    /// Resolve from the real environment.
    pub fn resolve() -> Self {
        Self::from_env(|name| std::env::var(name).ok())
    }

    /// Resolve from an injectable environment (tests pass a map).
    ///
    /// Overrides: `RECALL_CONFIG_DIR`, `RECALL_DATA_DIR`.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        Self::from_env_os(get, TargetOs::current())
    }

    /// Resolve for a specific OS family.
    ///
    /// Windows: `%APPDATA%\Recall`, `%LOCALAPPDATA%\Recall`.
    /// macOS: `~/Library/Application Support/Recall`.
    /// Linux and other Unix: `$XDG_CONFIG_HOME` or `~/.config`,
    /// `$XDG_DATA_HOME` or `~/.local/share`.
    pub fn from_env_os(get: impl Fn(&str) -> Option<String>, os: TargetOs) -> Self {
        let home = get("HOME").or_else(|| get("USERPROFILE"));
        let base = |name: &str| home.as_ref().map(|home| PathBuf::from(home).join(name));
        let macos_dir = || base("Library/Application Support/Recall");

        let config_dir = get("RECALL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| match os {
                TargetOs::Windows => get("APPDATA").map(|dir| PathBuf::from(dir).join("Recall")),
                TargetOs::MacOs => macos_dir(),
                TargetOs::Unix => get("XDG_CONFIG_HOME")
                    .map(|dir| PathBuf::from(dir).join("recall"))
                    .or_else(|| base(".config/recall")),
            });

        let data_dir = get("RECALL_DATA_DIR")
            .map(PathBuf::from)
            .or_else(|| match os {
                TargetOs::Windows => {
                    get("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Recall"))
                }
                TargetOs::MacOs => macos_dir(),
                TargetOs::Unix => get("XDG_DATA_HOME")
                    .map(|dir| PathBuf::from(dir).join("recall"))
                    .or_else(|| base(".local/share/recall")),
            });

        Self {
            config_dir: config_dir.unwrap_or_else(|| PathBuf::from("recall-config")),
            data_dir: data_dir.unwrap_or_else(|| PathBuf::from("recall-data")),
        }
    }

    /// Directory for session exports and run records.
    pub fn runs_dir(&self) -> PathBuf {
        self.data_dir.join("runs")
    }
}

/// What this build supports. Declared honestly per capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupportLevel {
    Released,
    ManuallyVerified,
    CiTested,
    BuildOnly,
    Pending,
}

impl SupportLevel {
    pub fn label(self) -> &'static str {
        match self {
            SupportLevel::Released => "released",
            SupportLevel::ManuallyVerified => "manually verified",
            SupportLevel::CiTested => "CI-tested",
            SupportLevel::BuildOnly => "build-only",
            SupportLevel::Pending => "pending",
        }
    }
}

/// One row of the support matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportRow {
    pub target: &'static str,
    pub cli: SupportLevel,
    pub desktop: SupportLevel,
    pub credential_store: &'static str,
    pub notes: &'static str,
}

/// Current support matrix. Updated in the same PR as the evidence.
pub fn support_matrix() -> Vec<SupportRow> {
    vec![
        SupportRow {
            target: "Windows x64",
            cli: SupportLevel::CiTested,
            desktop: SupportLevel::Pending,
            credential_store: "Windows Credential Manager",
            notes: "Primary development platform; not yet manually verified on a clean machine",
        },
        SupportRow {
            target: "macOS (Apple Silicon / Intel)",
            cli: SupportLevel::CiTested,
            desktop: SupportLevel::Pending,
            credential_store: "Keychain",
            notes: "CI build and test only; no manual run yet",
        },
        SupportRow {
            target: "Linux x64",
            cli: SupportLevel::CiTested,
            desktop: SupportLevel::Pending,
            credential_store: "Secret Service or session-only",
            notes: "CI build and test; headless sessions fall back to session-only credentials",
        },
        SupportRow {
            target: "Windows ARM64",
            cli: SupportLevel::Pending,
            desktop: SupportLevel::Pending,
            credential_store: "Windows Credential Manager",
            notes: "Untested architecture",
        },
        SupportRow {
            target: "Linux ARM64",
            cli: SupportLevel::Pending,
            desktop: SupportLevel::Pending,
            credential_store: "Secret Service or session-only",
            notes: "Untested architecture",
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn windows_uses_appdata_and_localappdata() {
        let paths = PlatformPaths::from_env_os(
            env(&[
                ("APPDATA", r"C:\Users\dev\AppData\Roaming"),
                ("LOCALAPPDATA", r"C:\Users\dev\AppData\Local"),
            ]),
            TargetOs::Windows,
        );
        // Build the expected values with `join` so the assertion is
        // separator-independent and passes on every host.
        assert_eq!(
            paths.config_dir,
            PathBuf::from(r"C:\Users\dev\AppData\Roaming").join("Recall")
        );
        assert_eq!(
            paths.data_dir,
            PathBuf::from(r"C:\Users\dev\AppData\Local").join("Recall")
        );
    }

    #[test]
    fn macos_uses_application_support() {
        let paths = PlatformPaths::from_env_os(env(&[("HOME", "/Users/dev")]), TargetOs::MacOs);
        assert_eq!(
            paths.config_dir,
            PathBuf::from("/Users/dev/Library/Application Support/Recall")
        );
        assert_eq!(paths.data_dir, paths.config_dir);
    }
    #[test]
    fn linux_respects_xdg_and_falls_back_to_home() {
        let xdg = PlatformPaths::from_env_os(
            env(&[
                ("HOME", "/home/dev"),
                ("XDG_CONFIG_HOME", "/home/dev/.cfg"),
                ("XDG_DATA_HOME", "/home/dev/.data"),
            ]),
            TargetOs::Unix,
        );
        assert_eq!(xdg.config_dir, PathBuf::from("/home/dev/.cfg/recall"));
        assert_eq!(xdg.data_dir, PathBuf::from("/home/dev/.data/recall"));

        let plain = PlatformPaths::from_env_os(env(&[("HOME", "/home/dev")]), TargetOs::Unix);
        assert_eq!(plain.config_dir, PathBuf::from("/home/dev/.config/recall"));
        assert_eq!(
            plain.data_dir,
            PathBuf::from("/home/dev/.local/share/recall")
        );
    }

    #[test]
    fn overrides_win_and_unicode_paths_survive() {
        let paths = PlatformPaths::from_env(env(&[
            ("APPDATA", r"C:\Users\dev\AppData\Roaming"),
            ("RECALL_CONFIG_DIR", r"D:\Portable Recall\config"),
            ("RECALL_DATA_DIR", "D:/データ/recall"),
        ]));
        assert_eq!(
            paths.config_dir,
            PathBuf::from(r"D:\Portable Recall\config")
        );
        assert_eq!(paths.data_dir, PathBuf::from("D:/データ/recall"));
    }

    #[test]
    fn missing_environment_still_yields_relative_paths() {
        let paths = PlatformPaths::from_env(env(&[]));
        assert!(!paths.config_dir.as_os_str().is_empty());
        assert!(!paths.data_dir.as_os_str().is_empty());
    }

    #[test]
    fn support_matrix_is_honest_about_pending_targets() {
        let matrix = support_matrix();
        assert!(matrix
            .iter()
            .all(|row| row.desktop == SupportLevel::Pending));
        assert!(matrix.iter().any(|row| row.cli == SupportLevel::CiTested));
        assert!(matrix.iter().any(|row| row.cli == SupportLevel::Pending));
    }
}
