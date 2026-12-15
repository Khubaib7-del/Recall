//! The command registry shared by slash autocomplete and the command palette.
//!
//! Only commands whose behavior actually exists are listed. Model or
//! settings entries appear here once they do something real.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub name: &'static str,
    pub description: &'static str,
}

pub const COMMANDS: [Command; 27] = [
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
}
