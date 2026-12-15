//! The command registry shared by slash autocomplete and the command palette.
//!
//! Only commands whose behavior actually exists are listed. Model or
//! settings entries appear here once they do something real.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    pub description: &'static str,
}

pub const COMMANDS: [Command; 28] = [
    Command {
        name: "/home",
        description: "Workspace home screen",
    },
    Command {
        name: "/open",
        description: "Open a project folder",
    },
    Command {
        name: "/projects",
        description: "Recent projects",
    },
    Command {
        name: "/explorer",
        description: "Project file tree",
    },
    Command {
        name: "/account",
        description: "Connection and credential",
    },
    Command {
        name: "/project",
        description: "Workspace info and local trust",
    },
    Command {
        name: "/files",
        description: "List project files (read-only)",
    },
    Command {
        name: "/atlas",
        description: "Ask the source graph (help for options)",
    },
    Command {
        name: "/search-code",
        description: "Search project source text",
    },
    Command {
        name: "/read",
        description: "Read a file or line range",
    },
    Command {
        name: "/evidence",
        description: "Evidence from the last agent run",
    },
    Command {
        name: "/recover",
        description: "Inspect or reconcile interrupted tasks",
    },
    Command {
        name: "/legacy",
        description: "Review or adopt pre-identity history",
    },
    Command {
        name: "/chats",
        description: "Conversation history sidebar",
    },
    Command {
        name: "/resume",
        description: "Open the selected conversation",
    },
    Command {
        name: "/rename",
        description: "Rename the current conversation",
    },
    Command {
        name: "/search",
        description: "Search conversations",
    },
    Command {
        name: "/history",
        description: "Show or change history mode",
    },
    Command {
        name: "/settings",
        description: "Preferences: storage and motion",
    },
    Command {
        name: "/copy",
        description: "Copy the last code block",
    },
    Command {
        name: "/new",
        description: "Start a fresh conversation",
    },
    Command {
        name: "/help",
        description: "List commands and shortcuts",
    },
    Command {
        name: "/status",
        description: "Credential, model and request state",
    },
    Command {
        name: "/login",
        description: "Connect or replace a SubQ key",
    },
    Command {
        name: "/logout",
        description: "Forget the local credential",
    },
    Command {
        name: "/clear",
        description: "Clear the conversation",
    },
    Command {
        name: "/demo",
        description: "Open the offline evaluator",
    },
    Command {
        name: "/quit",
        description: "Exit Recall",
    },
];

/// Commands whose name starts with `prefix`, in registry order.
pub fn matching(prefix: &str) -> Vec<Command> {
    COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(prefix))
        .copied()
        .collect()
}

/// Argument completions for a command that takes a subcommand: `/atlas ins`
/// suggests `/atlas inspect`. Returned entries complete the whole draft.
/// Kept in sync with the engine's list by a test.
const ATLAS_SUBCOMMANDS: [Command; 10] = [
    Command {
        name: "/atlas help",
        description: "Atlas options and what each result means",
    },
    Command {
        name: "/atlas stats",
        description: "Counted graph statistics for this project",
    },
    Command {
        name: "/atlas symbols",
        description: "Find symbols by name or path fragment",
    },
    Command {
        name: "/atlas inspect",
        description: "Definition, callers, deps, tests and impact",
    },
    Command {
        name: "/atlas callers",
        description: "Who references a symbol",
    },
    Command {
        name: "/atlas deps",
        description: "What a symbol depends on",
    },
    Command {
        name: "/atlas tests",
        description: "Tests that exercise a symbol",
    },
    Command {
        name: "/atlas impact",
        description: "Files and dependents a change can affect",
    },
    Command {
        name: "/atlas duplicates",
        description: "Possible duplicate implementations",
    },
    Command {
        name: "/atlas reuse",
        description: "Existing code that may already do the job",
    },
];

pub fn argument_matching(text: &str) -> Vec<Command> {
    let Some((command, rest)) = text.split_once(' ') else {
        return Vec::new();
    };
    if command != "/atlas" {
        return Vec::new();
    }
    let rest = rest.trim_start();
    if rest.contains(' ') {
        return Vec::new();
    }
    let prefix = format!("/atlas {rest}");
    ATLAS_SUBCOMMANDS
        .iter()
        .filter(|completion| completion.name.starts_with(&prefix))
        .copied()
        .collect()
}

/// Exact lookup, including the `/exit` alias.
pub fn find(name: &str) -> Option<Command> {
    if name == "/exit" {
        return Some(Command {
            name: "/quit",
            description: "Exit Recall",
        });
    }
    COMMANDS
        .iter()
        .find(|command| command.name == name)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_unique_name_and_description() {
        let mut names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), count);
        assert!(COMMANDS.iter().all(|c| !c.description.is_empty()));
    }

    #[test]
    fn matching_filters_by_prefix() {
        assert_eq!(matching("/lo")[0].name, "/login");
        assert_eq!(matching("/lo")[1].name, "/logout");
        assert_eq!(matching("/zzz").len(), 0);
        assert_eq!(matching("/").len(), COMMANDS.len());
    }

    #[test]
    fn exit_is_an_alias_for_quit() {
        assert_eq!(find("/exit").unwrap().name, "/quit");
        assert!(find("/nope").is_none());
    }

    #[test]
    fn atlas_subcommand_completions_match_the_engine() {
        let engine = crate::source_graph::query::AtlasQuery::subcommands();
        assert_eq!(ATLAS_SUBCOMMANDS.len(), engine.len());
        for (completion, (name, description)) in ATLAS_SUBCOMMANDS.iter().zip(engine) {
            assert_eq!(completion.name, format!("/atlas {name}"));
            assert_eq!(completion.description, description);
        }
    }

    #[test]
    fn argument_completion_completes_the_whole_draft() {
        let suggestions = argument_matching("/atlas ins");
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].name, "/atlas inspect");
        assert_eq!(argument_matching("/atlas ").len(), ATLAS_SUBCOMMANDS.len());
        assert!(argument_matching("/atlas inspect foo").is_empty());
        assert!(argument_matching("/files src").is_empty());
        assert!(argument_matching("/atl").is_empty());
    }
}
