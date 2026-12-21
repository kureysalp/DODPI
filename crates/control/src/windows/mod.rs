//! The Windows implementation.

pub mod elevate;
pub mod install;
pub mod nrpt;
pub mod scm;

use std::path::{Path, PathBuf};

use crate::{ControlError, Error, Failure, ServiceState, ServiceStatus};

/// Name of the service in the service manager.
pub const SERVICE_NAME: &str = "DODPI";

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain([0]).collect()
}

impl From<Error> for ControlError {
    fn from(e: Error) -> Self {
        Self::Failed(match e.failure {
            // These say it all; Windows' own words would only follow them.
            Failure::NeedsAdmin | Failure::NotInstalled | Failure::PendingRemoval => {
                e.failure.message().to_owned()
            }
            _ => e.to_string(),
        })
    }
}

/// The program to run elevated: the one next to the interface.
fn helper() -> Result<PathBuf, ControlError> {
    std::env::current_exe()
        .map(|exe| exe.with_file_name(install::SERVICE_EXE))
        .map_err(|e| ControlError::Failed(format!("Could not locate DODPI: {e}")))
}

/// The program to run elevated for an existing service: its own copy, because
/// other programs of the user could have replaced the one next to the interface.
fn installed_helper() -> Result<PathBuf, ControlError> {
    match install::installed_exe() {
        Ok(exe) if exe.is_file() => Ok(exe),
        _ => helper(),
    }
}

fn run_helper(helper: &Path, arguments: &str) -> Result<(), ControlError> {
    if !helper.is_file() {
        return Err(ControlError::HelperMissing(helper.to_owned()));
    }
    check_exit(elevate::run(helper, arguments)?)
}

fn check_exit(code: u32) -> Result<(), ControlError> {
    match (code, Failure::from_code(code)) {
        (0, _) => Ok(()),
        (_, Some(failure)) => Err(ControlError::Failed(failure.message().to_owned())),
        (_, None) => Err(ControlError::Failed(format!(
            "{} (code {code:#x})",
            Failure::Unexpected.message()
        ))),
    }
}

pub(crate) fn status() -> Result<ServiceStatus, ControlError> {
    Ok(scm::status()?)
}

pub(crate) fn start() -> Result<(), ControlError> {
    let helper = helper()?;
    let installed = scm::status()?.state != ServiceState::NotInstalled;
    if installed && install::is_current(&helper) {
        match scm::start() {
            // An install that was cut short has not given users this right yet.
            Err(e) if e.failure == Failure::NeedsAdmin => {}
            result => return Ok(result?),
        }
    }
    run_helper(&helper, "install --start")
}

pub(crate) fn stop() -> Result<(), ControlError> {
    match scm::stop() {
        Err(e) if e.failure == Failure::NeedsAdmin => run_helper(&installed_helper()?, "stop"),
        result => Ok(result?),
    }
}

pub(crate) fn set_autostart(enabled: bool) -> Result<(), ControlError> {
    let status = scm::status()?;
    if status.autostart == enabled {
        return Ok(()); // also "off" while not installed: nothing to prompt for
    }
    match (status.state, enabled) {
        (ServiceState::NotInstalled, _) => run_helper(&helper()?, "install --autostart on"),
        (_, true) => run_helper(&installed_helper()?, "autostart on"),
        (_, false) => run_helper(&installed_helper()?, "autostart off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_needs_no_rights() {
        assert!(status().is_ok());
    }

    #[test]
    fn missing_helper_is_named() {
        let helper = Path::new(r"C:\no such folder\dodpi-service.exe");
        let error = run_helper(helper, "stop").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("dodpi-service.exe is missing.")
        );
        assert!(matches!(error, ControlError::HelperMissing(path) if path == helper));
    }

    #[test]
    fn helper_exit_codes_become_readable() {
        let text = |code| check_exit(code).unwrap_err().to_string();
        assert!(check_exit(0).is_ok());
        assert_eq!(text(10), Failure::AddressInUse.message());
        assert!(text(0xC000_0005).contains("0xc0000005"));
    }
}
