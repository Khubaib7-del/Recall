//! Recall command-line entry point.

use recall::auth::AuthState;
use recall::chat::{run_session, SessionExit, SessionOptions, SubqChatTransport};
use recall::fixture::CaseId;
use recall::provider::{DecisionRequest, SUBQ_ENDPOINT};
use recall::run::{execute, offline_script, RunConfig, RunRecord, RunStatus};
use recall::transport::{dry_run_manifest, FakeTransport, SubqHttpTransport};
use recall::workspace::orion_workspace;
use std::io::IsTerminal;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const USAGE: &str =
    "usage: recall [-h|--help] [--version] [command]

  (no arguments)              workspace home on a terminal; demo when piped
  . | <project path>          open that project (same as --project <path>)
  --home                      force the workspace home screen
  --resume                    open the project and resume its latest conversation
  --project <path>            unambiguous project path
  tui [--home|--resume|--project <path>]
                              full-screen workspace
  chat [--plain]              interactive SubQ conversation (same as bare invocation)
  demo                        offline fixture report (no network)
  decide --case A|B|C [mode]  one decision request for a fixture case
        --offline           scripted transport (default; no network)
        --dry-run           print the request manifest only
        --live              call the SubQ API (requires a credential)
  run --case A|B|C [mode]     full edit loop, saved under runs/
        --offline           scripted transport (default; no network)
        --dry-run           preview the request and planned steps; no run, no record
        --live              call the SubQ API (requires a credential)
  replay <run-id>             print a saved run record (no network)
  compare [--offline]         three-arm comparison, saved under runs/
  journal                     recovery demo: crash, reopen, recover once
  project list [path] [--root DIR] [--depth N]
                              list project files (offline, read-only)
  project read <path> [start end] [--root DIR]
                              read a file or line range (offline)
  project search <query> [--regex] [-i] [--glob G] [--context N] [--root DIR]
                              search project text (offline)
  atlas stats|symbols [query]|inspect <symbol>|dependencies <symbol>|references <symbol>|duplicates [--root DIR]
                              inspect the source graph (offline, read-only)
  longcontext [--project DIR] [--question TEXT] [--symbol NAME] [--expect TEXT]
              [--full-budget BYTES] [--live] [--show-packet] [--json]
                              measure graph evidence and full-context reasoning
                              (offline by default; --live needs SUBQ_API_KEY)
  support                     print the platform support matrix

Every command also accepts -h/--help. See `recall help <command>`.";

/// Per-command help. `None` is the global usage.
fn help_text(command: Option<&str>) -> Option<&'static str> {
    match command {
        None => Some(USAGE),
        Some("chat") => Some(
            "usage: recall chat [--plain]

  Interactive SubQ conversation. On a terminal the full-screen workspace opens;
  --plain keeps the line-based REPL (also used when input is redirected).",
        ),
        Some("tui") => Some(
            "usage: recall tui [--home|--resume|--project <path>] [<project path>]

  Full-screen workspace. --home forces the home screen, --resume reopens the
  latest conversation, --project selects a directory explicitly.",
        ),
        Some("demo") => Some("usage: recall demo\n\n  Offline fixture report; no network."),
        Some("decide") => Some(
            "usage: recall decide --case A|B|C [--offline|--dry-run|--live]

  One decision request for a fixture case. --offline is the default scripted
  transport, --dry-run prints the request manifest only and --live calls SubQ
  with a credential from the OS store or SUBQ_API_KEY.",
        ),
        Some("run") => Some(
            "usage: recall run --case A|B|C [--offline|--dry-run|--live]

  Full edit loop saved under runs/. --dry-run previews the request and planned
  steps: nothing is executed, no workspace is changed and no run record is
  written. --live calls SubQ with a credential.",
        ),
        Some("replay") => Some(
            "usage: recall replay <run-id>

  Print one saved run record from runs/. No network, no key.",
        ),
        Some("compare") => Some(
            "usage: recall compare [--offline]

  Three-arm comparison on the offline fixture, saved under runs/. Only the
  offline mode exists; --offline is accepted for symmetry.",
        ),
        Some("journal") => Some(
            "usage: recall journal

  Recovery demo: dispatch once, interrupt the observer, reopen and recover the
  recorded receipt without re-execution.",
        ),
        Some("project") => Some(
            "usage: recall project list [path] [--root DIR] [--depth N]
       recall project read <path> [start end] [--root DIR]
       recall project search <query> [--regex] [-i] [--glob G] [--context N] [--root DIR]

  Offline, read-only project inspection. Naming --root is the authorization
  for the invocation; broad locations stay refused.",
        ),
        Some("atlas") => Some(
            "usage: recall atlas stats|symbols [query]|inspect <symbol>|dependencies <symbol>|references <symbol>|duplicates [--root DIR]

  Inspect the Rust source graph of one project (offline, read-only).",
        ),
        Some("longcontext") => Some(
            "usage: recall longcontext [--project DIR] [--question TEXT] [--symbol NAME] [--expect TEXT]
                      [--full-budget BYTES] [--live] [--show-packet] [--json]

  Measure graph evidence and full-context reasoning. Offline by default;
  --live makes one SubQ request with a credential.",
        ),
        Some("support") => {
            Some("usage: recall support\n\n  Print the platform support matrix.")
        }
        Some(_) => None,
    }
}

