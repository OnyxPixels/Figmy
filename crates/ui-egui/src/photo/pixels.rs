//! Straight-alpha image layers. Snapshots share unmodified buffers.
use egui::{Color32, Pos2};
use image::{Pixel, Rgba, RgbaImage};
use photocraft_algo::{
    inpaint, poisson,
    segment::{Sampler, grabcut},
    selection,
};
use photocraft_geom::Rect;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Layer {
    pub corrections: figcraft_color::PixelAdjustments,
    pub correction_mask: Option<Arc<image::GrayImage>>,
    pub opacity: u8,
    pub blend: figcraft_color::BlendMode,
    pub locked: bool,
    pub pixels: Arc<RgbaImage>,
    pub visible: bool,
    pub opacity_mask: Option<Arc<image::GrayImage>>,
    pub name: String,
}

#[derive(Clone)]
pub(super) struct Stack {
    pub adjustments: figcraft_color::PixelAdjustments,
    pub origin: [i32; 2],
    pub layers: Vec<Layer>,
    pub active: usize,
    pub mask: Option<Arc<Vec<u8>>>,
}

pub(super) struct StrokeSettings {
    pub hardness: f32,
    pub flow: f32,
    pub opacity: f32,
    coverage: Vec<u8>,
}
impl Default for StrokeSettings {
    fn default() -> Self {
        Self { hardness: 100., flow: 100., opacity: 100., coverage: vec![] }
    }
}
impl StrokeSettings {
    pub fn start(&mut self, size: usize) {
        self.coverage.clear();
        if self.opacity < 100. {
            self.coverage.resize(size, 0);
        }
    }
    // Flow builds up on each dab, while opacity caps coverage across one continuous stroke.
    fn coverage(&mut self, index: usize, d: f32, r: f32, selection: f32) -> f32 {
        let dab = photocraft_paint::dab_coverage(d, r, self.hardness / 100.) * self.flow / 100.;
        let cap = selection * self.opacity / 100.;
        if let Some(value) = self.coverage.get_mut(index) {
            let prior = f32::from(*value) / 255.;
            let next = prior + (1. - prior) * dab;
            *value = (next * 255.).round() as u8;
            (next - prior) * cap / (1. - prior * cap).max(0.00001)
        } else {
            dab * cap
        }
    }
}
pub(super) struct Source<'a>(pub(super) &'a RgbaImage);

impl Sampler for Source<'_> {
    fn rgba(&self, r: Rect) -> Vec<[f32; 4]> {
        (r.y0..r.y1)
            .flat_map(|y| {
                (r.x0..r.x1).map(move |x| self.0.get_pixel_checked(x as u32, y as u32).copied().unwrap_or(Rgba([0; 4])).0.map(|v| v as f32 / 255.))
            })
            .collect()
    }
}

