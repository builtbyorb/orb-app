use crate::{SIDEBAR_ACCENT, projects::ProjectActivity, save_json};
use eframe::egui::{
    self, Align2, Button, Color32, FontId, Id, Painter, Pos2, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CAPACITY: usize = 4;
// The art coordinates in the studio sprites are sampled at half resolution.
const FLOOR: Vec2 = vec2(367.0, 182.0);
const ROOF_HEIGHT: f32 = 67.0;
const GAP: f32 = 24.0;
const SLEEP_AFTER: u64 = 10 * 60;

pub(super) struct Agent {
    pub id: String,
    pub name: String,
    pub activity: Option<ProjectActivity>,
}

pub(super) struct Tower {
    pub id: String,
    pub label: String,
    pub loading: bool,
    pub available: bool,
    pub agents: Vec<Agent>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Station {
    Desk,
    Library,
    Bed,
    Checking,
}

#[derive(Deserialize, Serialize)]
struct LastActivity {
    busy: bool,
    changed_at: u64,
}

pub(super) struct Home {
    art: Option<TextureHandle>,
    activity_file: Option<PathBuf>,
    activity: BTreeMap<String, LastActivity>,
    slots: HashMap<String, Vec<String>>,
    pan: Vec2,
    zoom: f32,
}

impl Home {
    pub fn new(data: Option<PathBuf>) -> Self {
        let activity_file = data.map(|data| data.join("home-activity.json"));
        let activity = activity_file
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            art: None,
            activity_file,
            activity,
            slots: HashMap::new(),
            pan: Vec2::ZERO,
            zoom: 1.0,
        }
    }

    fn stations(&mut self, towers: &[Tower]) -> Vec<Vec<Station>> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut dirty = false;
        let stations = towers
            .iter()
            .map(|tower| {
                tower
                    .agents
                    .iter()
                    .map(|agent| {
                        if !tower.available {
                            return Station::Checking;
                        }
                        let busy = agent.activity.is_some();
                        let key = format!("{}/{}", tower.id, agent.id);
                        let activity = self.activity.entry(key).or_insert_with(|| {
                            dirty = true;
                            LastActivity {
                                busy,
                                changed_at: now,
                            }
                        });
                        if activity.busy != busy {
                            *activity = LastActivity {
                                busy,
                                changed_at: now,
                            };
                            dirty = true;
                        }
                        match agent.activity {
                            Some(ProjectActivity::Working) => Station::Desk,
                            Some(ProjectActivity::Queued) => Station::Library,
                            None if now.saturating_sub(activity.changed_at) >= SLEEP_AFTER => {
                                Station::Bed
                            }
                            None => Station::Library,
                        }
                    })
                    .collect()
            })
            .collect();
        if dirty && let Some(path) = &self.activity_file {
            let _ = save_json(path, &self.activity);
        }
        stations
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        canvas: Rect,
        mut towers: Vec<Tower>,
        empty: &str,
    ) -> Option<(String, String, String)> {
        if canvas.width() < 40.0 || canvas.height() < 60.0 {
            return None;
        }
        towers.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
        for tower in &mut towers {
            let slots = self.slots.entry(tower.id.clone()).or_default();
            slots.retain(|id| tower.agents.iter().any(|agent| &agent.id == id));
            for agent in &tower.agents {
                if !slots.contains(&agent.id) {
                    slots.push(agent.id.clone());
                }
            }
            let order: HashMap<_, _> = slots
                .iter()
                .enumerate()
                .map(|(index, id)| (id, index))
                .collect();
            tower.agents.sort_by_key(|agent| order[&agent.id]);
        }
        let statuses = self.stations(&towers);
        let painter = ui.painter().with_clip_rect(canvas);
        painter.rect_filled(canvas, 0, Color32::from_rgb(8, 25, 40));
        if self.art.is_none()
            && let Ok(image) = image::load_from_memory(include_bytes!("assets/orb-studios.png"))
        {
            let image = image.into_rgba8();
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                image.as_raw(),
            );
            self.art = Some(ui.ctx().load_texture(
                "orb-home-studios",
                color,
                TextureOptions::NEAREST,
            ));
        }

        let scene = Rect::from_min_max(canvas.min + vec2(0.0, 29.0), canvas.max - vec2(0.0, 42.0));
        if scene.height() < 26.0 {
            return None;
        }
        if towers.is_empty() {
            if let Some(art) = &self.art {
                draw_art(&painter, art, scene, [0.0, 57.0, 738.0, 338.0]);
            }
            painter.text(
                scene.center(),
                Align2::CENTER_CENTER,
                empty,
                FontId::proportional(13.0),
                Color32::from_gray(209),
            );
            ui.ctx().request_repaint_after(Duration::from_millis(400));
            return None;
        }
        let mut counts = [0; 4];
        for station in statuses.iter().flatten() {
            counts[match station {
                Station::Desk => 0,
                Station::Library => 1,
                Station::Bed => 2,
                Station::Checking => 3,
            }] += 1;
        }
        let mut summary = format!(
            "{} working  ·  {} idle  ·  {} sleeping",
            counts[0], counts[1], counts[2]
        );
        if counts[3] > 0 || towers.iter().any(|tower| tower.loading) {
            summary.push_str("  ·  Updating…");
        }
        painter.text(
            canvas.center_top() + vec2(0.0, 13.0),
            Align2::CENTER_CENTER,
            summary,
            FontId::proportional(11.0),
            Color32::from_gray(217),
        );

        let floor_count = |tower: &Tower| tower.agents.len().div_ceil(CAPACITY).max(1);
        let max_floors = towers.iter().map(floor_count).max().unwrap_or(1);
        let world = vec2(
            (FLOOR.x + GAP) * towers.len() as f32 - GAP,
            FLOOR.y * max_floors as f32 + ROOF_HEIGHT,
        );
        let fit = ((scene.width() - 16.0) / world.x)
            .min((scene.height() - 12.0) / world.y)
            .max(0.04);

        let rest_center =
            scene.center() + vec2(0.0, (scene.height() - world.y * fit).max(0.0) * 0.27);

        let fit_button = Rect::from_min_size(
            pos2(canvas.left() + 8.0, canvas.bottom() - 39.0),
            vec2(46.0, 37.0),
        );
        if ui
            .put(fit_button, Button::new("Fit").corner_radius(0))
            .on_hover_text("Fit all towers")
            .clicked()
        {
            self.zoom = 1.0;
            self.pan = Vec2::ZERO;
        }

        let view = ui.interact(
            scene,
            Id::unique("home-tower-view"),
            Sense::click_and_drag(),
        );
        let touch = ui
            .ctx()
            .multi_touch()
            .filter(|touch| scene.contains(touch.start_pos));
        let (zoom_by, anchor) = if let Some(touch) = touch.as_ref() {
            self.pan += touch.translation_delta;
            (touch.zoom_delta, touch.center_pos)
        } else {
            if view.dragged() {
                self.pan += view.drag_delta();
            }
            let scroll = if view.hovered() {
                ui.input(|input| input.smooth_scroll_delta().y)
            } else {
                0.0
            };
            ((scroll * 0.002).exp(), rest_center)
        };
        if zoom_by.is_finite() && zoom_by > 0.0 && zoom_by != 1.0 {
            let previous = self.zoom;
            self.zoom = (self.zoom * zoom_by).clamp(0.8, (2.5 / fit).max(5.0));
            self.pan += (anchor - rest_center - self.pan) * (1.0 - self.zoom / previous);
        }
        let scale = fit * self.zoom;
        let limit = (world * scale + scene.size()) * 0.45;
        self.pan = self.pan.clamp(-limit, limit);
        let base = rest_center - world * (scale / 2.0) + self.pan + vec2(0.0, world.y * scale);
        let mut selection = None;
        let scene_painter = painter.with_clip_rect(scene);
        paint_ground(
            &scene_painter,
            self.art.as_ref(),
            scene,
            base,
            scale,
            towers.len(),
        );
        let time = ui.input(|input| input.time);
        let tap = if view.clicked() && touch.is_none() {
            view.interact_pointer_pos()
        } else {
            None
        };

        for (index, tower) in towers.iter().enumerate() {
            let height = floor_count(tower) as f32 * FLOOR.y;
            let roof_height = ui.ctx().animate_value_with_time(
                Id::unique(("tower-height", &tower.id)),
                height,
                0.65,
            );
            let x = base.x + index as f32 * (FLOOR.x + GAP) * scale;
            let y = base.y;
            let roof_y = y - (roof_height + ROOF_HEIGHT) * scale;
            let facade = scene_painter.with_clip_rect(
                Rect::from_min_max(
                    pos2(x, y - roof_height * scale),
                    pos2(x + FLOOR.x * scale, y),
                )
                .intersect(scene),
            );
            let roof = Rect::from_min_size(pos2(x, roof_y), vec2(FLOOR.x, ROOF_HEIGHT) * scale);
            if let Some(art) = &self.art {
                draw_art(&scene_painter, art, roof, [20.0, 347.0, 754.0, 481.0]);
                for floor in 0..floor_count(tower) {
                    let row = Rect::from_min_size(
                        pos2(x, y - (floor + 1) as f32 * FLOOR.y * scale),
                        FLOOR * scale,
                    );
                    if row.intersects(scene) {
                        draw_art(&facade, art, row, [20.0, 481.0, 754.0, 845.0]);
                    }
                }
            }
            let sign = Rect::from_center_size(
                roof.center_top() + vec2(0.0, 27.0 * scale),
                vec2(165.0, 25.0) * scale,
            );
            scene_painter.rect(
                sign,
                2,
                Color32::from_rgb(15, 27, 41),
                Stroke::new(1.0, Color32::from_rgb(76, 96, 108)),
                StrokeKind::Inside,
            );
            let label = if tower.loading {
                format!("{} · Loading…", tower.label)
            } else {
                tower.label.clone()
            };
            scene_painter.text(
                sign.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace((15.0 * scale).clamp(8.0, 24.0)),
                SIDEBAR_ACCENT,
            );
            if tower.agents.is_empty() {
                scene_painter.text(
                    pos2(x + FLOOR.x * scale / 2.0, y - 86.0 * scale),
                    Align2::CENTER_CENTER,
                    if tower.loading {
                        "Reading projects…"
                    } else {
                        "No projects"
                    },
                    FontId::proportional((10.0 * scale).clamp(8.0, 16.0)),
                    Color32::WHITE,
                );
            }
            for (slot, (agent, station)) in tower.agents.iter().zip(&statuses[index]).enumerate() {
                let (dx, dy) = station_position(*station, slot % CAPACITY);
                let id = Id::unique(("tower-agent", &tower.id, &agent.id));
                let local_x = ui.ctx().animate_value_with_time(id.with("x"), dx, 0.85);
                let local_y = ui.ctx().animate_value_with_time(id.with("y"), dy, 0.85);
                let floor = slot / CAPACITY;
                let bob = if *station == Station::Bed {
                    0.0
                } else {
                    (time as f32 * 3.1 + slot as f32).sin() * 2.2
                };
                let center = pos2(
                    x + local_x * scale,
                    y - (FLOOR.y * (floor + 1) as f32 - local_y - bob) * scale,
                );
                if !facade.clip_rect().contains(center) {
                    continue;
                }
                let radius = (11.0 * scale).clamp(5.5, 22.0);
                if *station == Station::Desk
                    && (local_x - dx).abs() < 5.0
                    && (local_y - dy).abs() < 5.0
                {
                    let monitor = pos2(
                        x + (dx - 11.5) * scale,
                        y - (FLOOR.y * (floor + 1) as f32 - 112.0) * scale,
                    );
                    paint_terminal(&facade, monitor, scale, time, slot);
                }
                paint_orb(&facade, center, radius, *station, time, slot);
                let floor_stations = statuses[index].chunks(CAPACITY).nth(floor).unwrap_or(&[]);
                let nearby = floor_stations
                    .iter()
                    .filter(|other| **other == *station)
                    .count();
                let stagger = if nearby > 1 && slot % 2 != 0 && *station != Station::Bed {
                    9.0
                } else {
                    0.0
                };
                let name_pos = center
                    + vec2(
                        0.0,
                        if *station == Station::Bed {
                            -radius - 2.0
                        } else {
                            radius + 1.0 + stagger
                        },
                    );
                let name_align = if *station == Station::Bed {
                    Align2::CENTER_BOTTOM
                } else {
                    Align2::CENTER_TOP
                };
                let mut label = egui::text::LayoutJob::simple_singleline(
                    agent.name.clone(),
                    FontId::proportional((10.5 * scale).clamp(7.0, 15.0)),
                    Color32::from_gray(232),
                );
                let label_width = if nearby <= 1 {
                    86.0
                } else if *station == Station::Bed {
                    35.0
                } else {
                    42.0
                };
                label.wrap.max_width = label_width * scale;
                label.wrap.max_rows = 1;
                label.wrap.break_anywhere = true;
                let name = facade.layout_job(label);
                let name_rect = name_align
                    .anchor_size(name_pos, name.size())
                    .expand2(vec2(2.0, 0.0));
                facade.rect_filled(
                    name_rect,
                    1,
                    Color32::from_rgb(13, 22, 31).gamma_multiply(0.9),
                );
                facade.galley(name_rect.min + vec2(2.0, 0.0), name, Color32::WHITE);

                let hit =
                    Rect::from_center_size(center, vec2(radius * 2.0 + 10.0, radius * 2.0 + 8.0))
                        .union(name_rect)
                        .intersect(scene);
                if let Some(pointer) = tap.filter(|point| hit.contains(*point)) {
                    let distance = pointer.distance_sq(center);
                    if selection
                        .as_ref()
                        .is_none_or(|(nearest, _, _, _)| distance < *nearest)
                    {
                        selection = Some((
                            distance,
                            tower.id.clone(),
                            tower.label.clone(),
                            agent.id.clone(),
                        ));
                    }
                }
            }
        }
        rain(&scene_painter, scene, time);
        ui.ctx().request_repaint_after(Duration::from_millis(50));
        selection.map(|(_, host, label, id)| (host, label, id))
    }
}

