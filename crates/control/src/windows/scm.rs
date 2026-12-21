//! The service's entry in the Windows service manager.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows_service::service::{
    Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceExitCode,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType,
    ServiceState as Scm, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows_sys::Win32::System::Services::SetServiceObjectSecurity;

use super::{SERVICE_NAME, wide};
use crate::{Error, Failure, ServiceState, ServiceStatus};

/// How long the service may take to start or stop.
const PATIENCE: Duration = Duration::from_secs(30);

/// Who may do what with the service. SYSTEM and administrators get what they
/// have on any service. Interactive users (IU) can read its configuration and
/// state (CC LC SW LO RC), start (RP) and stop (WP) it. They must never get
/// DC, WD or WO: with those they could make it run any program as SYSTEM.
const SERVICE_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)\
    (A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
    (A;;CCLCSWRPWPLORC;;;IU)";

impl From<windows_service::Error> for Error {
    fn from(e: windows_service::Error) -> Self {
        let windows_service::Error::Winapi(e) = e else {
            return Error::new(Failure::ServiceManager, e);
        };
        let failure = match e.raw_os_error().unwrap_or_default() as u32 {
            ERROR_ACCESS_DENIED => Failure::NeedsAdmin,
            ERROR_SERVICE_DOES_NOT_EXIST => Failure::NotInstalled,
            ERROR_SERVICE_MARKED_FOR_DELETE => Failure::PendingRemoval,
            _ => Failure::ServiceManager,
        };
        Error::new(failure, e)
    }
}

pub(super) fn open(name: &str, access: ServiceAccess) -> Result<Service, Error> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    Ok(manager.open_service(name, access)?)
}

pub fn status() -> Result<ServiceStatus, Error> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::QUERY_CONFIG;
    let service = match open(SERVICE_NAME, access) {
        Err(e) if e.failure == Failure::NotInstalled => {
            return Ok(ServiceStatus {
                state: ServiceState::NotInstalled,
                autostart: false,
            });
        }
        service => service?,
    };
    Ok(ServiceStatus {
        state: match service.query_status()?.current_state {
            Scm::Stopped => ServiceState::Stopped,
            Scm::StartPending => ServiceState::Starting,
            Scm::StopPending => ServiceState::Stopping,
            // The service cannot be paused.
            Scm::Running | Scm::ContinuePending | Scm::PausePending | Scm::Paused => {
                ServiceState::Running
            }
        },
        autostart: service.query_config()?.start_type == ServiceStartType::AutoStart,
    })
}

/// Waits until the service has left a passing state.
fn wait_while(
    service: &Service,
    passing: Scm,
) -> Result<windows_service::service::ServiceStatus, Error> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let status = service.query_status()?;
        if status.current_state != passing {
            return Ok(status);
        }
        if Instant::now() > deadline {
            return Err(Failure::Timeout.into());
        }
        sleep(Duration::from_millis(100));
    }
}

/// Returns once the service runs, or with the reason it does not.
pub fn start() -> Result<(), Error> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::START;
    let service = open(SERVICE_NAME, access)?;
    wait_while(&service, Scm::StopPending)?;
    match service.start::<&str>(&[]) {
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_SERVICE_ALREADY_RUNNING as i32) => {}
        result => result?,
    }
    let status = wait_while(&service, Scm::StartPending)?;
    match (status.current_state, status.exit_code) {
        (Scm::Running, _) => Ok(()),
        (_, ServiceExitCode::ServiceSpecific(code)) => Err(Failure::from_code(code)
            .unwrap_or(Failure::Unexpected)
            .into()),
        (_, ServiceExitCode::Win32(code)) => Err(Error::new(
            Failure::Unexpected,
            io::Error::from_raw_os_error(code as i32),
        )),
    }
}

