//! Draws a [`View`] and reports what the user asked for.

use eframe::egui::style::ScrollStyle;
use eframe::egui::{
    Align, Align2, Event, Id, Key, Label, Layout, Painter, Pos2, Rect, Response, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, WidgetType, accesskit,
    pos2, vec2,
};

use crate::model::{Operation, StatusLabel, View};
use crate::theme::{self, Palette};

pub const WINDOW_SIZE: [f32; 2] = [360.0, 320.0];

/// The program's name, for the title bar and the heading. Some window managers
/// hide the title bar, so the window shows its name itself.
pub const TITLE: &str = "DODPI - Discord Only DPI";

const MARGIN: f32 = 20.0;
const HEADING_HEIGHT: f32 = 26.0;
/// Room for the status alone, and what a message needs at least.
const MIN_CARD_HEIGHT: f32 = 64.0;
const MIN_MESSAGE_HEIGHT: f32 = 30.0;
const CARD_PADDING: f32 = 16.0;
const BUTTON_HEIGHT: f32 = 40.0;
const CHECKBOX_HEIGHT: f32 = 28.0;
const CHECKBOX_LABEL: &str = "Start with Windows";

/// egui takes the keyboard focus away from a control that gets disabled. This
/// remembers it while an operation runs and gives it back afterwards.
#[derive(Default)]
pub struct Focus {
    blocked: bool,
    control: Option<Id>,
}

/// Returns the operation the user asked for, if any.
pub fn show(ui: &mut Ui, view: &View, focus: &mut Focus) -> Option<Operation> {
    // One action per key press: a key held down would start and stop in turn.
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let repeated = matches!(
                event,
                Event::Key {
                    key: Key::Enter | Key::Space,
                    repeat: true,
                    ..
                }
            );
            !repeated
        });
    });

    let palette = theme::palette(ui.theme());
    let window = ui.max_rect();
    ui.painter().rect_filled(window, 0.0, palette.window);

    if view.enabled
        && std::mem::take(&mut focus.blocked)
        && let Some(control) = focus.control
    {
        ui.memory_mut(|memory| memory.request_focus(control));
    }
    focus.blocked = !view.enabled;

    let area = window.shrink(MARGIN);
    // From the bottom up, because the window can end up taller than asked for:
    // some window managers remove the title bar and give its space to us.
    let row =
        |bottom: f32, height: f32| Rect::from_x_y_ranges(area.x_range(), bottom - height..=bottom);
    let checkbox = row(area.bottom(), CHECKBOX_HEIGHT);
    let button = row(checkbox.top() - 12.0, BUTTON_HEIGHT);
    let mut card = row(button.top() - 16.0, button.top() - 16.0 - area.top());
    let below_heading = area.top() + HEADING_HEIGHT + 12.0;
    // In a window forced to be very short, the status matters more.
    let needed = match view.message {
        Some(_) => MIN_CARD_HEIGHT + MIN_MESSAGE_HEIGHT,
        None => MIN_CARD_HEIGHT,
    };
    if card.bottom() - below_heading >= needed {
        card.min.y = below_heading;
        heading(ui, area.with_max_y(area.top() + HEADING_HEIGHT), palette);
    }

    status_card(ui, card, view, palette);

    let mut asked = None;
    if main_button(ui, button, view, palette).clicked() {
        asked = Some(view.button);
    }
    if autostart_checkbox(ui, checkbox, view, palette).clicked() {
        asked = view.autostart.map(|on| Operation::SetAutostart(!on));
    }

    if view.enabled {
        focus.control = ui.memory(|memory| memory.focused());
    }
    asked
}

fn heading(ui: &mut Ui, rect: Rect, palette: &Palette) {
    let layout = Layout::left_to_right(Align::Center);
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        let title = RichText::new(TITLE)
            .font(theme::heading_font())
            .color(palette.text);
        let title = ui.add(Label::new(title).selectable(false).truncate());
        title.ctx.accesskit_node_builder(title.id, |node| {
            node.set_role(accesskit::Role::Heading);
            node.set_label(TITLE); // Only plain labels are named by their text.
        });
    });
}