fn paint_ground(
    painter: &Painter,
    art: Option<&TextureHandle>,
    scene: Rect,
    base: Pos2,
    scale: f32,
    towers: usize,
) {
    if base.y > scene.top()
        && let Some(art) = art
    {
        let skyline = Rect::from_min_max(scene.min, pos2(scene.right(), base.y));
        draw_art(painter, art, skyline, [0.0, 57.0, 738.0, 338.0]);
    }
    if base.y >= scene.bottom() {
        return;
    }

    let ground = Rect::from_min_max(pos2(scene.left(), base.y), scene.max);
    painter.rect_filled(ground, 0, Color32::from_rgb(8, 21, 32));
    if let Some(art) = art {
        for index in 0..towers {
            let x = base.x + index as f32 * (FLOOR.x + GAP) * scale;
            let paving = Rect::from_min_size(pos2(x, base.y), vec2(FLOOR.x, 89.5) * scale);
            if paving.intersects(scene) {
                draw_art(painter, art, paving, [20.0, 845.0, 754.0, 1024.0]);
            }
        }
    }

    // The curb is continuous across the site, including between towers.
    let curb_height = (7.0 * scale).max(2.0);
    let curb = Rect::from_min_size(ground.min, vec2(ground.width(), curb_height));
    painter.rect_filled(curb, 0, Color32::from_rgb(24, 37, 49));
    painter.hline(
        curb.x_range(),
        curb.top(),
        Stroke::new(1.0, Color32::from_rgb(63, 78, 89)),
    );
    painter.hline(
        curb.x_range(),
        curb.bottom(),
        Stroke::new(1.0, Color32::from_rgb(10, 18, 27)),
    );
}

