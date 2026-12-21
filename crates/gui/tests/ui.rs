//! Drives the real window contents through accessibility, with a mock service.

#[path = "support/mock.rs"]
mod mock;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use dodpi_control::{Failure, ServiceState};
use dodpi_gui::{App, WINDOW_SIZE};
use eframe::egui::{
    Key, Modifiers, Rect, Vec2,
    accesskit::{Role, Toggled},
};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, Node};
use mock::{MockController, Outcome};

const TITLE: &str = "DODPI - Discord Only DPI";

const CHECKBOX: &str = "Start with Windows";
const DECLINED: &str = "Could not start. Administrator permission was declined.";

struct Window {
    service: Arc<MockController>,
    harness: Harness<'static, App>,
}

impl Window {
    /// Opens the window and waits for the first status.
    fn open(service: MockController) -> Self {
        Self::open_sized(service, WINDOW_SIZE.into())
    }

    fn open_sized(service: MockController, size: Vec2) -> Self {
        let service = Arc::new(service);
        let controller = service.clone();
        let harness = Harness::builder()
            .with_size(size)
            // Close to real frames, so that quick input stays quick for egui.
            .with_step_dt(1.0 / 60.0)
            .build_eframe(move |cc| App::new(&cc.egui_ctx, controller));
        let mut window = Self { service, harness };
        window.wait("the first status", |w| !w.shows("Checking…"));
        window
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        loop {
            self.harness.step();
            if done(self) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for(&mut self, label: &str) {
        self.wait(label, |w| w.shows(label));
    }

    fn shows(&self, label: &str) -> bool {
        self.harness.query_by_label(label).is_some()
    }

    fn node<'a>(&'a self, label: &'a str) -> Node<'a> {
        self.harness.get_by_label(label)
    }

    fn enabled(&self, label: &str) -> bool {
        !self.node(label).accesskit_node().is_disabled()
    }

    /// Where the program's name is, if it is shown.
    fn heading(&self) -> Option<Rect> {
        let heading = self.harness.query_by_role(Role::Heading)?;
        let node = heading.accesskit_node();
        assert!([node.label(), node.value()].contains(&Some(TITLE.into())));
        Some(heading.rect())
    }

    /// Lets more time pass than between the clicks of a double-click, both on
    /// the clock and in egui.
    fn pause(&mut self) {
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(15));
            self.harness.step();
        }
    }

    fn wait_enabled(&mut self, label: &str) {
        self.wait(label, |w| w.enabled(label));
    }

    fn ticked(&self) -> Option<Toggled> {
        self.node(CHECKBOX).accesskit_node().toggled()
    }

    fn click(&mut self, label: &str) {
        self.node(label).click();
        self.harness.step();
    }

    fn press(&mut self, key: Key) {
        self.harness.key_press(key);
        self.harness.step();
    }
}

#[test]
fn starts_and_stops_the_service() {
    let mut w = Window::open(MockController::new(ServiceState::NotInstalled, false));
    assert!(w.shows("Inactive"));

    w.service.hold(true);
    w.click("Start");
    w.wait_for("Starting…");
    assert!(!w.enabled("Start"));
    assert!(!w.enabled(CHECKBOX));
    w.click("Start"); // Ignored while busy.

    w.service.hold(false);
    w.wait_for("Active");
    w.wait_enabled("Stop");
    w.wait_enabled(CHECKBOX);

    w.pause();
    w.service.hold(true);
    w.click("Stop");
    w.wait_for("Stopping…");
    assert!(!w.enabled("Stop"));
    w.service.hold(false);
    w.wait_for("Inactive");
    w.wait_enabled("Start");
    assert_eq!(w.service.calls(), ["start", "stop"]);
}

#[test]
fn the_checkbox_changes_once_confirmed() {
    let mut w = Window::open(MockController::new(ServiceState::Running, false));
    assert_eq!(w.ticked(), Some(Toggled::False));

    w.service.hold(true);
    w.click(CHECKBOX);
    w.harness.step();
    assert!(!w.enabled(CHECKBOX));
    assert!(!w.enabled("Stop"));
    assert_eq!(w.ticked(), Some(Toggled::False));
    assert!(w.shows("Active"));

    w.service.hold(false);
    w.wait("tick", |w| w.ticked() == Some(Toggled::True));
    w.wait_enabled(CHECKBOX);

    w.pause();
    w.click(CHECKBOX);
    w.wait("untick", |w| w.ticked() == Some(Toggled::False));
    assert_eq!(w.service.calls(), ["autostart true", "autostart false"]);
}

#[test]
fn a_declined_prompt_leaves_the_checkbox_as_it_was() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_outcome(Outcome::Decline);
    w.click(CHECKBOX);
    w.wait_for("Could not turn on \"Start with Windows\". Administrator permission was declined.");
    assert_eq!(w.ticked(), Some(Toggled::False));
    w.wait_enabled(CHECKBOX);
    assert!(w.shows("Inactive"));
}

