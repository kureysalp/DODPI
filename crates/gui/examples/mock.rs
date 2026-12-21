//! Runs the real window without the service:
//!
//! ```text
//! cargo run -p dodpi-gui --example mock -- [normal|declined|failing|unreadable]
//! ```

#[path = "../tests/support/mock.rs"]
mod mock;

use std::sync::Arc;
use std::time::Duration;

use dodpi_control::ServiceState;
use mock::{MockController, Outcome};

fn main() -> eframe::Result {
    let controller =
        MockController::new(ServiceState::NotInstalled, false).with_delay(Duration::from_secs(2));
    match std::env::args().nth(1).as_deref().unwrap_or("normal") {
        "normal" => {}
        "declined" => controller.set_outcome(Outcome::Decline),
        "failing" => controller.set_outcome(Outcome::Fail(
            "Another program is already using port 443 on 127.77.0.1.".into(),
        )),
        "unreadable" => controller.set_unreadable(Some("Access is denied.")),
        other => {
            eprintln!("unknown scenario {other:?}: use normal, declined, failing or unreadable");
            std::process::exit(2);
        }
    }
    dodpi_gui::run(Arc::new(controller))
}
