//! A [`Controller`] without a system behind it, for the tests and the `mock`
//! example.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use dodpi_control::{ControlError, Controller, ServiceState, ServiceStatus};

#[derive(Clone)]
#[allow(dead_code)] // Each user needs only some of these.
pub enum Outcome {
    Succeed,
    /// The administrator prompt is declined.
    Decline,
    Fail(String),
    /// Start reports success, but the service is already gone again.
    Die,
    /// A bug in the controller.
    Panic,
}

pub struct MockController {
    state: Mutex<State>,
    released: Condvar,
    delay: Duration,
}

struct State {
    status: ServiceStatus,
    unreadable: Option<String>,
    status_panics: bool,
    reads: usize,
    outcome: Outcome,
    held: bool,
    calls: Vec<String>,
}

#[allow(dead_code)] // Each user needs only some of these.
impl MockController {
    pub fn new(state: ServiceState, autostart: bool) -> Self {
        Self {
            state: Mutex::new(State {
                status: ServiceStatus { state, autostart },
                unreadable: None,
                status_panics: false,
                reads: 0,
                outcome: Outcome::Succeed,
                held: false,
                calls: Vec::new(),
            }),
            released: Condvar::new(),
            delay: Duration::ZERO,
        }
    }

    /// Makes start, stop and autostart changes take this long.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Decides how the next operations end.
    pub fn set_outcome(&self, outcome: Outcome) {
        self.lock().outcome = outcome;
    }

    /// Changes the service behind the window's back.
    pub fn set_status(&self, state: ServiceState, autostart: bool) {
        self.lock().status = ServiceStatus { state, autostart };
    }

    /// Makes `status` fail with this text, or work again.
    pub fn set_unreadable(&self, reason: Option<&str>) {
        self.lock().unreadable = reason.map(str::to_owned);
    }

    /// Makes `status` panic, like a bug in the controller.
    pub fn set_status_panics(&self, panics: bool) {
        self.lock().status_panics = panics;
    }

    /// How often `status` has been called.
    pub fn reads(&self) -> usize {
        self.lock().reads
    }

    /// While held, operations block, like behind an administrator prompt.
    pub fn hold(&self, held: bool) {
        self.lock().held = held;
        self.released.notify_all();
    }

    /// The operations called so far, such as `start` or `autostart true`.
    pub fn calls(&self) -> Vec<String> {
        self.lock().calls.clone()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn operate(
        &self,
        call: String,
        change: impl FnOnce(&mut ServiceStatus),
    ) -> Result<(), ControlError> {
        self.lock().calls.push(call);
        std::thread::sleep(self.delay);
        let guard = self.lock();
        let mut state = self.released.wait_while(guard, |s| s.held).unwrap();
        match state.outcome.clone() {
            Outcome::Succeed => {
                change(&mut state.status);
                Ok(())
            }
            Outcome::Decline => Err(ControlError::ElevationDeclined),
            Outcome::Fail(reason) => Err(ControlError::Failed(reason)),
            Outcome::Die => {
                state.status.state = ServiceState::Stopped;
                Ok(())
            }
            Outcome::Panic => {
                drop(state); // or the lock would be poisoned
                panic!("simulated bug in an operation");
            }
        }
    }
}

impl Controller for MockController {
    fn status(&self) -> Result<ServiceStatus, ControlError> {
        let mut state = self.lock();
        state.reads += 1;
        if state.status_panics {
            drop(state); // or the lock would be poisoned
            panic!("simulated bug in reading the status");
        }
        match &state.unreadable {
            Some(reason) => Err(ControlError::Failed(reason.clone())),
            None => Ok(state.status),
        }
    }

    fn start(&self) -> Result<(), ControlError> {
        self.operate("start".into(), |s| s.state = ServiceState::Running)
    }

    fn stop(&self) -> Result<(), ControlError> {
        self.operate("stop".into(), |s| s.state = ServiceState::Stopped)
    }

    fn set_autostart(&self, enabled: bool) -> Result<(), ControlError> {
        self.operate(format!("autostart {enabled}"), |s| {
            if s.state == ServiceState::NotInstalled {
                s.state = ServiceState::Stopped;
            }
            s.autostart = enabled;
        })
    }
}
