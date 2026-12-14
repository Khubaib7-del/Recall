//! Capability-scoped filesystem access for project tools.
//!
//! Every operation goes through a [`cap_std::fs::Dir`] opened once on the
//! authorized workspace root. Relative paths are resolved by cap-std against
//! that directory handle, so symlinks, junctions, reparse points, Windows
//! device paths and `..` cannot escape the scope even if the path string
//! looks harmless. Path validation happens first for explicit, early errors;
//! the handle-relative open is the actual enforcement.

use super::{validate_relative, ToolFailure};
use crate::project::{relative_display, AuthorizedProject, ExclusionPolicy};
use std::path::{Path, PathBuf};

/// What a caller expects a resolved path to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    File,
    Directory,
    Any,
}

/// The kind of one directory entry, without following a final link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

/// An open, authorized view of one project workspace.
pub struct AuthorizedScope {
    root: PathBuf,
    workspace_id: String,
    dir: cap_std::fs::Dir,
    exclusions: ExclusionPolicy,
}

impl AuthorizedScope {
    /// Open the workspace directory. The caller must already hold an
    /// [`AuthorizedProject`], which only exists after explicit trust.
    pub fn open(project: &AuthorizedProject<'_>) -> Result<Self, ToolFailure> {
        let root = project.root().to_path_buf();
        let dir = cap_std::fs::Dir::open_ambient_dir(&root, cap_std::ambient_authority()).map_err(
            |error| ToolFailure::Io {
                path: None,
                message: format!("could not open workspace: {error}"),
            },
        )?;
        Ok(Self {
            root,
            workspace_id: project.id().to_string(),
            dir,
            exclusions: project.exclusions(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn exclusions(&self) -> &ExclusionPolicy {
        &self.exclusions
    }

    /// Resolve an existing workspace-relative path through the capability.
    ///
    /// Returns the resolved relative path (symlinks followed, but never out
    /// of the scope). The resolved path is checked against the exclusion
    /// policy too, so an alias of a sensitive file is refused.
    pub fn resolve_existing(&self, input: &str, expect: Expect) -> Result<PathBuf, ToolFailure> {
        let requested = validate_relative(input)?;
        self.refuse_excluded(&requested)?;
        let resolved = self
            .dir
            .canonicalize(&requested)
            .map_err(|error| self.classify(&requested, error))?;
        // cap-std resolves relative to the scope root; keep that invariant
        // explicit instead of trusting the returned form.
        let resolved = match resolved.strip_prefix(&self.root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) if resolved.is_relative() => resolved,
            Err(_) => {
                return Err(ToolFailure::Unauthorized {
                    reason: format!(
                        "{} resolves outside the authorized workspace",
                        relative_display(&requested)
                    ),
                })
            }
        };
        let resolved = if resolved.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            resolved
        };
        self.refuse_excluded(&resolved)?;
        let metadata = self
            .dir
            .metadata(&resolved)
            .map_err(|error| self.classify(&resolved, error))?;
        match expect {
            Expect::File if !metadata.is_file() => Err(ToolFailure::NotAFile {
                path: relative_display(&resolved),
            }),
            Expect::Directory if !metadata.is_dir() => Err(ToolFailure::InvalidArguments {
                message: format!("{} is not a directory", relative_display(&resolved)),
            }),
            _ => Ok(resolved),
        }
    }

    /// Open a regular file inside the scope.
    ///
    /// The type check uses the metadata of the opened handle, not the path,
    /// so a swap between resolution and open cannot redirect the read to a
    /// different object outside the workspace.
    pub fn open_file(
        &self,
        relative: &Path,
    ) -> Result<(cap_std::fs::File, cap_std::fs::Metadata), ToolFailure> {
        let mut options = cap_std::fs::OpenOptions::new();
        options.read(true);
        // A FIFO or device must not block the worker forever on Unix. The
        // flag is a no-op where the platform does not support it.
        #[cfg(unix)]
        options._cap_fs_ext_nonblock(true);
        let file = self
            .dir
            .open_with(relative, &options)
            .map_err(|error| self.classify(relative, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| self.classify(relative, error))?;
        if !metadata.is_file() {
            return Err(ToolFailure::NotAFile {
                path: relative_display(relative),
            });
        }
        Ok((file, metadata))
    }

    /// List one directory inside the scope, sorted by name, without following
    /// entries. Excluded directories are refused like any other operation.
    pub fn read_directory(
        &self,
        relative: &Path,
    ) -> Result<Vec<(std::ffi::OsString, EntryKind)>, ToolFailure> {
        self.refuse_excluded(relative)?;
        let reader = self
            .dir
            .read_dir(relative)
            .map_err(|error| self.classify(relative, error))?;
        let mut entries = Vec::new();
        for entry in reader {
            let entry = entry.map_err(|error| self.classify(relative, error))?;
            let kind = match entry.file_type() {
                Ok(kind) if kind.is_dir() => EntryKind::Directory,
                Ok(kind) if kind.is_file() => EntryKind::File,
                Ok(kind) if kind.is_symlink() => EntryKind::Symlink,
                _ => EntryKind::Other,
            };
            entries.push((entry.file_name(), kind));
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(entries)
    }

    /// Metadata for a resolved relative path, never following a final
    /// symlink.
    pub fn symlink_metadata(&self, relative: &Path) -> Result<cap_std::fs::Metadata, ToolFailure> {
        self.dir
            .symlink_metadata(relative)
            .map_err(|error| self.classify(relative, error))
    }

    /// Refuse a path the exclusion policy covers. Public so the edit module
    /// can check a path before it exists and again after resolution.
    pub fn check_not_excluded(&self, relative: &Path) -> Result<(), ToolFailure> {
        self.refuse_excluded(relative)
    }

    /// Metadata of a workspace-relative path without following a final
    /// symlink. `None` when nothing exists there.
    pub fn entry_metadata(
        &self,
        relative: &Path,
    ) -> Result<Option<cap_std::fs::Metadata>, ToolFailure> {
        self.refuse_excluded(relative)?;
        match self.dir.symlink_metadata(relative) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.classify(relative, error)),
        }
    }

    /// Create a brand-new regular file. Fails if anything already exists at
    /// the path, so a create can never overwrite.
    pub fn create_file_new(&self, relative: &Path) -> Result<cap_std::fs::File, ToolFailure> {
        self.refuse_excluded(relative)?;
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let file = self
            .dir
            .open_with(relative, &options)
            .map_err(|error| self.classify(relative, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| self.classify(relative, error))?;
        if !metadata.is_file() {
            return Err(ToolFailure::NotAFile {
                path: relative_display(relative),
            });
        }
        Ok(file)
    }

    /// Open an existing regular file for writing, without truncating it until
    /// the caller decides to. The type check uses the opened handle.
    pub fn open_file_for_write(
        &self,
        relative: &Path,
    ) -> Result<(cap_std::fs::File, cap_std::fs::Metadata), ToolFailure> {
        self.refuse_excluded(relative)?;
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true);
        let file = self
            .dir
            .open_with(relative, &options)
            .map_err(|error| self.classify(relative, error))?;
        let metadata = file
            .metadata()
            .map_err(|error| self.classify(relative, error))?;
        if !metadata.is_file() {
            return Err(ToolFailure::NotAFile {
                path: relative_display(relative),
            });
        }
        Ok((file, metadata))
    }

    /// Rename one entry inside the scope. Both paths are exclusion-checked.
    pub fn rename_within(&self, from: &Path, to: &Path) -> Result<(), ToolFailure> {
        self.refuse_excluded(from)?;
        self.refuse_excluded(to)?;
        self.dir
            .rename(from, &self.dir, to)
            .map_err(|error| self.classify(from, error))
    }

    /// Remove a regular file inside the scope. Directories, symlinks and
    /// excluded paths are refused.
    pub fn remove_regular_file(&self, relative: &Path) -> Result<(), ToolFailure> {
        self.refuse_excluded(relative)?;
        let metadata = self
            .dir
            .symlink_metadata(relative)
            .map_err(|error| self.classify(relative, error))?;
        if !metadata.is_file() || metadata.is_symlink() {
            return Err(ToolFailure::NotAFile {
                path: relative_display(relative),
            });
        }
        self.dir
            .remove_file(relative)
            .map_err(|error| self.classify(relative, error))
    }

    fn refuse_excluded(&self, relative: &Path) -> Result<(), ToolFailure> {
        if let Some(kind) = self.exclusions.exclusion(relative) {
            return Err(ToolFailure::Excluded {
                path: relative_display(relative),
                category: kind.label(),
            });
        }
        Ok(())
    }

    fn classify(&self, relative: &Path, error: std::io::Error) -> ToolFailure {
        let path = relative_display(relative);
        if error.to_string().contains("outside of the filesystem") {
            return ToolFailure::Unauthorized {
                reason: format!("{path} resolves outside the authorized workspace"),
            };
        }
        match error.kind() {
            std::io::ErrorKind::NotFound => ToolFailure::NotFound { path },
            std::io::ErrorKind::PermissionDenied => ToolFailure::PermissionDenied { path },
            std::io::ErrorKind::InvalidInput => ToolFailure::InvalidArguments {
                message: format!("{path}: {error}"),
            },
            _ => ToolFailure::Io {
                path: Some(path),
                message: error.to_string(),
            },
        }
    }
}

impl std::fmt::Debug for AuthorizedScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthorizedScope")
            .field("workspace_id", &self.workspace_id)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::project::{ProjectAccess, ProjectWorkspace};
    use std::io::Write;

    pub(crate) fn workspace(tag: &str) -> (PathBuf, ProjectWorkspace) {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("recall-scope-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = ProjectWorkspace::discover(&dir).unwrap();
        (dir, workspace)
    }

    pub(crate) fn scope(workspace: &ProjectWorkspace) -> AuthorizedScope {
        let authorized = workspace.authorize(ProjectAccess::Trusted).unwrap();
        AuthorizedScope::open(&authorized).unwrap()
    }

    /// Scope for a directory, discovering its workspace identity first.
    pub(crate) fn scope_for(dir: &Path) -> AuthorizedScope {
        let workspace = ProjectWorkspace::discover(dir).unwrap();
        scope(&workspace)
    }

    pub(crate) fn write(dir: &Path, relative: &str, content: &[u8]) {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(content).unwrap();
    }

    #[test]
    fn resolves_relative_paths_within_the_scope() {
        let (dir, workspace) = workspace("resolve");
        write(&dir, "src/main.rs", b"fn main() {}\n");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let scope = scope(&workspace);
        assert_eq!(
            scope.resolve_existing("src/main.rs", Expect::File).unwrap(),
            PathBuf::from("src").join("main.rs")
        );
        assert!(
            scope.resolve_existing("sub/..", Expect::Any).is_err(),
            "parent traversal is rejected before resolution"
        );
        assert_eq!(
            scope.resolve_existing(".", Expect::Directory).unwrap(),
            PathBuf::from(".")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_paths_and_wrong_types_are_typed() {
        let (dir, workspace) = workspace("types");
        write(&dir, "file.txt", b"x");
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let scope = scope(&workspace);
        assert!(matches!(
            scope.resolve_existing("nope.txt", Expect::Any),
            Err(ToolFailure::NotFound { .. })
        ));
        assert!(matches!(
            scope.resolve_existing("folder", Expect::File),
            Err(ToolFailure::NotAFile { .. })
        ));
        assert!(matches!(
            scope.resolve_existing("file.txt", Expect::Directory),
            Err(ToolFailure::InvalidArguments { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn excluded_paths_are_refused_even_when_named_directly() {
        let (dir, workspace) = workspace("excluded");
        write(&dir, ".env", b"SECRET=1\n");
        write(&dir, "target/debug/app", b"bin");
        let scope = scope(&workspace);
        assert!(matches!(
            scope.resolve_existing(".env", Expect::File),
            Err(ToolFailure::Excluded { .. })
        ));
        assert!(matches!(
            scope.resolve_existing("target/debug/app", Expect::Any),
            Err(ToolFailure::Excluded { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parent_traversal_cannot_escape() {
        let (dir, workspace) = workspace("traversal");
        let outside = dir.parent().unwrap().join("outside-secret.txt");
        std::fs::write(&outside, b"secret").unwrap();
        let scope = scope(&workspace);
        for input in [
            "..",
            "../",
            "../outside-secret.txt",
            "sub/../../outside-secret.txt",
        ] {
            assert!(
                matches!(
                    scope.resolve_existing(input, Expect::Any),
                    Err(ToolFailure::InvalidArguments { .. })
                ),
                "input {input:?}"
            );
        }
        std::fs::remove_file(&outside).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn opening_a_regular_file_yields_handle_metadata() {
        let (dir, workspace) = workspace("open");
        write(&dir, "a.txt", b"hello");
        let scope = scope(&workspace);
        let relative = scope.resolve_existing("a.txt", Expect::File).unwrap();
        let (_file, metadata) = scope.open_file(&relative).unwrap();
        assert!(metadata.is_file());
        assert_eq!(metadata.len(), 5);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn symlinks_inside_are_followed_and_outside_are_refused() {
        let (dir, workspace) = workspace("symlink");
        std::fs::create_dir_all(dir.join("real")).unwrap();
        write(&dir, "real/inside.txt", b"inside");
        let outside_dir = dir.parent().unwrap().join(format!(
            "recall-scope-outside-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("secret.txt"), b"secret").unwrap();

        let inside_link = dir.join("inside-link.txt");
        let outside_link = dir.join("outside-link.txt");
        let inside_created = make_file_symlink(Path::new("real/inside.txt"), &inside_link);
        let outside_created = make_file_symlink(&outside_dir.join("secret.txt"), &outside_link);
        if !inside_created || !outside_created {
            // Windows without developer mode cannot create symlinks.
            std::fs::remove_dir_all(&dir).ok();
            std::fs::remove_dir_all(&outside_dir).ok();
            return;
        }
        let scope = scope(&workspace);
        let resolved = scope
            .resolve_existing("inside-link.txt", Expect::File)
            .unwrap();
        assert_eq!(resolved, PathBuf::from("real").join("inside.txt"));
        assert!(matches!(
            scope.resolve_existing("outside-link.txt", Expect::Any),
            Err(ToolFailure::Unauthorized { .. })
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside_dir).ok();
    }

    #[cfg(unix)]
    fn make_file_symlink(original: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(original, link).is_ok()
    }

    #[cfg(windows)]
    fn make_file_symlink(original: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_file(original, link).is_ok()
    }
}
