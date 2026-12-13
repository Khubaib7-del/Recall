//! Bounded, workspace-relative directory listing.

use super::scope::{AuthorizedScope, Expect};
use super::{
    display_path, human_bytes, Budget, Cancellation, Executed, ListArgs, Stop, ToolFailure,
    ToolLimits, ToolStats, ToolStatus,
};
use crate::project::ExclusionPolicy;
use std::path::PathBuf;

/// One listed entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListEntry {
    pub path: String,
    pub kind: ListEntryKind,
    /// File size in bytes; `None` for directories and symlinks.
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEntryKind {
    File,
    Directory,
    Symlink,
}

impl ListEntryKind {
    pub fn label(self) -> &'static str {
        match self {
            ListEntryKind::File => "file",
            ListEntryKind::Directory => "dir",
            ListEntryKind::Symlink => "link",
        }
    }
}

/// Structured listing result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListResult {
    /// Workspace-relative directory the listing started from.
    pub base: String,
    pub depth: usize,
    pub entries: Vec<ListEntry>,
    pub truncated: bool,
}

impl ListResult {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::with_capacity(self.entries.len() + 2);
        lines.push(format!(
            "{} · depth {} · {} entries",
            self.base,
            self.depth,
            self.entries.len()
        ));
        for entry in &self.entries {
            let mut line = entry.path.clone();
            match entry.kind {
                ListEntryKind::Directory => line.push('/'),
                ListEntryKind::Symlink => line.push('@'),
                ListEntryKind::File => {
                    if let Some(size) = entry.size {
                        line.push_str(&format!("  {}", human_bytes(size)));
                    }
                }
            }
            lines.push(line);
        }
        if self.truncated {
            lines.push(format!("… truncated after {} entries", self.entries.len()));
        }
        lines
    }
}

