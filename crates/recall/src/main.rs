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
    "usage: recall [tui|chat|demo|decide|run|replay|compare|journal|project|support|--version]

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
  support                     print the platform support matrix";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let interactive = std::io::stdin().is_terminal();
    match args.first().map(String::as_str) {
        None => {
            // Interactive terminals get the workspace; scripts keep the
            // stable default-command output.
            if interactive {
                tui_command(&[])
            } else {
                demo()
            }
        }
        Some("chat") => chat(&args[1..]),
        Some("tui") => tui_command(&args[1..]),
        // Launch flags and a bare project path.
        Some("--home") | Some("--resume") | Some("--project") => tui_command(&args),
        Some("demo") => demo(),
        Some("decide") => decide(&args[1..]),
        Some("run") => run(&args[1..]),
        Some("replay") => replay(&args[1..]),
        Some("compare") => compare(),
        Some("journal") => journal_demo(),
        Some("project") => project(&args[1..]),
        Some("support") => support(),
        Some("--version") | Some("-V") => {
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

/// Scriptable project inspection. Naming an explicit `--root` is the
/// authorization for a command-line invocation; broad locations stay refused.
fn project(args: &[String]) -> ExitCode {
    use recall::project::{ProjectAccess, ProjectWorkspace};
    use recall::tools::{
        new_operation_id, AuthorizedScope, Cancellation, ListArgs, ReadArgs, SearchArgs, ToolKind,
        ToolLimits, ToolRequest,
    };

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
        "list" => ToolRequest::list(
            new_operation_id(ToolKind::List),
            ListArgs {
                path: positional.get(1).cloned(),
                depth,
            },
            ToolLimits::listing(),
        ),
        "read" => {
            let Some(path) = positional.get(1).cloned() else {
                eprintln!("project read requires a path\n{USAGE}");
                return ExitCode::from(2);
            };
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

fn demo() -> ExitCode {
    println!("{}", recall::demo::render_report());
    ExitCode::SUCCESS
}

fn support() -> ExitCode {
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
    let mut mode = "offline";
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
            "--offline" | "--dry-run" | "--live" => {
                mode = match args[index].trim_start_matches("--") {
                    "offline" => "offline",
                    "dry-run" => "dry-run",
                    "live" => "live",
                    _ => unreachable!(),
                };
                index += 1;
            }
            other => {
                eprintln!("unexpected argument {other:?}\n{USAGE}");
                return Err(ExitCode::from(2));
            }
        }
    }
    let Some(case) = case else {
        eprintln!("{command} requires --case A|B|C\n{USAGE}");
        return Err(ExitCode::from(2));
    };
    Ok((case, mode))
}

fn decide(args: &[String]) -> ExitCode {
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
    let (case, mode) = match parse_case_and_mode(args, "run") {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let mut config = RunConfig::new(case, orion_workspace(), "C77");
    config.mode = mode;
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
        "run {} Â· mode {} Â· status {}",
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
        "requests: {} Â· repairs: {}",
        record.request_count, record.repair_attempts
    );
    println!("record: {}", saved.display());
    match record.status {
        RunStatus::Verified | RunStatus::AskedForClarification => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn replay(args: &[String]) -> ExitCode {
    let Some(run_id) = args.first() else {
        eprintln!("replay requires a run id\n{USAGE}");
        return ExitCode::from(2);
    };
    match RunRecord::replay(Path::new("runs"), run_id) {
        Ok(record) => {
            println!("{record}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("could not replay {run_id:?}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn compare() -> ExitCode {
    use recall::arms::Arm;
    use recall::comparison::{ablate, run_comparison};
    use recall::snapshot::synthetic_orion_snapshot;
    use recall::transport::{FakeTransport, Step};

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
    let _ = std::fs::write(runs.join(format!("{json_id}.json")), record.to_json());
    let _ = std::fs::write(
        runs.join(format!("{json_id}.scorecard.md")),
        record.to_markdown(),
    );
    println!("{}", record.to_markdown());
    println!("saved: runs/{json_id}.json and runs/{json_id}.scorecard.md");
    ExitCode::SUCCESS
}

fn journal_demo() -> ExitCode {
    use recall::journal::{Journal, MockWorker, OperationState, Recovery, WorkerOutcome};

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
    match recall::tui::run(Theme::from_env(), options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tui error: {error}");
            ExitCode::FAILURE
        }
    }
}
