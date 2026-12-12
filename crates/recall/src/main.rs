//! Recall command-line entry point.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("demo") | None => {
            println!("{}", recall::demo::render_report());
            ExitCode::SUCCESS
        }
        Some("--version") | Some("-V") => {
            println!("recall {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("recall: unknown command {other:?}");
            eprintln!("usage: recall [demo|--version]");
            ExitCode::from(2)
        }
    }
}