/// Walk the authorized scope respecting ignore files, the exclusion policy,
/// depth and result limits.
pub(crate) fn execute(
    scope: &AuthorizedScope,
    args: &ListArgs,
    limits: &ToolLimits,
    cancel: &Cancellation,
) -> Result<Executed, ToolFailure> {
    let budget = Budget::new(limits, cancel);
    let requested = args.path.as_deref().unwrap_or(".");
    let start = scope.resolve_existing(requested, Expect::Directory)?;
    let depth = args.depth.unwrap_or(limits.max_depth).min(limits.max_depth);
    if depth == 0 {
        return Err(ToolFailure::InvalidArguments {
            message: String::from("depth must be at least 1 to list anything"),
        });
    }

    let start_absolute = scope.root().join(&start);
    let root = scope.root().to_path_buf();
    let policy = ExclusionPolicy::default();
    let mut walker = ignore::WalkBuilder::new(&start_absolute);
    walker
        .follow_links(false)
        .hidden(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .require_git(false)
        .max_depth(Some(depth))
        .sort_by_file_path(|a, b| a.cmp(b));
    {
        let root = root.clone();
        let policy = policy.clone();
        let start_absolute = start_absolute.clone();
        walker.filter_entry(move |entry| {
            if entry.path() == start_absolute.as_path() {
                return true;
            }
            match entry.path().strip_prefix(&root) {
                Ok(relative) => !policy.is_excluded(relative),
                Err(_) => false,
            }
        });
    }

    let mut entries = Vec::new();
    let mut stats = ToolStats::default();
    let mut truncated = false;
    let mut stop: Option<Stop> = None;
    for item in walker.build() {
        match budget.check() {
            Ok(()) => {}
            Err(reason) => {
                stop = Some(reason);
                break;
            }
        }
        let entry = match item {
            Ok(entry) => entry,
            Err(_) => {
                stats.files_skipped += 1;
                continue;
            }
        };
        if entry.path() == start_absolute.as_path() {
            continue;
        }
        let relative: PathBuf = match entry.path().strip_prefix(&root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => {
                stats.files_skipped += 1;
                continue;
            }
        };
        if policy.is_excluded(&relative) {
            continue;
        }
        stats.files_visited += 1;
        if entries.len() >= limits.max_results || stats.files_visited > limits.max_files {
            truncated = true;
            break;
        }
        let file_type = entry.file_type();
        let kind = if file_type.is_some_and(|kind| kind.is_symlink()) {
            ListEntryKind::Symlink
        } else if entry.path().is_dir() {
            ListEntryKind::Directory
        } else {
            ListEntryKind::File
        };
        let size = match kind {
            ListEntryKind::File => entry.metadata().ok().map(|metadata| metadata.len()),
            _ => None,
        };
        let path = display_path(&relative);
        stats.bytes_returned += path.len() as u64 + 8;
        entries.push(ListEntry { path, kind, size });
    }

    let base = display_path(&start);
    let result = ListResult {
        base,
        depth,
        entries,
        truncated,
    };
    stats.result_count = result.entries.len();
    stats.truncated = truncated;
    stats.cancelled = stop == Some(Stop::Cancelled);

    let mut executed = Executed::empty(ToolStatus::Succeeded, stats);
    executed.list = Some(result);
    if let Some(stop) = stop {
        executed.stats.cancelled = stop == Stop::Cancelled;
        executed.failure = Some(Budget::stop_failure(stop));
        executed.status = match stop {
            Stop::Cancelled => ToolStatus::Cancelled,
            Stop::Deadline => ToolStatus::Partial,
        };
        if executed
            .list
            .as_ref()
            .is_some_and(|list| list.entries.is_empty())
        {
            return Err(Budget::stop_failure(stop));
        }
    } else if truncated {
        executed.status = ToolStatus::Partial;
        executed.stats.truncated = true;
    }
    Ok(executed)
}

#[cfg(test)]
mod tests {
    use super::super::scope::tests::{scope_for, workspace, write};
    use super::*;
    use std::path::Path;

    fn run(dir: &Path, args: ListArgs) -> Executed {
        let scope = scope_for(dir);
        execute(&scope, &args, &ToolLimits::listing(), &Cancellation::new()).unwrap()
    }

    fn tree(dir: &Path) {
        write(dir, "src/main.rs", b"fn main() {}\n");
        write(dir, "src/lib.rs", b"pub mod x;\n");
        write(dir, "docs/readme.md", b"# docs\n");
        write(dir, "target/debug/junk", b"junk");
        write(dir, ".env", b"SECRET=1\n");
        write(dir, "node_modules/pkg/index.js", b"x");
        write(dir, "notes.txt", b"hello");
    }

    #[test]
    fn lists_workspace_relative_paths_deterministically() {
        let (dir, _workspace) = workspace("list-order");
        tree(&dir);
        let first = run(
            &dir,
            ListArgs {
                path: None,
                depth: None,
            },
        );
        let second = run(
            &dir,
            ListArgs {
                path: None,
                depth: None,
            },
        );
        let first = first.list.unwrap();
        let second = second.list.unwrap();
        assert_eq!(first, second, "same tree, same result");
        let paths: Vec<&str> = first.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "docs",
                "docs/readme.md",
                "notes.txt",
                "src",
                "src/lib.rs",
                "src/main.rs",
            ],
            "sorted, relative, and without excluded content"
        );
        assert!(first.entries[0].kind == ListEntryKind::Directory);
        assert!(first.entries[0].size.is_none());
        assert_eq!(first.entries[2].size, Some(5));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn excluded_and_ignored_content_never_appears() {
        let (dir, _workspace) = workspace("list-excluded");
        tree(&dir);
        std::fs::write(dir.join(".gitignore"), b"notes.txt\n").unwrap();
        let result = run(
            &dir,
            ListArgs {
                path: None,
                depth: None,
            },
        )
        .list
        .unwrap();
        let paths: Vec<&str> = result.entries.iter().map(|e| e.path.as_str()).collect();
        for forbidden in ["target", ".env", "node_modules", "notes.txt"] {
            assert!(
                !paths.iter().any(|path| path.starts_with(forbidden)),
                "{forbidden} must not be listed: {paths:?}"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn depth_and_result_limits_truncate_explicitly() {
        let (dir, _workspace) = workspace("list-limits");
        tree(&dir);
        let shallow = run(
            &dir,
            ListArgs {
                path: None,
                depth: Some(1),
            },
        )
        .list
        .unwrap();
        assert_eq!(shallow.depth, 1);
        assert!(shallow
            .entries
            .iter()
            .all(|entry| !entry.path.contains('/')));

        let mut limits = ToolLimits::listing();
        limits.max_results = 2;
        let scope = scope_for(&dir);
        let executed = execute(
            &scope,
            &ListArgs {
                path: None,
                depth: None,
            },
            &limits,
            &Cancellation::new(),
        )
        .unwrap();
        assert_eq!(executed.status, ToolStatus::Partial);
        assert!(executed.stats.truncated);
        assert_eq!(executed.list.unwrap().entries.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn subdirectory_listing_is_scoped_to_it() {
        let (dir, _workspace) = workspace("list-sub");
        tree(&dir);
        let result = run(
            &dir,
            ListArgs {
                path: Some(String::from("src")),
                depth: Some(1),
            },
        )
        .list
        .unwrap();
        assert_eq!(result.base, "src");
        let paths: Vec<&str> = result.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["src/lib.rs", "src/main.rs"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_directory_is_an_empty_success() {
        let (dir, _workspace) = workspace("list-empty");
        let executed = run(
            &dir,
            ListArgs {
                path: None,
                depth: None,
            },
        );
        assert_eq!(executed.status, ToolStatus::Succeeded);
        assert!(executed.list.unwrap().entries.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancellation_stops_the_walk() {
        let (dir, _workspace) = workspace("list-cancel");
        for index in 0..200 {
            write(&dir, &format!("dir{index}/file.txt"), b"x");
        }
        let cancel = Cancellation::new();
        cancel.cancel();
        let scope = scope_for(&dir);
        let outcome = execute(
            &scope,
            &ListArgs {
                path: None,
                depth: None,
            },
            &ToolLimits::listing(),
            &cancel,
        );
        assert!(matches!(outcome, Err(ToolFailure::Cancelled)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
