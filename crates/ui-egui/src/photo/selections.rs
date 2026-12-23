use super::{Editor, Tool, tr};
use egui::{Color32, Key, Painter, Pos2, Rect, Slider, Stroke, Ui};
use std::sync::Arc;

pub(super) struct Settings {
    pub points: Vec<Pos2>,
    pub add: bool,
    pub subtract: bool,
    tolerance: f32,
    contiguous: bool,
    feather: f32,
}
impl Default for Settings {
    fn default() -> Self {
        Self { points: vec![], add: false, subtract: false, tolerance: 32., contiguous: true, feather: 2. }
    }
}
impl Tool {
    pub(super) fn selects(self) -> bool {
        matches!(self, Self::Object | Self::Lasso | Self::Polygon | Self::Quick | Self::Wand)
    }
}
impl Editor {
    pub(super) fn make_selection(&mut self) {
        let old = self.stack.mask.take();
        let s = &self.selection;
        if matches!(self.tool, Tool::Quick | Tool::Wand) {
            self.stack.grow(&self.path, self.tool == Tool::Wand, s.tolerance, s.contiguous, self.radius);
        } else {
            self.stack.select(&self.path, self.tool == Tool::Object);
        }
        if (s.subtract || s.add)
            && let Some(old) = old
        {
            if let Some(new) = self.stack.mask.as_mut() {
                for (v, &prior) in Arc::make_mut(new).iter_mut().zip(old.iter()) {
                    *v = if s.subtract { prior.saturating_sub(*v) } else { prior.max(*v) };
                }
            } else {
                self.stack.mask = Some(old);
            }
        }
        self.stack.mask = self.stack.mask.take().filter(|m| m.iter().any(|&v| v > 0));
    }
    pub(super) fn vertex(&mut self, p: Pos2, scale: f32) {
        if !self.stack.layers[self.stack.active].visible {
            self.message = tr("Show the active layer first.").into();
            return;
        }
        self.message.clear();
        let points = &mut self.selection.points;
        if points.len() >= 3 && points[0].distance(p) * scale <= 7. {
            self.close_polygon();
        } else {
            points.push(p);
        }
    }
    fn close_polygon(&mut self) {
        if self.selection.points.len() >= 3 {
            self.path = std::mem::take(&mut self.selection.points);
            self.finish();
        }
    }
    pub(super) fn selection_keys(&mut self, ui: &Ui) -> bool {
        if !self.selection.points.is_empty() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                self.close_polygon();
                return true;
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.selection.points.clear();
                return true;
            }
            if ui.input(|i| i.key_pressed(Key::Backspace) || i.key_pressed(Key::Delete)) {
                self.selection.points.pop();
                return true;
            }
        }
        if ui.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::I)) {
            self.invert();
            return true;
        }
        false
    }
    fn invert(&mut self) {
        if let Some(m) = self.stack.mask.as_mut() {
            for v in Arc::make_mut(m) {
                *v = 255 - *v;
            }
            if m.iter().all(|&a| a == 0) {
                self.stack.mask = None;
            }
            self.dirty = true;
        }
    }
    fn soften(&mut self) {
        let (w, h) = self.stack.image().dimensions();
        if let Some(m) = &self.stack.mask {
            let input = m.iter().map(|&v| v as f32 / 255.).collect::<Vec<_>>();
            let out = photocraft_algo::selection::feather(&input, w as usize, h as usize, self.selection.feather);
            self.stack.mask = Some(Arc::new(out.into_iter().map(|a| (a * 255.).round() as u8).collect()));
            self.dirty = true;
        }
    }
    pub(super) fn selection_options(&mut self, ui: &mut Ui) {
        if self.tool == Tool::Crop {
            return;
        }
        if self.tool.selects() {
            ui.label(tr("Shift adds · Option subtracts"));
            if self.tool == Tool::Wand {
                ui.label(tr("Tolerance"));
                ui.add(Slider::new(&mut self.selection.tolerance, 0.0..=255.).integer());
                ui.checkbox(&mut self.selection.contiguous, tr("Contiguous"));
            }
            if self.tool == Tool::Quick {
                ui.label(tr("Brush radius"));
                ui.add(Slider::new(&mut self.radius, 1.0..=256.).suffix(" px"));
            }
            if self.tool == Tool::Polygon && ui.add_enabled(self.selection.points.len() >= 3, egui::Button::new(tr("Close polygon"))).clicked() {
                self.close_polygon();
            }
        }
        if self.stack.mask.is_some() {
            if ui.button(tr("Invert selection")).on_hover_text("⇧⌘I").clicked() {
                self.invert();
            }
            ui.label(tr("Feather radius"));
            ui.add(Slider::new(&mut self.selection.feather, 0.5..=20.).suffix(" px"));
            if ui.button(tr("Feather")).clicked() {
                self.soften();
            }
            ui.separator();
        }
    }
    pub(super) fn selection_overlay(&self, ui: &Ui, p: &Painter, rect: Rect, scale: f32, cur: Option<Pos2>) {
        let map = |a: &Pos2| rect.min + a.to_vec2() * scale;
        if self.tool == Tool::Quick && !self.path.is_empty() {
            p.add(egui::Shape::line(
                self.path.iter().map(map).collect(),
                Stroke::new(self.radius * 2. * scale, ui.visuals().selection.bg_fill.gamma_multiply(0.45)),
            ));
        }
        if let Some(first) = self.selection.points.first() {
            for (width, color) in [(3., Color32::BLACK), (1., Color32::WHITE)] {
                let stroke = Stroke::new(width, color);
                p.add(egui::Shape::line(self.selection.points.iter().map(map).chain(cur).collect(), stroke));
                p.circle_stroke(map(first), 5., stroke);
            }
        }
        if let Some(m) = &self.stack.mask {
            let animate = ui.style().animation_time > 0.;
            let phase = if animate {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(90));
                ui.input(|i| (i.time * 10. % 8.) as f32)
            } else {
                0.
            };
            outline(p, rect, scale, m, self.stack.image().width() as usize, phase);
        }
    }
}

