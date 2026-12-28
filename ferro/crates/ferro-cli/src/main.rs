use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("loc") {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        match ferro_core::loc::measure_ferro_workspace(&root) {
            Ok(report) => {
                print!("{}", report.format_table());
                return if report.within_budget() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                };
            }
            Err(err) => {
                eprintln!("ferro loc failed: {err}");
                return ExitCode::from(1);
            }
        }
    }
    println!("ferro 0.1.0");
    ExitCode::SUCCESS
}