impl Stack {
    pub fn new(image: RgbaImage) -> Self {
        Self {
            adjustments: Default::default(),
            layers: vec![Layer {
                corrections: Default::default(),
                correction_mask: None,
                locked: false,
                opacity: 255,
                blend: Default::default(),
                pixels: Arc::new(image),
                visible: true,
                opacity_mask: None,
                name: crate::i18n::tr("Image").into(),
            }],
            origin: [0, 0],
            active: 0,
            mask: None,
        }
    }
    pub fn image(&self) -> &RgbaImage {
        &self.layers[self.active].pixels
    }
    pub fn composite(&self) -> RgbaImage {
        let (w, h) = self.image().dimensions();
        let mut result = RgbaImage::new(w, h);
        self.render(&mut result, 0, 0);
        result
    }
    pub fn render(&self, out: &mut RgbaImage, x: u32, y: u32) {
        use figcraft_engine::cmd::image::layers::adjust;
        let r = adjust::halo(self.adjustments);
        let (w, h) = self.image().dimensions();
        if r == 0 || out.dimensions() == (w, h) {
            self.raw(out, x, y);
            adjust::apply_masked(out, self.adjustments, None, x, y, (w, h));
            return;
        }
        let (left, top) = (x.saturating_sub(r), y.saturating_sub(r));
        let mut tile = RgbaImage::new((x + out.width() + r).min(w) - left, (y + out.height() + r).min(h) - top);
        self.raw(&mut tile, left, top);
        adjust::apply_masked(&mut tile, self.adjustments, None, left, top, (w, h));
        *out = image::imageops::crop_imm(&tile, x - left, y - top, out.width(), out.height()).to_image();
    }
    pub fn raw_composite(&self) -> RgbaImage {
        let (w, h) = self.image().dimensions();
        let mut out = RgbaImage::new(w, h);
        self.raw(&mut out, 0, 0);
        out
    }
    pub fn raw(&self, out: &mut RgbaImage, x: u32, y: u32) {
        for l in self.layers.iter().filter(|l| l.visible) {
            use figcraft_engine::cmd::image::layers::{adjust, overlay};
            if l.corrections.disabled || l.corrections == Default::default() {
                overlay(out, &l.pixels, l.opacity_mask.as_deref(), x, y, l.opacity, l.blend);
            } else {
                let (w, h) = l.pixels.dimensions();
                let r = adjust::halo(l.corrections);
                let (left, top) = (x.saturating_sub(r), y.saturating_sub(r));
                let mut tile =
                    image::imageops::crop_imm(l.pixels.as_ref(), left, top, (x + out.width() + r).min(w) - left, (y + out.height() + r).min(h) - top)
                        .to_image();
                adjust::apply_masked(&mut tile, l.corrections, l.correction_mask.as_deref(), left, top, (w, h));
                let mask = l.opacity_mask.as_ref().map(|m| image::imageops::crop_imm(m.as_ref(), left, top, tile.width(), tile.height()).to_image());
                overlay(out, &tile, mask.as_ref(), x - left, y - top, l.opacity, l.blend);
            }
        }
    }
    pub fn restore(doc: &figcraft_doc::Document, saved: &figcraft_color::PixelLayers, size: (u32, u32)) -> Option<Self> {
        use figcraft_engine::cmd::image::layers::{decode_source, valid_stack};
        if !figcraft_engine::cmd::image::layers::adjust::valid(saved.adjustments) || !valid_stack(size, saved.layers.len(), saved.active) {
            return None;
        }
        let load = |key: &str| decode_source(&doc.images.get(key)?.bytes()?, size);
        let mut layers = Vec::new();
        for l in &saved.layers {
            let opacity_mask = match l.mask.as_deref() {
                Some(k) => Some(Arc::new(load(k)?.into_luma8())),
                None => None,
            };
            if !figcraft_engine::cmd::image::layers::adjust::valid(l.corrections) {
                return None;
            }
            let correction_mask = match l.correction_mask.as_deref() {
                Some(k) => Some(Arc::new(load(k)?.into_luma8())),
                None => None,
            };
            layers.push(Layer {
                corrections: l.corrections,
                correction_mask,
                locked: l.locked,
                opacity: l.opacity,
                blend: l.blend,
                pixels: Arc::new(load(&l.image)?.into_rgba8()),
                opacity_mask,
                visible: l.visible,
                name: l.name.clone(),
            });
        }
        Some(Self { adjustments: saved.adjustments, origin: [0, 0], layers, active: saved.active, mask: None })
    }
    pub fn grow(&mut self, path: &[Pos2], wand: bool, tolerance: f32, contiguous: bool, radius: f32) {
        let Some(p) = path.first() else { return };
        let (w, h) = self.image().dimensions();
        let area = Rect::new(0, 0, w as i32, h as i32);
        let region = if wand {
            selection::wand_region(self.image().as_raw().as_chunks::<4>().0, area, (p.x as i32, p.y as i32), tolerance, contiguous, true)
        } else {
            let points = path.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>();
            photocraft_algo::segment::quick::quick_select(&Source(self.image()), area, &points, 2. * radius)
        };
        self.mask = region.map(|region| {
            Arc::new((0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (region.at(x as i32, y as i32) * 255.).round() as u8).collect())
        });
        // On a very small or low-contrast image the cut can swallow the entire canvas.
        // Fall back to the stroke footprint so clearing the selection cannot erase everything.
        if !wand && self.mask.as_ref().is_none_or(|m| m.iter().all(|&a| a >= 128) || m.iter().all(|&a| a == 0)) {
            let mut footprint = Self::new(RgbaImage::new(w, h));
            let mut settings = StrokeSettings::default();
            let mut last = *p;
            for &point in path {
                footprint.stroke(last, point, radius, Ink::Brush(Color32::WHITE), &mut settings);
                last = point;
            }
            self.mask = Some(Arc::new(footprint.image().pixels().map(|p| p[3]).collect()));
        }
    }
    pub fn select(&mut self, path: &[Pos2], object: bool) {
        let Some(&first) = path.first() else { return };
        let last = path.last().copied().unwrap_or(first);
        let (w, h) = self.image().dimensions();
        let canvas = Rect::new(0, 0, w as i32, h as i32);
        let mask: Vec<u8> = if object {
            let src = Source(self.image());
            let region = if first.distance(last) < 3. {
                grabcut::object_at(&src, canvas, first.x, first.y, 120_000)
            } else {
                let b = egui::Rect::from_two_pos(first, last);
                grabcut::object_select(
                    &src,
                    canvas,
                    Rect::new(b.left() as i32, b.top() as i32, b.right().ceil() as i32, b.bottom().ceil() as i32),
                    120_000,
                )
            };
            let Some(region) = region else {
                self.mask = None;
                return;
            };
            (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| (region.at(x as i32, y as i32) * 255.).round() as u8).collect()
        } else {
            let points = path.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>();
            selection::polygon(&points, canvas, true).into_iter().map(|a| (a * 255.).round() as u8).collect()
        };
        self.mask = mask.iter().any(|&a| a > 0).then(|| Arc::new(mask));
    }
    pub fn clear(&mut self) {
        if let Some(mask) = self.mask.take() {
            let img = Arc::make_mut(&mut self.layers[self.active].pixels);
            for (p, &a) in img.pixels_mut().zip(mask.iter()) {
                p[3] = ((255 - a) as u16 * p[3] as u16 / 255) as u8;
                if p[3] == 0 {
                    *p = Rgba([0; 4]);
                }
            }
        }
    }
    pub fn add(&mut self, copy: bool) {
        let (w, h) = self.image().dimensions();
        let mut out = RgbaImage::new(w, h);
        if copy && let Some(mask) = &self.mask {
            let opacity = self.layers[self.active].opacity_mask.as_deref();
            for (i, ((p, q), &a)) in out.pixels_mut().zip(self.image().pixels()).zip(mask.iter()).enumerate() {
                let a = opacity.map_or(a, |m| ((u16::from(a) * u16::from(m.as_raw()[i]) + 127) / 255) as u8);
                if a > 0 {
                    *p = *q;
                    p[3] = (a as u16 * q[3] as u16 / 255) as u8;
                }
            }
        }
        self.mask = None;
        self.active += 1;
        self.layers.insert(
            self.active,
            Layer {
                corrections: Default::default(),
                correction_mask: None,
                locked: false,
                opacity: 255,
                blend: Default::default(),
                pixels: Arc::new(out),
                visible: true,
                opacity_mask: None,
                name: format!("{} {}", crate::i18n::tr("Layer"), self.layers.len() + 1),
            },
        );
    }
    pub fn translate(&mut self, source: &RgbaImage, dx: i64, dy: i64) {
        let dst = Arc::make_mut(&mut self.layers[self.active].pixels);
        dst.fill(0);
        image::imageops::replace(dst, source, dx, dy);
    }