fn status_card(ui: &mut Ui, rect: Rect, view: &View, palette: &Palette) {
    const ICON: f32 = 24.0;
    const GAP: f32 = 6.0;

    ui.painter().rect(
        rect,
        8.0,
        palette.card,
        Stroke::new(1.0, palette.card_border),
        StrokeKind::Inside,
    );

    let area = rect.shrink(CARD_PADDING);
    let layout = Layout::top_down(Align::Min);
    ui.scope_builder(UiBuilder::new().max_rect(area).layout(layout), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;

        let title_height = ui.fonts_mut(|fonts| fonts.row_height(&theme::status_font()));
        let message_space = area.height() - title_height - GAP;
        let message_height = view.message.as_ref().map(|message| {
            let galley = ui.painter().layout(
                message.clone(),
                theme::body_font(),
                palette.error,
                area.width(),
            );
            galley.size().y.min(message_space)
        });
        let content = title_height + message_height.map_or(0.0, |height| GAP + height);
        ui.add_space((area.height() - content) / 2.0);

        ui.horizontal(|ui| {
            let (icon, _) = ui.allocate_exact_size(vec2(ICON, title_height), Sense::hover());
            status_icon(ui.painter(), icon.center(), view.status, palette);
            ui.add_space(12.0);
            let title = RichText::new(view.status.text())
                .font(theme::status_font())
                .color(palette.text);
            let title = ui.add(Label::new(title).selectable(false));
            announce_changes(&title);
        });

        if let Some(message) = &view.message {
            ui.add_space(GAP);
            // Text longer than the card scrolls inside it.
            ui.spacing_mut().scroll = ScrollStyle::solid();
            ui.visuals_mut().extreme_bg_color = palette.card;
            let widgets = &mut ui.visuals_mut().widgets;
            widgets.inactive.bg_fill = palette.control_border;
            widgets.hovered.bg_fill = palette.muted;
            widgets.active.bg_fill = palette.muted;
            ScrollArea::vertical()
                .id_salt(message) // A new message starts at its top.
                .max_height(message_space)
                .min_scrolled_height(0.0) // Else it can grow over the button.
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let page = message_space - theme::body_font().size;
                    let (up, down) = ui.input(|input| {
                        (
                            input.num_presses(Key::PageUp),
                            input.num_presses(Key::PageDown),
                        )
                    });
                    ui.scroll_with_delta(vec2(0.0, page * (up as f32 - down as f32)));

                    let message = RichText::new(message)
                        .font(theme::body_font())
                        .color(palette.error);
                    let message = ui.add(Label::new(message).wrap());
                    announce_changes(&message);
                });
        }
    });
}

/// Asks screen readers to read the text out when it changes.
fn announce_changes(label: &Response) {
    label.ctx.accesskit_node_builder(label.id, |node| {
        node.set_live(accesskit::Live::Polite);
    });
}

/// Each status has its own shape, so the colour is only a second hint.
fn status_icon(painter: &Painter, center: Pos2, status: StatusLabel, palette: &Palette) {
    const RADIUS: f32 = 11.0;
    let mark = Stroke::new(2.25, palette.on_status);
    let at = |x: f32, y: f32| center + vec2(x, y);
    match status {
        StatusLabel::Active => {
            painter.circle_filled(center, RADIUS, palette.active);
            painter.line(vec![at(-4.75, 0.25), at(-1.5, 3.5), at(4.75, -3.25)], mark);
        }
        StatusLabel::Inactive => {
            painter.circle_stroke(center, RADIUS - 1.25, Stroke::new(2.5, palette.muted));
        }
        StatusLabel::Checking | StatusLabel::Starting | StatusLabel::Stopping => {
            painter.circle_filled(center, RADIUS, palette.muted);
            for x in [-5.0, 0.0, 5.0] {
                painter.circle_filled(at(x, 0.0), 1.6, palette.on_status);
            }
        }
        StatusLabel::Unknown => {
            painter.circle_filled(center, RADIUS, palette.warning);
            painter.line_segment([at(0.0, -5.5), at(0.0, 1.25)], mark);
            painter.circle_filled(at(0.0, 5.0), 1.5, palette.on_status);
        }
    }
}