fn draw_art(painter: &Painter, art: &TextureHandle, rect: Rect, [l, t, r, b]: [f32; 4]) {
    let size = art.resolution_vec2();
    let uv = Rect::from_min_max(pos2(l / size.x, t / size.y), pos2(r / size.x, b / size.y));
    painter.image(art.id(), rect, uv, Color32::WHITE);
}

fn station_position(station: Station, slot: usize) -> (f32, f32) {
    match station {
        Station::Desk => ([47.0, 77.0, 104.0, 135.0][slot], 126.0),
        Station::Library | Station::Checking => ([168.0, 192.0, 215.0, 240.0][slot], 116.0),
        Station::Bed => (
            [290.0, 328.0, 290.0, 328.0][slot],
            if slot < 2 { 78.0 } else { 118.0 },
        ),
    }
}

fn paint_terminal(painter: &Painter, center: Pos2, scale: f32, time: f64, slot: usize) {
    let screen = Rect::from_center_size(center, vec2(12.0, 9.0) * scale);
    let phase = ((time * 4.0) as usize + slot) % 4;
    painter.rect_filled(screen, 0, Color32::from_rgb(19, 21, 25));
    for (row, width) in [7.0, 4.0, 2.0 + phase as f32 * 1.4].into_iter().enumerate() {
        let start = screen.min + vec2(2.0, 2.0 + row as f32 * 2.35) * scale;
        painter.line_segment(
            [start, start + vec2(width * scale, 0.0)],
            Stroke::new((0.85 * scale).max(0.5), SIDEBAR_ACCENT),
        );
    }
}

