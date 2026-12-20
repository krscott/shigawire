use std::io::{self, Write};
use std::process::ExitCode;

use clap::{CommandFactory, Parser};

/// Shigawire is an offline-first personal knowledge base.
#[derive(Parser)]
#[command(version)]
struct Cli {}

fn main() -> ExitCode {
    let output = match Cli::try_parse() {
        Ok(_) => Cli::command().print_help(),
        Err(error) if error.use_stderr() => error.exit(),
        Err(info) => info.print(),
    };

    match output {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: cannot write output: {error}");
            ExitCode::FAILURE
        }
    }
}