#[test]
fn an_error_stays_until_the_next_action() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_outcome(Outcome::Decline);
    w.click("Start");
    w.wait_for(DECLINED);
    assert!(w.shows("Inactive"));

    // Later status changes leave it alone.
    w.service.set_status(ServiceState::Stopped, true);
    w.wait("tick", |w| w.ticked() == Some(Toggled::True));
    assert!(w.shows(DECLINED));

    w.pause();
    w.service.hold(true);
    w.click("Start");
    w.wait_for("Starting…");
    assert!(!w.shows(DECLINED));
    w.service.hold(false);
}

#[test]
fn an_error_goes_once_the_service_runs_after_all() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_outcome(Outcome::Decline);
    w.click("Start");
    w.wait_for(DECLINED);
    w.service.set_status(ServiceState::Running, false);
    w.wait_for("Active");
    assert!(!w.shows(DECLINED));
}

#[test]
fn follows_changes_made_elsewhere() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_status(ServiceState::Starting, true);
    w.wait_for("Starting…");
    assert!(!w.enabled("Start"));
    w.service.set_status(ServiceState::Running, true);
    w.wait_for("Active");
    assert_eq!(w.ticked(), Some(Toggled::True));
    assert!(w.service.calls().is_empty());
}

#[test]
fn an_unreadable_status_is_not_shown_as_inactive() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_unreadable(Some("Access is denied"));
    w.wait_for("Status unknown");
    assert!(w.shows("Could not read the service status. Access is denied."));
    assert!(!w.shows("Inactive"));
    assert!(!w.enabled("Start"));
    assert_eq!(w.ticked(), Some(Toggled::Mixed));

    w.service.set_unreadable(None);
    w.wait_for("Inactive");
}

#[test]
fn works_with_the_keyboard_alone() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.press(Key::Tab);
    assert!(w.node("Start").is_focused());
    w.service.hold(true);
    w.press(Key::Enter);
    w.wait_for("Starting…");
    w.service.hold(false);
    w.wait_for("Active");
    // The focus comes back once the button is enabled again.
    w.wait_enabled("Stop");
    w.harness.step();
    assert!(w.node("Stop").is_focused());

    w.pause();
    w.press(Key::Tab);
    assert!(w.node(CHECKBOX).is_focused());
    w.press(Key::Space);
    w.wait("tick", |w| w.ticked() == Some(Toggled::True));
    assert_eq!(w.service.calls(), ["start", "autostart true"]);
}

#[test]
fn a_long_error_moves_nothing_and_can_be_scrolled() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    let button = w.node("Start").rect();
    let checkbox = w.node(CHECKBOX).rect();
    let reason = format!(
        "C:\\{}\\x.exe is in use. {}",
        "x".repeat(90),
        "Why. ".repeat(80)
    );
    w.service.set_outcome(Outcome::Fail(reason.clone()));
    w.click("Start");

    let message = format!("Could not start. {}", reason.trim());
    w.wait_for(&message);
    w.harness.run();
    assert_eq!(w.node("Start").rect(), button);
    assert_eq!(w.node(CHECKBOX).rect(), checkbox);
    let window = Rect::from_min_size(Default::default(), WINDOW_SIZE.into());
    let text = w.node(&message).rect();
    assert!(window.x_range().contains(text.left()) && window.x_range().contains(text.right()));

    w.press(Key::PageDown);
    w.harness.run();
    assert!(w.node(&message).rect().top() < text.top());
}

#[test]
fn repaints_only_when_something_changed() {
    let mut w = Window::open(MockController::new(ServiceState::Running, true));
    // The polling thread asks for the first repaint just after it stored the
    // status, so that may still be to come. By the second read it is not.
    w.wait("second read", |w| w.service.reads() >= 2);
    w.harness.run();
    let repaints = Arc::new(AtomicUsize::new(0));
    let counter = repaints.clone();
    w.harness.ctx.set_request_repaint_callback(move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
    });

    // No frame is drawn from here on, so only the polling thread can ask for one.
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let reads = w.service.reads();
    wait("more reads", &|| w.service.reads() >= reads + 3);
    assert_eq!(repaints.load(Ordering::Relaxed), 0);

    w.service.set_status(ServiceState::Stopped, true);
    wait("repaint", &|| repaints.load(Ordering::Relaxed) > 0);
}

#[test]
fn fits_the_window() {
    let w = Window::open(MockController::new(ServiceState::Running, true));
    let window = Rect::from_min_size(Default::default(), WINDOW_SIZE.into());
    for label in ["Active", "Stop", CHECKBOX] {
        assert!(window.contains_rect(w.node(label).rect()), "{label}");
    }
    assert!(window.contains_rect(w.heading().unwrap()), "heading");
}

