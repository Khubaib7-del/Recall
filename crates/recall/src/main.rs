//! Recall command-line entry point.

use recall::fixture::CaseId;
use recall::provider::DecisionRequest;
use recall::run::{execute, offline_script, RunConfig, RunRecord, RunStatus};
use recall::transport::{dry_run_manifest, FakeTransport, SubqHttpTransport};
use recall::workspace::orion_workspace;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: recall <demo|decide|run|replay|--version>

  demo                        offline fixture report (no network)
  decide --case A|B|C [mode]  one decision request for a fixture case
        --offline           scripted transport (default; no network)
        --dry-run           print the request manifest only
        --live              call the SubQ API (requires SUBQ_API_KEY)
  run --case A|B|C [mode]     full edit loop, saved under runs/
        --offline           scripted transport (default; no network)
        --live              call the SubQ API (requires SUBQ_API_KEY)
  replay <run-id>             print a saved run record (no network)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("demo") | None => {
            println!("{}", recall::demo::render_report());
            ExitCode::SUCCESS
        }
        Some("decide") => decide(&args[1..]),
        Some("run") => run(&args[1..]),
        Some("replay") => replay(&args[1..]),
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
        "live" => match SubqHttpTransport::from_env() {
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
        "live" => match SubqHttpTransport::from_env() {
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
