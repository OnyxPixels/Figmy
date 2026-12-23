//! Local reconstruction. Work on a snapshot and only publish a completed edit.
use super::{Editor, Stack, Tool, pixels::Source, tr};
use egui::{Ui, Vec2};
use photocraft_algo::{
    inpaint::{self, Px},
    matting, poisson,
    segment::{Sampler, subject},
    selection,
};
use photocraft_geom::Rect;
use std::sync::{Arc, mpsc};

type Result<T> = std::result::Result<T, &'static str>;
#[derive(Clone, Copy)]
pub(super) enum Task {
    Fill,
    Subject,
    Cutout,
    Clean,
    Refine(f32),
    Grow(f32),
    Patch(Vec2),
    Healing(Vec2),
}
impl Task {
    fn label(self) -> &'static str {
        match self {
            Self::Fill => "Fill from surroundings",
            Self::Subject => "Select subject",
            Self::Cutout => "Remove background",
            Self::Clean => "Clean edge colors",
            Self::Refine(_) => "Refine edges",
            Self::Grow(v) if v > 0. => "Expand",
            Self::Grow(_) => "Contract",
            Self::Patch(_) => "Patch",
            Self::Healing(_) => "Healing brush",
        }
    }
    fn pixels(self) -> bool {
        matches!(self, Self::Fill | Self::Cutout | Self::Clean | Self::Patch(_) | Self::Healing(_))
    }
    fn run(self, mut stack: Stack) -> Result<Stack> {
        match self {
            Self::Subject | Self::Cutout => {
                let (w, h) = stack.image().dimensions();
                let region = subject::select_subject(&Source(stack.image()), Rect::new(0, 0, w as i32, h as i32))
                    .ok_or("No clear subject found. Try Object selection or Lasso.")?;
                let mut m = Vec::with_capacity((w * h) as usize);
                for y in 0..h {
                    for x in 0..w {
                        m.push((region.at(x as i32, y as i32) * 255.).round() as u8);
                    }
                }
                if !m.iter().any(|&v| v > 127) || m.iter().all(|&v| v > 127) {
                    return Err("No clear subject found. Try Object selection or Lasso.");
                }
                stack.mask = Some(Arc::new(m));
                if matches!(self, Self::Cutout) {
                    refine(&mut stack, 3.)?;
                    cutout(&mut stack)?;
                }
            }
            Self::Clean => cutout(&mut stack)?,
            Self::Refine(r) => refine(&mut stack, r)?,
            Self::Grow(r) => {
                let (w, h) = stack.image().dimensions();
                let m = stack.mask.as_ref().ok_or("Select an area first.")?.iter().map(|&v| v as f32 / 255.).collect::<Vec<_>>();
                let op = if r > 0. { selection::expand } else { selection::contract };
                let out = op(&m, w as usize, h as usize, r.abs());
                if out.len() != m.len() || !out.iter().any(|&a| a > 0.002) {
                    return Err("No selection would remain. Reduce the radius.");
                }
                stack.mask = Some(Arc::new(out.into_iter().map(|a| (a * 255.).round() as u8).collect()));
            }
            Self::Fill => reconstruct(&mut stack, None)?,
            Self::Patch(d) | Self::Healing(d) => reconstruct(&mut stack, Some(d))?,
        }
        Ok(stack)
    }
}
pub(super) struct Job {
    task: Task,
    rx: mpsc::Receiver<Result<Stack>>,
}
impl Editor {
    pub(super) fn start_repair(&mut self, task: Task) {
        if self.job.is_some() || !self.path.is_empty() || task.pixels() && self.locked() {
            return;
        }
        if !self.stack.layers[self.stack.active].visible {
            self.message = tr("Show the active layer first.").into();
            return;
        }
        if matches!(task, Task::Cutout | Task::Clean) && self.stack.layers[self.stack.active].opacity_mask.is_some() {
            self.message = tr("Remove the existing layer mask first.").into();
            return;
        }
        if matches!(task, Task::Clean | Task::Cutout)
            && !figcraft_engine::cmd::image::layers::valid_stack(self.stack.image().dimensions(), self.stack.layers.len() + 1, self.stack.active)
        {
            self.message = tr("Not enough layer space for a cleaned copy. Use Select subject and Mask from selection.").into();
            return;
        }
        let mut stack = self.stack.clone();
        if matches!(task, Task::Healing(_)) {
            stack.mask = self.retouch.coverage.take().map(Arc::new);
        }
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new()
            .name("photo-repair".into())
            .spawn(move || {
                let _ = tx.send(task.run(stack));
            })
            .is_err()
        {
            self.message = tr("Could not start image processing.").into();
            return;
        }
        self.job = Some(Job { task, rx });
        self.message.clear();
    }
    pub(super) fn progress(&mut self, ui: &Ui) -> bool {
        let Some(job) = &self.job else { return false };
        let task = job.task;
        match job.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                let mut cancel = false;
                egui::Modal::new(egui::Id::unique("repair-progress")).show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.strong(tr(task.label()));
                    });
                    cancel = ui.button(tr("Cancel")).clicked();
                });
                if cancel || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.job = None;
                    self.isolating = false;
                    return false;
                }
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(40));
                return true;
            }
            Ok(Ok(mut result)) => {
                if task.pixels() {
                    self.record(task.label());
                }
                if matches!(task, Task::Healing(_)) {
                    result.mask = self.stack.mask.clone();
                }
                self.stack = result;
                self.dirty = true;
                self.isolating = false;
                if matches!(task, Task::Subject) {
                    self.choose(Tool::Object);
                }
                if matches!(task, Task::Cutout | Task::Clean) {
                    self.keep_layers = true;
                    self.choose(Tool::Move);
                }
            }
            Ok(Err(message)) => {
                self.isolating = false;
                self.message = tr(message).into();
            }
            Err(_) => self.message = tr("Image processing failed. The layer is unchanged.").into(),
        }
        self.job = None;
        false
    }
    pub(super) fn repair_options(&mut self, ui: &mut Ui) {
        if self.tool == Tool::Crop {
            return;
        }
        if self.stack.mask.is_none() {
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Select subject")).clicked() {
                    self.start_repair(Task::Subject);
                }
                if ui.button(tr("Remove background")).on_hover_text(tr("Find the subject and hide its background with a mask")).clicked() {
                    self.start_repair(Task::Cutout);
                }
            });
        } else {
            if ui.button(tr("Fill from surroundings")).on_hover_text(tr("Replace selected pixels with nearby texture on this layer")).clicked() {
                self.start_repair(Task::Fill);
            }
            ui.collapsing(tr("Edges"), |ui| {
                ui.add(egui::Slider::new(&mut self.retouch.edge, 1.0..=32.).integer().suffix(" px").text(tr("Radius")));
                ui.horizontal(|ui| {
                    if ui.button(tr("Expand")).clicked() {
                        self.start_repair(Task::Grow(self.retouch.edge));
                    }
                    if ui.button(tr("Contract")).clicked() {
                        self.start_repair(Task::Grow(-self.retouch.edge));
                    }
                });
                if ui.button(tr("Refine edges")).clicked() {
                    self.start_repair(Task::Refine(self.retouch.edge));
                }
                if ui.button(tr("Clean edge colors")).on_hover_text(tr("Mask a copy, reduce color fringes and hide the original layer")).clicked() {
                    self.start_repair(Task::Clean);
                }
            });
        }
    }
}

