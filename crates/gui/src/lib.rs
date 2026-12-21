//! The DODPI window: a status label, a start/stop button and an autostart
//! checkbox, on top of any [`Controller`].

mod icon;
pub mod model;
mod theme;
mod ui;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use dodpi_control::{ControlError, Controller, Failure, ServiceStatus};
use eframe::egui;

use model::{Model, Operation, StatusLabel, View};

pub use ui::WINDOW_SIZE;

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How long the controls stay disabled after the service has changed. The button
/// has just turned from Start into Stop or back, so the end of a double-click, or
/// one more impatient click, would undo what was asked for.
const SETTLE_TIME: Duration = Duration::from_millis(500);

/// Opens the window and returns once it is closed.
pub fn run(controller: Arc<dyn Controller>) -> eframe::Result {
    const ICON_SIZE: u32 = 256;
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        centered: true,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(WINDOW_SIZE)
            .with_resizable(false)
            .with_maximize_button(false)
            .with_icon(egui::IconData {
                rgba: icon::rgba(ICON_SIZE),
                width: ICON_SIZE,
                height: ICON_SIZE,
            }),
        ..Default::default()
    };
    eframe::run_native(
        ui::TITLE,
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, controller)))),
    )
}

pub struct App {
    shared: Arc<Shared>,
    focus: ui::Focus,
    /// Whether a change was going on when the window was last drawn.
    changing: bool,
    settled_at: Option<Instant>,
    /// Dropping this ends the polling thread.
    _polling: mpsc::Sender<()>,
}

impl App {
    /// Sets up fonts and colours on `ctx` and starts polling `controller`.
    pub fn new(ctx: &egui::Context, controller: Arc<dyn Controller>) -> Self {
        theme::apply(ctx);
        let shared = Arc::new(Shared {
            controller,
            ctx: ctx.clone(),
            model: Mutex::default(),
        });
        let (polling, closed) = mpsc::channel();
        let poller = shared.clone();
        thread::spawn(move || {
            loop {
                poller.poll();
                if closed.recv_timeout(POLL_INTERVAL) != Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
        });
        Self {
            shared,
            focus: ui::Focus::default(),
            changing: false,
            settled_at: None,
            _polling: polling,
        }
    }

    /// Draws the window contents.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let mut view = self.shared.model().view();
        self.let_settle(&mut view, ui.ctx());
        let Some(operation) = ui::show(ui, &view, &mut self.focus) else {
            return;
        };
        if self.shared.model().begin(operation) {
            self.changing = true; // It may be over before the next frame.
            let shared = self.shared.clone();
            thread::spawn(move || shared.run(operation));
            ui.ctx().request_repaint();
        }
    }

    /// Keeps the controls disabled for [`SETTLE_TIME`] after a change.
    fn let_settle(&mut self, view: &mut View, ctx: &egui::Context) {
        let now = Instant::now();
        if !view.enabled {
            self.changing = view.status != StatusLabel::Checking;
        } else if std::mem::take(&mut self.changing) {
            self.settled_at = Some(now + SETTLE_TIME);
        }
        match self.settled_at {
            Some(at) if now < at => {
                view.enabled = false;
                ctx.request_repaint_after(at - now);
            }
            _ => self.settled_at = None,
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

/// Used by the window, the polling thread and the thread of a running
/// operation. The lock is never held during a controller call.
struct Shared {
    controller: Arc<dyn Controller>,
    ctx: egui::Context,
    model: Mutex<Model>,
}

impl Shared {
    fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn status(&self) -> Result<ServiceStatus, ControlError> {
        no_panic(|| self.controller.status())
    }

    fn poll(&self) {
        let revision = self.model().revision();
        let status = self.status();
        if self.model().status_read(revision, status) {
            self.ctx.request_repaint();
        }
    }

    fn run(&self, operation: Operation) {
        let result = no_panic(|| match operation {
            Operation::Start => self.controller.start(),
            Operation::Stop => self.controller.stop(),
            Operation::SetAutostart(enabled) => self.controller.set_autostart(enabled),
        });
        let status = self.status();
        self.model().finish(result, status);
        self.ctx.request_repaint();
    }
}

/// Reports a panic as an error. It would otherwise end the thread and leave the
/// window showing its last state for good.
fn no_panic<T>(call: impl FnOnce() -> Result<T, ControlError>) -> Result<T, ControlError> {
    catch_unwind(AssertUnwindSafe(call))
        .unwrap_or_else(|_| Err(ControlError::Failed(Failure::Unexpected.message().into())))
}