/// True when the conventional help flag appears anywhere in `args`.
fn wants_help(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "-h" || arg == "--help")
}

fn print_help(command: Option<&str>) -> ExitCode {
    match help_text(command) {
        Some(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!(
                "recall: no help for {:?}; try `recall --help`",
                command.unwrap_or_default()
            );
            ExitCode::from(2)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let interactive = std::io::stdin().is_terminal();
    match args.first().map(String::as_str) {
        Some("-h") | Some("--help") => print_help(None),
        Some("help") => print_help(args.get(1).map(String::as_str)),
        None => {
            // Interactive terminals get the workspace; scripts keep the
            // stable default-command output.
            if interactive {
                tui_command(&[])
            } else {
                demo(&[])
            }
        }
        Some("chat") => chat(&args[1..]),
        Some("tui") => tui_command(&args[1..]),
        // Launch flags and a bare project path.
        Some("--home") | Some("--resume") | Some("--project") => tui_command(&args),
        Some("demo") => demo(&args[1..]),
        Some("decide") => decide(&args[1..]),
        Some("run") => run(&args[1..]),
        Some("replay") => replay(&args[1..]),
        Some("compare") => compare(&args[1..]),
        Some("journal") => journal_demo(&args[1..]),
        Some("project") => project(&args[1..]),
        Some("atlas") => atlas(&args[1..]),
        Some("longcontext") => longcontext(&args[1..]),
        Some("support") => support(&args[1..]),
        Some("--version") | Some("-V") => {
            if args.len() > 1 {
                eprintln!("--version takes no arguments\n{USAGE}");
                return ExitCode::from(2);
            }
            println!("recall {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) if recall::project::looks_like_project_path(other) => {
            if interactive {
                tui_command(&args)
            } else {
                eprintln!(
                    "recall: opening a project needs an interactive terminal; use `recall project …` for scripts"
                );
                ExitCode::from(2)
            }
        }
        Some(other) => {
            eprintln!("recall: unknown command {other:?}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Reject any argument for commands that take none. Returns false on error.
fn no_arguments(command: &str, args: &[String]) -> bool {
    if let Some(extra) = args.first() {
        eprintln!("{command} takes no arguments (got {extra:?})");
        eprintln!("try `recall {command} --help`");
        return false;
    }
    true
}

/// Scriptable project inspection. Naming an explicit `--root` is the
/// authorization for a command-line invocation; broad locations stay refused.
fn project(args: &[String]) -> ExitCode {
    use recall::project::{ProjectAccess, ProjectWorkspace};
    use recall::tools::{
        new_operation_id, AuthorizedScope, Cancellation, ListArgs, ReadArgs, SearchArgs, ToolKind,
        ToolLimits, ToolRequest,
    };
    if wants_help(args) {
        return print_help(Some("project"));
    }

    let mut root: Option<std::path::PathBuf> = None;
    let mut depth: Option<usize> = None;
    let mut regex = false;
    let mut case_insensitive = false;
    let mut globs: Vec<String> = Vec::new();
    let mut context = 2usize;
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;
    let take_value = |index: &mut usize, name: &str| -> Option<String> {
        let value = args.get(*index + 1).cloned();
        if value.is_none() {
            eprintln!("{name} needs a value");
        }
        *index += 2;
        value
    };
    while index < args.len() {
        match args[index].as_str() {
            "--root" => match take_value(&mut index, "--root") {
                Some(value) => root = Some(std::path::PathBuf::from(value)),
                None => return ExitCode::from(2),
            },
            "--depth" => match take_value(&mut index, "--depth") {
                Some(value) => match value.parse::<usize>() {
                    Ok(parsed) if parsed >= 1 => depth = Some(parsed),
                    _ => {
                        eprintln!("--depth must be a positive integer");
                        return ExitCode::from(2);
                    }
                },
                None => return ExitCode::from(2),
            },
            "--glob" => match take_value(&mut index, "--glob") {
                Some(value) => globs.push(value),
                None => return ExitCode::from(2),
            },
            "--context" => match take_value(&mut index, "--context") {
                Some(value) => match value.parse::<usize>() {
                    Ok(parsed) => context = parsed,
                    Err(_) => {
                        eprintln!("--context must be a number");
                        return ExitCode::from(2);
                    }
                },
                None => return ExitCode::from(2),
            },
            "--regex" => {
                regex = true;
                index += 1;
            }
            "-i" | "--ignore-case" => {
                case_insensitive = true;
                index += 1;
            }
            other if other.starts_with("--") => {
                eprintln!("project: unknown option {other:?}\n{USAGE}");
                return ExitCode::from(2);
            }
            other => {
                positional.push(other.to_string());
                index += 1;
            }
        }
    }
    let Some(action) = positional.first().cloned() else {
        eprintln!("project requires an action: list, read or search\n{USAGE}");
        return ExitCode::from(2);
    };

    let root = root.unwrap_or_else(|| {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    });
    let workspace = match ProjectWorkspace::open(&root) {
        Ok(workspace) => workspace,
        Err(error) => {
            eprintln!("project: {error}");
            return ExitCode::FAILURE;
        }
    };
    let authorized = match workspace.authorize(ProjectAccess::Trusted) {
        Ok(authorized) => authorized,
        Err(error) => {
            eprintln!("project: {error}");
            return ExitCode::FAILURE;
        }
    };
    let scope = match AuthorizedScope::open(&authorized) {
        Ok(scope) => scope,
        Err(failure) => {
            eprintln!("project: {failure}");
            return ExitCode::FAILURE;
        }
    };
    let cancel = Cancellation::new();
    let _ = ctrlc::set_handler({
        let token = cancel.clone();
        move || token.cancel()
    });

    let request = match action.as_str() {
        "list" => {
            if let Some(extra) = positional.get(2) {
                eprintln!("project list takes at most one path (got extra {extra:?})\n{USAGE}");
                return ExitCode::from(2);
            }
            ToolRequest::list(
                new_operation_id(ToolKind::List),
                ListArgs {
                    path: positional.get(1).cloned(),
                    depth,
                },
                ToolLimits::listing(),
            )
        }
        "read" => {
            let Some(path) = positional.get(1).cloned() else {
                eprintln!("project read requires a path\n{USAGE}");
                return ExitCode::from(2);
            };
            if let Some(extra) = positional.get(4) {
                eprintln!("project read takes a path and at most start and end lines (got extra {extra:?})\n{USAGE}");
                return ExitCode::from(2);
            }
            let (start, end) = match (positional.get(2), positional.get(3)) {
                (None, None) => (None, None),
                (Some(start), Some(end)) => match (start.parse::<usize>(), end.parse::<usize>()) {
                    (Ok(start), Ok(end)) => (Some(start), Some(end)),
                    _ => {
                        eprintln!("line numbers must be positive integers");
                        return ExitCode::from(2);
                    }
                },
                _ => {
                    eprintln!("project read takes a path and optionally start and end lines");
                    return ExitCode::from(2);
                }
            };
            ToolRequest::read(
                new_operation_id(ToolKind::Read),
                ReadArgs {
                    path,
                    start_line: start,
                    end_line: end,
                },
                ToolLimits::reading(),
            )
        }
        "search" => {
            let query = positional[1..].join(" ");
            if query.trim().is_empty() {
                eprintln!("project search requires a query\n{USAGE}");
                return ExitCode::from(2);
            }
            ToolRequest::search(
                new_operation_id(ToolKind::Search),
                SearchArgs {
                    query,
                    regex,
                    case_insensitive,
                    path: None,
                    globs,
                    context_lines: context,
                },
                ToolLimits::search(),
            )
        }
        other => {
            eprintln!("project: unknown action {other:?}; use list, read or search\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    println!(
        "workspace {} · {} · {}",
        workspace.name(),
        workspace.kind.label(),
        workspace.id()
    );
    let outcome = request.execute(&scope, &cancel);
    println!("{}", outcome.summary());
    for line in outcome.detail_lines() {
        println!("{line}");
    }
    if outcome.status.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Atlas source-graph inspection. Like `project`, naming an explicit `--root`
/// (or relying on the current directory) is the owner's authorization for a
/// command-line invocation; broad locations stay refused by the workspace model.
fn atlas(args: &[String]) -> ExitCode {
    use recall::project::{ProjectAccess, ProjectWorkspace};
    use recall::source_graph::{SourceIndex, SourceIndexLimits, SymbolNode};
    use recall::tools::{AuthorizedScope, Cancellation};
    if wants_help(args) {
        return print_help(Some("atlas"));
    }

    let mut root: Option<std::path::PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--root" => match args.get(index + 1) {
                Some(value) => {
                    root = Some(std::path::PathBuf::from(value));
                    index += 2;
                }
                None => {
                    eprintln!("--root needs a value");
                    return ExitCode::from(2);
                }
            },
            other if other.starts_with("--") => {
                eprintln!("atlas: unknown option {other:?}\n{USAGE}");
                return ExitCode::from(2);
            }
            other => {
                positional.push(other.to_string());
                index += 1;
            }
        }
    }
    let Some(action) = positional.first().cloned() else {
        eprintln!(
            "atlas requires an action: stats, symbols, inspect, dependencies, references or duplicates\n{USAGE}"
        );
        return ExitCode::from(2);
    };
    let max_positional = match action.as_str() {
        "stats" | "duplicates" => 1,
        "symbols" | "inspect" | "dependencies" | "references" => 2,
        _ => usize::MAX,
    };
    if positional.len() > max_positional {
        eprintln!("atlas {action}: too many arguments\n{USAGE}");
        return ExitCode::from(2);
    }
    let root = root.unwrap_or_else(|| {
        std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
    });
    let workspace = match ProjectWorkspace::open(&root) {
        Ok(workspace) => workspace,
        Err(error) => {
            eprintln!("atlas: {error}");
            return ExitCode::FAILURE;
        }
    };
    let authorized = match workspace.authorize(ProjectAccess::Trusted) {
        Ok(authorized) => authorized,
        Err(error) => {
            eprintln!("atlas: {error}");
            return ExitCode::FAILURE;
        }
    };
    let scope = match AuthorizedScope::open(&authorized) {
        Ok(scope) => scope,
        Err(failure) => {
            eprintln!("atlas: {failure}");
            return ExitCode::FAILURE;
        }
    };
    let mut source_index = SourceIndex::new(scope.workspace_id());
    let report = match source_index.index_scope(
        &scope,
        &SourceIndexLimits::defaults(),
        &Cancellation::new(),
    ) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("atlas: {error}");
            return ExitCode::FAILURE;
        }
    };
    let graph = source_index.graph();

    let resolve = |query: &str| -> Result<&SymbolNode, ExitCode> {
        let exact: Vec<&SymbolNode> = graph
            .nodes()
            .filter(|node| {
                node.qualified_path == query && recall::source_graph::is_declaration(node.kind)
            })
            .collect();
        if exact.len() == 1 {
            return Ok(exact[0]);
        }
        let by_name = graph.find_symbols(query, 50);
        if by_name.len() == 1 {
            return Ok(by_name[0]);
        }
        if by_name.is_empty() {
            eprintln!("atlas: no symbol matches {query:?}");
        } else {
            eprintln!("atlas: {query:?} is ambiguous; name one of:");
            for node in by_name {
                eprintln!("  {}", node.summary());
            }
        }
        Err(ExitCode::FAILURE)
    };

    match action.as_str() {
        "stats" => {
            let stats = source_index.stats();
            println!("workspace {} · {}", workspace.name(), stats.files);
            println!(
                "files {} · symbols {} · external targets {} · edges {}",
                stats.files, stats.symbols, stats.external_targets, stats.edges
            );
            let kinds: Vec<String> = stats
                .edges_by_kind
                .iter()
                .map(|(kind, count)| format!("{} {count}", kind.label()))
                .collect();
            println!("edges: {}", kinds.join(" · "));
            let confidence: Vec<String> = stats
                .edges_by_confidence
                .iter()
                .map(|(confidence, count)| format!("{} {count}", confidence.label()))
                .collect();
            println!("confidence: {}", confidence.join(" · "));
            println!(
                "unresolved references {} · ambiguous references {} · recovered files {}",
                stats.unresolved_references, stats.ambiguous_references, stats.recovered_files
            );
            println!(
                "duplicate candidates {} (exact {} · structural {} · unresolved semantic {})",
                stats.duplicate_candidates,
                stats.exact_duplicates,
                stats.structural_similarities,
                stats.unresolved_semantic_similarities
            );
            println!("{}", report.summary());
        }
        "symbols" => {
            let limit = 200;
            let mut shown = 0;
            let nodes: Vec<&SymbolNode> = match positional.get(1) {
                Some(query) => graph.search_symbols(query, limit),
                None => graph
                    .nodes()
                    .filter(|node| recall::source_graph::is_declaration(node.kind))
                    .take(limit)
                    .collect(),
            };
            for node in &nodes {
                println!("{}", node.summary());
                shown += 1;
            }
            if shown == 0 {
                println!("no symbols");
            } else if shown >= limit {
                println!("… bounded at {limit}; refine the query");
            }
        }
        "inspect" => {
            let Some(query) = positional.get(1) else {
                eprintln!("atlas inspect requires a symbol\n{USAGE}");
                return ExitCode::from(2);
            };
            let node = match resolve(query) {
                Ok(node) => node,
                Err(code) => return code,
            };
            println!("{}", node.summary());
            println!(
                "id {} · digest {}",
                node.id,
                &node.file_digest[..12.min(node.file_digest.len())]
            );
            for edge in graph.incoming(&node.id) {
                println!("  ← {}", edge.summary());
            }
            for edge in graph.outgoing(&node.id) {
                println!("  → {}", edge.summary());
            }
        }
        "dependencies" => {
            let Some(query) = positional.get(1) else {
                eprintln!("atlas dependencies requires a symbol\n{USAGE}");
                return ExitCode::from(2);
            };
            let node = match resolve(query) {
                Ok(node) => node,
                Err(code) => return code,
            };
            println!("{}", node.summary());
            let edges = graph.dependencies_of(&node.id, 100);
            if edges.is_empty() {
                println!("no outgoing dependencies");
            }
            for edge in edges {
                println!("  → {}", edge.summary());
            }
        }
        "references" => {
            let Some(query) = positional.get(1) else {
                eprintln!("atlas references requires a symbol\n{USAGE}");
                return ExitCode::from(2);
            };
            let node = match resolve(query) {
                Ok(node) => node,
                Err(code) => return code,
            };
            println!("{}", node.summary());
            let edges = graph.references_to(&node.id, 100);
            if edges.is_empty() {
                println!("no references");
            }
            for edge in edges {
                println!("  ← {}", edge.summary());
            }
        }
        "duplicates" => {
            let candidates = source_index.duplicate_candidates();
            if candidates.is_empty() {
                println!("no duplicate candidates");
            }
            for candidate in candidates {
                println!("{}", candidate.summary());
                println!(
                    "  lines {}–{} ↔ {}–{}",
                    candidate.left_span.start_line,
                    candidate.left_span.end_line,
                    candidate.right_span.start_line,
                    candidate.right_span.end_line
                );
            }
        }
        other => {
            eprintln!(
                "atlas: unknown action {other:?}; use stats, symbols, inspect, dependencies, references or duplicates\n{USAGE}"
            );
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn demo(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("demo"));
    }
    if !no_arguments("demo", args) {
        return ExitCode::from(2);
    }
    println!("{}", recall::demo::render_report());
    ExitCode::SUCCESS
}

/// Long-context demonstration: graph evidence, an explicitly accounted
/// full-context packet and (owner-run) one live measurement.
fn longcontext(args: &[String]) -> ExitCode {
    use recall::longcontext::{self, LongContextOptions};
    if wants_help(args) {
        return print_help(Some("longcontext"));
    }
    let current = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut options = LongContextOptions::new(current);
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--project" => match args.get(index + 1) {
                Some(value) => {
                    options.project_dir = std::path::PathBuf::from(value);
                    index += 2;
                }
                None => {
                    eprintln!("--project needs a directory");
                    return ExitCode::from(2);
                }
            },
            "--question" => match args.get(index + 1) {
                Some(value) => {
                    options.question = value.clone();
                    index += 2;
                }
                None => {
                    eprintln!("--question needs text");
                    return ExitCode::from(2);
                }
            },
            "--symbol" => match args.get(index + 1) {
                Some(value) => {
                    options.symbol = Some(value.clone());
                    index += 2;
                }
                None => {
                    eprintln!("--symbol needs a name");
                    return ExitCode::from(2);
                }
            },
            "--expect" => match args.get(index + 1) {
                Some(value) => {
                    options.expect.push(value.clone());
                    index += 2;
                }
                None => {
                    eprintln!("--expect needs text");
                    return ExitCode::from(2);
                }
            },
            "--full-budget" => match args.get(index + 1).map(|value| value.parse::<u64>()) {
                Some(Ok(value)) if value > 0 => {
                    options.full_budget = value;
                    index += 2;
                }
                _ => {
                    eprintln!("--full-budget needs a positive byte count");
                    return ExitCode::from(2);
                }
            },
            "--live" => {
                options.live = true;
                index += 1;
            }
            "--show-packet" => {
                options.show_packet = true;
                index += 1;
            }
            "--json" => {
                json = true;
                index += 1;
            }
            other => {
                eprintln!("longcontext: unknown option {other:?}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    match longcontext::run(&options) {
        Ok(report) => {
            let runs = std::path::PathBuf::from("runs");
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis())
                .unwrap_or(0);
            let record = runs.join(format!("longcontext-{stamp}.json"));
            let record_json = longcontext::record_json(&report);
            if json {
                println!("{record_json}");
            } else {
                println!("{}", longcontext::render(&report, options.show_packet));
            }
            // The record embeds project source excerpts. Credential-like
            // content from an indexed file is never copied into a new file.
            if let Some(found) = recall::privacy::find(&record_json) {
                eprintln!(
                    "longcontext: the record contains what looks like a {} from the project sources; it was not saved to {}",
                    found.kind.label(),
                    record.display()
                );
                return ExitCode::FAILURE;
            }
            match std::fs::create_dir_all(&runs).and_then(|_| std::fs::write(&record, record_json))
            {
                Ok(()) => {
                    if !json {
                        println!("record: {}", record.display());
                    }
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!(
                        "longcontext: the report above was measured but the record was not saved to {}: {error}",
                        record.display()
                    );
                    ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            eprintln!("longcontext: {error}");
            ExitCode::FAILURE
        }
    }
}

fn support(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("support"));
    }
    if !no_arguments("support", args) {
        return ExitCode::from(2);
    }
    println!(
        "{:<36} {:<14} {:<9} {:<30} notes",
        "target", "CLI", "desktop", "credential store"
    );
    for row in recall::platform::support_matrix() {
        println!(
            "{:<36} {:<14} {:<9} {:<30} {}",
            row.target,
            row.cli.label(),
            row.desktop.label(),
            row.credential_store,
            row.notes
        );
    }
    ExitCode::SUCCESS
}

/// Interactive session. Installs a Ctrl+C handler that requests cancellation
/// instead of killing the process mid-conversation.
fn chat(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("chat"));
    }
    let mut plain = false;
    for flag in args {
        if flag == "--plain" {
            plain = true;
        } else {
            eprintln!("recall chat: unknown option {flag:?}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    }
    let interactive = std::io::stdin().is_terminal();
    // The full-screen workspace is the default on a terminal; --plain and
    // redirected input keep the line-based REPL.
    if interactive && !plain {
        return tui_command(&[]);
    }
    let mut auth = AuthState::resolve();
    let mut transport = SubqChatTransport::default_timeout();
    let cancel = Arc::new(AtomicBool::new(false));
    let _ = ctrlc::set_handler({
        let flag = Arc::clone(&cancel);
        move || flag.store(true, Ordering::SeqCst)
    });
    let options = SessionOptions {
        interactive,
        case: CaseId::A,
    };
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout();
    let mut read_key = |out: &mut std::io::Stdout| recall::chat::prompt_key(out);
    let exit = run_session(
        &mut input,
        &mut output,
        &mut auth,
        &mut transport,
        &cancel,
        &options,
        &mut read_key,
    );
    match exit {
        SessionExit::Quit | SessionExit::EndOfInput => ExitCode::SUCCESS,
    }
}

/// Resolve a credential from the OS store or SUBQ_API_KEY for live commands.
fn live_transport() -> Result<SubqHttpTransport, String> {
    let auth = AuthState::resolve();
    match auth.key() {
        Some(key) => Ok(SubqHttpTransport::new(
            SUBQ_ENDPOINT,
            key.to_string(),
            std::time::Duration::from_secs(120),
        )),
        None => Err(String::from(
            "no credential: log in with `recall chat` or set SUBQ_API_KEY",
        )),
    }
}

fn parse_case_and_mode(args: &[String], command: &str) -> Result<(CaseId, &'static str), ExitCode> {
    let mut case = None;
    let mut offline = false;
    let mut dry_run = false;
    let mut live = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--case" => {
                let Some(label) = args.get(index + 1) else {
                    eprintln!("--case needs a value\n{USAGE}");
                    return Err(ExitCode::from(2));
                };
                case = CaseId::from_label(label);
                if case.is_none() {
                    eprintln!("unknown case {label:?}; expected A, B or C");
                    return Err(ExitCode::from(2));
                }
                index += 2;
            }
            "--offline" => {
                offline = true;
                index += 1;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            "--live" => {
                live = true;
                index += 1;
            }
            other => {
                eprintln!("unexpected argument {other:?}\n{USAGE}");
                return Err(ExitCode::from(2));
            }
        }
    }
    // A dry run is a preview: it never contacts a provider, so asking for
    // both is contradictory rather than "last flag wins".
    if live && dry_run {
        eprintln!("{command}: --live and --dry-run cannot be combined");
        return Err(ExitCode::from(2));
    }
    if live && offline {
        eprintln!("{command}: --live and --offline cannot be combined");
        return Err(ExitCode::from(2));
    }
    let mode = if dry_run {
        "dry-run"
    } else if live {
        "live"
    } else {
        "offline"
    };
    let Some(case) = case else {
        eprintln!("{command} requires --case A|B|C\n{USAGE}");
        return Err(ExitCode::from(2));
    };
    Ok((case, mode))
}

fn decide(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("decide"));
    }
    let (case, mode) = match parse_case_and_mode(args, "decide") {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let request = DecisionRequest::from_case(&recall::fixture::case(case));
    match mode {
        "dry-run" => {
            println!("{}", dry_run_manifest(&request));
            ExitCode::SUCCESS
        }
        "offline" => {
            let scripted = offline_script(case);
            let mut transport = FakeTransport::new(vec![scripted[0].clone()]);
            report_decision(&mut transport, &request)
        }
        "live" => match live_transport() {
            Ok(mut transport) => report_decision(&mut transport, &request),
            Err(error) => {
                eprintln!("live unavailable: {error}");
                ExitCode::FAILURE
            }
        },
        _ => unreachable!(),
    }
}

fn report_decision<T: recall::transport::Transport>(
    transport: &mut T,
    request: &DecisionRequest,
) -> ExitCode {
    match transport.complete(request) {
        Ok(outcome) => {
            println!("decision: {}", outcome.decision.summary());
            println!("{}", outcome.receipt.to_json());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("decision failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("run"));
    }
    let (case, mode) = match parse_case_and_mode(args, "run") {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let mut config = RunConfig::new(case, orion_workspace(), "C77");
    config.mode = mode;
    if mode == "dry-run" {
        return run_preview(&config);
    }
    let record = match mode {
        "live" => match live_transport() {
            Ok(mut transport) => execute(&config, &mut transport),
            Err(error) => {
                eprintln!("live unavailable: {error}");
                return ExitCode::FAILURE;
            }
        },
        _ => {
            let mut transport = FakeTransport::new(offline_script(case));
            execute(&config, &mut transport)
        }
    };
    let saved = match record.save(Path::new("runs")) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("could not save run record: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "run {} · mode {} · status {}",
        record.run_id,
        record.mode,
        record.status.label()
    );
    if let Some(detail) = record.status.detail() {
        println!("detail: {detail}");
    }
    if let Some(question) = &record.clarification {
        println!("question: {question}");
    }
    if let Some(diff) = &record.diff {
        println!("{diff}");
    }
    println!(
        "requests: {} · repairs: {}",
        record.request_count, record.repair_attempts
    );
    println!("record: {}", saved.display());
    match record.status {
        RunStatus::Verified | RunStatus::AskedForClarification => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// Preview-only `run --dry-run`: show the request that would be sent and the
/// planned steps without calling any transport, running the harness, changing
/// a workspace or writing a run record.
fn run_preview(config: &RunConfig) -> ExitCode {
    let case = recall::fixture::case(config.case);
    let request = DecisionRequest::for_workspace(&case, &config.workspace, config.target);
    println!(
        "run preview: case {} · target {} · mode offline (dry run)",
        config.case.label(),
        config.target
    );
    println!("run id (if executed): {}", config.run_id);
    println!("workspace files:");
    for file in &config.workspace.files {
        println!(
            "  {} · {} · sha256 {}",
            file.id,
            file.path,
            &file.digest()[..12]
        );
    }
    println!();
    println!("{}", dry_run_manifest(&request));
    println!("scripted replies: {}", offline_script(config.case).len());
    println!(
        "planned requests: at most {} (one bounded repair)",
        recall::run::MAX_REQUESTS
    );
    println!("no transport call · no harness execution · no workspace change · no run record");
    ExitCode::SUCCESS
}

fn replay(args: &[String]) -> ExitCode {
    if wants_help(args) {
        return print_help(Some("replay"));
    }
    let Some(run_id) = args.first() else {
        eprintln!("replay requires a run id\n{USAGE}");
        return ExitCode::from(2);
    };
    if let Some(extra) = args.get(1) {
        eprintln!("replay takes one run id (got extra argument {extra:?})\n{USAGE}");
        return ExitCode::from(2);
    }
    match RunRecord::replay(Path::new("runs"), run_id) {
        Ok(record) => {
            println!("{record}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("could not replay {run_id:?}: {error}");
            // An invalid identifier is a usage error; a missing or corrupt
            // record is a runtime failure.
            if error.kind() == std::io::ErrorKind::InvalidInput {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn compare(args: &[String]) -> ExitCode {
    use recall::arms::Arm;
    use recall::comparison::{ablate, run_comparison};
    use recall::snapshot::synthetic_orion_snapshot;
    use recall::transport::{FakeTransport, Step};
    if wants_help(args) {
        return print_help(Some("compare"));
    }
    // Only the offline fixture exists. `--offline` is accepted because the
    // usage has always advertised it; anything else is refused rather than
    // silently ignored.
    for argument in args {
        if argument != "--offline" {
            eprintln!("compare: unsupported argument {argument:?} (only --offline exists)");
            eprintln!("try `recall compare --help`");
            return ExitCode::from(2);
        }
    }

    let snapshot = synthetic_orion_snapshot();
    let case = CaseId::A;
    let mut transports = |arm: Arm| -> Box<dyn recall::transport::Transport> {
        let content = match arm {
            // Scripted stand-ins: correct for the evidence-rich arms, wrong
            // for recent history, which never sees the exception context.
            Arm::RecentHistory => {
                r#"{"action":"reuse","candidate":"c2","question":null,"evidence":["S05"],"competing_interpretation":null,"separating_input":null,"change":null}"#
            }
            _ => {
                r#"{"action":"reuse","candidate":"c1","question":null,"evidence":["S01","S06","S07"],"competing_interpretation":null,"separating_input":null,"change":null}"#
            }
        };
        Box::new(FakeTransport::new(vec![Step::success(content)]))
    };
    let mut record = run_comparison(case, &snapshot, "offline-scripted", 4, &mut transports);

    let full_decision = record
        .arms
        .iter()
        .find(|arm| arm.arm == Arm::FullContext)
        .and_then(|arm| arm.decision.clone());
    let mut attempts = 0;
    let mut ablation_transport = || -> Box<dyn recall::transport::Transport> {
        attempts += 1;
        let content = if attempts == 1 {
            r#"{"action":"reuse","candidate":"c2","question":null,"evidence":["S01","S14"],"competing_interpretation":null,"separating_input":null,"change":null}"#
        } else {
            r#"{"action":"reuse","candidate":"c1","question":null,"evidence":["S01","S06"],"competing_interpretation":null,"separating_input":null,"change":null}"#
        };
        Box::new(FakeTransport::new(vec![Step::success(content)]))
    };
    record.ablation = Some(ablate(
        case,
        &snapshot,
        "S06",
        full_decision,
        &mut ablation_transport,
    ));

    let runs = Path::new("runs");
    let json_id = format!(
        "comparison-{}-{}",
        record.mode,
        &record.snapshot_digest[..8]
    );
    if let Err(error) = std::fs::create_dir_all(runs) {
        eprintln!("could not create runs/: {error}");
        return ExitCode::FAILURE;
    }
    let json_path = runs.join(format!("{json_id}.json"));
    let scorecard_path = runs.join(format!("{json_id}.scorecard.md"));
    if let Err(error) = std::fs::write(&json_path, record.to_json()) {
        eprintln!(
            "comparison ran but the record was not saved to {}: {error}",
            json_path.display()
        );
        return ExitCode::FAILURE;
    }
    if let Err(error) = std::fs::write(&scorecard_path, record.to_markdown()) {
        eprintln!(
            "the JSON record was saved to {} but the scorecard was not saved to {}: {error}",
            json_path.display(),
            scorecard_path.display()
        );
        return ExitCode::FAILURE;
    }
    println!("{}", record.to_markdown());
    println!(
        "saved: {} and {}",
        json_path.display(),
        scorecard_path.display()
    );
    ExitCode::SUCCESS
}

fn journal_demo(args: &[String]) -> ExitCode {
    use recall::journal::{Journal, MockWorker, OperationState, Recovery, WorkerOutcome};
    if wants_help(args) {
        return print_help(Some("journal"));
    }
    if !no_arguments("journal", args) {
        return ExitCode::from(2);
    }

    let path =
        std::env::temp_dir().join(format!("recall-journal-demo-{}.json", std::process::id()));
    std::fs::remove_file(&path).ok();
    let worker = MockWorker::new(WorkerOutcome::CrashBeforeReceipt);
    let mut journal = match Journal::open(&path) {
        Ok(journal) => journal,
        Err(error) => {
            eprintln!("journal error: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = journal
        .record_intent("op-demo", "args-demo")
        .and_then(|_| worker.dispatch(&mut journal, "op-demo"))
    {
        eprintln!("dispatch error: {error}");
        return ExitCode::FAILURE;
    }
    println!(
        "dispatched once, observer interrupted, journal state: {}",
        journal.get("op-demo").unwrap().state.label()
    );

    let mut reopened = match Journal::open(&path) {
        Ok(journal) => journal,
        Err(error) => {
            eprintln!("journal error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let recovery = reopened.recover("op-demo", &worker);
    let state = reopened.get("op-demo").unwrap().state;
    std::fs::remove_file(&path).ok();
    match recovery {
        Recovery::Completed(receipt) => {
            println!("recovered receipt {receipt} without re-execution");
            println!("worker executions: {}", worker.executions());
            println!("final journal state: {}", state.label());
            if state == OperationState::Succeeded && worker.executions() == 1 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        other => {
            eprintln!("unexpected recovery: {other:?}");
            ExitCode::FAILURE
        }
    }
}

/// Experimental full-screen terminal interface (PR A: launch and welcome).
/// Full-screen workspace. Launch flags select the initial location; the
/// startup preference covers the rest.
fn tui_command(args: &[String]) -> ExitCode {
    use recall::tui::theme::Theme;
    use recall::tui::LaunchOptions;
    if wants_help(args) {
        return print_help(Some("tui"));
    }
    if !std::io::stdin().is_terminal() {
        eprintln!("recall tui requires an interactive terminal");
        return ExitCode::from(2);
    }
    let mut options = LaunchOptions::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--home" => {
                options.home = true;
                index += 1;
            }
            "--resume" => {
                options.resume = true;
                index += 1;
            }
            "--project" => {
                let Some(path) = args.get(index + 1) else {
                    eprintln!("--project needs a path");
                    return ExitCode::from(2);
                };
                options.workspace = Some(std::path::PathBuf::from(path));
                index += 2;
            }
            other if other.starts_with('-') => {
                eprintln!("recall tui: unknown option {other:?}");
                return ExitCode::from(2);
            }
            other => {
                if options.workspace.is_some() {
                    eprintln!("recall tui: only one project path is accepted");
                    return ExitCode::from(2);
                }
                options.workspace = Some(std::path::PathBuf::from(other));
                index += 1;
            }
        }
    }
    if options.home && options.resume {
        eprintln!("recall tui: --home and --resume cannot be combined");
        return ExitCode::from(2);
    }
    match recall::tui::run(Theme::from_env(), options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tui error: {error}");
            ExitCode::FAILURE
        }
    }
}
