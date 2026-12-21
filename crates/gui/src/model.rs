//! What the window shows for a given service status, running operation and
//! last error. No drawing and no system calls.

use dodpi_control::{ControlError, ServiceState, ServiceStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Start,
    Stop,
    SetAutostart(bool),
}

impl Operation {
    fn is_achieved(self, status: &ServiceStatus) -> bool {
        match self {
            Self::Start => status.state == ServiceState::Running,
            Self::Stop => matches!(
                status.state,
                ServiceState::Stopped | ServiceState::NotInstalled
            ),
            Self::SetAutostart(enabled) => status.autostart == enabled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLabel {
    /// The first status has not arrived yet.
    Checking,
    Inactive,
    Starting,
    Active,
    Stopping,
    /// The status could not be read.
    Unknown,
}

impl StatusLabel {
    pub fn text(self) -> &'static str {
        match self {
            Self::Checking => "Checking…",
            Self::Inactive => "Inactive",
            Self::Starting => "Starting…",
            Self::Active => "Active",
            Self::Stopping => "Stopping…",
            Self::Unknown => "Status unknown",
        }
    }
}

/// Everything the window needs to draw itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub status: StatusLabel,
    /// Error text, shown below the status.
    pub message: Option<String>,
    /// What the button does: [`Operation::Start`] or [`Operation::Stop`].
    pub button: Operation,
    /// `None` while the real value is not known.
    pub autostart: Option<bool>,
    /// Whether the button and the checkbox accept input.
    pub enabled: bool,
}

#[derive(Debug, Default)]
pub struct Model {
    status: Option<Result<ServiceStatus, String>>,
    operation: Option<Operation>,
    /// The last operation that failed, and why.
    error: Option<(Operation, String)>,
    revision: u64,
}

impl Model {
    /// Take this before reading the status and hand it to [`Self::status_read`].
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Stores a polled status and returns whether anything changed. A read that
    /// overlapped the end of an operation may be out of date and is dropped.
    pub fn status_read(
        &mut self,
        revision: u64,
        status: Result<ServiceStatus, ControlError>,
    ) -> bool {
        let status = Some(status.map_err(|e| e.to_string()));
        if revision != self.revision || status == self.status {
            return false;
        }
        self.status = status;
        self.drop_outdated_error();
        true
    }

    /// Returns whether the operation may run now.
    pub fn begin(&mut self, operation: Operation) -> bool {
        if !self.view().enabled {
            return false;
        }
        self.operation = Some(operation);
        self.error = None;
        true
    }

    /// Ends the running operation. `status` must be read after it returned.
    pub fn finish(
        &mut self,
        result: Result<(), ControlError>,
        status: Result<ServiceStatus, ControlError>,
    ) {
        if let (Some(operation), Err(error)) = (self.operation.take(), result) {
            let failed = match operation {
                Operation::Start => "Could not start",
                Operation::Stop => "Could not stop",
                Operation::SetAutostart(true) => "Could not turn on \"Start with Windows\"",
                Operation::SetAutostart(false) => "Could not turn off \"Start with Windows\"",
            };
            self.error = Some((operation, sentences(failed, &error.to_string())));
        }
        self.status = Some(status.map_err(|e| e.to_string()));
        self.revision += 1;
        self.drop_outdated_error();
    }

    /// "Could not start" next to "Active" would be a contradiction. That happens
    /// when a slow start succeeds after all, or someone else starts the service.
    fn drop_outdated_error(&mut self) {
        if let (Some((operation, _)), Some(Ok(status))) = (&self.error, &self.status)
            && operation.is_achieved(status)
        {
            self.error = None;
        }
    }

