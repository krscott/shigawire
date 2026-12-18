use std::env;
use std::io::{self, Write};
use std::process::ExitCode;

const VERSION: &str = concat!("shigawire ", env!("CARGO_PKG_VERSION"));
const HELP: &str = "\
Shigawire is an offline-first personal knowledge base.

Usage: shigawire [OPTIONS]

Options:
  -h, --help     Show this help
  -V, --version  Show the version";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let output = match args.next() {
        None => HELP,
        Some(arg) if arg == "-h" || arg == "--help" => HELP,
        Some(arg) if arg == "-V" || arg == "--version" => VERSION,
        Some(arg) => return unexpected(arg),
    };

    if let Some(extra) = args.next() {
        return unexpected(extra);
    }

    match writeln!(io::stdout(), "{output}") {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: cannot write output: {error}");
            ExitCode::FAILURE
        }
    }
}

fn unexpected(arg: std::ffi::OsString) -> ExitCode {
    let _ = writeln!(
        io::stderr(),
        "error: unexpected argument {arg:?}\nTry 'shigawire --help' for usage."
    );
    ExitCode::from(2)
}
