//! Crop coordinates are source pixels, including negative offsets for transparent padding.
use super::{Editor, Tokens, Tool, tr};
use egui::{Color32, CursorIcon, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use std::sync::Arc;

impl Editor {
    pub(super) fn choose(&mut self, tool: Tool) {
        if tool != self.tool && self.apply_crop() {
            self.advanced.pick = false;
            self.selection.points.clear();
            self.last_end = None;
            self.tool = tool;
            self.message.clear();
            self.isolating = false;
        }
    }
    fn full(&self) -> Rect {
        let (w, h) = self.stack.image().dimensions();
        Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))
    }
    pub(super) fn reset_crop(&mut self) {
        self.crop = None;
        self.grip = None;
        self.message.clear();
    }
    pub(super) fn apply_crop(&mut self) -> bool {
        let Some(r) = self.crop else { return true };
        if self.stack.layers.iter().any(|l| l.locked) {
            self.message = tr("Unlock all layers before cropping.").into();
            return false;
        }
        let (w, h) = (r.width() as u32, r.height() as u32);
        if !figcraft_engine::cmd::image::layers::valid_stack((w, h), self.stack.layers.len(), self.stack.active) {
            self.message = tr("Crop exceeds the image or layer memory limit. Reduce the frame.").into();
            return false;
        }
        let (x, y) = (r.left() as i32, r.top() as i32);
        self.record("Crop");
        self.last_end = None;
        for l in &mut self.stack.layers {
            let mut out = image::RgbaImage::new(w, h);
            image::imageops::replace(&mut out, l.pixels.as_ref(), -i64::from(x), -i64::from(y));
            l.pixels = Arc::new(out);
            for mask in [&mut l.opacity_mask, &mut l.correction_mask].into_iter().flatten() {
                let mut out = image::GrayImage::new(w, h);
                image::imageops::replace(&mut out, mask.as_ref(), -i64::from(x), -i64::from(y));
                *mask = Arc::new(out);
            }
        }
        self.stack.origin[0] += x;
        self.stack.origin[1] += y;
        self.stack.mask = None;
        self.pan = Vec2::ZERO;
        self.sample = None;
        self.reset_crop();
        true
    }
    pub(super) fn crop_controls(&mut self, ui: &mut Ui) {
        let full = self.full();
        let mut r = self.crop.unwrap_or(full);
        egui::Grid::new("crop-edges").num_columns(2).show(ui, |ui| {
            for (name, edge) in [("Left", &mut r.min.x), ("Top", &mut r.min.y), ("Right", &mut r.max.x), ("Bottom", &mut r.max.y)] {
                let label = ui.label(tr(name));
                ui.add(egui::DragValue::new(edge).range(-16384.0..=32768.0).fixed_decimals(0).suffix(" px")).labelled_by(label.id);
                ui.end_row();
            }
        });
        if r.width() >= 1. && r.height() >= 1. && r.intersects(full) {
            self.crop = (r != full).then_some(r);
        }
        ui.horizontal(|ui| {
            if crate::widgets::button(ui, tr("Apply crop"), true, self.crop.is_some()).clicked() {
                self.apply_crop();
            }
            if crate::widgets::button(ui, tr("Reset"), false, true).clicked() {
                self.reset_crop();
            }
        });
        if self.crop.is_some() {
            ui.label(format!("{} × {} px", r.width(), r.height()));
        }
    }
    pub(super) fn crop_overlay(&mut self, resp: &egui::Response, p: &egui::Painter, image: Rect, scale: f32, t: Tokens) {
        let full = self.full();
        let r = self.crop.unwrap_or(full);
        let map = |r: Rect| Rect::from_min_size(image.min + r.min.to_vec2() * scale, r.size() * scale);
        let (pressed, down, origin, cur) =
            resp.ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));
        if pressed
            && resp.is_pointer_button_down_on()
            && let Some(start) = origin
            && let Some(dir) = edge(map(r), start)
        {
            self.grip = Some((r, start, dir));
        }
        if let Some((base, start, [dx, dy])) = self.grip
            && let Some(at) = cur
        {
            let d = ((at - start) / scale).round();
            let mut moved = base;
            if dx < 0 {
                moved.min.x = (base.left() + d.x).clamp(-16384., base.right().min(full.right()) - 1.);
            }
            if dy < 0 {
                moved.min.y = (base.top() + d.y).clamp(-16384., base.bottom().min(full.bottom()) - 1.);
            }
            if dx > 0 {
                moved.max.x = (base.right() + d.x).clamp(base.left().max(0.) + 1., 32768.);
            }
            if dy > 0 {
                moved.max.y = (base.bottom() + d.y).clamp(base.top().max(0.) + 1., 32768.);
            }
            self.crop = (moved != full).then_some(moved);
        }
        if !down {
            self.grip = None;
        }
        let frame = map(self.crop.unwrap_or(full));
        if let Some([x, y]) = self.grip.map(|g| g.2).or_else(|| edge(frame, resp.hover_pos()?)) {
            resp.ctx.set_cursor_icon(match (x, y) {
                (0, _) => CursorIcon::ResizeVertical,
                (_, 0) => CursorIcon::ResizeHorizontal,
                _ if x == y => CursorIcon::ResizeNwSe,
                _ => CursorIcon::ResizeNeSw,
            });
        }
        let inside = frame.intersect(image);
        for strip in [
            Rect::from_min_max(image.min, pos2(image.right(), inside.top())),
            Rect::from_min_max(pos2(image.left(), inside.bottom()), image.max),
            Rect::from_min_max(pos2(image.left(), inside.top()), inside.left_bottom()),
            Rect::from_min_max(inside.right_top(), pos2(image.right(), inside.bottom())),
        ] {
            p.rect_filled(strip, 0., Color32::from_black_alpha(145));
        }
        for s in [Stroke::new(3., Color32::BLACK), Stroke::new(1., Color32::WHITE)] {
            p.rect_stroke(frame, 0., s, StrokeKind::Middle);
        }
        for at in [
            frame.left_top(),
            frame.left_center(),
            frame.left_bottom(),
            frame.center_top(),
            frame.center_bottom(),
            frame.right_top(),
            frame.right_center(),
            frame.right_bottom(),
        ] {
            let handle = Rect::from_center_size(at, Vec2::splat(10.));
            p.rect_filled(handle, 2., t.panel);
            p.rect_stroke(handle, 2., Stroke::new(1.5, t.accent_text), StrokeKind::Inside);
        }
    }
}

fn edge(r: Rect, p: Pos2) -> Option<[i8; 2]> {
    if !r.expand(10.).contains(p) {
        return None;
    }
    let side = |v: f32, a: f32, b: f32| {
        if (v - a).abs().min((v - b).abs()) > 10. {
            0
        } else if v < (a + b) / 2. {
            -1
        } else {
            1
        }
    };
    let d = [side(p.x, r.left(), r.right()), side(p.y, r.top(), r.bottom())];
    (d != [0, 0]).then_some(d)
}