    /// Interpolate between input events. Sample the clone from the pre-stroke composite.
    pub fn stroke(&mut self, a: Pos2, b: Pos2, r: f32, ink: Ink<'_>, settings: &mut StrokeSettings) {
        let img = Arc::make_mut(&mut self.layers[self.active].pixels);
        let steps = (a.distance(b) / (r * 0.35).max(0.5)).ceil().max(1.) as usize;
        for i in 1..=steps {
            let center = a.lerp(b, i as f32 / steps as f32);
            let reach = r + 1.;
            for y in (center.y - reach) as u32..((center.y + reach).ceil() as u32).min(img.height()) {
                for x in (center.x - reach) as u32..((center.x + reach).ceil() as u32).min(img.width()) {
                    let d = center.distance(egui::pos2(x as f32 + 0.5, y as f32 + 0.5));
                    let index = (y * img.width() + x) as usize;
                    let selected = self.mask.as_ref().map_or(1., |m| m[index] as f32 / 255.);
                    let k = if matches!(ink, Ink::Clone(..)) {
                        photocraft_paint::dab_coverage(d, r, 1.) * selected
                    } else {
                        settings.coverage(index, d, r, selected)
                    };
                    if k <= 0. {
                        continue;
                    }
                    let p = img.get_pixel_mut(x, y);
                    let mut paint = match ink {
                        Ink::Brush(c) => Rgba(c.to_srgba_unmultiplied()),
                        Ink::Erase => {
                            p[3] = (p[3] as f32 * (1. - k)).round() as u8;
                            if p[3] == 0 {
                                *p = Rgba([0; 4]);
                            }
                            continue;
                        }
                        Ink::Clone(src, dx, dy) => {
                            let Some(q) = src.get_pixel_checked((x as i32 + dx) as u32, (y as i32 + dy) as u32) else { continue };
                            *q
                        }
                    };
                    paint[3] = (paint[3] as f32 * k).round() as u8;
                    p.blend(&paint);
                }
            }
        }
    }

