//! Running the engine: in this window, or for the service.

use std::time::Duration;

use dodpi_control::{Error, Failure};
use dodpi_core::{Engine, EngineConfig, EngineError};
use tokio::runtime::Runtime;

/// The engine with the runtime it lives on.
pub struct Running {
    runtime: Runtime,
    engine: Engine,
}

impl Running {
    pub fn start(config: EngineConfig) -> Result<Self, Error> {
        let runtime = Runtime::new().map_err(|e| Error::new(Failure::Unexpected, e))?;
        let engine = runtime.block_on(Engine::start(config)).map_err(describe)?;
        Ok(Self { runtime, engine })
    }

    /// Does not wait longer than a few seconds for open connections.
    pub fn stop(self) {
        let shutdown =
            async { tokio::time::timeout(Duration::from_secs(5), self.engine.shutdown()).await };
        if self.runtime.block_on(shutdown).is_err() {
            tracing::warn!("engine did not shut down in time");
        }
        self.runtime.shutdown_timeout(Duration::from_secs(1));
    }
}

fn describe(e: EngineError) -> Error {
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};

    let failure = match &e {
        EngineError::NotLoopback(_) | EngineError::NoRelayPorts => Failure::Usage,
        // Windows denies access to a port that another program holds exclusively.
        EngineError::Bind { source, .. }
            if source.kind() == AddrInUse || cfg!(windows) && source.kind() == PermissionDenied =>
        {
            Failure::AddressInUse
        }
        _ => Failure::Engine,
    };
    Error::new(failure, e)
}

/// Runs until Ctrl+C.
pub fn run_in_foreground(config: EngineConfig) -> Result<(), Error> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let running = Running::start(config)?;
    println!("Press Ctrl+C to stop.");
    let interrupted = running.runtime.block_on(tokio::signal::ctrl_c());
    running.stop();
    println!("Stopped.");
    interrupted.map_err(|e| Error::new(Failure::Unexpected, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_in_use_is_recognised() {
        let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let config = EngineConfig {
            dns_addr: taken.local_addr().unwrap(),
            ..EngineConfig::default()
        };
        let error = Running::start(config).err().unwrap();
        assert_eq!(error.failure, Failure::AddressInUse, "{error}");
    }

    #[test]
    fn public_address_is_refused() {
        let config = EngineConfig {
            dns_addr: ([0, 0, 0, 0], 0).into(),
            ..EngineConfig::default()
        };
        assert_eq!(
            Running::start(config).err().unwrap().failure,
            Failure::Usage
        );
    }
}
