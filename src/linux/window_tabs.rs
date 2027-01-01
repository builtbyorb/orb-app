use crate::{SIDEBAR_ACCENT, SIDEBAR_MUTED, SIDEBAR_TEXT};
use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Event, FontId, Key, Modifiers, PointerButton, Rect,
    Sense, Stroke, StrokeKind, Ui, UiBuilder, ViewportCommand, pos2, vec2,
};

pub(crate) const HEIGHT: f32 = 40.0;
const BACKGROUND: Color32 = Color32::from_rgb(22, 22, 27);
const BORDER: Color32 = Color32::from_rgb(57, 54, 62);
const CONTROL_WIDTH: f32 = 38.0;
const TAB_HEIGHT: f32 = HEIGHT - 4.0;
const ADD_WIDTH: f32 = 32.0;
const ADD_GAP: f32 = 8.0;

#[derive(Default)]
pub(crate) struct Actions {
    pub(crate) home: bool,
    pub(crate) browse: bool,
    pub(crate) focus: Option<usize>,
    pub(crate) close: Option<usize>,
    pub(crate) reorder: Option<(usize, usize)>,
}

pub(crate) fn show<'a>(
    ui: &mut Ui,
    bar: Rect,
    tabs: impl ExactSizeIterator<Item = (&'a str, &'a str, bool)>,
    projects_visible: bool,
    home_visible: bool,
) -> Actions {
    let mut actions = Actions::default();
    let key_target = ui.input_mut(|input| numbered_tab(&mut input.events, tabs.len()));
    ui.painter().rect_filled(bar, 0.0, BACKGROUND);
    ui.painter()
        .hline(bar.x_range(), bar.bottom(), Stroke::new(1.0, BORDER));

    let (maximized, fullscreen) = ui.input(|input| {
        let viewport = input.viewport();
        (
            viewport.maximized.unwrap_or(false),
            viewport.fullscreen.unwrap_or(false),
        )
    });
    let controls_width = if fullscreen { 0.0 } else { 3.0 * CONTROL_WIDTH };
    let drag_end = bar.right() - controls_width;
    let home = Rect::from_min_size(bar.min + vec2(1.0, 3.0), vec2(97.0, TAB_HEIGHT));
    actions.home = home_tab(ui, home, home_visible);
    let tab_area = Rect::from_min_max(
        pos2(home.right(), home.top()),
        pos2(
            (drag_end - ADD_WIDTH - 2.0 * ADD_GAP - if fullscreen { 0.0 } else { 64.0 })
                .max(home.right()),
            home.bottom(),
        ),
    );
    let scroll_selection = ui.scope_id().with("window-tab-scroll-selection");
    if !projects_visible {
        ui.data_mut(|data| data.remove::<usize>(scroll_selection));
    }
    let tab_width = ui
        .scope_builder(UiBuilder::new().max_rect(tab_area), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(tab_area));
            egui::ScrollArea::horizontal()
                .id_salt("window-project-tabs")
                .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([true, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let mut slots = Vec::with_capacity(tabs.len());
                        let mut drag = None;
                        for (index, (name, host, selected)) in tabs.enumerate() {
                            let active = selected && projects_visible;
                            let title = ui.painter().layout_no_wrap(
                                name.to_owned(),
                                FontId::proportional(14.0),
                                if active { SIDEBAR_TEXT } else { SIDEBAR_MUTED },
                            );
                            let width = (title.size().x + 53.0).clamp(106.0, 207.0);
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(width, TAB_HEIGHT), Sense::hover());
                            let close_rect = tab_close_rect(rect);
                            let label = Rect::from_min_max(rect.min, close_rect.left_bottom());
                            let id = ui.scope_id().with(("project-tab", index));
                            let select = ui.interact(label, id, Sense::click_and_drag());
                            select.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, name)
                            });
                            let grab = id.with("grab-offset");
                            if select.drag_started_by(PointerButton::Primary)
                                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                            {
                                ui.data_mut(|data| data.insert_temp(grab, origin.x - rect.left()));
                            }
                            let released = select.drag_stopped_by(PointerButton::Primary);
                            if (select.dragged_by(PointerButton::Primary) || released)
                                && let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
                                && let Some(offset) = ui.data(|data| data.get_temp::<f32>(grab))
                            {
                                drag = Some((index, pointer, offset, released));
                            }
                            if released {
                                ui.data_mut(|data| data.remove::<f32>(grab));
                            }
                            let shortcut = if index < 8 {
                                format!(" · Alt+{}", index + 2)
                            } else {
                                String::new()
                            };
                            let select = select
                                .on_hover_cursor(CursorIcon::Grab)
                                .on_hover_text(format!("{name} · {host}{shortcut}"));
                            if select.clicked() {
                                actions.focus = Some(index);
                            }
                            let close = ui.interact(close_rect, id.with("close"), Sense::click());
                            let close_label = format!("Close {name}");
                            close.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, &close_label)
                            });
                            let close = close.on_hover_text(close_label);
                            if select.middle_clicked() || close.clicked() {
                                actions.close = Some(index);
                            }
                            slots.push(TabSlot {
                                rect,
                                title,
                                active,
                                highlighted: select.hovered() || select.has_focus(),
                                close_highlighted: close.hovered() || close.has_focus(),
                            });
                        }

                        let clip = ui.clip_rect().intersect(tab_area);
                        let mut preview = None;
                        if let Some((from, pointer, offset, released)) = drag {
                            let source = slots[from].rect;
                            let center = pointer.x - offset + source.width() / 2.0;
                            let insertion =
                                slots.partition_point(|slot| slot.rect.center().x < center);
                            if released {
                                if pointer.y >= clip.top() - 12.0
                                    && pointer.y <= clip.bottom() + 12.0
                                    && insertion != from
                                    && insertion != from + 1
                                {
                                    actions.reorder = Some((from, insertion));
                                }
                            } else {
                                let left = (pointer.x - offset).clamp(
                                    clip.left(),
                                    (clip.right() - source.width()).max(clip.left()),
                                );
                                preview = Some((from, insertion, left - source.left()));
                                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                                if pointer.x < clip.left() + 18.0
                                    && slots[0].rect.left() < clip.left()
                                {
                                    ui.scroll_with_delta(vec2(12.0, 0.0));
                                    ui.ctx().request_repaint();
                                } else if pointer.x > clip.right() - 18.0
                                    && slots
                                        .last()
                                        .is_some_and(|slot| slot.rect.right() > clip.right())
                                {
                                    ui.scroll_with_delta(vec2(-12.0, 0.0));
                                    ui.ctx().request_repaint();
                                }
                            }
                        }

                        for (index, slot) in slots.iter().enumerate() {
                            let mut shift = 0.0;
                            if let Some((from, insertion, _)) = preview {
                                if index == from {
                                    continue;
                                }
                                let width = slots[from].rect.width();
                                if (insertion..from).contains(&index) {
                                    shift = width;
                                } else if (from + 1..insertion).contains(&index) {
                                    shift = -width;
                                }
                            } else if actions.reorder.is_none()
                                && slot.active
                                && ui.data(|data| data.get_temp::<usize>(scroll_selection))
                                    != Some(index)
                            {
                                if !clip.contains_rect(slot.rect) {
                                    ui.scroll_to_rect(slot.rect, Some(Align::Center));
                                }
                                ui.data_mut(|data| data.insert_temp(scroll_selection, index));
                            }
                            slot.paint(ui, shift, false);
                        }
                        if let Some((from, _, shift)) = preview {
                            slots[from].paint(ui, shift, true);
                        }
                    });
                })
                .content_size
                .x
        })
        .inner;

    let add = Rect::from_min_size(
        pos2(
            tab_area.left() + tab_width.min(tab_area.width()) + ADD_GAP,
            bar.top() + 5.0,
        ),
        vec2(ADD_WIDTH, HEIGHT - 10.0),
    );
    actions.browse = button(ui, add, "+", "Browse projects").clicked();
    ui.painter()
        .rect_stroke(add, 0.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);

    if !fullscreen {
        let drag = Rect::from_min_max(
            pos2(add.right() + ADD_GAP, bar.top() + 4.0),
            pos2(drag_end, bar.bottom()),
        );
        let response = ui.interact(
            drag,
            ui.scope_id().with("window-drag"),
            Sense::click_and_drag(),
        );
        if response.double_clicked() {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }

        for (index, (icon, label, command)) in [
            (
                WindowIcon::Minimize,
                "Minimize",
                ViewportCommand::Minimized(true),
            ),
            (
                if maximized {
                    WindowIcon::Restore
                } else {
                    WindowIcon::Maximize
                },
                if maximized { "Restore" } else { "Maximize" },
                ViewportCommand::Maximized(!maximized),
            ),
            (WindowIcon::Close, "Close window", ViewportCommand::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = Rect::from_min_size(
                pos2(
                    bar.right() - controls_width + index as f32 * CONTROL_WIDTH,
                    bar.top() + 4.0,
                ),
                vec2(CONTROL_WIDTH, HEIGHT - 4.0),
            );
            if window_control(ui, rect, index, icon, label).clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
    }
    if let Some(number) = key_target {
        actions.home = number == 0;
        actions.focus = number.checked_sub(1);
    }
    actions
}

struct TabSlot {
    rect: Rect,
    title: std::sync::Arc<egui::Galley>,
    active: bool,
    highlighted: bool,
    close_highlighted: bool,
}

impl TabSlot {
    fn paint(&self, ui: &Ui, shift: f32, dragging: bool) {
        let rect = self.rect.translate(vec2(shift, 0.0));
        if dragging {
            ui.painter().rect_filled(rect, 0.0, BACKGROUND);
        }
        tab_surface(ui, rect, self.active, dragging || self.highlighted);
        let close = tab_close_rect(rect);
        let label = Rect::from_min_max(rect.min, close.left_bottom());
        ui.painter()
            .with_clip_rect(label.shrink2(vec2(4.0, 0.0)))
            .galley(
                label.left_center() + vec2(10.0, -7.0),
                self.title.clone(),
                SIDEBAR_TEXT,
            );
        paint_button(ui, close, "×", self.close_highlighted && !dragging);
    }
}

fn tab_close_rect(tab: Rect) -> Rect {
    Rect::from_min_size(tab.right_top() - vec2(27.0, 0.0), vec2(27.0, tab.height()))
}

fn numbered_tab(events: &mut Vec<Event>, project_count: usize) -> Option<usize> {
    const DIGITS: [Key; 9] = [
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    let mut target = None;
    let mut typed_digit = None;
    events.retain(|event| {
        let previous = typed_digit.take();
        if let Event::Key {
            key,
            modifiers,
            pressed: true,
            repeat,
            ..
        } = event
            && modifiers.matches_exact(Modifiers::ALT)
            && let Some(index) = DIGITS.iter().position(|digit| digit == key)
        {
            typed_digit = Some(key.name());
            if !repeat && index <= project_count {
                target = Some(index);
            }
            return false;
        }
        !matches!(event, Event::Text(text) if Some(text.as_str()) == previous)
    });
    target
}

fn tab_surface(ui: &Ui, rect: Rect, active: bool, highlighted: bool) {
    if active || highlighted {
        ui.painter().rect_filled(
            rect,
            0.0,
            if active {
                Color32::from_rgb(38, 36, 44)
            } else {
                Color32::from_rgb(31, 29, 36)
            },
        );
    }
    ui.painter()
        .vline(rect.right(), rect.y_range(), Stroke::new(1.0, BORDER));
    if active {
        ui.painter().hline(
            rect.x_range(),
            rect.top() + 1.0,
            Stroke::new(2.0, SIDEBAR_ACCENT),
        );
    }
}

fn home_tab(ui: &mut Ui, rect: Rect, active: bool) -> bool {
    let response = ui.interact(rect, ui.scope_id().with("pinned-home-tab"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Home"));
    tab_surface(ui, rect, active, response.hovered() || response.has_focus());

    let ink = if active { SIDEBAR_TEXT } else { SIDEBAR_MUTED };
    let icon = rect.left_center() + vec2(19.0, 0.0);
    let stroke = Stroke::new(1.4, ink);
    ui.painter().add(egui::Shape::line(
        vec![
            icon + vec2(-7.0, 0.0),
            icon + vec2(0.0, -6.0),
            icon + vec2(7.0, 0.0),
        ],
        stroke,
    ));
    ui.painter().add(egui::Shape::line(
        vec![
            icon + vec2(-5.0, -1.0),
            icon + vec2(-5.0, 6.0),
            icon + vec2(5.0, 6.0),
            icon + vec2(5.0, -1.0),
        ],
        stroke,
    ));
    ui.painter().text(
        rect.left_center() + vec2(34.0, 0.0),
        Align2::LEFT_CENTER,
        "Home",
        FontId::proportional(14.0),
        ink,
    );
    response.on_hover_text("Home · Alt+1").clicked()
}

#[derive(Clone, Copy)]
enum WindowIcon {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn window_control(
    ui: &mut Ui,
    rect: Rect,
    index: usize,
    icon: WindowIcon,
    label: &str,
) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("window-control", index)),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let painter = ui.painter();
    let highlighted = response.hovered() || response.has_focus();
    let pressed = response.is_pointer_button_down_on();
    if highlighted || pressed {
        let fill = match (icon, pressed) {
            (WindowIcon::Close, true) => Color32::from_rgb(142, 42, 55),
            (WindowIcon::Close, false) => Color32::from_rgb(172, 49, 65),
            (_, true) => Color32::from_rgb(58, 52, 62),
            (_, false) => Color32::from_rgb(46, 42, 49),
        };
        painter.rect_filled(rect, 0.0, fill);
    }
    let stroke = Stroke::new(
        1.5,
        if highlighted || pressed {
            Color32::WHITE
        } else {
            SIDEBAR_TEXT
        },
    );
    let c = rect.center();
    match icon {
        WindowIcon::Minimize => {
            painter.line_segment([c + vec2(-5.0, 2.5), c + vec2(5.0, 2.5)], stroke);
        }
        WindowIcon::Maximize => {
            painter.rect_stroke(
                Rect::from_center_size(c, vec2(11.0, 11.0)),
                0.0,
                stroke,
                StrokeKind::Inside,
            );
        }
        WindowIcon::Restore => {
            painter.add(egui::Shape::line(
                vec![
                    c + vec2(-2.5, -5.5),
                    c + vec2(5.5, -5.5),
                    c + vec2(5.5, 2.5),
                ],
                stroke,
            ));
            painter.rect_stroke(
                Rect::from_min_max(c + vec2(-5.5, -2.5), c + vec2(2.5, 5.5)),
                0.0,
                stroke,
                StrokeKind::Inside,
            );
        }
        WindowIcon::Close => {
            painter.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, 4.5)], stroke);
            painter.line_segment([c + vec2(-4.5, 4.5), c + vec2(4.5, -4.5)], stroke);
        }
    }
    response.on_hover_text(label)
}