// Process overlapping tiles so the colour guide stays bounded on large photographs.
fn refine(stack: &mut Stack, r: f32) -> Result<()> {
    let mask = stack.mask.as_ref().ok_or("Select an area first.")?;
    let (w, h) = stack.image().dimensions();
    let (w, h) = (w as usize, h as usize);
    let mut out = mask.as_ref().clone();
    let p = matting::RefineParams { radius: r, smart_radius: true, ..Default::default() };
    let halo = p.halo() as usize;
    for y in (0..h).step_by(256) {
        for x in (0..w).step_by(256) {
            let (right, bottom) = ((x + 256).min(w), (y + 256).min(h));
            let (l, t) = (x.saturating_sub(halo), y.saturating_sub(halo));
            let (a, b) = ((right + halo).min(w), (bottom + halo).min(h));
            let m = (t..b).flat_map(|j| mask[j * w + l..j * w + a].iter().map(|&v| v as f32 / 255.)).collect::<Vec<_>>();
            if m.iter().all(|&v| v == m[0]) {
                continue;
            }
            let img = Source(stack.image()).rgb_scaled(Rect::new(l as i32, t as i32, a as i32, b as i32), 1);
            let refined = matting::refine_buffer(Some(&img), &m, a - l, b - t, &p);
            if refined.len() != m.len() {
                return Err("Could not refine this selection.");
            }
            for j in y..bottom {
                for i in x..right {
                    out[j * w + i] = (refined[(j - t) * (a - l) + i - l] * 255.).round() as u8;
                }
            }
        }
    }
    if !out.iter().any(|&v| v > 0) {
        return Err("No selection would remain. Reduce the radius.");
    }
    stack.mask = Some(Arc::new(out));
    Ok(())
}

