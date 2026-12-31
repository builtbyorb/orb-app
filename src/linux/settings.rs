use crate::{VERSION, save_json};
use eframe::egui::{self, Color32, Frame, Margin, Stroke, Ui};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

pub(crate) const BACKGROUND: Color32 = Color32::from_rgb(18, 17, 24);
pub(crate) const CARD: Color32 = Color32::from_rgb(26, 25, 32);
pub(crate) const BORDER: Color32 = Color32::from_rgb(59, 55, 62);

pub(crate) fn panel() -> Frame {
    Frame::NONE
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(0)
        .inner_margin(Margin::symmetric(18, 15))
}

pub(crate) fn square_corners(ui: &mut Ui) {
    let visuals = ui.visuals_mut();
    let square = egui::CornerRadius::ZERO;
    visuals.window_corner_radius = square;
    visuals.menu_corner_radius = square;
    visuals.widgets.noninteractive.corner_radius = square;
    visuals.widgets.inactive.corner_radius = square;
    visuals.widgets.hovered.corner_radius = square;
    visuals.widgets.active.corner_radius = square;
    visuals.widgets.open.corner_radius = square;
}

pub(crate) enum SettingRow {
    Appearance,
    Ssh,
    Notifications,
    About,
}

pub(crate) fn row_title(ui: &mut Ui, row: SettingRow) {
    use egui::{Align2, FontId, Sense, vec2};

    let width = if matches!(row, SettingRow::Notifications) {
        164.0
    } else {
        152.0
    };
    let (title, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
    let icon = title.left_center() + vec2(10.0, 0.0);
    let tint = crate::SIDEBAR_TEXT;
    let stroke = Stroke::new(1.4, tint);
    let painter = ui.painter();
    let label = match row {
        SettingRow::Appearance => {
            crate::desktops::paint_monitor(ui, icon, tint);
            "Appearance"
        }
        SettingRow::Ssh => {
            painter.circle_stroke(icon + vec2(3.0, -4.0), 4.0, stroke);
            painter.line_segment([icon + vec2(0.0, -1.0), icon + vec2(-7.0, 6.0)], stroke);
            painter.line_segment([icon + vec2(-5.0, 4.0), icon + vec2(-2.0, 7.0)], stroke);
            "SSH key"
        }
        SettingRow::Notifications => {
            super::notifications::paint_bell(ui, icon, tint);
            "Notifications"
        }
        SettingRow::About => {
            painter.circle_stroke(icon, 8.0, stroke);
            painter.circle_filled(icon - vec2(0.0, 3.5), 1.0, tint);
            painter.line_segment([icon, icon + vec2(0.0, 4.5)], stroke);
            "About Orb"
        }
    };
    painter.text(
        title.left_center() + vec2(30.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(18.0),
        tint,
    );
}

const SCALES: [u16; 5] = [80, 90, 100, 110, 125];

#[derive(Serialize, Deserialize)]
struct Preferences {
    scale_percent: u16,
}

pub(crate) struct Settings {
    path: PathBuf,
    save_error: bool,
}

impl Settings {
    pub(crate) fn new(path: PathBuf, ctx: &egui::Context) -> Self {
        if let Some(prefs) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Preferences>(&bytes).ok())
            && SCALES.contains(&prefs.scale_percent)
        {
            ctx.set_zoom_factor(f32::from(prefs.scale_percent) / 100.0);
        }
        Self {
            path,
            save_error: false,
        }
    }

    pub(crate) fn appearance(&mut self, ui: &mut Ui) {
        panel().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let current = (ui.ctx().zoom_factor() * 100.0).round() as u16;
            let mut selected = current;
            ui.horizontal_wrapped(|ui| {
                row_title(ui, SettingRow::Appearance);
                ui.separator();
                ui.label("Interface scale");
                egui::ComboBox::from_id_salt("linux-interface-scale")
                    .selected_text(format!("{current}%"))
                    .width(92.0)
                    .show_ui(ui, |ui| {
                        for scale in SCALES {
                            ui.selectable_value(&mut selected, scale, format!("{scale}%"));
                        }
                    });
            });
            if selected != current {
                match save_json(
                    &self.path,
                    &Preferences {
                        scale_percent: selected,
                    },
                ) {
                    Ok(()) => {
                        self.save_error = false;
                        ui.ctx().set_zoom_factor(f32::from(selected) / 100.0);
                    }
                    Err(error) => {
                        self.save_error = true;
                        eprintln!("Orb could not save the interface scale: {error}");
                    }
                }
            }
            if self.save_error {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "Couldn’t save the interface scale.",
                );
            }
        });
    }
}

pub(crate) fn about(ui: &mut Ui) {
    panel().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            row_title(ui, SettingRow::About);
            ui.separator();
            ui.label(format!("Version {VERSION}"));
            if ui
                .small_button("Copy update command")
                .on_hover_text("Update Orb and other Arch Linux packages")
                .clicked()
            {
                ui.ctx().copy_text("sudo pacman -Syu".into());
            }
        });
    });
}
