use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Id, Key, Layout, Margin, Modifiers,
    PointerButton, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2, pos2, vec2,
};

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;

#[derive(Clone)]
pub(super) struct Preview(Rc<RefCell<Playback>>);

struct Playback {
    texture: TextureHandle,
    frames: super::ImageFrames,
    started: Instant,
    index: usize,
    cycle: u128,
}

impl Preview {
    pub(super) fn new(ctx: &egui::Context, id: &str, frames: super::ImageFrames) -> Self {
        let texture = ctx.load_texture(id, frames[0].0.clone(), egui::TextureOptions::LINEAR);
        let cycle = frames.iter().map(|(_, delay)| delay.as_millis()).sum();
        Self(Rc::new(RefCell::new(Playback {
            texture,
            frames: if frames.len() > 1 { frames } else { Vec::new() },
            started: Instant::now(),
            index: 0,
            cycle,
        })))
    }

    pub(super) fn texture(&self, ctx: &egui::Context) -> TextureHandle {
        let mut playback = self.0.borrow_mut();
        if playback.cycle > 0 && !playback.frames.is_empty() {
            let elapsed = playback.started.elapsed().as_millis() % playback.cycle;
            let (index, remaining) = timed_frame(&playback.frames, elapsed);
            if index != playback.index {
                let frame = playback.frames[index].0.clone();
                playback.texture.set(frame, egui::TextureOptions::LINEAR);
                playback.index = index;
            }
            ctx.request_repaint_after(Duration::from_millis(remaining as u64));
        }
        playback.texture.clone()
    }
}

fn timed_frame(frames: &super::ImageFrames, mut elapsed: u128) -> (usize, u128) {
    for (index, (_, delay)) in frames.iter().enumerate() {
        let length = delay.as_millis();
        if elapsed < length {
            return (index, length - elapsed);
        }
        elapsed -= length;
    }
    (0, 1)
}

pub(super) struct Gallery {
    title: String,
    preview: Preview,
    zoom: f32,
    offset: Vec2,
}

impl Gallery {
    pub(super) fn new(title: String, preview: Preview) -> Self {
        Self {
            title,
            preview,
            zoom: 1.0,
            offset: Vec2::ZERO,
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, bounds: Rect) -> bool {
        let texture = self.preview.texture(ctx);
        let width = (bounds.width() - 50.0).clamp(160.0, 1220.0);
        let height = (bounds.height() - 112.0).clamp(110.0, 830.0);
        // Size and position within the chat's safe area, including on Android.
        let offset = bounds.center() - ctx.content_rect().center();
        let id = Id::unique("project-image-gallery");
        let frame = Frame::new()
            .fill(Color32::from_rgb(24, 24, 29))
            .stroke(Stroke::new(1.0, Color32::from_gray(64)))
            .inner_margin(Margin::same(12));
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).anchor(egui::Align2::CENTER_CENTER, offset))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(205))
            .show(ctx, |ui| {
                ui.set_width(width);
                let mut zoom = 1.0;
                let mut fit = false;
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [(width - 165.0).max(24.0), 30.0],
                        egui::Label::new(RichText::new(&self.title).strong()).truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ui
                            .add_sized([32.0, 30.0], Button::new("×"))
                            .on_hover_text("Close image (Esc)")
                            .clicked();
                        fit = ui
                            .add_sized([42.0, 30.0], Button::new("Fit"))
                            .on_hover_text("Fit image (0)")
                            .clicked();
                        if ui
                            .add_sized([32.0, 30.0], Button::new("+"))
                            .on_hover_text("Zoom in (+)")
                            .clicked()
                        {
                            zoom *= ZOOM_STEP;
                        }
                        if ui
                            .add_sized([32.0, 30.0], Button::new("−"))
                            .on_hover_text("Zoom out (−)")
                            .clicked()
                        {
                            zoom /= ZOOM_STEP;
                        }
                    });
                });
                ui.add_space(6.0);

                let (canvas, response) =
                    ui.allocate_exact_size(vec2(width, height), Sense::click_and_drag());
                ui.painter()
                    .rect_filled(canvas, 0.0, Color32::from_rgb(13, 13, 17));
                let center = canvas.center();
                if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Num0)) {
                    fit = true;
                }
                if ui.input_mut(|input| {
                    input.consume_key(Modifiers::NONE, Key::Plus)
                        || input.consume_key(Modifiers::NONE, Key::Equals)
                }) {
                    zoom *= ZOOM_STEP;
                }
                if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Minus)) {
                    zoom /= ZOOM_STEP;
                }
                if response.double_clicked() {
                    if self.zoom > 1.0 {
                        fit = true;
                    } else {
                        zoom *= 2.0;
                    }
                }
                if fit {
                    self.zoom = 1.0;
                    self.offset = Vec2::ZERO;
                } else {
                    let (gesture, scroll, pointer, touch) = ui.input(|input| {
                        (
                            input.zoom_delta(),
                            input.smooth_scroll_delta().y,
                            input.pointer.hover_pos(),
                            input
                                .multi_touch()
                                .filter(|touch| canvas.contains(touch.start_pos)),
                        )
                    });
                    let pointer = pointer.filter(|p| canvas.contains(*p));
                    if let Some(touch) = touch {
                        self.zoom_at(zoom * gesture, touch.center_pos, center);
                        self.offset += touch.translation_delta;
                    } else {
                        if response.hovered() && pointer.is_some() {
                            zoom *= if gesture != 1.0 {
                                gesture
                            } else {
                                (scroll * 0.009).exp()
                            };
                        }
                        self.zoom_at(zoom, pointer.unwrap_or(center), center);
                        if response.dragged_by(PointerButton::Primary) {
                            self.offset += response.drag_delta();
                        }
                    }
                }
                if self.zoom > 1.0 {
                    let cursor = if response.dragged() {
                        CursorIcon::Grabbing
                    } else {
                        CursorIcon::Grab
                    };
                    response.on_hover_cursor(cursor);
                }

                let original = texture.resolution_vec2();
                let fit_scale = (canvas.width() / original.x).min(canvas.height() / original.y);
                let size = original * (fit_scale * self.zoom);
                self.offset = clamp_offset(self.offset, size, canvas.size());
                ui.painter().with_clip_rect(canvas).image(
                    texture.id(),
                    Rect::from_center_size(center + self.offset, size),
                    Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                close
            });
        modal.inner || modal.should_close()
    }

    fn zoom_at(&mut self, scale: f32, pointer: Pos2, center: Pos2) {
        let zoom = (self.zoom * scale).clamp(1.0, MAX_ZOOM);
        let point = pointer - center;
        self.offset = point + (self.offset - point) * (zoom / self.zoom);
        self.zoom = zoom;
    }
}

fn clamp_offset(offset: Vec2, image: Vec2, canvas: Vec2) -> Vec2 {
    let limit = ((image - canvas) * 0.5).max(Vec2::ZERO);
    offset.clamp(-limit, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_the_next_frame_on_its_boundary() {
        let frame = egui::ColorImage::filled([1, 1], Color32::WHITE);
        let frames = vec![
            (frame.clone(), Duration::from_millis(50)),
            (frame, Duration::from_millis(70)),
        ];
        assert_eq!(timed_frame(&frames, 49), (0, 1));
        assert_eq!(timed_frame(&frames, 50), (1, 70));
    }

    #[test]
    fn panning_keeps_the_image_in_view() {
        assert_eq!(
            clamp_offset(vec2(-500.0, 90.0), vec2(800.0, 240.0), vec2(400.0, 300.0)),
            vec2(-200.0, 0.0),
        );
    }
}