// Pull soft fringe colours toward adjacent opaque subject colours, retaining the source below.
fn cutout(stack: &mut Stack) -> Result<()> {
    let (w, h) = stack.image().dimensions();
    let m = stack.mask.take().ok_or("Select an area first.")?;
    let mut layer = stack.layers[stack.active].clone();
    {
        let src = stack.image();
        let dst = Arc::make_mut(&mut layer.pixels);
        for (x, y, p) in dst.enumerate_pixels_mut() {
            let v = m[(y * w + x) as usize];
            if v == 0 || v >= 250 {
                continue;
            }
            let mut sum = [0.; 3];
            let mut total = 0.;
            for j in y.saturating_sub(4)..=(y + 4).min(h - 1) {
                for i in x.saturating_sub(4)..=(x + 4).min(w - 1) {
                    let q = src.get_pixel(i, j);
                    if m[(j * w + i) as usize] < 250 || q[3] == 0 {
                        continue;
                    }
                    let k = 1. / (1 + x.abs_diff(i).pow(2) + y.abs_diff(j).pow(2)) as f32;
                    for c in 0..3 {
                        sum[c] += q[c] as f32 * k;
                    }
                    total += k;
                }
            }
            if total > 0. {
                for c in 0..3 {
                    p[c] = (p[c] as f32 + (sum[c] / total - p[c] as f32) * (1. - v as f32 / 255.)).round() as u8;
                }
            }
        }
        stack.layers[stack.active].visible = false;
        layer.name = tr("Subject").into();
        stack.active += 1;
        stack.layers.insert(stack.active, layer);
    }
    stack.layers[stack.active].opacity_mask = image::GrayImage::from_raw(w, h, (*m).clone()).map(Arc::new);
    Ok(())
}