#[test]
fn moves_the_focus_backwards_too() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    for expected in [CHECKBOX, "Start", CHECKBOX] {
        w.harness.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        w.harness.step();
        assert!(w.node(expected).is_focused(), "{expected}");
    }
}

#[test]
fn ignores_input_while_the_status_is_unknown() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.press(Key::Tab);
    w.service.set_unreadable(Some("Access is denied"));
    w.wait_for("Status unknown");
    w.press(Key::Space);
    w.click("Start");
    w.click(CHECKBOX);
    w.service.set_unreadable(None);
    w.wait_for("Inactive");
    assert!(w.service.calls().is_empty());
}

#[test]
fn follows_the_service_while_a_checkbox_change_is_pending() {
    let mut w = Window::open(MockController::new(ServiceState::Running, false));
    w.service.hold(true); // Behind the administrator prompt.
    w.click(CHECKBOX);
    w.service.set_status(ServiceState::Stopped, false);
    w.wait_for("Inactive");
    assert!(!w.enabled("Start"));

    w.service.hold(false);
    w.wait("tick", |w| w.ticked() == Some(Toggled::True));
    assert!(w.shows("Inactive"));
    w.wait_enabled("Start");
}

#[test]
fn a_start_that_dies_at_once_is_not_shown_as_active() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_outcome(Outcome::Die);
    w.click("Start");
    w.wait("the end", |w| {
        assert!(!w.shows("Active"));
        w.enabled("Start")
    });
    assert!(w.shows("Inactive"));
    assert_eq!(w.service.calls(), ["start"]);
}

#[test]
fn closing_the_window_leaves_no_thread_behind() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.hold(true);
    w.click("Start");
    w.wait_for("Starting…");
    let Window { service, harness } = w;
    drop(harness); // Does not wait for the operation.
    service.hold(false);

    // The polling thread and the operation each hold on to the service.
    let start = Instant::now();
    while Arc::strong_count(&service) > 1 {
        assert!(start.elapsed() < Duration::from_secs(10), "still in use");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Window managers can force other sizes on the window.
#[test]
fn stays_usable_at_other_sizes() {
    for size in [[240.0, 210.0], [360.0, 318.0], [1530.0, 820.0]] {
        let service = MockController::new(ServiceState::Stopped, false);
        let mut w = Window::open_sized(service, size.into());
        let window = Rect::from_min_size(Default::default(), size.into());
        let [status, button, checkbox] =
            ["Inactive", "Start", CHECKBOX].map(|label| w.node(label).rect());
        for rect in [status, button, checkbox] {
            assert!(window.contains_rect(rect), "{size:?}: {rect:?}");
        }
        assert!(status.bottom() <= button.top(), "{size:?}");
        assert!(button.bottom() <= checkbox.top(), "{size:?}");
        w.click("Start");
        w.wait_for("Active");
    }
}

/// The longest prefix, so that every one of our own reasons can be read
/// without scrolling.
#[test]
#[cfg(windows)] // Depends on the font.
fn every_failure_fits_the_window() {
    for failure in (1..).map_while(Failure::from_code) {
        let mut w = Window::open(MockController::new(ServiceState::Stopped, true));
        let reason = failure.message();
        w.service.set_outcome(Outcome::Fail(reason.into()));
        w.click(CHECKBOX);
        let message = format!("Could not turn off \"Start with Windows\". {reason}.");
        w.wait_for(&message);
        // The card's padding, and the gap between the card and the button.
        let card = w.node("Start").rect().top() - 32.0;
        assert!(w.node(&message).rect().bottom() <= card, "{message}");
    }
}

/// From the text of the status to the edge of its card.
const CARD_PADDING: f32 = 16.0;

#[test]
fn shows_the_program_name_in_every_state() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    let expected = w.heading().unwrap();
    let check = |w: &mut Window, status: &str| {
        w.wait_for(status);
        assert_eq!(w.heading(), Some(expected), "{status}");
        let card = w.node(status).rect().top() - CARD_PADDING;
        assert!(expected.bottom() <= card, "{status}");
    };
    check(&mut w, "Inactive");
    for (state, status) in [
        (ServiceState::Starting, "Starting…"),
        (ServiceState::Running, "Active"),
        (ServiceState::Stopping, "Stopping…"),
    ] {
        w.service.set_status(state, true);
        check(&mut w, status);
    }
    // Long text pushes the status to the top of its card.
    w.service
        .set_unreadable(Some(&"Access is denied. ".repeat(30)));
    check(&mut w, "Status unknown");
}

