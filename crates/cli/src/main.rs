//! `gokoc`: the bot-turn-only CLI. It requires `GOKO_HOME` and
//! `GOKO_BOT_CAPABILITY`, connects to the running `gokod`, and never starts
//! one.

mod args;
mod commands;

use args::{Command, USAGE};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let command = match args::parse(&args) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("gokoc: {message}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let (Some(home), Some(token)) = (
        env_nonempty("GOKO_HOME"),
        env_nonempty("GOKO_BOT_CAPABILITY"),
    ) else {
        eprintln!("gokoc: run inside a Goko bot turn");
        return ExitCode::from(2);
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("gokoc: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(commands::run(PathBuf::from(home), token, command)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gokoc: {}", error.message);
            if let Some(hint) = error.hint {
                eprintln!("hint: {hint}");
            }
            ExitCode::FAILURE
        }
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(OsString::into_string)
        .and_then(Result::ok)
}

/// The usage text, for the tests.
#[allow(dead_code)]
pub fn usage() -> &'static str {
    USAGE
}

/// The command type, for the tests.
#[allow(dead_code)]
pub fn command_parse(args: &[String]) -> Result<Command, String> {
    args::parse(args)
}
