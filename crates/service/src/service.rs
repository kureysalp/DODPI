//! The process the Windows service manager starts.

use std::ffi::OsString;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use dodpi_control::windows::{SERVICE_NAME, install, nrpt};
use dodpi_control::{Error, Failure};
use dodpi_core::{DISCORD_DOMAINS, EngineConfig};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use crate::engine::Running;
use crate::logfile::LogFile;

define_windows_service!(service_main_raw, service_main);

/// Serves until Windows asks to stop. Fails right away when it was not Windows
/// that started this process.
pub fn dispatch() -> Result<(), Error> {
    service_dispatcher::start(SERVICE_NAME, service_main_raw).map_err(|_| {
        Error::new(
            Failure::Usage,
            "\"service\" is for the Windows service manager. Use \"start\" or \"run\"",
        )
    })
}

fn service_main(_arguments: Vec<OsString>) {
    // Without a log there is nowhere to complain to, and no reason not to run.
    if let Ok(Ok(file)) = install::log_dir().map(|dir| LogFile::open(&dir)) {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .init();
    }
    std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));

    let (stop, stopped) = channel();
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop.send(()); // fails only if already stopping
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let handle = match service_control_handler::register(SERVICE_NAME, handler) {
        Ok(handle) => handle,
        Err(e) => return tracing::error!("cannot talk to the service manager: {e}"),
    };
    let report = |state, exit_code| {
        let running = state == ServiceState::Running;
        let result = handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code,
            checkpoint: 0,
            wait_hint: Duration::from_secs(15),
            process_id: None,
        });
        if let Err(e) = result {
            tracing::error!("state not reported: {e}");
        }
    };

    report(ServiceState::StartPending, ServiceExitCode::NO_ERROR);
    let result = serve(stopped, |state| report(state, ServiceExitCode::NO_ERROR));
    let exit_code = match result {
        Ok(()) => ServiceExitCode::NO_ERROR,
        Err(e) => {
            tracing::error!("{e}");
            ServiceExitCode::ServiceSpecific(e.failure.code().into())
        }
    };
    report(ServiceState::Stopped, exit_code);
}

fn serve(stopped: Receiver<()>, report: impl Fn(ServiceState)) -> Result<(), Error> {
    tracing::info!("starting {}", env!("CARGO_PKG_VERSION"));
    // After a crash the policy still points to us. If the engine cannot start
    // now, it must not stay.
    nrpt::clear()?;

    let config = EngineConfig::default();
    let server = config.relay_ip;
    let engine = Running::start(config)?;
    let policy = match nrpt::DnsPolicy::apply(DISCORD_DOMAINS, server) {
        Ok(policy) => policy,
        Err(e) => {
            engine.stop();
            return Err(e);
        }
    };
    tracing::info!("running");
    report(ServiceState::Running);

    let _ = stopped.recv();

    tracing::info!("stopping");
    report(ServiceState::StopPending);
    drop(policy);
    engine.stop();
    tracing::info!("stopped");
    Ok(())
}
