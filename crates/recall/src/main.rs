//! Recall command-line entry point.

use recall::fixture::CaseId;
use recall::provider::DecisionRequest;
use recall::transport::{dry_run_manifest, FakeTransport, Step, SubqHttpTransport, Transport};
use std::process::ExitCode;

const USAGE: &str = "usage: recall <demo|decide|--version>

  demo                        offline fixture report (no network)
  decide --case A|B|C [mode]  one decision request for a fixture case
        --offline           scripted transport (default; no network)
        --dry-run           print the request manifest only
        --live              call the SubQ API (requires SUBQ_API_KEY)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("demo") | None => {
            println!("{}", recall::demo::render_report());
            ExitCode::SUCCESS
        }
        Some("decide") => decide(&args[1..]),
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

fn decide(args: &[String]) -> ExitCode {
    let mut case = None;
    let mut mode = "offline";
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--case" => {
                let Some(label) = args.get(index + 1) else {
                    eprintln!("--case needs a value\n{USAGE}");
                    return ExitCode::from(2);
                };
                case = CaseId::from_label(label);
                if case.is_none() {
                    eprintln!("unknown case {label:?}; expected A, B or C");
                    return ExitCode::from(2);
                }
                index += 2;
            }
            "--offline" | "--dry-run" | "--live" => {
                mode = args[index].trim_start_matches("--");
                index += 1;
            }
            other => {
                eprintln!("unexpected argument {other:?}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(case) = case else {
        eprintln!("decide requires --case A|B|C\n{USAGE}");
        return ExitCode::from(2);
    };
    let request = DecisionRequest::from_case(&recall::fixture::case(case));

    match mode {
        "dry-run" => {
            println!("{}", dry_run_manifest(&request));
            ExitCode::SUCCESS
        }
        "offline" => {
            // Scripted transport: a plausible decision for the case, no network.
            let scripted = match case {
                CaseId::A => Step::success(
                    r#"{"action":"reuse","candidate":"c1","question":null,"evidence":["T19","T42","T68","C77"]}"#,
                ),
                CaseId::B => Step::success(
                    r#"{"action":"reuse","candidate":"c2","question":null,"evidence":["T03","T42","T68","C77"]}"#,
                ),
                CaseId::C => Step::success(
                    r#"{"action":"clarify","candidate":null,"question":"Which signing date applies to this agreement?","evidence":["T68","C77"]}"#,
                ),
            };
            let mut transport = FakeTransport::new(vec![scripted]);
            match transport.complete(&request) {
                Ok(outcome) => {
                    println!("mode: offline (scripted transport, no network)");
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
        "live" => {
            let mut transport = match SubqHttpTransport::from_env() {
                Ok(transport) => transport,
                Err(error) => {
                    eprintln!("live unavailable: {error}");
                    return ExitCode::FAILURE;
                }
            };
            match transport.complete(&request) {
                Ok(outcome) => {
                    println!("mode: live");
                    println!("decision: {}", outcome.decision.summary());
                    println!("{}", outcome.receipt.to_json());
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("live request failed: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => unreachable!("mode is restricted to known flags"),
    }
}