    /// PatchMatch in a bounded neighbourhood, with PhotoCraft's membrane solver for tiny patches.
    pub fn heal(&mut self, center: Pos2, r: f32, source: &RgbaImage) {
        let margin = 2. * r + 8.;
        let x0 = (center.x - margin) as u32;
        let y0 = (center.y - margin) as u32;
        let w = ((center.x + margin) as u32).min(source.width()).saturating_sub(x0) as usize;
        let h = ((center.y + margin) as u32).min(source.height()).saturating_sub(y0) as usize;
        if w == 0 || h == 0 {
            return;
        }
        let mut hole = Vec::with_capacity(w * h);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in y0..y0 + h as u32 {
            for x in x0..x0 + w as u32 {
                let p = source.get_pixel(x, y);
                rgb.extend(p.0[..3].iter().map(|&v| v as f32 / 255.));
                hole.push(
                    center.distance(egui::pos2(x as f32 + 0.5, y as f32 + 0.5)) <= r
                        && self.mask.as_ref().is_none_or(|m| m[(y * source.width() + x) as usize] > 0),
                );
            }
        }
        if !hole.contains(&true) || !hole.contains(&false) {
            return;
        }
        let params = inpaint::CompleteParams { em_iters: 3, pm_iters: 1, ..Default::default() };
        let result = inpaint::complete(w, h, 3, &rgb, &hole, &params).unwrap_or_else(|| poisson::membrane_fill(w, h, 3, &rgb, &hole));
        let dst = Arc::make_mut(&mut self.layers[self.active].pixels);
        for (i, inside) in hole.into_iter().enumerate() {
            if inside {
                let (x, y) = (x0 + (i % w) as u32, y0 + (i / w) as u32);
                let mut p = *source.get_pixel(x, y);
                for c in 0..3 {
                    p[c] = (result[3 * i + c] * 255.).round() as u8;
                }
                dst.put_pixel(x, y, p);
            }
        }
    }
}
pub(super) enum Ink<'a> {
    Brush(Color32),
    Erase,
    Clone(&'a RgbaImage, i32, i32),
}
