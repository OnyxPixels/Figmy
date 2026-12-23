use super::{Editor, Stack, Tokens, tr};
use egui::{Color32, Pos2, Rect, Response, Stroke, Ui, Vec2, pos2, vec2};
use image::{Pixel, Rgba, RgbaImage};
use photocraft_algo::transform::{Homography, convex_quad_any_winding};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
struct Shape {
    center: Pos2,
    size: Vec2,
    angle: f32,
    offset: [Vec2; 4],
    flip: [bool; 2],
}
fn rotate(v: Vec2, degrees: f32) -> Vec2 {
    let (s, c) = degrees.to_radians().sin_cos();
    vec2(v.x * c - v.y * s, v.x * s + v.y * c)
}
const SIGNS: [Vec2; 4] = [vec2(-1., -1.), vec2(1., -1.), vec2(1., 1.), vec2(-1., 1.)];
impl Shape {
    fn corners(self) -> [Pos2; 4] {
        std::array::from_fn(|i| self.center + rotate((SIGNS[i] * 0.5 + self.offset[i]) * self.size, self.angle))
    }
    fn inverse(self, src: Rect) -> Option<Homography> {
        let mut q = self.corners().map(|p| [p.x as f64, p.y as f64]);
        if self.flip[0] {
            q.swap(0, 1);
            q.swap(2, 3);
        }
        if self.flip[1] {
            q.swap(0, 3);
            q.swap(1, 2);
        }
        if !convex_quad_any_winding(&q) {
            return None;
        }
        Homography::rect_to_quad([src.left() as f64, src.top() as f64, src.right() as f64, src.bottom() as f64], q)?.inverse()
    }
}
pub(super) struct Transform {
    source: Stack,
    bounds: Rect,
    shape: Shape,
    drag: Option<(usize, Pos2, Shape)>,
    distort: bool,
    linked: bool,
}
impl Transform {
    fn new(s: &Stack) -> Self {
        let bounds = s.bounds();
        Self {
            source: s.clone(),
            bounds,
            shape: Shape { center: bounds.center(), size: bounds.size(), angle: 0., offset: [Vec2::ZERO; 4], flip: [false; 2] },
            drag: None,
            distort: false,
            linked: true,
        }
    }
    fn update(&mut self, mut next: Shape, stack: &mut Stack) -> bool {
        next.size = next.size.clamp(Vec2::splat(1.), Vec2::splat(65536.));
        if next == self.shape {
            return false;
        }
        let Some(inv) = next.inverse(self.bounds) else { return false };
        let (w, h) = self.source.image().dimensions();
        let mut out = self.source.clone();
        if out.mask.is_some() {
            out.clear();
        } else {
            let l = &mut out.layers[out.active];
            l.pixels = Arc::new(RgbaImage::new(w, h));
            if l.correction_mask.is_some() {
                l.correction_mask = Some(Arc::new(image::GrayImage::new(w, h)));
            }
            if l.opacity_mask.is_some() {
                l.opacity_mask = Some(Arc::new(image::GrayImage::new(w, h)));
            }
        }
        let layer = &mut out.layers[out.active];
        let pixels = Arc::make_mut(&mut layer.pixels);
        let mut correction = layer.correction_mask.as_mut().filter(|_| self.source.mask.is_none()).map(Arc::make_mut);
        let mut opacity = layer.opacity_mask.as_mut().filter(|_| self.source.mask.is_none()).map(Arc::make_mut);
        let mut selection = self.source.mask.as_ref().map(|_| vec![0u8; (w * h) as usize]);
        let region = Rect::from_points(&next.corners());
        for y in region.top() as u32..(region.bottom().ceil() as u32).min(h) {
            for x in region.left() as u32..(region.right().ceil() as u32).min(w) {
                let (sx, sy) = inv.apply(x as f64 + 0.5, y as f64 + 0.5);
                if !self.bounds.contains(pos2(sx as f32, sy as f32)) {
                    continue;
                }
                if let Some(m) = &mut correction
                    && let Some(src) = &self.source.layers[self.source.active].correction_mask
                {
                    m.put_pixel(x, y, *src.get_pixel((sx as u32).min(w - 1), (sy as u32).min(h - 1)));
                }
                let (color, coverage, alpha) = self.sample(sx as f32 - 0.5, sy as f32 - 0.5);
                pixels.get_pixel_mut(x, y).blend(&color);
                if let Some(m) = &mut selection {
                    m[(y * w + x) as usize] = coverage;
                }
                if let Some(m) = &mut opacity {
                    m.put_pixel(x, y, image::Luma([alpha]));
                }
            }
        }
        out.mask = selection.filter(|m| m.iter().any(|&a| a > 0)).map(Arc::new);
        *stack = out;
        self.shape = next;
        true
    }
    // Accumulate premultiplied colour so transparent neighbours cannot darken edges.
    fn sample(&self, x: f32, y: f32) -> (Rgba<u8>, u8, u8) {
        let img = self.source.image();
        let l = &self.source.layers[self.source.active];
        let mut rgb = [0.; 3];
        let mut a = 0.;
        let mut sel = 0.;
        let mut mask = 0.;
        for dy in [0., 1.] {
            for dx in [0., 1.] {
                let (u, v) = (x.floor() + dx, y.floor() + dy);
                let weight = (1. - (u - x).abs()) * (1. - (v - y).abs());
                let (i, j) = ((u as u32).min(img.width() - 1), (v as u32).min(img.height() - 1));
                let p = img.get_pixel(i, j);
                let coverage = self.source.mask.as_ref().map_or(255., |m| m[(j * img.width() + i) as usize] as f32);
                sel += weight * coverage;
                if let Some(m) = &l.opacity_mask {
                    mask += weight * m.get_pixel(i, j)[0] as f32;
                }
                let k = weight * coverage * p[3] as f32 / 255.;
                a += k;
                for c in 0..3 {
                    rgb[c] += k * p[c] as f32;
                }
            }
        }
        let [r, g, b] = rgb.map(|c| (c / a.max(0.00001)).round() as u8);
        (Rgba([r, g, b, a.round() as u8]), sel.round() as u8, mask.round() as u8)
    }
    fn pointer(&mut self, p: Pos2, stack: &mut Stack) -> bool {
        let Some((index, start, mut shape)) = self.drag else { return false };
        let delta = p - start;
        match index {
            4 => shape.center += delta,
            5 => shape.angle += ((p - shape.center).angle() - (start - shape.center).angle()).to_degrees(),
            _ if self.distort => shape.offset[index] += rotate(delta, -shape.angle) / shape.size,
            _ => {
                let mut size = (shape.size + rotate(delta, -shape.angle) * SIGNS[index]).max(Vec2::splat(1.));
                if self.linked {
                    size = shape.size * (size.dot(shape.size) / shape.size.length_sq());
                }
                shape.center += rotate((size - shape.size) * SIGNS[index] * 0.5, shape.angle);
                shape.size = size;
            }
        }
        self.update(shape, stack)
    }
}
impl Editor {
    pub(super) fn start_transform(&mut self) {
        if self.transform.is_some() || self.locked() || !self.apply_crop() {
            return;
        }
        if !self.stack.layers[self.stack.active].visible {
            self.message = tr("Show the active layer first.").into();
            return;
        }
        self.view.hidden = false;
        self.view.split = None;
        self.selection.points.clear();
        self.transform = Some(Transform::new(&self.stack));
    }
    pub(super) fn finish_transform(&mut self, apply: bool) {
        let Some(t) = self.transform.take() else { return };
        let result = std::mem::replace(&mut self.stack, t.source);
        if apply && t.shape != Transform::new(&self.stack).shape {
            self.record("Transform");
            self.stack = result;
        }
        self.dirty = true;
        self.last_end = None;
        self.sample = None;
    }
    pub(super) fn transform_options(&mut self, ui: &mut Ui) {
        let Some(t) = &mut self.transform else { return };
        let mut s = t.shape;
        ui.heading(tr("Transform"));
        ui.label(tr("Drag inside to move. Drag the round handle to rotate. Pixels outside the canvas are clipped."));
        ui.checkbox(&mut t.linked, tr("Lock proportions"));
        let size = s.size;
        for (i, label) in ["Width", "Height"].iter().enumerate() {
            let title = ui.label(tr(label));
            if ui.add(egui::DragValue::new(&mut s.size[i]).range(1.0..=65536.).suffix(" px")).labelled_by(title.id).changed() && t.linked {
                s.size = size * (s.size[i] / size[i]);
            }
        }
        for (label, value) in [("Center X", &mut s.center.x), ("Center Y", &mut s.center.y), ("Rotation", &mut s.angle)] {
            ui.horizontal(|ui| {
                let title = ui.label(tr(label));
                ui.add(egui::DragValue::new(value).speed(0.5)).labelled_by(title.id);
            });
        }
        for (i, name) in ["Flip horizontal", "Flip vertical"].iter().enumerate() {
            ui.checkbox(&mut s.flip[i], tr(name));
        }
        ui.checkbox(&mut t.distort, tr("Perspective"));
        if t.distort {
            ui.label(tr("Drag each corner independently."));
        }
        self.dirty |= t.update(s, &mut self.stack);
        if ui.button(tr("Apply transform")).clicked() {
            self.finish_transform(true);
        }
        if ui.button(tr("Cancel transform")).clicked() {
            self.finish_transform(false);
        }
    }
    pub(super) fn draw_transform(&mut self, ui: &Ui, r: &Response, rect: Rect, area: Rect, scale: f32, t: Tokens, hand: bool) {
        let p = ui.painter().with_clip_rect(area);
        let map = |a: Pos2| rect.min + a.to_vec2() * scale;
        let handles = |s: Shape| {
            let q = s.corners().map(map);
            let top = q[0].lerp(q[1], 0.5);
            (q, top, top + rotate(vec2(0., -23.), s.angle))
        };
        if let Some(tx) = &mut self.transform
            && !hand
        {
            let (q, _, rot) = handles(tx.shape);
            if r.drag_started()
                && let Some(at) = ui.input(|i| i.pointer.press_origin())
            {
                let id = if at.distance(rot) < 11. { 5 } else { q.iter().position(|v| v.distance(at) < 12.).unwrap_or(4) };
                tx.drag = Some((id, at, tx.shape));
            }
            if let Some(at) = r.interact_pointer_pos()
                && let Some((_, start, _)) = tx.drag
            {
                self.dirty |= tx.pointer(start + (at - start) / scale, &mut self.stack);
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                tx.drag = None;
            }
        }
        self.preview(&p, rect, area, scale, t.accent);
        if let Some(tx) = &self.transform {
            let (q, top, rot) = handles(tx.shape);
            let stroke = Stroke::new(1.5, t.accent);
            p.add(egui::Shape::closed_line(q.to_vec(), stroke));
            p.line_segment([top, rot], stroke);
            p.circle(rot, 5., Color32::WHITE, stroke);
            for c in q {
                p.rect(Rect::from_center_size(c, Vec2::splat(10.)), 2., Color32::WHITE, stroke, egui::StrokeKind::Inside);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, photo::open};
    #[test]
    fn selection_moves_without_moving_background_and_cancel_restores_mask() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let original = e.stack.image().clone();
        let mut mask = vec![0; 800];
        mask[405] = 255;
        e.stack.mask = Some(Arc::new(mask));
        e.start_transform();
        let t = e.transform.as_mut().unwrap();
        let mut shape = t.shape;
        shape.center.x += 10.;
        assert!(t.update(shape, &mut e.stack));
        assert_eq!(e.stack.image().get_pixel(5, 10)[3], 0);
        assert_eq!(e.stack.image().get_pixel(15, 10), original.get_pixel(5, 10));
        assert_eq!(e.stack.image().get_pixel(25, 10), original.get_pixel(25, 10));
        e.finish_transform(false);
        assert_eq!(e.stack.image(), &original);
        assert_eq!(e.stack.mask.as_ref().unwrap()[405], 255);
        assert!(!e.changed());
    }
    #[test]
    fn flip_and_perspective_resample_from_source_and_commit_once() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let original = e.stack.image().clone();
        e.start_transform();
        let t = e.transform.as_mut().unwrap();
        let mut shape = t.shape;
        shape.flip[0] = true;
        assert!(t.update(shape, &mut e.stack));
        assert_eq!(e.stack.image().get_pixel(0, 0), original.get_pixel(39, 0));
        shape.offset[0].x = 0.25;
        assert!(t.update(shape, &mut e.stack));
        assert_eq!(e.stack.image().get_pixel(1, 1)[3], 0);
        shape.angle = 180.;
        shape.offset = [Vec2::ZERO; 4];
        assert!(t.update(shape, &mut e.stack));
        assert_eq!(e.stack.image().get_pixel(5, 3), original.get_pixel(5, 16));
        e.finish_transform(true);
        e.history(false);
        assert_eq!(&original, e.stack.image());
        assert!(!e.changed());
    }
}