/// Returns once the service has stopped. Fine if it was not running.
pub fn stop() -> Result<(), Error> {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP;
    let service = open(SERVICE_NAME, access)?;
    // It does not accept a stop request while starting.
    if wait_while(&service, Scm::StartPending)?.current_state == Scm::Stopped {
        return Ok(());
    }
    match service.stop() {
        // Stopped, or was already stopping, in the meantime.
        Err(windows_service::Error::Winapi(e))
            if matches!(
                e.raw_os_error().unwrap_or_default() as u32,
                ERROR_SERVICE_NOT_ACTIVE | ERROR_SERVICE_CANNOT_ACCEPT_CTRL
            ) => {}
        result => {
            result?;
        }
    }
    let deadline = Instant::now() + PATIENCE;
    while service.query_status()?.current_state != Scm::Stopped {
        if Instant::now() > deadline {
            return Err(Failure::Timeout.into());
        }
        sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn service_info(exe: PathBuf, autostart: bool) -> ServiceInfo {
    ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: "DODPI (Discord access)".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: if autostart {
            ServiceStartType::AutoStart
        } else {
            ServiceStartType::OnDemand
        },
        error_control: ServiceErrorControl::Normal,
        executable_path: exe, // quoted by windows-service
        launch_arguments: vec!["service".into()],
        dependencies: vec![],
        account_name: Some("LocalSystem".into()),
        account_password: None,
    }
}

/// Creates or updates the entry. Without `autostart`, keeps what it was;
/// a new service starts on demand.
pub(super) fn register(exe: &Path, autostart: Option<bool>) -> Result<(), Error> {
    let current = status()?;
    let info = service_info(exe.to_owned(), autostart.unwrap_or(current.autostart));
    let service = if current.state == ServiceState::NotInstalled {
        let access = ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE;
        ServiceManager::local_computer(None::<&str>, access)?
            .create_service(&info, ServiceAccess::ALL_ACCESS)?
    } else {
        let service = open(SERVICE_NAME, ServiceAccess::ALL_ACCESS)?;
        service.change_config(&info)?;
        service
    };
    service.set_description("Makes Discord reachable. Leaves all other traffic alone.")?;

    // After a crash. The last action repeats. Not after an orderly stop with
    // an error, such as a port in use, which a restart would not cure.
    let restart = |seconds| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(seconds),
    };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(1), restart(5), restart(60)]),
    })?;

    let security = SecurityDescriptor::parse(SERVICE_SDDL)
        .map_err(|e| Error::new(Failure::ServiceManager, e))?;
    // SAFETY: both the handle and the descriptor are valid during the call.
    if unsafe {
        SetServiceObjectSecurity(service.raw_handle(), DACL_SECURITY_INFORMATION, security.0)
    } == 0
    {
        return Err(Error::new(
            Failure::ServiceManager,
            io::Error::last_os_error(),
        ));
    }
    Ok(())
}

/// Changes the start type. Needs administrator rights.
pub fn set_autostart(enabled: bool) -> Result<(), Error> {
    let exe = super::install::installed_exe()?;
    let service = open(SERVICE_NAME, ServiceAccess::CHANGE_CONFIG)?;
    Ok(service.change_config(&service_info(exe, enabled))?)
}

/// Stops and deletes the entry, if there is one.
pub(super) fn unregister() -> Result<(), Error> {
    match stop() {
        Err(e) if e.failure == Failure::NotInstalled => return Ok(()),
        result => result?,
    }
    Ok(open(SERVICE_NAME, ServiceAccess::DELETE)?.delete()?)
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn parse(sddl: &str) -> io::Result<Self> {
        let mut descriptor = null_mut();
        // SAFETY: `sddl` is NUL-terminated; on success `descriptor` receives
        // memory that `drop` frees.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by the conversion above with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{ACCESS_ALLOWED_ACE, GetAce, GetSecurityDescriptorDacl};

    /// Access masks of the ACL, in order.
    fn masks(sddl: &str) -> Vec<u32> {
        let descriptor = SecurityDescriptor::parse(sddl).unwrap();
        let (mut present, mut defaulted, mut acl) = (0, 0, null_mut());
        // SAFETY: `descriptor` outlives `acl`, and every entry in our string
        // is an access-allowed entry.
        unsafe {
            GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted);
            assert!(present != 0 && !acl.is_null());
            (0..(*acl).AceCount.into())
                .map(|i| {
                    let mut ace = null_mut();
                    assert_ne!(GetAce(acl, i, &mut ace), 0);
                    (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask
                })
                .collect()
        }
    }

    #[test]
    fn users_can_start_and_stop_but_not_reconfigure() {
        let [system, admins, users] = masks(SERVICE_SDDL)[..] else {
            panic!("expected three entries");
        };
        let users = ServiceAccess::from_bits(users).unwrap();
        // ENUMERATE_DEPENDENTS (8) has no name in windows-service.
        let named = |mask: u32| ServiceAccess::from_bits_truncate(mask);
        assert_eq!(
            users & ServiceAccess::ALL_ACCESS,
            ServiceAccess::QUERY_STATUS
                | ServiceAccess::QUERY_CONFIG
                | ServiceAccess::START
                | ServiceAccess::STOP
                | ServiceAccess::INTERROGATE
                | ServiceAccess::READ_CONTROL
                | named(8)
        );
        assert_eq!(admins, ServiceAccess::ALL_ACCESS.bits());
        assert_eq!(system & ServiceAccess::CHANGE_CONFIG.bits(), 0);
    }

    #[test]
    fn missing_service_is_reported_as_not_installed() {
        let error = open("DODPI-no-such-service", ServiceAccess::QUERY_STATUS)
            .err()
            .unwrap();
        assert_eq!(error.failure, Failure::NotInstalled);
    }

    #[test]
    fn windows_errors_are_classified() {
        let classify = |code: u32| {
            let e = io::Error::from_raw_os_error(code as i32);
            Error::from(windows_service::Error::Winapi(e)).failure
        };
        assert_eq!(classify(ERROR_ACCESS_DENIED), Failure::NeedsAdmin);
        assert_eq!(
            classify(ERROR_SERVICE_MARKED_FOR_DELETE),
            Failure::PendingRemoval
        );
        assert_eq!(classify(ERROR_SERVICE_DISABLED), Failure::ServiceManager);
    }
}