fn main_button(ui: &mut Ui, rect: Rect, view: &View, palette: &Palette) -> Response {
    let text = match view.button {
        Operation::Stop => "Stop",
        _ => "Start",
    };
    // Starting is the main thing to do here, so only that stands out.
    let (fill, color, border) = if view.enabled && view.button == Operation::Start {
        (palette.accent, palette.on_accent, Stroke::NONE)
    } else {
        let border = Stroke::new(1.0, palette.control_border);
        (palette.control, palette.text, border)
    };
    control(ui, rect, view.enabled, |ui| {
        let (rect, response) = ui.allocate_exact_size(rect.size(), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));

        let painter = ui.painter();
        let fill = fill[interaction(&response)];
        painter.rect(rect, 6.0, fill, border, StrokeKind::Inside);
        let font = theme::button_font();
        painter.text(rect.center(), Align2::CENTER_CENTER, text, font, color);
        response
    })
}

/// egui's own checkbox flips as soon as it is clicked. This one only ever shows
/// the value it is given.
fn autostart_checkbox(ui: &mut Ui, rect: Rect, view: &View, palette: &Palette) -> Response {
    const BOX: f32 = 20.0;
    const GAP: f32 = 10.0;
    control(ui, rect, view.enabled, |ui| {
        let text = ui.painter().layout_no_wrap(
            CHECKBOX_LABEL.to_owned(),
            theme::body_font(),
            palette.text,
        );
        let size = vec2(BOX + GAP + text.size().x + 4.0, rect.height());
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        response.widget_info(|| match view.autostart {
            Some(on) => {
                WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, CHECKBOX_LABEL)
            }
            None => WidgetInfo::labeled(WidgetType::Checkbox, ui.is_enabled(), CHECKBOX_LABEL),
        });

        let on = view.autostart == Some(true);
        let (fill, border) = if on {
            (palette.accent, Stroke::NONE)
        } else {
            (palette.control, Stroke::new(1.0, palette.control_border))
        };
        let painter = ui.painter();
        let square = Rect::from_center_size(
            pos2(rect.left() + BOX / 2.0, rect.center().y),
            Vec2::splat(BOX),
        );
        let fill = fill[interaction(&response)];
        painter.rect(square, 4.0, fill, border, StrokeKind::Inside);
        let at = |x: f32, y: f32| square.center() + vec2(x, y);
        if on {
            painter.line(
                vec![at(-4.5, 0.25), at(-1.5, 3.25), at(4.5, -3.0)],
                Stroke::new(2.0, palette.on_accent),
            );
        } else if view.autostart.is_none() {
            painter.line_segment(
                [at(-4.0, 0.0), at(4.0, 0.0)],
                Stroke::new(2.0, palette.muted),
            );
        }
        let text_pos = pos2(square.right() + GAP, rect.center().y - text.size().y / 2.0);
        painter.galley(text_pos, text, palette.text);
        response
    })
}

/// Index into the resting, hovered and pressed colours of a [`Palette`].
fn interaction(response: &Response) -> usize {
    if response.is_pointer_button_down_on() {
        2
    } else {
        usize::from(response.hovered())
    }
}

/// Places one control and outlines it while it has the keyboard focus.
fn control(
    ui: &mut Ui,
    rect: Rect,
    enabled: bool,
    add: impl FnOnce(&mut Ui) -> Response,
) -> Response {
    let response = ui
        .scope_builder(UiBuilder::new().max_rect(rect), |ui| {
            if !enabled {
                ui.disable();
            }
            add(ui)
        })
        .inner;
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            8.0,
            Stroke::new(2.0, theme::palette(ui.theme()).text),
            StrokeKind::Outside,
        );
    }
    response
}
