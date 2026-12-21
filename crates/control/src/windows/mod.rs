//! The Windows implementation.

pub mod elevate;
mod helper;
pub mod install;
pub mod nrpt;
pub mod scm;

use helper::Helper;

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

pub(crate) fn status() -> Result<ServiceStatus, ControlError> {
    Ok(scm::status()?)
}

pub(crate) fn start(built_in: Option<&'static [u8]>) -> Result<(), ControlError> {
    let helper = Helper::new(built_in)?;
    let installed = scm::status()?.state != ServiceState::NotInstalled;
    if installed && install::is_current(&helper) {
        match scm::start() {
            // An install that was cut short has not given users this right yet.
            Err(e) if e.failure == Failure::NeedsAdmin => {}
            result => return Ok(result?),
        }
    }
    helper.run("install --start")
}

pub(crate) fn stop(built_in: Option<&'static [u8]>) -> Result<(), ControlError> {
    match scm::stop() {
        Err(e) if e.failure == Failure::NeedsAdmin => Helper::installed(built_in)?.run("stop"),
        result => Ok(result?),
    }
}

pub(crate) fn set_autostart(
    built_in: Option<&'static [u8]>,
    enabled: bool,
) -> Result<(), ControlError> {
    let status = scm::status()?;
    if status.autostart == enabled {
        return Ok(()); // also "off" while not installed: nothing to prompt for
    }
    match (status.state, enabled) {
        (ServiceState::NotInstalled, _) => Helper::new(built_in)?.run("install --autostart on"),
        (_, true) => Helper::installed(built_in)?.run("autostart on"),
        (_, false) => Helper::installed(built_in)?.run("autostart off"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_needs_no_rights() {
        assert!(status().is_ok());
    }
}
