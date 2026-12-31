use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Id, Key, Layout, Margin, Modifiers,
    PointerButton, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2, pos2, vec2,
};

const MAX_ZOOM: f32 = 8.0;
const ZOOM_STEP: f32 = 1.25;

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) thumbnail: TextureHandle,
    frames: std::sync::Arc<super::ImageFrames>,
}

impl Preview {
    pub(super) fn new(ctx: &egui::Context, id: &str, frames: super::ImageFrames) -> Self {
        Self {
            thumbnail: ctx.load_texture(id, frames[0].0.clone(), egui::TextureOptions::LINEAR),
            frames: std::sync::Arc::new(frames),
        }
    }
}

pub(super) struct Gallery {
    title: String,
    preview: Preview,
    animation: Option<(usize, TextureHandle)>,
    started: std::time::Instant,
    zoom: f32,
    offset: Vec2,
}

impl Gallery {
    pub(super) fn new(title: String, preview: Preview) -> Self {
        Self {
            title,
            preview,
            animation: None,
            started: std::time::Instant::now(),
            zoom: 1.0,
            offset: Vec2::ZERO,
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, bounds: Rect) -> bool {
        let frames = &self.preview.frames;
        if frames.len() > 1 {
            let cycle: u128 = frames.iter().map(|(_, delay)| delay.as_millis()).sum();
            let mut elapsed = self.started.elapsed().as_millis() % cycle;
            for (index, (image, delay)) in frames.iter().enumerate() {
                if elapsed < delay.as_millis() {
                    if let Some((current, texture)) = &mut self.animation {
                        if *current != index {
                            texture.set(image.clone(), egui::TextureOptions::LINEAR);
                            *current = index;
                        }
                    } else {
                        self.animation = Some((
                            index,
                            ctx.load_texture(
                                "GIF frame",
                                image.clone(),
                                egui::TextureOptions::LINEAR,
                            ),
                        ));
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(
                        (delay.as_millis() - elapsed) as u64,
                    ));
                    break;
                }
                elapsed -= delay.as_millis();
            }
        }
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

                let texture = self
                    .animation
                    .as_ref()
                    .map_or(&self.preview.thumbnail, |(_, texture)| texture);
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
    fn panning_keeps_the_image_in_view() {
        assert_eq!(
            clamp_offset(vec2(-500.0, 90.0), vec2(800.0, 240.0), vec2(400.0, 300.0)),
            vec2(-200.0, 0.0),
        );
    }
}
