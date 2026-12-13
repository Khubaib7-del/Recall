//! Project workspace discovery, trust and content exclusions.
//!
//! A project workspace is the directory a session is allowed to inspect,
//! plus the stable identity used to isolate conversations. Identity is
//! reused from [`crate::platform`] - this module adds discovery and access
//! policy, not a second identity algorithm.
//!
//! Access is explicit: opening Recall inside a directory only *discovers*
//! the workspace. Project tools can touch files only after the caller is
//! granted [`ProjectAccess::Trusted`], and never in an overly broad location
//! such as a home directory, a drive root or a system directory.

use crate::platform::{self, ProjectIdentity};
use std::path::{Component, Path, PathBuf};

/// How the workspace root was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectKind {
    /// The root is a Git checkout (`git rev-parse --show-toplevel`).
    Git,
    /// An ordinary directory, with or without project files.
    Directory,
}

impl ProjectKind {
    pub fn label(self) -> &'static str {
        match self {
            ProjectKind::Git => "git",
            ProjectKind::Directory => "directory",
        }
    }
}

/// Whether the owner authorized local project inspection.
///
/// This is one of four separate authorizations and never implies another:
/// local inspection (this type), provider content sharing
/// (`agent::consent::ProviderConsent`), file modification (the per-proposal
/// review of ADR 0017) and process execution (a host-registered program of
/// ADR 0018, which is not exposed yet). Trusting a workspace authorizes
/// reading it - nothing is written and no command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectAccess {
    Untrusted,
    Trusted,
}

impl ProjectAccess {
    pub fn label(self) -> &'static str {
        match self {
            ProjectAccess::Untrusted => "not authorized",
            ProjectAccess::Trusted => "authorized",
        }
    }
}

/// A discovered or explicitly opened project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectWorkspace {
    /// Stable identity: displayed name, normalized root and digest ID.
    pub identity: ProjectIdentity,
    /// Canonical absolute root used for every filesystem operation.
    pub root: PathBuf,
    pub kind: ProjectKind,
}

/// Why a directory cannot be used as a project workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectError {
    /// The path does not exist or is not a directory.
    NotADirectory(String),
    /// The location is too broad to authorize (home, drive root, system).
    BroadLocation(String),
    /// The owner has not authorized inspection yet.
    NotAuthorized,
    /// The directory could not be opened.
    Io(String),
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectError::NotADirectory(path) => {
                write!(f, "{path:?} is not a directory")
            }
            ProjectError::BroadLocation(reason) => write!(
                f,
                "refusing to inspect this location: {reason}. Open Recall inside a project directory."
            ),
            ProjectError::NotAuthorized => write!(
                f,
                "project inspection is not authorized; trust the workspace first"
            ),
            ProjectError::Io(message) => write!(f, "{message}"),
        }
    }
}

impl ProjectWorkspace {
    /// Discover the workspace containing `from`: the Git checkout root when
    /// inside a repository, otherwise the directory itself.
    pub fn discover(from: &Path) -> Result<Self, ProjectError> {
        let absolute = if from.is_absolute() {
            from.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|dir| dir.join(from))
                .unwrap_or_else(|_| from.to_path_buf())
        };
        let canonical = std::fs::canonicalize(&absolute).map_err(|error| {
            ProjectError::NotADirectory(format!("{} ({error})", absolute.display()))
        })?;
        if !canonical.is_dir() {
            return Err(ProjectError::NotADirectory(absolute.display().to_string()));
        }
        let (root, kind) = match platform::git_toplevel(&canonical) {
            Some(git_root) => {
                let root = std::fs::canonicalize(&git_root).unwrap_or(git_root);
                (root, ProjectKind::Git)
            }
            None => (canonical, ProjectKind::Directory),
        };
        Self::from_root(root, kind)
    }

    /// Open an explicit project root. The caller named the directory, so Git
    /// discovery still applies, but broad locations stay refused.
    pub fn open(root: &Path) -> Result<Self, ProjectError> {
        Self::discover(root)
    }

    fn from_root(root: PathBuf, kind: ProjectKind) -> Result<Self, ProjectError> {
        if let Some(reason) = broad_location_reason(&root) {
            return Err(ProjectError::BroadLocation(reason.to_string()));
        }
        let identity = platform::project_identity(&root);
        Ok(Self {
            identity,
            root,
            kind,
        })
    }

    /// Human-readable project name (final directory name).
    pub fn name(&self) -> &str {
        &self.identity.name
    }

    /// Stable persistent identity (digest of the normalized root).
    pub fn id(&self) -> &str {
        &self.identity.id
    }

    /// Grant-scoped access for tools. Fails closed unless the owner trusted
    /// this workspace and the location is not overly broad.
    pub fn authorize(&self, access: ProjectAccess) -> Result<AuthorizedProject<'_>, ProjectError> {
        if access != ProjectAccess::Trusted {
            return Err(ProjectError::NotAuthorized);
        }
        if let Some(reason) = broad_location_reason(&self.root) {
            return Err(ProjectError::BroadLocation(reason.to_string()));
        }
        Ok(AuthorizedProject { workspace: self })
    }
}