    pub fn view(&self) -> View {
        let status = match (self.operation, &self.status) {
            (Some(Operation::Start), _) => StatusLabel::Starting,
            (Some(Operation::Stop), _) => StatusLabel::Stopping,
            (_, None) => StatusLabel::Checking,
            (_, Some(Err(_))) => StatusLabel::Unknown,
            (_, Some(Ok(status))) => match status.state {
                ServiceState::NotInstalled | ServiceState::Stopped => StatusLabel::Inactive,
                ServiceState::Starting => StatusLabel::Starting,
                ServiceState::Running => StatusLabel::Active,
                ServiceState::Stopping => StatusLabel::Stopping,
            },
        };

        let unreadable = match &self.status {
            Some(Err(reason)) if status == StatusLabel::Unknown => {
                Some(sentences("Could not read the service status", reason))
            }
            _ => None,
        };
        let error = self.error.as_ref().map(|(_, text)| text.clone());
        let messages: Vec<String> = error.into_iter().chain(unreadable).collect();

        View {
            status,
            message: (!messages.is_empty()).then(|| messages.join("\n")),
            button: match status {
                StatusLabel::Active | StatusLabel::Stopping => Operation::Stop,
                _ => Operation::Start,
            },
            autostart: match &self.status {
                Some(Ok(status)) => Some(status.autostart),
                _ => None,
            },
            enabled: self.operation.is_none()
                && matches!(status, StatusLabel::Active | StatusLabel::Inactive),
        }
    }
}

fn sentences(failed: &str, reason: &str) -> String {
    let reason = reason.trim();
    let end = if reason.is_empty() || reason.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!("{failed}. {reason}{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: ServiceState, autostart: bool) -> Result<ServiceStatus, ControlError> {
        Ok(ServiceStatus { state, autostart })
    }

    fn model(state: ServiceState, autostart: bool) -> Model {
        let mut model = Model::default();
        assert!(model.status_read(0, status(state, autostart)));
        model
    }

    #[test]
    fn waits_for_the_first_status() {
        let mut model = Model::default();
        let view = model.view();
        assert_eq!(view.status, StatusLabel::Checking);
        assert_eq!(view.autostart, None);
        assert!(!view.enabled);
        assert!(!model.begin(Operation::Start));
    }

    #[test]
    fn maps_every_service_state() {
        use Operation::{Start, Stop};
        for (state, label, button, enabled) in [
            (ServiceState::NotInstalled, "Inactive", Start, true),
            (ServiceState::Stopped, "Inactive", Start, true),
            (ServiceState::Starting, "Starting…", Start, false),
            (ServiceState::Running, "Active", Stop, true),
            (ServiceState::Stopping, "Stopping…", Stop, false),
        ] {
            let view = model(state, true).view();
            assert_eq!(view.status.text(), label);
            assert_eq!(view.button, button, "{state:?}");
            assert_eq!(view.enabled, enabled, "{state:?}");
            assert_eq!(view.autostart, Some(true));
            assert_eq!(view.message, None);
        }
    }

    #[test]
    fn an_operation_blocks_input_until_it_finishes() {
        let mut model = model(ServiceState::NotInstalled, false);
        assert!(model.begin(Operation::Start));
        assert!(!model.begin(Operation::Start));
        assert!(!model.begin(Operation::SetAutostart(true)));

        // Still starting, even once the service already reports running.
        model.status_read(model.revision(), status(ServiceState::Running, false));
        assert_eq!(model.view().status, StatusLabel::Starting);
        assert!(!model.view().enabled);

        model.finish(Ok(()), status(ServiceState::Running, false));
        assert_eq!(model.view().status, StatusLabel::Active);
        assert!(model.view().enabled);
    }

    #[test]
    fn autostart_shows_the_confirmed_value_only() {
        let mut model = model(ServiceState::Running, false);
        assert!(model.begin(Operation::SetAutostart(true)));
        let view = model.view();
        assert_eq!(view.autostart, Some(false));
        assert_eq!(view.status, StatusLabel::Active);
        assert!(!view.enabled);

        model.finish(
            Err(ControlError::ElevationDeclined),
            status(ServiceState::Running, false),
        );
        let view = model.view();
        assert_eq!(view.autostart, Some(false));
        assert_eq!(
            view.message.as_deref(),
            Some(
                "Could not turn on \"Start with Windows\". \
                 Administrator permission was declined."
            )
        );

        assert!(model.begin(Operation::SetAutostart(true)));
        model.finish(Ok(()), status(ServiceState::Running, true));
        assert_eq!(model.view().autostart, Some(true));
        assert_eq!(model.view().message, None);
    }

    #[test]
    fn an_error_outlives_polls_until_it_is_outdated() {
        let mut model = model(ServiceState::Stopped, false);
        model.begin(Operation::Start);
        model.finish(
            Err(ControlError::Failed("Port 443 is in use.".into())),
            status(ServiceState::Stopped, false),
        );
        let error = Some("Could not start. Port 443 is in use.");
        assert_eq!(model.view().status, StatusLabel::Inactive);
        assert_eq!(model.view().message.as_deref(), error);

        model.status_read(model.revision(), status(ServiceState::Starting, false));
        assert_eq!(model.view().status, StatusLabel::Starting);
        assert_eq!(model.view().message.as_deref(), error);

        // It started after all.
        model.status_read(model.revision(), status(ServiceState::Running, false));
        assert_eq!(model.view().status, StatusLabel::Active);
        assert_eq!(model.view().message, None);
    }

    #[test]
    fn the_next_action_clears_an_error() {
        let mut model = model(ServiceState::Running, true);
        model.begin(Operation::Stop);
        let failed = Err(ControlError::Failed("Timed out".into()));
        model.finish(failed, status(ServiceState::Running, true));
        assert!(model.view().message.is_some());
        model.begin(Operation::SetAutostart(false));
        assert_eq!(model.view().message, None);
    }

    #[test]
    fn a_failure_that_still_got_there_is_no_error() {
        for (operation, state, autostart) in [
            (Operation::Start, ServiceState::Running, false),
            (Operation::Stop, ServiceState::Stopped, false),
            (Operation::SetAutostart(true), ServiceState::Stopped, true),
        ] {
            let mut model = model(ServiceState::Stopped, false);
            model.begin(operation);
            let failed = Err(ControlError::Failed("Timed out".into()));
            model.finish(failed, status(state, autostart));
            assert_eq!(model.view().message, None, "{operation:?}");
        }
    }

    #[test]
    fn an_unreadable_status_is_not_reported_as_inactive() {
        let mut model = model(ServiceState::Running, true);
        let denied = || Err(ControlError::Failed("Access is denied".into()));
        assert!(model.status_read(0, denied()));
        assert!(!model.status_read(0, denied()), "unchanged");
        let view = model.view();
        assert_eq!(view.status, StatusLabel::Unknown);
        assert_eq!(view.autostart, None);
        assert!(!view.enabled);
        assert_eq!(
            view.message.as_deref(),
            Some("Could not read the service status. Access is denied.")
        );

        assert!(model.status_read(0, status(ServiceState::Running, true)));
        assert_eq!(model.view().status, StatusLabel::Active);
        assert_eq!(model.view().message, None);
    }

    #[test]
    fn both_errors_are_shown_together() {
        let mut model = model(ServiceState::Running, true);
        model.begin(Operation::Stop);
        model.finish(
            Err(ControlError::Failed("Timed out".into())),
            Err(ControlError::Unsupported),
        );
        assert_eq!(
            model.view().message.as_deref(),
            Some(
                "Could not stop. Timed out.\n\
                 Could not read the service status. Not supported on this operating system."
            )
        );
    }

    #[test]
    fn a_read_that_overlapped_an_operation_is_dropped() {
        let mut model = model(ServiceState::Stopped, false);
        let before = model.revision();
        model.begin(Operation::Start);
        model.finish(Ok(()), status(ServiceState::Running, false));
        assert!(!model.status_read(before, status(ServiceState::Stopped, false)));
        assert_eq!(model.view().status, StatusLabel::Active);
    }
}
