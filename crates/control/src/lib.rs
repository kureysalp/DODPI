//! Everything that touches the operating system: service control, DNS policy,
//! installation and elevation. The interface only depends on [`Controller`].

mod failure;
#[cfg(windows)]
pub mod windows;

use std::path::PathBuf;

pub use failure::{Error, Failure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    NotInstalled,
    Stopped,
    Starting,
    Running,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceStatus {
    pub state: ServiceState,
    /// Whether the service starts together with the operating system.
    pub autostart: bool,
}

#[derive(Debug)]
pub enum ControlError {
    /// The user declined the administrator prompt.
    ElevationDeclined,
    /// `dodpi-service` is not next to the interface executable.
    HelperMissing(PathBuf),
    /// The operation ran and failed; the text is fit to show to the user.
    Failed(String),
    /// Not implemented on this operating system.
    Unsupported,
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ElevationDeclined => write!(f, "Administrator permission was declined"),
            Self::HelperMissing(p) => write!(
                f,
                "{} is missing. Extract all DODPI files into one folder and try again",
                p.file_name().unwrap_or(p.as_os_str()).display()
            ),
            Self::Failed(m) => write!(f, "{m}"),
            Self::Unsupported => write!(f, "Not supported on this operating system"),
        }
    }
}

impl std::error::Error for ControlError {}

/// What the interface needs from the system. Calls may block for several
/// seconds (an administrator prompt can appear), so never call them on the UI
/// thread. `status` never prompts.
pub trait Controller: Send + Sync {
    fn status(&self) -> Result<ServiceStatus, ControlError>;
    /// Installs the service first when needed.
    fn start(&self) -> Result<(), ControlError>;
    fn stop(&self) -> Result<(), ControlError>;
    /// Installs the service first when needed, without starting it.
    fn set_autostart(&self, enabled: bool) -> Result<(), ControlError>;
}

/// The real implementation.
#[derive(Debug, Default)]
pub struct SystemController {
    /// The contents of `dodpi-service.exe`, if it is part of the interface.
    /// Without it, the file has to be next to the interface.
    pub built_in_helper: Option<&'static [u8]>,
}

#[cfg(windows)]
impl Controller for SystemController {
    fn status(&self) -> Result<ServiceStatus, ControlError> {
        windows::status()
    }
    fn start(&self) -> Result<(), ControlError> {
        windows::start(self.built_in_helper)
    }
    fn stop(&self) -> Result<(), ControlError> {
        windows::stop(self.built_in_helper)
    }
    fn set_autostart(&self, enabled: bool) -> Result<(), ControlError> {
        windows::set_autostart(self.built_in_helper, enabled)
    }
}

#[cfg(not(windows))]
impl Controller for SystemController {
    fn status(&self) -> Result<ServiceStatus, ControlError> {
        Err(ControlError::Unsupported)
    }
    fn start(&self) -> Result<(), ControlError> {
        Err(ControlError::Unsupported)
    }
    fn stop(&self) -> Result<(), ControlError> {
        Err(ControlError::Unsupported)
    }
    fn set_autostart(&self, _enabled: bool) -> Result<(), ControlError> {
        Err(ControlError::Unsupported)
    }
}
