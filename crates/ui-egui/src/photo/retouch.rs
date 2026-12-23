use super::{Editor, Tokens, Tool, repair::Task, tr};
use egui::{Color32, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2};
use photocraft_algo::retouch::{self, ToneRange};
use std::sync::Arc;
pub(super) struct Settings {
    pub edge: f32,
    pub strength: f32,
    pub coverage: Option<Vec<u8>>,
    preview: Option<egui::TextureHandle>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { edge: 3., strength: 35., coverage: None, preview: None }
    }
}
impl Tool {
    pub(super) fn local(self) -> bool {
        matches!(self, Self::Dodge | Self::Burn | Self::Blur | Self::Sharpen)
    }
    pub(super) fn retouch(self) -> bool {
        self.local() || matches!(self, Self::Patch | Self::Healing)
    }
}
impl Editor {
    pub(super) fn finish_retouch(&mut self) {
        let path = std::mem::take(&mut self.path);
        let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return };
        if self.tool == Tool::Patch {
            if first.distance(last) < 1. {
                self.message = tr("Drag the selection onto a clean area.").into();
                return;
            }
            self.start_repair(Task::Patch(last - first));
        } else if let Some(sample) = self.sample {
            self.start_repair(Task::Healing(sample - first));
        }
    }
    pub(super) fn retouch_overlay(&self, p: &Painter, rect: Rect, scale: f32, t: Tokens) {
        let (Some(&first), Some(&last)) = (self.path.first(), self.path.last()) else { return };
        let map = |a: &Pos2| rect.min + a.to_vec2() * scale;
        if self.tool == Tool::Patch {
            let b = self.stack.bounds().translate(last - first);
            let r = Rect::from_two_pos(map(&b.min), map(&b.max));
            p.rect_stroke(r, 2., Stroke::new(2., t.accent), egui::StrokeKind::Inside);
            p.line_segment([map(&first), map(&last)], Stroke::new(1., t.accent));
        } else if self.tool == Tool::Healing {
            let tint = t.accent.gamma_multiply(0.5);
            p.circle_filled(map(&last), self.radius * scale, tint);
            p.add(egui::Shape::line(self.path.iter().map(map).collect(), Stroke::new(self.radius * 2. * scale, tint)));
        }
    }
    pub(super) fn clone_preview(&mut self, ui: &Ui, p: &Painter, at: Pos2, scale: f32) {
        let Some(mut center) = self.sample else { return };
        if let (Some(a), Some(b)) = (self.path.first(), self.path.last()) {
            center += *b - *a;
        }
        let r = self.radius.ceil() as u32;
        let side = 2 * r + 1;
        let (w, h) = self.stack.image().dimensions();
        let x = center.x.floor() as i32 - r as i32;
        let y = center.y.floor() as i32 - r as i32;
        if x >= w as i32 || y >= h as i32 || x + side as i32 <= 0 || y + side as i32 <= 0 {
            return;
        }
        let (l, top) = (x.max(0) as u32, y.max(0) as u32);
        let mut tile = image::RgbaImage::new(((x + side as i32) as u32).min(w) - l, ((y + side as i32) as u32).min(h) - top);
        if let Some(src) = &self.source {
            image::imageops::replace(&mut tile, src.as_ref(), -i64::from(l), -i64::from(top));
        } else {
            self.stack.raw(&mut tile, l, top);
        }
        for (i, j, q) in tile.enumerate_pixels_mut() {
            let d = pos2((i + l) as f32 + 0.5, (j + top) as f32 + 0.5).distance(center);
            q[3] = if d > self.radius { 0 } else { (q[3] as f32 * 0.72) as u8 };
        }
        let size = vec2(tile.width() as f32, tile.height() as f32) * scale;
        let img = egui::ColorImage::from_rgba_unmultiplied([tile.width() as usize, tile.height() as usize], tile.as_raw());
        let tex = if let Some(tex) = &mut self.retouch.preview {
            tex.set(img, egui::TextureOptions::LINEAR);
            tex.id()
        } else {
            let t = ui.ctx().load_texture("sample", img, egui::TextureOptions::LINEAR);
            let id = t.id();
            self.retouch.preview = Some(t);
            id
        };
        p.image(
            tex,
            Rect::from_min_size(at + (pos2(l as f32, top as f32) - center) * scale, size),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
    }
    pub(super) fn local_stroke(&mut self, a: Pos2, b: Pos2) {
        // Bound the rectangular work buffer even for a long diagonal pointer jump.
        let steps = (a.distance(b) / self.radius.max(32.)).ceil().max(1.) as usize;
        for i in 0..steps {
            self.segment(a.lerp(b, i as f32 / steps as f32), a.lerp(b, (i + 1) as f32 / steps as f32));
        }
    }
    fn segment(&mut self, a: Pos2, b: Pos2) {
        let (w, h) = self.stack.image().dimensions();
        let rect = Rect::from_two_pos(a, b).expand(self.radius + 2.);
        let (l, t) = (rect.left() as u32, rect.top() as u32);
        let (right, bottom) = ((rect.right().ceil() as u32).min(w), (rect.bottom().ceil() as u32).min(h));
        let (rw, rh) = ((right - l) as usize, (bottom - t) as usize);
        let filtered = if matches!(self.tool, Tool::Blur | Tool::Sharpen) {
            let Some(src) = self.source.as_ref() else { return };
            let bytes = image::imageops::crop_imm(src.as_ref(), l, t, rw as u32, rh as u32).to_image();
            let data = bytes.as_raw().iter().map(|&v| v as f32 / 255.).collect::<Vec<_>>();
            let win = (0, 0, rw, rh);
            let op = if self.tool == Tool::Blur { retouch::local_blur3x3 } else { retouch::local_sharpen3x3 };
            Some(op(&data, rw, rh, 4, Some(3), win, win))
        } else {
            None
        };
        let v = b - a;
        let strength = self.retouch.strength / 100.;
        let dst = &mut self.stack.layers[self.stack.active].pixels;
        for y in t..bottom {
            for x in l..right {
                let pt = pos2(x as f32 + 0.5, y as f32 + 0.5);
                let center = a + v * ((pt - a).dot(v) / v.length_sq().max(0.0001)).clamp(0., 1.);
                let idx = (y * w + x) as usize;
                let k = photocraft_paint::dab_coverage(pt.distance(center), self.radius, 0.65)
                    * self.stack.mask.as_ref().map_or(1., |m| m[idx] as f32 / 255.);
                if k <= 0. {
                    continue;
                }
                if let Some(m) = &mut self.retouch.coverage {
                    m[idx] = m[idx].max((255. * k).round() as u8);
                    continue;
                }
                let p = Arc::make_mut(dst).get_pixel_mut(x, y);
                if p[3] == 0 {
                    continue;
                }
                let rgb = std::array::from_fn(|c| p[c] as f32 / 255.);
                let result = if let Some(f) = &filtered {
                    let base = 4 * ((y - t) as usize * rw + (x - l) as usize);
                    std::array::from_fn(|c| rgb[c] + strength * (f[base + c] - rgb[c]))
                } else {
                    retouch::dodge_burn(rgb, strength, ToneRange::Midtones, self.tool == Tool::Burn, true)
                };
                for c in 0..3 {
                    p[c] = ((rgb[c] + k * (result[c] - rgb[c])) * 255.).round() as u8;
                }
            }
        }
        let halo = self.stack.halo();
        self.damage = self.damage.union(Rect::from_min_max(rect.min.floor(), rect.max.ceil()).expand(halo));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, photo::open};
    #[test]
    fn local_brush_effects_follow_selection_and_undo() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let mut mask = vec![0; 800];
        mask[420] = 255;
        e.stack.mask = Some(Arc::new(mask));
        Arc::make_mut(&mut e.stack.layers[0].pixels).put_pixel(20, 10, image::Rgba([155, 155, 155, 180]));
        let original = e.stack.image().clone();
        for (tool, increase) in [(Tool::Dodge, true), (Tool::Burn, false), (Tool::Blur, false), (Tool::Sharpen, true)] {
            e.choose(tool);
            e.begin(pos2(20.5, 10.5), false);
            e.finish();
            let q = e.stack.image().get_pixel(20, 10);
            assert_eq!(q[3], 180);
            assert!(if increase { q[0] > 155 } else { q[0] < 155 });
            assert_eq!(e.stack.image().get_pixel(21, 10), original.get_pixel(21, 10));
            e.history(false);
            assert_eq!(e.stack.image(), &original);
        }
    }
}
