//! `dodpi-service`: the Windows service, and a small command line to manage it.

mod args;
mod engine;
#[cfg(windows)]
mod logfile;
#[cfg(windows)]
mod service;

use std::process::ExitCode;

use args::Command;
use dodpi_control::{Error, Failure};

fn main() -> ExitCode {
    let arguments = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned());
    let command = match args::parse(arguments) {
        Ok(command) => command,
        Err(message) => {
            eprintln!("{message}\n\n{}", args::USAGE);
            return ExitCode::from(Failure::Usage.code());
        }
    };
    let result = match command {
        Command::Help => {
            println!("DODPI {}\n\n{}", env!("CARGO_PKG_VERSION"), args::USAGE);
            Ok(())
        }
        Command::Run(config) => engine::run_in_foreground(config),
        command => manage(command),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(e.failure.code())
        }
    }
}

#[cfg(windows)]
fn manage(command: Command) -> Result<(), Error> {
    use dodpi_control::windows::{install, scm};

    let result = match command {
        Command::Status => return print_status(),
        Command::Service => return service::dispatch(),
        Command::Install { autostart, start } => install::install(autostart, start),
        Command::Uninstall => install::uninstall(),
        Command::Start => scm::start(),
        Command::Stop => scm::stop(),
        Command::Autostart(enabled) => scm::set_autostart(enabled),
        Command::Help | Command::Run(_) => unreachable!("handled in main"),
    };
    if let Err(e) = &result {
        log_failure(e);
    }
    result
}

/// The interface runs this program without a window, so the console text is
/// lost. Works only as administrator; others see the text.
#[cfg(windows)]
fn log_failure(e: &Error) {
    use std::io::Write;

    let Ok(dir) = dodpi_control::windows::install::log_dir() else {
        return;
    };
    // Do not create the folder: it may just have been uninstalled.
    if dir.parent().is_some_and(|installed| installed.is_dir())
        && let Ok(mut log) = logfile::LogFile::open(&dir)
    {
        let command: Vec<_> = std::env::args().skip(1).collect();
        let _ = writeln!(log, "helper: {}: {e}", command.join(" "));
    }
}

#[cfg(windows)]
fn print_status() -> Result<(), Error> {
    use dodpi_control::ServiceState::*;

    let status = dodpi_control::windows::scm::status()?;
    let state = match status.state {
        NotInstalled => "not installed",
        Stopped => "stopped",
        Starting => "starting",
        Running => "running",
        Stopping => "stopping",
    };
    println!("State:     {state}");
    println!("Autostart: {}", if status.autostart { "on" } else { "off" });
    Ok(())
}

#[cfg(not(windows))]
fn manage(_: Command) -> Result<(), Error> {
    Err(Failure::Unsupported.into())
}