/// A workspace whose inspection was explicitly authorized. Tools accept only
/// this type, so an untrusted workspace cannot reach the filesystem by
/// construction.
#[derive(Debug)]
pub struct AuthorizedProject<'a> {
    workspace: &'a ProjectWorkspace,
}

impl<'a> AuthorizedProject<'a> {
    pub fn workspace(&self) -> &'a ProjectWorkspace {
        self.workspace
    }

    pub fn root(&self) -> &'a Path {
        &self.workspace.root
    }

    pub fn id(&self) -> &'a str {
        &self.workspace.identity.id
    }

    pub fn exclusions(&self) -> ExclusionPolicy {
        ExclusionPolicy::default()
    }
}

/// A workspace validated and ready to be used by a client, with its current
/// Git branch when it has one. Opening a handle changes no process-wide state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceHandle {
    pub workspace: ProjectWorkspace,
    pub branch: Option<String>,
}

impl WorkspaceHandle {
    pub fn open(path: &Path) -> Result<Self, ProjectError> {
        let workspace = ProjectWorkspace::open(path)?;
        let branch = git_branch(&workspace.root);
        Ok(Self { workspace, branch })
    }

    pub fn root(&self) -> &Path {
        &self.workspace.root
    }

    pub fn id(&self) -> &str {
        self.workspace.id()
    }

    /// Whether two handles name the same workspace identity.
    pub fn same_workspace(&self, other: &Self) -> bool {
        self.workspace.id() == other.workspace.id()
    }
}

/// Current Git branch of a checkout; a local read of `git`, never network.
pub fn git_branch(root: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if name.is_empty() || name == "HEAD" {
        None
    } else {
        Some(name)
    }
}

/// A command-line argument that names a directory rather than a subcommand.
/// Subcommands always win; `--project` disambiguates a folder that shares a
/// subcommand's name.
pub fn looks_like_project_path(argument: &str) -> bool {
    argument == "."
        || argument == ".."
        || argument.contains('/')
        || argument.contains('\\')
        || Path::new(argument).is_dir()
}