fn reconstruct(stack: &mut Stack, offset: Option<Vec2>) -> Result<()> {
    let mask = stack.mask.as_ref().ok_or("Select an area first.")?;
    let img = stack.image();
    let (w, h) = img.dimensions();
    let b = stack.bounds().expand(if offset.is_some() { 2. } else { 64. });
    let (x0, y0) = (b.left() as u32, b.top() as u32);
    let (width, height) = ((b.right() as u32).min(w) - x0, (b.bottom() as u32).min(h) - y0);
    let (rw, rh) = (width as usize, height as usize);
    if rw * rh > 2_000_000 {
        return Err("Repair a smaller area at a time (up to 2 MP including the surrounding margin).");
    }
    let mut rgb = Vec::with_capacity(rw * rh * 3);
    let mut src = Vec::new();
    let mut roles = Vec::with_capacity(rw * rh);
    let mut inside = Vec::with_capacity(rw * rh);
    for y in y0..y0 + height {
        for x in x0..x0 + width {
            let p = img.get_pixel(x, y);
            let selected = mask[(y * w + x) as usize] > 0 && p[3] > 0;
            inside.push(selected);
            roles.push(if selected {
                Px::Hole
            } else if p[3] == 0 {
                Px::Void
            } else {
                Px::Source
            });
            rgb.extend(p.0[..3].iter().map(|&v| v as f32 / 255.));
            if let Some(d) = offset {
                let (sx, sy) = (x as i32 + d.x.round() as i32, y as i32 + d.y.round() as i32);
                let q = img.get_pixel_checked(sx as u32, sy as u32).filter(|q| q[3] != 0);
                if selected && q.is_none() {
                    return Err("Choose a source inside the visible image.");
                }
                src.extend(q.unwrap_or(p).0[..3].iter().map(|&v| v as f32 / 255.));
            }
        }
    }
    if !inside.contains(&true) || !roles.iter().any(|r| matches!(r, Px::Source)) {
        return Err("Select visible pixels and leave some surrounding texture unselected.");
    }
    let result = if offset.is_some() {
        poisson::seamless_clone(rw, rh, 3, &src, &rgb, &inside)
    } else {
        let params = inpaint::CompleteParams { em_iters: 4, pm_iters: 2, ..Default::default() };
        inpaint::complete_masked(rw, rh, 3, &rgb, &roles, &params, &Default::default())
            .ok()
            .flatten()
            .ok_or("Not enough surrounding texture. Try a smaller selection.")?
    };
    let dst = Arc::make_mut(&mut stack.layers[stack.active].pixels);
    for (i, &yes) in inside.iter().enumerate() {
        if !yes {
            continue;
        }
        let (x, y) = (x0 + (i % rw) as u32, y0 + (i / rw) as u32);
        let p = dst.get_pixel_mut(x, y);
        let k = mask[(y * w + x) as usize] as f32 / 255.;
        for c in 0..3 {
            p[c] = (p[c] as f32 * (1. - k) + result[3 * i + c] * 255. * k).round() as u8;
        }
    }
    stack.mask = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;
    use image::{Rgba, RgbaImage};
    #[test]
    fn completed_repair_is_a_single_undo_and_cancellation_drops_the_result() {
        use crate::{crop_image_tests::setup, photo::open};
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.stack = fixture();
        let original = e.stack.image().clone();
        let (tx, rx) = mpsc::channel();
        e.job = Some(Job { task: Task::Fill, rx });
        u.frame(vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        assert!(tx.send(Ok(fixture())).is_err());
        let e = u.app.photo.as_mut().unwrap();
        assert!(!e.changed());
        let (tx, rx) = mpsc::channel();
        e.job = Some(Job { task: Task::Fill, rx });
        assert!(tx.send(Task::Fill.run(e.stack.clone())).is_ok());
        u.frame(vec![]);
        let e = u.app.photo.as_mut().unwrap();
        assert_ne!(e.stack.image(), &original);
        e.history(false);
        assert_eq!(e.stack.image(), &original);
        assert!(e.stack.mask.is_some());
    }

    fn fixture() -> Stack {
        let mut s = Stack::new(RgbaImage::from_fn(96, 96, |x, y| {
            if (26..70).contains(&x) && (24..72).contains(&y) { Rgba([230, 22, 44, 255]) } else { Rgba([25, 85, 155, 255]) }
        }));
        s.mask = Some(Arc::new((0..96 * 96).map(|i| if (24..72).contains(&(i % 96)) && (22..74).contains(&(i / 96)) { 255 } else { 0 }).collect()));
        s
    }
    #[test]
    fn fill_draws_from_neighbours_preserving_alpha_and_unselected_pixels() {
        let mut s = fixture();
        let p = Arc::make_mut(&mut s.layers[0].pixels);
        p.put_pixel(45, 45, Rgba([255, 0, 0, 130]));
        p.put_pixel(48, 48, Rgba([0; 4]));
        let result = Task::Fill.run(s.clone()).unwrap();
        let q = result.image().get_pixel(45, 45);
        assert!(q[2] > q[0]);
        assert_eq!(q[3], 130);
        assert_eq!(result.image().get_pixel(48, 48)[3], 0);
        assert_eq!(result.image().get_pixel(4, 4), s.image().get_pixel(4, 4));
        assert!(result.mask.is_none());
        s.mask = Some(Arc::new(vec![255; 96 * 96]));
        assert!(Task::Fill.run(s).is_err());
    }
    #[test]
    fn automatic_subject_keeps_a_recoverable_original() {
        let mut s = fixture();
        s.mask = None;
        let original = s.composite();
        let cut = Task::Cutout.run(s).unwrap();
        let image = cut.composite();
        assert!(image.get_pixel(48, 48)[3] > image.get_pixel(4, 4)[3]);
        assert!(!cut.layers[0].visible);
        assert_eq!(cut.layers[0].pixels.as_ref(), &original);
        assert!(cut.layers[cut.active].opacity_mask.is_some());
    }
    #[test]
    fn edge_changes_and_cleanup_preserve_the_source() {
        let mut s = fixture();
        let sum = |s: &Stack| s.mask.as_ref().unwrap().iter().map(|&v| u64::from(v)).sum::<u64>();
        assert!(sum(&Task::Grow(3.).run(s.clone()).unwrap()) > sum(&s));
        assert!(sum(&Task::Grow(-3.).run(s.clone()).unwrap()) < sum(&s));
        Arc::make_mut(s.mask.as_mut().unwrap())[48 * 96 + 25] = 100;
        let cleaned = Task::Clean.run(s.clone()).unwrap();
        assert!(cleaned.image().get_pixel(25, 48)[0] > s.image().get_pixel(25, 48)[0]);
        assert_eq!(cleaned.composite().get_pixel(25, 48)[3], 100);
    }
    #[test]
    fn patch_and_healing_match_local_brightness_and_reject_missing_sources() {
        let mut s = fixture();
        let img = Arc::make_mut(&mut s.layers[0].pixels);
        img.put_pixel(48, 48, Rgba([0, 0, 0, 255]));
        let mut m = vec![0; 96 * 96];
        m[48 * 96 + 48] = 255;
        s.mask = Some(Arc::new(m));
        for op in [Task::Patch(vec2(35., 0.)), Task::Healing(vec2(35., 0.))] {
            let result = op.run(s.clone()).unwrap();
            assert!(result.image().get_pixel(48, 48)[0] > 190);
            assert_eq!(result.image().get_pixel(49, 48), s.image().get_pixel(49, 48));
        }
        assert!(Task::Patch(vec2(100., 0.)).run(s).is_err());
    }
}
