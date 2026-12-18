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

    /// Local conversation database.
    pub fn history_db(&self) -> PathBuf {
        self.data_dir.join("history.db")
    }
}

/// Stable identity of a workspace directory.
///
/// The human-readable name is the final folder name; identity is the
/// normalized workspace root, so two unrelated projects that happen to share
/// a name can never share history. Symlinks and junctions resolve through
/// canonicalization, and on Windows paths are compared case-insensitively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectIdentity {
    /// Human-readable project name (final folder name).
    pub name: String,
    /// Normalized absolute workspace root.
    pub root: String,
    /// Persistent identifier: a digest of the normalized root.
    pub id: String,
}

/// Normalize a workspace path for identity comparison.
///
/// - Resolves symlinks, junctions and `..` through the filesystem when the
///   path exists (falling back to lexical cleanup when it does not).
/// - Strips the Windows `\\?\` verbatim prefix.
/// - Uses `/` separators and, on Windows, lowercase (NTFS is case-insensitive).
pub fn normalize_workspace_root(path: &std::path::Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let canonical = resolve_existing_prefix(&absolute);
    let mut text = canonical.to_string_lossy().into_owned();
    for prefix in ["\\\\?\\UNC\\", "\\\\?\\"] {
        if let Some(stripped) = text.strip_prefix(prefix) {
            text = if prefix.ends_with("UNC\\") {
                format!("//{}", stripped)
            } else {
                stripped.to_string()
            };
            break;
        }
    }
    let text = text.replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Resolve `.` and `..` without touching the filesystem. Used when the path
/// (or one of its components) does not exist yet.
fn lexical_normalize(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(component.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Canonicalize the longest existing prefix and re-append the rest.
///
/// A path that does not exist yet must still resolve to the same identity as
/// it will once created - and on macOS `/var` is a symlink to `/private/var`,
/// so returning the raw path would give one directory two identities.
fn resolve_existing_prefix(path: &std::path::Path) -> std::path::PathBuf {
    let normalized = lexical_normalize(path);
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut current = normalized.clone();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut result = canonical;
            for component in suffix.iter().rev() {
                result.push(component);
            }
            return result;
        }
        match current.file_name() {
            Some(name) => {
                suffix.push(name.to_os_string());
                current.pop();
            }
            None => return normalized,
        }
    }
}

/// Identity for a workspace directory. For a Git worktree, the checkout root
/// is used (each worktree is its own workspace, so history is never shared
/// implicitly between different checkouts).
pub fn project_identity(path: &std::path::Path) -> ProjectIdentity {
    let root_path = git_toplevel(path).unwrap_or_else(|| path.to_path_buf());
    let root = normalize_workspace_root(&root_path);
    let name = root_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("project"));
    let id = format!("p-{}", &crate::sha256::sha256_hex(root.as_bytes())[..16]);
    ProjectIdentity { name, root, id }
}

/// Git checkout root for `path`, if any (a local read of `git`).
pub(crate) fn git_toplevel(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(trimmed))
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
            notes: "Untested architecture; no release artifact is built",
        },
        SupportRow {
            target: "Linux ARM64",
            cli: SupportLevel::Pending,
            desktop: SupportLevel::Pending,
            credential_store: "Secret Service or session-only",
            notes: "Untested architecture; no release artifact is built",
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
    fn same_named_projects_in_different_directories_have_different_identities() {
        let base = std::env::temp_dir().join(format!("recall-identity-{}", std::process::id()));
        let first = base.join("one/myapp");
        let second = base.join("two/myapp");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let a = project_identity(&first);
        let b = project_identity(&second);
        assert_eq!(a.name, "myapp");
        assert_eq!(b.name, "myapp");
        assert_ne!(a.id, b.id, "identity is the root, not the name");
        assert_ne!(a.root, b.root);
        // The same directory always yields the same identity.
        assert_eq!(a, project_identity(&first));
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn trailing_separators_and_dot_segments_normalize_away() {
        let base = std::env::temp_dir().join(format!("recall-normalize-{}", std::process::id()));
        let dir = base.join("proj");
        std::fs::create_dir_all(&dir).unwrap();
        let plain = normalize_workspace_root(&dir);
        let dotted = normalize_workspace_root(&dir.join("sub").join(".."));
        assert_eq!(plain, dotted);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn identity_never_contains_a_trailing_separator_or_backslash() {
        let identity = project_identity(&std::env::temp_dir());
        assert!(!identity.root.ends_with('/'));
        assert!(!identity.root.contains('\\'));
        assert!(identity.id.starts_with("p-"));
        assert_eq!(identity.id.len(), 18);
    }

    #[test]
    fn missing_directories_still_get_a_stable_identity() {
        let ghost = std::env::temp_dir().join("recall-ghost-does-not-exist");
        let first = project_identity(&ghost);
        let second = project_identity(&ghost);
        assert_eq!(first.id, second.id);
    }

    #[test]
    fn lexical_fallback_cleans_dot_segments_without_the_filesystem() {
        let path = std::path::Path::new("does-not-exist")
            .join("sub")
            .join("..")
            .join("file.txt");
        assert_eq!(
            lexical_normalize(&path),
            std::path::PathBuf::from("does-not-exist").join("file.txt")
        );
    }

    #[test]
    fn the_support_matrix_never_advertises_an_untested_architecture() {
        let rows = support_matrix();
        for row in &rows {
            if row.target.contains("ARM64") {
                assert_eq!(
                    row.cli,
                    SupportLevel::Pending,
                    "{} has no release artifact",
                    row.target
                );
                assert!(
                    row.notes.contains("no release artifact"),
                    "{} must say why",
                    row.target
                );
            } else {
                assert_eq!(row.cli, SupportLevel::CiTested, "{}", row.target);
            }
        }
        assert_eq!(rows.len(), 5);
    }

    #[test]
    fn missing_children_keep_the_canonical_parent_prefix() {
        // On macOS the temp dir is under /var, a symlink to /private/var. A
        // missing child must still start from the canonical parent.
        let base = std::env::temp_dir().join(format!("recall-prefix-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let existing = normalize_workspace_root(&base);
        let missing = normalize_workspace_root(&base.join("ghost").join("..").join("missing"));
        assert!(
            missing.starts_with(&existing),
            "existing {existing:?}, missing {missing:?}"
        );
        assert!(missing.ends_with("/missing"));
        std::fs::remove_dir_all(&base).ok();
    }
}