/// A location too broad to authorize automatically.
///
/// The check is intentionally conservative: a project is a subdirectory of
/// a home or system location, never the location itself. Container
/// directories (`/tmp`, `/opt`, `/var`) are broad only exactly - projects
/// live inside them.
pub fn broad_location_reason(path: &Path) -> Option<&'static str> {
    let normalized = platform::normalize_workspace_root(path);
    // Drive or filesystem root: nothing left after the volume.
    if normalized.is_empty() || !normalized.contains('/') {
        return Some("it is a drive or filesystem root");
    }

    let home = home_directory().map(|home| platform::normalize_workspace_root(&home));
    if let Some(home) = &home {
        if &normalized == home {
            return Some("it is your home directory");
        }
    }

    let temp = platform::normalize_workspace_root(&std::env::temp_dir());
    if normalized == temp {
        return Some("it is the temporary directory root");
    }

    // Anything below these is still system territory.
    for candidate in system_roots() {
        let candidate = platform::normalize_workspace_root(&candidate);
        if candidate.is_empty() {
            continue;
        }
        if normalized == candidate || normalized.starts_with(&format!("{candidate}/")) {
            return Some("it is a system directory");
        }
    }
    // Scratch and installation containers are broad only at their root.
    for candidate in container_roots() {
        let candidate = platform::normalize_workspace_root(&candidate);
        if !candidate.is_empty() && normalized == candidate {
            return Some("it is a shared system container directory");
        }
    }
    // Direct children of the user-profile root are whole user homes.
    if let Some(users_root) = users_root() {
        let users_root = platform::normalize_workspace_root(&users_root);
        if normalized == users_root {
            return Some("it is the user-profile root");
        }
        let parent = Path::new(&normalized)
            .parent()
            .map(|parent| parent.to_string_lossy().replace('\\', "/"));
        if parent.as_deref() == Some(users_root.as_str()) {
            return Some("it is a user profile directory");
        }
    }
    None
}

fn home_directory() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn users_root() -> Option<PathBuf> {
    if cfg!(windows) {
        home_directory()
            .and_then(|home| home.parent().map(Path::to_path_buf))
            .or_else(|| {
                std::env::var_os("SystemDrive").map(|drive| PathBuf::from(drive).join("Users"))
            })
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Users"))
    } else {
        Some(PathBuf::from("/home"))
    }
}

fn system_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if cfg!(windows) {
        if let Some(windir) = std::env::var_os("WINDIR") {
            roots.push(PathBuf::from(windir));
        }
        roots.push(PathBuf::from(r"C:\Windows"));
        for variable in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
            if let Some(dir) = std::env::var_os(variable) {
                roots.push(PathBuf::from(dir));
            }
        }
    } else {
        for dir in [
            "/usr", "/etc", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/dev", "/proc", "/sys",
        ] {
            roots.push(PathBuf::from(dir));
        }
        if cfg!(target_os = "macos") {
            for dir in ["/System", "/Library", "/Applications"] {
                roots.push(PathBuf::from(dir));
            }
        }
    }
    roots
}

/// Shared containers where projects do live (`/tmp`, `/opt`, `/var`), broad
/// only at the root itself.
fn container_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        return Vec::new();
    }
    let mut roots = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/var"),
        PathBuf::from("/opt"),
        PathBuf::from("/private"),
    ];
    if !cfg!(target_os = "macos") {
        roots.retain(|root| root != Path::new("/private"));
    }
    roots
}

/// What kind of content an exclusion applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExclusionKind {
    /// Version-control internals (`.git`).
    Vcs,
    /// Build output or dependency directories.
    Generated,
    /// Credential stores, environment files and private keys.
    Sensitive,
    /// Recall's own runtime data and internal research material.
    Private,
}

impl ExclusionKind {
    pub fn label(self) -> &'static str {
        match self {
            ExclusionKind::Vcs => "version control",
            ExclusionKind::Generated => "generated",
            ExclusionKind::Sensitive => "sensitive",
            ExclusionKind::Private => "private",
        }
    }
}