#[test]
fn a_short_window_drops_the_heading_rather_than_overlap() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    let mut shown = false;
    for height in 190..=WINDOW_SIZE[1] as u32 {
        let size = Vec2::new(WINDOW_SIZE[0], height as f32);
        w.harness.set_size(size);
        w.harness.run_steps(2);
        let window = Rect::from_min_size(Default::default(), size);
        for label in ["Inactive", "Start", CHECKBOX] {
            assert!(window.contains_rect(w.node(label).rect()), "{height}");
        }
        match w.heading() {
            Some(heading) => {
                assert!(window.contains_rect(heading), "{height}");
                let card = w.node("Inactive").rect().top() - CARD_PADDING;
                assert!(heading.bottom() <= card, "{height}");
                shown = true;
            }
            None => assert!(!shown, "gone again at {height}"),
        }
    }
    assert!(shown);
}

#[test]
fn the_heading_has_a_name() {
    let w = Window::open(MockController::new(ServiceState::Stopped, false));
    assert_eq!(w.node(TITLE).accesskit_node().role(), Role::Heading);
}

#[test]
fn a_double_click_does_not_undo_itself() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.click("Start");
    w.wait_for("Active");
    w.click("Stop"); // Same place, a few milliseconds later.
    w.harness.run_steps(3);
    assert_eq!(w.service.calls(), ["start"]);
    assert!(w.shows("Active"));
}

#[test]
fn a_held_key_acts_once() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.press(Key::Tab);
    // Windows repeats the key press until the key is released.
    for _ in 0..30 {
        w.harness.key_down(Key::Enter);
        w.harness.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    w.harness.key_up(Key::Enter);
    w.harness.step();
    assert_eq!(w.service.calls(), ["start"]);
}

/// Scrolls to the end of a long error and returns the bottom of its text, which
/// is then the bottom of the visible part, and the top of the button.
fn end_of_a_long_error(height: f32) -> [f32; 2] {
    let service = MockController::new(ServiceState::Stopped, false);
    let mut w = Window::open_sized(service, [WINDOW_SIZE[0], height].into());
    let reason = Failure::PendingRemoval.message().repeat(2);
    w.service.set_outcome(Outcome::Fail(reason.clone()));
    w.click("Start");
    let message = format!("Could not start. {reason}.");
    w.wait_for(&message);
    for _ in 0..40 {
        w.press(Key::PageDown);
    }
    w.harness.run_steps(60);
    [&message, "Start"].map(|label| {
        let rect = w.node(label).rect();
        if label == "Start" {
            rect.top()
        } else {
            rect.bottom()
        }
    })
}

#[test]
fn a_long_error_stays_above_the_button_in_a_short_window() {
    for height in [230.0, 270.0, 290.0] {
        let [end, button] = end_of_a_long_error(height);
        assert!(end <= button - 16.0, "{height}: {end} {button}");
    }
}

#[test]
fn a_long_error_can_be_read_in_a_short_window() {
    for height in [238.0, 250.0] {
        let [end, button] = end_of_a_long_error(height);
        assert!(end <= button - 16.0, "{height}: {end} {button}");
    }
}

#[test]
fn recovers_from_a_panic_in_an_operation() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    w.service.set_outcome(Outcome::Panic);
    w.click("Start");
    w.wait("recovery", |w| !w.shows("Starting…"));
    assert!(w.shows("Inactive"));
    w.wait_enabled("Start");
}

#[test]
fn recovers_from_a_panic_while_reading_the_status() {
    let mut w = Window::open(MockController::new(ServiceState::Running, false));
    w.service.set_status_panics(true);
    std::thread::sleep(Duration::from_millis(1500)); // Longer than one poll.
    w.service.set_status_panics(false);
    w.service.set_status(ServiceState::Stopped, false);
    w.wait_for("Inactive");
}

#[test]
fn the_button_stays_disabled_until_a_change_has_settled() {
    let mut w = Window::open(MockController::new(ServiceState::Stopped, false));
    assert!(w.enabled("Start"), "nothing has changed yet");
    w.service.hold(true);
    w.click("Start");
    w.wait_for("Starting…");
    w.pause(); // Slower than any double-click.
    assert!(!w.enabled("Start"));
    w.click("Start"); // Impatient.

    w.service.hold(false);
    w.wait_for("Active");
    let active = Instant::now();
    assert!(!w.enabled("Stop"));
    assert!(!w.enabled(CHECKBOX));
    w.click("Stop"); // Just too late to be meant.
    w.wait_enabled("Stop");
    assert!(active.elapsed() >= Duration::from_millis(400));
    assert!(w.enabled(CHECKBOX));
    assert_eq!(w.service.calls(), ["start"]);
}

#[test]
fn a_change_from_outside_settles_too() {
    let mut w = Window::open(MockController::new(ServiceState::Stopping, false));
    w.service.set_status(ServiceState::Stopped, false);
    w.wait_for("Inactive");
    assert!(!w.enabled("Start"));
    w.wait_enabled("Start");
}
