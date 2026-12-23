//! Metal via the desktop wgpu renderer. Keep independent textures for normal layers.
// Non-normal blending and final exports use the shared colour engine.
use super::{Editor, Stack};
use egui::{Color32, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2};
use image::RgbaImage;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct Cache {
    layers: Vec<Plane>,
    proxy: Option<Stack>,
    draft: Option<TextureHandle>,
}
#[derive(Default)]
struct Plane {
    source: Weak<RgbaImage>,
    mask: Option<Weak<image::GrayImage>>,
    tiles: std::collections::HashMap<(u32, u32), TextureHandle>,
}
impl Stack {
    pub(super) fn proxy(&self) -> Self {
        let mut copy = self.clone();
        let (w, h) = self.image().dimensions();
        let scale = 1024. / w.max(h) as f32;
        let (a, b) = (((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1));
        for l in &mut copy.layers {
            l.pixels = Arc::new(image::imageops::resize(l.pixels.as_ref(), a, b, image::imageops::FilterType::Nearest));
            for m in [&mut l.opacity_mask, &mut l.correction_mask].into_iter().flatten() {
                *m = Arc::new(image::imageops::resize(m.as_ref(), a, b, image::imageops::FilterType::Nearest));
            }
        }
        copy.mask = None;
        copy
    }
}
impl Editor {
    pub(super) fn fast_preview(&mut self, p: &egui::Painter, rect: Rect, area: Rect, scale: f32) -> bool {
        let (w, h) = self.stack.image().dimensions();
        let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
        if self.adjustment_drag && w * h > 2_000_000 && scale < 1. && !self.before && !self.view.hold && self.view.split.is_none() {
            let proxy = self.gpu.proxy.get_or_insert_with(|| self.stack.proxy());
            if self.dirty || self.gpu.draft.is_none() {
                let ratio = proxy.image().width() as f32 / w as f32;
                let scaled = |mut a: figcraft_color::PixelAdjustments| {
                    a.blur = (a.blur as f32 * ratio).round() as i16;
                    a
                };
                proxy.adjustments = scaled(self.stack.adjustments);
                for (l, src) in proxy.layers.iter_mut().zip(&self.stack.layers) {
                    l.corrections = scaled(src.corrections);
                }
                let img = proxy.composite();
                let data = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
                if let Some(tex) = &mut self.gpu.draft {
                    tex.set(data, TextureOptions::LINEAR);
                } else {
                    self.gpu.draft = Some(p.ctx().load_texture("adjustment-draft", data, TextureOptions::LINEAR));
                }
            }
            if let Some(tex) = &self.gpu.draft {
                p.image(tex.id(), rect, uv, Color32::WHITE);
            }
            self.dirty = false;
            return true;
        }
        if self.gpu.proxy.take().is_some() {
            self.gpu.draft = None;
            self.dirty = true;
        }
        let normal = self
            .stack
            .layers
            .iter()
            .all(|l| l.blend == figcraft_color::BlendMode::Normal && (l.corrections.disabled || l.corrections == Default::default()));
        if !normal
            || self.stack.mask.is_some()
            || (!self.stack.adjustments.disabled && self.stack.adjustments != Default::default())
            || self.stack.layers.len() < 2
            || self.view.split.is_some()
        {
            self.gpu.layers.clear();
            return false;
        }
        self.tiles.clear();
        self.gpu.layers.resize_with(self.stack.layers.len(), Plane::default);
        for (index, (layer, plane)) in self.stack.layers.iter().zip(&mut self.gpu.layers).enumerate() {
            let src = Arc::downgrade(&layer.pixels);
            let mask = layer.opacity_mask.as_ref().map(Arc::downgrade);
            if !plane.source.ptr_eq(&src) || mask.as_ref().map(Weak::as_ptr) != plane.mask.as_ref().map(Weak::as_ptr) {
                if index == self.stack.active && !self.dirty && self.damage.is_positive() && !self.before && !self.view.hold {
                    plane.tiles.retain(|&(x, y), _| !self.damage.intersects(Rect::from_min_size(pos2(x as f32, y as f32), vec2(512., 512.))));
                } else {
                    plane.tiles.clear();
                }
                plane.source = src;
                plane.mask = mask;
            }
            if !layer.visible {
                continue;
            }
            for y in (0..h).step_by(512) {
                for x in (0..w).step_by(512) {
                    let (a, b) = ((w - x).min(512), (h - y).min(512));
                    let screen = Rect::from_min_size(rect.min + vec2(x as f32, y as f32) * scale, vec2(a as f32, b as f32) * scale);
                    if !screen.intersects(area) {
                        plane.tiles.remove(&(x, y));
                        continue;
                    }
                    let tex = plane.tiles.entry((x, y)).or_insert_with(|| {
                        let mut tile = image::imageops::crop_imm(layer.pixels.as_ref(), x, y, a, b).to_image();
                        if let Some(m) = &layer.opacity_mask {
                            for (dx, dy, pixel) in tile.enumerate_pixels_mut() {
                                pixel[3] = ((pixel[3] as u16 * m.get_pixel(x + dx, y + dy)[0] as u16 + 127) / 255) as u8;
                            }
                        }
                        p.ctx().load_texture(
                            "photo-layer",
                            egui::ColorImage::from_rgba_unmultiplied([a as usize, b as usize], tile.as_raw()),
                            TextureOptions::NEAREST,
                        )
                    });
                    p.image(tex.id(), screen, uv, Color32::from_white_alpha(layer.opacity));
                }
            }
        }
        self.dirty = false;
        self.damage = Rect::NOTHING;
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        crop_image_tests::setup,
        photo::{Stack, open},
    };
    #[test]
    fn opacity_reuses_layer_textures_and_large_adjustment_returns_to_full_resolution() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        u.app.photo.as_mut().unwrap().add(false);
        u.frame(vec![]);
        let e = u.app.photo.as_mut().unwrap();
        let id = e.gpu.layers[0].tiles[&(0, 0)].id();
        e.stack.layers[0].opacity = 100;
        e.dirty = true;
        u.frame(vec![]);
        let e = u.app.photo.as_mut().unwrap();
        assert_eq!(id, e.gpu.layers[0].tiles[&(0, 0)].id());
        e.stack = Stack::new(image::RgbaImage::new(2048, 1024));
        let p = u.ctx.debug_painter();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(512., 256.));
        e.adjustment_drag = true;
        e.dirty = true;
        assert!(e.fast_preview(&p, rect, rect, 0.25));
        assert!(e.gpu.proxy.as_ref().unwrap().image().width() < e.stack.image().width());
        e.adjustment_drag = false;
        assert!(!e.fast_preview(&p, rect, rect, 0.25));
        assert!(e.gpu.proxy.is_none() && e.dirty);
    }
}
