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
    "usage: recall [tui|chat|demo|decide|run|replay|compare|journal|support|--version]

  (no arguments)              interactive session on a terminal; demo when piped
  chat                        interactive SubQ conversation (same as bare invocation)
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
  support                     print the platform support matrix";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {
            // Interactive terminals get the full-screen workspace; scripts
            // keep the stable default-command output.
            if std::io::stdin().is_terminal() {
                tui_command()
            } else {
                demo()
            }
        }
        Some("chat") => chat(&args[1..]),
        Some("tui") => tui_command(),
        Some("demo") => demo(),
        Some("decide") => decide(&args[1..]),
        Some("run") => run(&args[1..]),
        Some("replay") => replay(&args[1..]),
        Some("compare") => compare(),
        Some("journal") => journal_demo(),
        Some("support") => support(),
        Some("--version") | Some("-V") => {
            println!("recall {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("recall: unknown command {other:?}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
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
        return tui_command();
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
fn tui_command() -> ExitCode {
    use recall::tui::theme::Theme;
    if !std::io::stdin().is_terminal() {
        eprintln!("recall tui requires an interactive terminal");
        return ExitCode::from(2);
    }
    match recall::tui::run(Theme::from_env()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tui error: {error}");
            ExitCode::FAILURE
        }
    }
}