fn paint_orb(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    station: Station,
    time: f64,
    slot: usize,
) {
    let sleeping = station == Station::Bed;
    let desk = station == Station::Desk;
    let dim = station == Station::Checking;
    let color = |color: Color32| {
        if dim {
            color.gamma_multiply(0.55)
        } else {
            color
        }
    };
    let sphere = if sleeping {
        painter.with_clip_rect(Rect::from_min_max(
            painter.clip_rect().min,
            pos2(painter.clip_rect().right(), center.y + radius * 0.24),
        ))
    } else {
        painter.clone()
    };
    sphere.circle_filled(center, radius, color(Color32::from_rgb(25, 33, 47)));
    sphere.circle_filled(
        center - vec2(radius * 0.15, radius * 0.19),
        radius * 0.78,
        color(Color32::from_rgb(62, 65, 78)),
    );
    sphere.circle_stroke(
        center,
        radius,
        Stroke::new(
            (radius * 0.12).max(0.8),
            color(Color32::from_rgb(140, 100, 62)),
        ),
    );
    let visor = center + vec2(-radius * 0.34, if desk { -radius * 0.14 } else { 0.0 });
    sphere.add(egui::Shape::ellipse_filled(
        visor,
        vec2(radius * 0.60, radius * 0.38),
        color(Color32::from_rgb(11, 17, 28)),
    ));
    let eye = visor - vec2(radius * 0.18, 0.0);
    let blink = (time + slot as f64 * 0.7) % 4.2 > 4.04;
    if sleeping || blink {
        sphere.line_segment(
            [
                eye - vec2(radius * 0.15, 0.0),
                eye + vec2(radius * 0.15, 0.0),
            ],
            Stroke::new(1.4, color(SIDEBAR_ACCENT)),
        );
    } else {
        sphere.rect_filled(
            Rect::from_center_size(eye, vec2(radius * 0.20, radius * 0.35)),
            1,
            color(SIDEBAR_ACCENT),
        );
    }
    if desk {
        let x = center.x - radius * 1.1;
        let y = center.y + radius * 0.72;
        let pulse = ((time * 9.0) as usize + slot) % 3;
        painter.rect_filled(
            Rect::from_min_size(
                pos2(x + pulse as f32 * radius * 0.2, y),
                vec2(radius * 0.20, radius * 0.11),
            ),
            0,
            SIDEBAR_ACCENT,
        );
    }
}

fn rain(painter: &Painter, rect: Rect, time: f64) {
    let sky = painter.with_clip_rect(rect.with_max_y(rect.top() + rect.height() * 0.26));
    for index in 0..42 {
        let x = rect.left() + (index as f32 * 39.2).rem_euclid(rect.width());
        let y = rect.top()
            + (index as f32 * 27.8 + time as f32 * (63.0 + (index % 5) as f32 * 8.0))
                .rem_euclid(rect.height() * 0.28);
        sky.line_segment(
            [pos2(x, y), pos2(x - 1.0, y + 5.0 + (index % 4) as f32)],
            Stroke::new(0.7, Color32::from_rgba_unmultiplied(124, 176, 209, 64)),
        );
    }
}