/// Content the project tools never list, search or read.
///
/// Ignore files are respected separately by the walker; they are a
/// convenience, not a security boundary. This policy is the boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExclusionPolicy {
    directories: Vec<(&'static str, ExclusionKind)>,
    file_names: Vec<(&'static str, ExclusionKind)>,
    file_prefixes: Vec<(&'static str, ExclusionKind)>,
    extensions: Vec<(&'static str, ExclusionKind)>,
}

impl Default for ExclusionPolicy {
    fn default() -> Self {
        Self {
            directories: vec![
                (".git", ExclusionKind::Vcs),
                (".hg", ExclusionKind::Vcs),
                (".svn", ExclusionKind::Vcs),
                ("node_modules", ExclusionKind::Generated),
                ("target", ExclusionKind::Generated),
                ("dist", ExclusionKind::Generated),
                ("build", ExclusionKind::Generated),
                ("out", ExclusionKind::Generated),
                (".venv", ExclusionKind::Generated),
                ("venv", ExclusionKind::Generated),
                ("__pycache__", ExclusionKind::Generated),
                (".pytest_cache", ExclusionKind::Generated),
                (".mypy_cache", ExclusionKind::Generated),
                (".ruff_cache", ExclusionKind::Generated),
                (".next", ExclusionKind::Generated),
                (".nuxt", ExclusionKind::Generated),
                (".svelte-kit", ExclusionKind::Generated),
                (".cache", ExclusionKind::Generated),
                (".gradle", ExclusionKind::Generated),
                (".terraform", ExclusionKind::Generated),
                (".turbo", ExclusionKind::Generated),
                ("coverage", ExclusionKind::Generated),
                // Credential and configuration stores.
                (".ssh", ExclusionKind::Sensitive),
                (".gnupg", ExclusionKind::Sensitive),
                (".aws", ExclusionKind::Sensitive),
                (".kube", ExclusionKind::Sensitive),
                (".docker", ExclusionKind::Sensitive),
                (".password-store", ExclusionKind::Sensitive),
                // Local tooling and private planning material.
                (".opencode", ExclusionKind::Private),
                (".idea", ExclusionKind::Generated),
            ],
            file_names: vec![
                (".env", ExclusionKind::Sensitive),
                (".npmrc", ExclusionKind::Sensitive),
                (".netrc", ExclusionKind::Sensitive),
                (".pypirc", ExclusionKind::Sensitive),
                (".git-credentials", ExclusionKind::Sensitive),
                ("credentials", ExclusionKind::Sensitive),
                ("credentials.json", ExclusionKind::Sensitive),
                ("secrets.json", ExclusionKind::Sensitive),
                ("id_rsa", ExclusionKind::Sensitive),
                ("id_dsa", ExclusionKind::Sensitive),
                ("id_ecdsa", ExclusionKind::Sensitive),
                ("id_ed25519", ExclusionKind::Sensitive),
                ("history.db", ExclusionKind::Private),
                ("history.db-wal", ExclusionKind::Private),
                ("history.db-shm", ExclusionKind::Private),
                ("Savant-Build.md", ExclusionKind::Private),
                ("Recall-Start.md", ExclusionKind::Private),
                ("Recall-Stack.md", ExclusionKind::Private),
                ("Recall-Engine-Research.md", ExclusionKind::Private),
                ("Recall-Evaluation.md", ExclusionKind::Private),
                ("Recall-SubQ.md", ExclusionKind::Private),
                ("RECALL-STATUS.md", ExclusionKind::Private),
            ],
            file_prefixes: vec![
                (".env.", ExclusionKind::Sensitive),
                ("history.db", ExclusionKind::Private),
            ],
            extensions: vec![
                ("pem", ExclusionKind::Sensitive),
                ("key", ExclusionKind::Sensitive),
                ("p12", ExclusionKind::Sensitive),
                ("pfx", ExclusionKind::Sensitive),
                ("kdbx", ExclusionKind::Sensitive),
                ("jks", ExclusionKind::Sensitive),
                ("keystore", ExclusionKind::Sensitive),
            ],
        }
    }
}

impl ExclusionPolicy {
    /// The exclusion for a workspace-relative path, if any. A directory
    /// exclusion applies to everything beneath it.
    pub fn exclusion(&self, relative: &Path) -> Option<ExclusionKind> {
        let components: Vec<String> = relative
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => Some(name.to_string_lossy().to_string()),
                _ => None,
            })
            .collect();
        let (Some(_), Some(last)) = (components.first(), components.last()) else {
            return None;
        };
        // Every component can be an excluded directory.
        for component in &components[..components.len().saturating_sub(1)] {
            if let Some((_, kind)) = self
                .directories
                .iter()
                .find(|(name, _)| names_equal(name, component))
            {
                return Some(*kind);
            }
        }
        // The final component may be a directory or a file.
        if let Some((_, kind)) = self
            .directories
            .iter()
            .find(|(name, _)| names_equal(name, last))
        {
            return Some(*kind);
        }
        if let Some((_, kind)) = self
            .file_names
            .iter()
            .find(|(name, _)| names_equal(name, last))
        {
            return Some(*kind);
        }
        if let Some((_, kind)) = self
            .file_prefixes
            .iter()
            .find(|(prefix, _)| starts_with_ascii_case(last, prefix))
        {
            return Some(*kind);
        }
        let extension = Path::new(last)
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
        if let Some(extension) = extension {
            if let Some((_, kind)) = self
                .extensions
                .iter()
                .find(|(known, _)| *known == extension)
            {
                return Some(*kind);
            }
        }
        None
    }

    /// Convenience: is this relative path excluded?
    pub fn is_excluded(&self, relative: &Path) -> bool {
        self.exclusion(relative).is_some()
    }
}

fn names_equal(known: &str, candidate: &str) -> bool {
    if cfg!(windows) || cfg!(target_os = "macos") {
        known.eq_ignore_ascii_case(candidate)
    } else {
        known == candidate
    }
}
fn starts_with_ascii_case(candidate: &str, prefix: &str) -> bool {
    candidate
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Convert a path to the forward-slash, workspace-relative display form.
/// The root itself is `.`.
pub fn relative_display(relative: &Path) -> String {
    let text = relative.to_string_lossy().replace('\\', "/");
    if text.is_empty() {
        String::from(".")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "recall-project-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn identity_is_reused_from_platform_normalization() {
        let dir = temp_dir("identity");
        let workspace = ProjectWorkspace::discover(&dir).unwrap();
        let expected = platform::project_identity(&dir);
        assert_eq!(workspace.identity, expected);
        assert_eq!(workspace.root, std::fs::canonicalize(&dir).unwrap());
        assert_eq!(workspace.kind, ProjectKind::Directory);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn git_discovery_uses_the_checkout_root_from_a_nested_directory() {
        let dir = temp_dir("git");
        let status = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&dir)
            .status();
        if !matches!(status, Ok(status) if status.success()) {
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
        let nested = dir.join("crates/inner/src");
        std::fs::create_dir_all(&nested).unwrap();
        let workspace = ProjectWorkspace::discover(&nested).unwrap();
        assert_eq!(workspace.kind, ProjectKind::Git);
        assert_eq!(
            workspace.root,
            std::fs::canonicalize(&dir).unwrap(),
            "nested working directory resolves to the checkout root"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_git_directory_is_its_own_workspace() {
        let dir = temp_dir("plain");
        let nested = dir.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        let workspace = ProjectWorkspace::discover(&nested).unwrap();
        assert_eq!(workspace.kind, ProjectKind::Directory);
        assert_eq!(workspace.root, std::fs::canonicalize(&nested).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn same_named_projects_stay_distinct() {
        let base = temp_dir("same-name");
        let first = base.join("one/app");
        let second = base.join("two/app");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let a = ProjectWorkspace::discover(&first).unwrap();
        let b = ProjectWorkspace::discover(&second).unwrap();
        assert_eq!(a.name(), b.name());
        assert_ne!(a.id(), b.id());
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn missing_directory_is_an_error() {
        let ghost = std::env::temp_dir().join("recall-project-does-not-exist");
        assert!(matches!(
            ProjectWorkspace::discover(&ghost),
            Err(ProjectError::NotADirectory(_))
        ));
    }

    #[test]
    fn broad_locations_are_refused() {
        let home = home_directory().expect("a home directory in the test environment");
        assert!(broad_location_reason(&home).is_some(), "home itself");
        assert!(
            broad_location_reason(&std::env::temp_dir()).is_some(),
            "temp root"
        );
        if cfg!(windows) {
            assert!(
                broad_location_reason(Path::new(r"C:\")).is_some(),
                "drive root"
            );
        } else {
            assert!(broad_location_reason(Path::new("/")).is_some(), "root");
            assert!(broad_location_reason(Path::new("/usr")).is_some(), "system");
        }
        // A real project below home is not broad.
        let dir = temp_dir("not-broad");
        assert_eq!(broad_location_reason(&dir), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn authorization_is_required_and_fail_closed() {
        let dir = temp_dir("trust");
        let workspace = ProjectWorkspace::discover(&dir).unwrap();
        assert!(matches!(
            workspace.authorize(ProjectAccess::Untrusted),
            Err(ProjectError::NotAuthorized)
        ));
        let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
        assert_eq!(authorized.id(), workspace.id());
        assert_eq!(authorized.root(), workspace.root);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broad_locations_cannot_be_trusted() {
        let home = home_directory().unwrap();
        if let Ok(workspace) = ProjectWorkspace::discover(&home) {
            assert!(matches!(
                workspace.authorize(ProjectAccess::Trusted),
                Err(ProjectError::BroadLocation(_))
            ));
        }
    }

    #[test]
    fn exclusion_policy_covers_the_documented_categories() {
        let policy = ExclusionPolicy::default();
        let cases = [
            (".git/config", ExclusionKind::Vcs),
            ("target/debug/recall.exe", ExclusionKind::Generated),
            ("node_modules/left-pad/index.js", ExclusionKind::Generated),
            (".env", ExclusionKind::Sensitive),
            (".env.local", ExclusionKind::Sensitive),
            ("certs/server.pem", ExclusionKind::Sensitive),
            ("id_ed25519", ExclusionKind::Sensitive),
            (".ssh/config", ExclusionKind::Sensitive),
            ("history.db", ExclusionKind::Private),
            ("Savant-Build.md", ExclusionKind::Private),
            ("docs/RECALL-STATUS.md", ExclusionKind::Private),
            (".opencode/settings.json", ExclusionKind::Private),
            ("src/main.rs", ExclusionKind::Vcs), // placeholder, replaced below
        ];
        for (path, expected) in cases {
            if path == "src/main.rs" {
                assert_eq!(policy.exclusion(Path::new(path)), None, "ordinary source");
            } else {
                assert_eq!(
                    policy.exclusion(Path::new(path)),
                    Some(expected),
                    "path {path}"
                );
            }
        }
    }

    #[test]
    fn exclusion_matching_is_separator_and_case_correct() {
        let policy = ExclusionPolicy::default();
        assert!(policy.is_excluded(Path::new("sub/target/file.txt")));
        if cfg!(windows) {
            assert!(policy.is_excluded(Path::new(r"sub\target\file.txt")));
            assert!(policy.is_excluded(Path::new("TARGET/file.txt")));
        } else {
            // On Unix a backslash is an ordinary filename character, not a
            // separator: the path is not a build directory.
            assert!(!policy.is_excluded(Path::new(r"sub\target\file.txt")));
        }
        assert!(!policy.is_excluded(Path::new("src/targeting.rs")));
        assert!(!policy.is_excluded(Path::new("environment.rs")));
    }

    #[test]
    fn relative_display_uses_forward_slashes() {
        assert_eq!(relative_display(Path::new("")), ".");
        assert_eq!(relative_display(Path::new("a/b.txt")), "a/b.txt");
        if cfg!(windows) {
            assert_eq!(relative_display(Path::new(r"a\b.txt")), "a/b.txt");
        }
    }

    #[test]
    fn path_arguments_are_distinguished_from_subcommands() {
        assert!(looks_like_project_path("."));
        assert!(looks_like_project_path(".."));
        assert!(looks_like_project_path(r"D:\Projects\Website"));
        assert!(looks_like_project_path("crates/recall"));
        assert!(!looks_like_project_path("demo"));
        assert!(!looks_like_project_path("project"));
        let dir = temp_dir("looks-like");
        assert!(
            looks_like_project_path(&dir.to_string_lossy()),
            "an existing directory"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn workspace_handles_are_stable_and_comparable() {
        let dir = temp_dir("handle");
        let first = WorkspaceHandle::open(&dir).unwrap();
        let second = WorkspaceHandle::open(&dir).unwrap();
        assert!(first.same_workspace(&second));
        assert_eq!(first.id(), second.id());
        assert_eq!(first.root(), second.root());
        let other = temp_dir("handle-other");
        let third = WorkspaceHandle::open(&other).unwrap();
        assert!(!first.same_workspace(&third));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&other).ok();
    }
}