fn button(ui: &mut Ui, rect: Rect, glyph: &str, label: &str) -> egui::Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(label).with(rect.left().to_bits()),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    paint_button(ui, rect, glyph, response.hovered() || response.has_focus());
    response.on_hover_text(label)
}

fn paint_button(ui: &Ui, rect: Rect, glyph: &str, highlighted: bool) {
    if highlighted {
        ui.painter()
            .rect_filled(rect, 0.0, Color32::from_rgb(46, 42, 49));
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(18.0),
        SIDEBAR_TEXT,
    );
}

pub(crate) fn resize_edges(ui: &Ui, window: Rect) {
    use egui::viewport::ResizeDirection::*;

    let Some((pos, pressed)) = ui.input(|input| {
        let viewport = input.viewport();
        if viewport.fullscreen == Some(true) || viewport.maximized == Some(true) {
            return None;
        }
        Some((input.pointer.hover_pos()?, input.pointer.primary_pressed()))
    }) else {
        return;
    };

    let side = |start, end| {
        if start < 4.0 {
            -1
        } else if end < 4.0 {
            1
        } else {
            0
        }
    };
    let (direction, cursor) = match (
        side(pos.x - window.left(), window.right() - pos.x),
        side(pos.y - window.top(), window.bottom() - pos.y),
    ) {
        (-1, -1) => (NorthWest, CursorIcon::ResizeNwSe),
        (1, -1) => (NorthEast, CursorIcon::ResizeNeSw),
        (-1, 1) => (SouthWest, CursorIcon::ResizeNeSw),
        (1, 1) => (SouthEast, CursorIcon::ResizeNwSe),
        (-1, 0) => (West, CursorIcon::ResizeHorizontal),
        (1, 0) => (East, CursorIcon::ResizeHorizontal),
        (0, -1) => (North, CursorIcon::ResizeVertical),
        (0, 1) => (South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ui.ctx().set_cursor_icon(cursor);
    if pressed {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_tab_follows_pointer_and_reorders_without_moving_home() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(950.0, 260.0));
        let bar = Rect::from_min_size(pos2(10.0, 10.0), vec2(930.0, HEIGHT));
        let draw = |events| {
            let mut actions = Actions::default();
            let frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    actions = show(
                        ui,
                        bar,
                        [
                            ("ReWorld", "craftmatrix", true),
                            ("Orb Studios", "craftmatrix", false),
                            ("DTS", "doom", false),
                        ]
                        .into_iter(),
                        true,
                        false,
                    );
                },
            );
            (actions, frame.shapes)
        };
        let text_position = |shapes: &[egui::epaint::ClippedShape], name| {
            shapes
                .iter()
                .find_map(|item| match &item.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos),
                    _ => None,
                })
                .expect("tab title is rendered")
        };
        let pointer = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let (_, initial) = draw(vec![]);
        let home = text_position(&initial, "Home");
        let first = text_position(&initial, "ReWorld");
        let last = text_position(&initial, "DTS");
        let start = pos2(first.x + 10.0, bar.center().y);
        let end = pos2(last.x + 45.0, bar.center().y + 7.0);
        draw(vec![Event::PointerMoved(start), pointer(start, true)]);
        let (actions, preview) = draw(vec![Event::PointerMoved(end)]);
        assert_eq!(actions.reorder, None);
        assert_eq!(text_position(&preview, "Home"), home);
        assert!((text_position(&preview, "ReWorld").x - first.x - (end.x - start.x)).abs() < 1.0);
        assert!(text_position(&preview, "DTS").x < last.x);
        assert_eq!(draw(vec![pointer(end, false)]).0.reorder, Some((0, 3)));

        let start = pos2(last.x + 10.0, bar.center().y);
        let end = pos2(bar.left() + 45.0, bar.center().y);
        draw(vec![Event::PointerMoved(start), pointer(start, true)]);
        draw(vec![Event::PointerMoved(end)]);
        assert_eq!(draw(vec![pointer(end, false)]).0.reorder, Some((2, 0)));

        draw(vec![Event::PointerMoved(end), pointer(end, true)]);
        draw(vec![Event::PointerMoved(start)]);
        assert_eq!(draw(vec![pointer(start, false)]).0.reorder, None);
    }
}
