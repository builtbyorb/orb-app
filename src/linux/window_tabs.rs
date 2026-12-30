use crate::{SIDEBAR_ACCENT, SIDEBAR_MUTED, SIDEBAR_TEXT};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, ViewportCommand, pos2, vec2,
};

pub(crate) const HEIGHT: f32 = 40.0;
const BACKGROUND: Color32 = Color32::from_rgb(22, 22, 27);
const BORDER: Color32 = Color32::from_rgb(57, 54, 62);
const CONTROL_WIDTH: f32 = 38.0;

#[derive(Default)]
pub(crate) struct Actions {
    pub(crate) browse: bool,
    pub(crate) focus: Option<usize>,
    pub(crate) close: Option<usize>,
}

pub(crate) fn show<'a>(
    ui: &mut Ui,
    bar: Rect,
    tabs: impl Iterator<Item = (&'a str, &'a str, bool)>,
    projects_visible: bool,
) -> Actions {
    let mut actions = Actions::default();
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
    let add = Rect::from_min_size(bar.min + vec2(6.0, 3.0), vec2(34.0, HEIGHT - 6.0));
    actions.browse = button(ui, add, "+", "Browse projects").clicked();

    let tab_area = Rect::from_min_max(
        pos2(add.right() + 5.0, bar.top() + 4.0),
        pos2(
            bar.right() - controls_width - if fullscreen { 8.0 } else { 74.0 },
            bar.bottom() - 1.0,
        ),
    );
    let tab_width = ui
        .scope_builder(UiBuilder::new().max_rect(tab_area), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(tab_area));
            egui::ScrollArea::horizontal()
                .id_salt("window-project-tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([true, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (index, (name, host, selected)) in tabs.enumerate() {
                            let active = selected && projects_visible;
                            let title = ui.painter().layout_no_wrap(
                                name.to_owned(),
                                FontId::proportional(14.0),
                                if active { SIDEBAR_TEXT } else { SIDEBAR_MUTED },
                            );
                            let width = (title.size().x + 53.0).clamp(106.0, 207.0);
                            let (tab, _) =
                                ui.allocate_exact_size(vec2(width, HEIGHT - 5.0), Sense::hover());
                            let close_rect = Rect::from_min_size(
                                tab.right_top() - vec2(27.0, 0.0),
                                vec2(27.0, tab.height()),
                            );
                            let label = Rect::from_min_max(tab.min, close_rect.left_bottom());
                            let select = ui.interact(
                                label,
                                ui.scope_id().with(("project-tab", index)),
                                Sense::click(),
                            );
                            select.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, name)
                            });
                            if active || select.hovered() || select.has_focus() {
                                ui.painter()
                                    .rect_filled(tab, 0.0, Color32::from_rgb(38, 36, 44));
                            }
                            if active {
                                ui.painter().hline(
                                    tab.x_range(),
                                    tab.bottom(),
                                    Stroke::new(2.0, SIDEBAR_ACCENT),
                                );
                            }
                            let text_origin = label.left_center() + vec2(10.0, -7.0);
                            ui.painter()
                                .with_clip_rect(label.shrink2(vec2(4.0, 0.0)))
                                .galley(text_origin, title, SIDEBAR_TEXT);
                            let select = select.on_hover_text(format!("{name} · {host}"));
                            if select.clicked() {
                                actions.focus = Some(index);
                            }
                            if select.middle_clicked()
                                || button(ui, close_rect, "×", &format!("Close {name}")).clicked()
                            {
                                actions.close = Some(index);
                            }
                        }
                    });
                })
                .content_size
                .x
        })
        .inner;

    if !fullscreen {
        let drag = Rect::from_min_max(
            pos2(
                tab_area.left() + tab_width.min(tab_area.width()),
                bar.top() + 4.0,
            ),
            pos2(bar.right() - controls_width, bar.bottom()),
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
    actions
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
    if response.hovered() || response.has_focus() {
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
    response.on_hover_text(label)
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