// Sample only the visible mask at roughly screen resolution. Bound shape count for noisy selections.
fn outline(p: &Painter, rect: Rect, scale: f32, mask: &[u8], w: usize, phase: f32) {
    let visible = p.clip_rect().intersect(rect);
    if !visible.is_positive() {
        return;
    }
    let h = mask.len() / w;
    let step = (1. / scale).floor().max(1.) as usize;
    let start = (visible.min - rect.min) / scale;
    let end = (visible.max - rect.min) / scale;
    let mut count = 0;
    for y in (start.y as usize / step * step..h.min(end.y.ceil() as usize)).step_by(step) {
        for x in (start.x as usize / step * step..w.min(end.x.ceil() as usize)).step_by(step) {
            if mask[y * w + x] < 128 {
                continue;
            }
            let a = rect.min + egui::vec2(x as f32, y as f32) * scale;
            let b = rect.min + egui::vec2((x + step).min(w) as f32, (y + step).min(h) as f32) * scale;
            for (edge, from, to) in [
                (x < step || mask[y * w + x - step] < 128, a, egui::pos2(a.x, b.y)),
                (x + step >= w || mask[y * w + x + step] < 128, egui::pos2(b.x, a.y), b),
                (y < step || mask[(y - step) * w + x] < 128, a, egui::pos2(b.x, a.y)),
                (y + step >= h || mask[(y + step) * w + x] < 128, egui::pos2(a.x, b.y), b),
            ] {
                if !edge {
                    continue;
                }
                let len = from.distance(to);
                let mut at = 0.;
                while at < len {
                    let t = (from.x + from.y + at + phase).rem_euclid(8.);
                    let next = (at + (4. - t % 4.).max(0.01)).min(len);
                    let color = if t < 4. { Color32::WHITE } else { Color32::BLACK };
                    p.line_segment([from.lerp(to, at / len), from.lerp(to, next / len)], Stroke::new(1.5, color));
                    count += 1;
                    if count >= 32000 {
                        return;
                    }
                    at = next;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, photo::open};
    #[test]
    fn color_add_subtract_feather_and_invert_preserve_source() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let original = e.stack.image().clone();
        e.choose(Tool::Wand);
        let left = pos_selector(5);
        let right = pos_selector(34);
        e.begin(left, false);
        e.finish();
        let first = e.stack.mask.clone().unwrap();
        assert!(first[405] > first[434]);
        e.selection.add = true;
        e.begin(right, false);
        e.finish();
        let both = e.stack.mask.clone().unwrap();
        assert!(both[405] > 0 && both[434] > 0);
        e.selection.subtract = true;
        e.begin(left, true);
        e.finish();
        let final_mask = e.stack.mask.clone().unwrap();
        assert_eq!(final_mask[405], 0);
        assert!(final_mask[434] > 0);
        e.soften();
        let soft = e.stack.mask.clone().unwrap();
        assert_ne!(soft, final_mask);
        e.invert();
        assert!(e.stack.mask.as_ref().unwrap().iter().zip(soft.iter()).all(|(&x, &y)| x == 255 - y));
        assert_eq!(&original, e.stack.image());
    }
    fn pos_selector(x: u32) -> Pos2 {
        egui::pos2(x as f32, 10.)
    }
    #[test]
    fn polygon_closure_and_brush_select_only_inside() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.choose(Tool::Polygon);
        for (x, y) in [(2., 2.), (15., 2.), (15., 18.), (2., 18.), (2., 2.)] {
            e.vertex(egui::pos2(x, y), 2.);
        }
        assert!(e.selection.points.is_empty());
        let m = e.stack.mask.clone().unwrap();
        assert!(m[405] > m[434]);
        e.choose(Tool::Quick);
        e.radius = 2.;
        e.begin(pos_selector(32), false);
        e.drag(pos_selector(34));
        e.finish();
        let m = e.stack.mask.as_ref().unwrap();
        assert!(m[434] > m[405]);
    }
}
