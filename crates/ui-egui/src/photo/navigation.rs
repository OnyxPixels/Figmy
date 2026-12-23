use super::Editor;
use egui::{CursorIcon, Key, Rect, Response, Ui, Vec2};

#[derive(Default)]
pub(super) struct Navigation {
    pub percent: f32,
    request: Option<f32>,
    target: Option<(f32, Vec2)>,
    dragging: bool,
    pub image: Option<Rect>,
}
impl Navigation {
    pub fn fit(&mut self) {
        self.request = Some(0.);
    }
    pub fn step(&mut self, factor: f32) {
        self.request = Some(factor);
    }
}
impl Editor {
    pub(super) fn navigate(&mut self, ui: &Ui, resp: &Response, area: Rect, size: Vec2) -> (Rect, f32, bool) {
        let padding = if self.transform.is_some() { 84. } else { 32. };
        let fit = ((area.width() - padding) / size.x).min((area.height() - padding) / size.y).max(0.001);
        let native = 1. / (fit * ui.ctx().pixels_per_point());
        let hover = resp.hovered();
        let pointer = resp.hover_pos().unwrap_or(area.center());
        let anchor = pointer - area.center();
        let space = ui.input(|i| i.key_down(Key::Space)) && !ui.ctx().text_edit_focused();
        if self.path.is_empty() && self.grip.is_none() && !self.confirming {
            if !ui.ctx().text_edit_focused() && ui.ctx().current_pass_index() == 0 {
                ui.input(|i| {
                    if i.modifiers.command {
                        if i.key_pressed(Key::Num0) {
                            self.nav.fit();
                        }
                        if i.key_pressed(Key::Num1) {
                            self.nav.step(-1.);
                        }
                        if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                            self.nav.step(1.3);
                        }
                        if i.key_pressed(Key::Minus) {
                            self.nav.step(1. / 1.3);
                        }
                    }
                });
            }
            if resp.double_clicked() && self.nav.image.is_some_and(|r| !r.contains(pointer)) {
                self.nav.fit();
            }
            if let Some(step) = self.nav.request.take() {
                let goal = if step == 0. {
                    1.
                } else if step < 0. {
                    native
                } else {
                    (self.nav.target.map_or(self.zoom, |v| v.0) * step).clamp(native.min(0.1), native.max(16.))
                };
                self.nav.target = Some((goal, if step == 0. { Vec2::ZERO } else { anchor - (anchor - self.pan) * (goal / self.zoom) }));
            }
            if hover {
                let (scroll, z) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
                if z != 1. || scroll != Vec2::ZERO {
                    self.nav.target = None;
                    let next = (self.zoom * z).clamp(native.min(0.1), native.max(16.));
                    self.pan = anchor - (anchor - self.pan) * (next / self.zoom) + scroll;
                    self.zoom = next;
                }
            }
            if space && resp.is_pointer_button_down_on() {
                self.nav.dragging = true;
            }
            if self.nav.dragging {
                self.nav.target = None;
                self.pan += resp.drag_delta();
                if !ui.input(|i| i.pointer.primary_down()) {
                    self.nav.dragging = false;
                }
            }
        }
        // Freeze at the visible scale on pointer-down so a moving crop edge remains grabbable.
        if resp.is_pointer_button_down_on() {
            self.nav.target = None;
        }
        if let Some((goal, end)) = self.nav.target {
            let fraction = if ui.style().animation_time == 0. { 1. } else { 1. - (-24. * ui.input(|i| i.stable_dt)).exp() };
            self.zoom += (goal - self.zoom) * fraction;
            self.pan += (end - self.pan) * fraction;
            if (self.zoom - goal).abs() < 0.0001 && (self.pan - end).length() < 0.05 {
                self.zoom = goal;
                self.pan = end;
                self.nav.target = None;
            } else {
                ui.ctx().request_repaint();
            }
        }
        let scale = fit * self.zoom;
        let percent = 100. * self.zoom / native;
        if self.nav.percent.round() != percent.round() {
            ui.ctx().request_repaint();
        }
        self.nav.percent = percent;
        let extent = ((size * scale + area.size()) * 0.5 - Vec2::splat(30.)).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-extent, extent);
        let rect = Rect::from_center_size(area.center() + self.pan, size * scale);
        self.nav.image = Some(rect);
        let hand = self.nav.dragging || space && self.path.is_empty() && self.grip.is_none();
        if hand && hover {
            ui.ctx().set_cursor_icon(if self.nav.dragging { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        (rect, scale, hand)
    }
}
