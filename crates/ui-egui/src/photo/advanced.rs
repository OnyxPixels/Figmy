use super::{Editor, Stack, tr};
use egui::{Pos2, Slider, Stroke, Ui, pos2, vec2};
use figcraft_color::PixelAdjustments as Settings;
use figcraft_engine::cmd::image::layers::adjust;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

#[derive(Default)]
pub(super) struct Panel {
    pub local: bool,
    pub pick: bool,
    channel: usize,
    band: usize,
    knot: usize,
    file: Option<PathBuf>,
    presets: BTreeMap<String, Settings>,
    name: String,
    histogram: Option<[u32; 128]>,
    error: bool,
}
impl Panel {
    pub(super) fn load(&mut self, file: PathBuf) {
        if file.exists() {
            let data = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<BTreeMap<String, Settings>>(&b).ok());
            if let Some(map) = data.filter(|m| m.values().all(|a| adjust::valid(*a))) {
                self.presets = map;
            } else {
                self.error = true;
                return;
            }
        }
        self.file = Some(file);
    }
    fn persist(&mut self, next: BTreeMap<String, Settings>) {
        let Some(file) = &self.file else {
            self.error = true;
            return;
        };
        self.error = serde_json::to_vec(&next).ok().is_none_or(|b| figcraft_format::write_file_atomic(file, &b).is_err());
        if !self.error {
            self.presets = next;
            self.name.clear();
        }
    }
    fn presets(&mut self, ui: &mut Ui, a: &mut Settings) {
        ui.collapsing(tr("Presets"), |ui| {
            let mut remove = None;
            for (name, value) in &self.presets {
                ui.horizontal(|ui| {
                    if ui.selectable_label(*value == *a, name).clicked() {
                        *a = *value;
                    }
                    if ui.small_button(tr("Delete")).clicked() {
                        remove = Some(name.clone());
                    }
                });
            }
            if let Some(name) = remove {
                let mut map = self.presets.clone();
                map.remove(&name);
                self.persist(map);
            }
            ui.add(egui::TextEdit::singleline(&mut self.name).hint_text(tr("Preset name")).char_limit(48).desired_width(ui.available_width()));
            let name = self.name.trim();
            if ui
                .add_enabled(!name.is_empty() && !self.presets.contains_key(name) && self.file.is_some(), egui::Button::new(tr("Save preset")))
                .clicked()
            {
                let mut map = self.presets.clone();
                map.insert(name.to_owned(), *a);
                self.persist(map);
            }
            if self.error || self.file.is_none() {
                ui.label(tr("Preset storage unavailable."));
            }
        });
    }
}
impl Editor {
    pub(super) fn settings(&self) -> Settings {
        if self.advanced.local { self.stack.layers[self.stack.active].corrections } else { self.stack.adjustments }
    }
    pub(super) fn set_settings(&mut self, a: Settings) {
        if self.advanced.local {
            self.stack.layers[self.stack.active].corrections = a;
        } else {
            self.stack.adjustments = a;
        }
        self.dirty = true;
        self.backup.changed();
    }
    pub(super) fn scope(&mut self, ui: &mut Ui) {
        let i = self.stack.active;
        let masked = self.stack.layers[i].correction_mask.is_some();
        let unlocked = !self.stack.layers[i].locked;
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(!self.advanced.local, tr("Photo")).clicked() {
                self.advanced.local = false;
                self.advanced.pick = false;
            }
            if ui.selectable_label(self.advanced.local && !masked, tr("Layer")).clicked() {
                self.advanced.local = true;
                self.advanced.pick = false;
                if masked && unlocked {
                    self.record("Adjust whole layer");
                    self.stack.layers[i].correction_mask = None;
                }
            }
            if ui
                .add_enabled(
                    unlocked && (masked || self.stack.mask.is_some()),
                    egui::Button::selectable(self.advanced.local && masked, tr("Selection")),
                )
                .clicked()
            {
                self.advanced.local = true;
                self.advanced.pick = false;
                if let Some(m) = self.stack.mask.clone() {
                    self.record("Limit adjustments to selection");
                    let (w, h) = self.stack.image().dimensions();
                    self.stack.layers[i].correction_mask = image::GrayImage::from_raw(w, h, (*m).clone()).map(Arc::new);
                    self.deselect();
                }
            }
        });
        if self.advanced.local && masked {
            ui.small(tr("Adjustments use the saved selection on this layer."));
        }
        if self.dirty || self.damage.is_positive() {
            self.advanced.histogram = None;
        }
    }
    pub(super) fn white_sample(&mut self, p: Pos2) {
        self.advanced.pick = false;
        if self.advanced.local && self.locked() {
            return;
        }
        let (x, y) = (p.x as u32, p.y as u32);
        let mut sample = image::RgbaImage::new(1, 1);
        if self.advanced.local {
            sample.put_pixel(0, 0, *self.stack.image().get_pixel(x, y));
        } else {
            self.stack.raw(&mut sample, x, y);
        }
        let [r, g, b, alpha] = sample.get_pixel(0, 0).0;
        if alpha == 0 || r.min(g).min(b) < 4 {
            self.message = tr("Choose a lighter neutral area.").into();
            return;
        }
        let mean = (r as f32 + g as f32 + b as f32) / 3.;
        let mut a = self.settings();
        a.balance = [r, g, b].map(|v| ((mean / v as f32 - 1.) * 100.).round().clamp(-100., 300.) as i16);
        a.temperature = 0;
        self.record("White balance");
        self.set_settings(a);
    }
    pub(super) fn more(&mut self, ui: &mut Ui, a: &mut Settings, label: &mut &'static str) {
        let old = *a;
        ui.separator();
        ui.add_enabled_ui(!a.disabled, |ui| {
            if ui.selectable_label(self.advanced.pick, tr("White balance picker")).clicked() {
                self.advanced.pick = !self.advanced.pick;
            }
            if self.advanced.pick {
                ui.small(tr("Click a neutral gray or white area. Escape cancels."));
            }
            ui.checkbox(&mut a.monochrome, tr("Black & white"));
            slider(ui, tr("Vignette"), &mut a.vignette, -100..=100);
            ui.collapsing(tr("Levels"), |ui| {
                let hist = self.advanced.histogram.get_or_insert_with(|| histogram(&self.stack));
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.), egui::Sense::hover());
                let peak = hist.iter().copied().max().unwrap_or(1).max(1) as f32;
                for (i, &n) in hist.iter().enumerate() {
                    let x = r.left() + (i as f32 + 0.5) * r.width() / 128.;
                    ui.painter().vline(
                        x,
                        r.bottom() - r.height() * (n as f32 / peak).sqrt()..=r.bottom(),
                        Stroke::new(r.width() / 128., ui.visuals().text_color()),
                    );
                }
                let [black, gamma, white] = &mut a.levels;
                slider(ui, tr("Black point"), black, 0..=254 - *white);
                slider(ui, tr("Midtones"), gamma, -90..=200);
                slider(ui, tr("White clipping"), white, 0..=254 - *black);
            });
            ui.collapsing(tr("RGB curves"), |ui| curves(ui, &mut self.advanced, a));
            ui.collapsing(tr("HSL"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (i, name) in ["Red", "Yellow", "Green", "Cyan", "Blue", "Magenta"].iter().enumerate() {
                        ui.selectable_value(&mut self.advanced.band, i, tr(name));
                    }
                });
                let [h, s, l] = &mut a.hsl[self.advanced.band];
                slider(ui, tr("Hue"), h, -180..=180);
                slider(ui, tr("Saturation"), s, -100..=100);
                slider(ui, tr("Lightness"), l, -100..=100);
            });
        });
        self.advanced.presets(ui, a);
        if *a != old {
            *label = "Color correction";
        }
    }
}
fn slider(ui: &mut Ui, label: &str, v: &mut i16, range: std::ops::RangeInclusive<i16>) {
    ui.spacing_mut().slider_width = (ui.available_width() - 62.).max(40.);
    let title = ui.label(label);
    let r = ui.add(Slider::new(v, range)).labelled_by(title.id);
    if r.contains_pointer() && ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary)) {
        *v = 0;
    }
}
fn curves(ui: &mut Ui, panel: &mut Panel, a: &mut Settings) {
    ui.horizontal_wrapped(|ui| {
        for (i, name) in ["RGB", "Red", "Green", "Blue"].iter().enumerate() {
            ui.selectable_value(&mut panel.channel, i, tr(name));
        }
    });
    let curve = &mut a.curves[panel.channel];
    let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 126.), egui::Sense::click_and_drag());
    if let Some(pt) = response.interact_pointer_pos() {
        if response.drag_started() || response.clicked() {
            panel.knot = ((pt.x - r.left()) / r.width() * 4.).round().clamp(0., 4.) as usize;
        }
        if response.dragged() || response.clicked() {
            let y = ((r.bottom() - pt.y) / r.height()).clamp(0., 1.);
            curve[panel.knot] = (255. * y - 63.75 * panel.knot as f32).round() as i16;
        }
    }
    let paint = ui.painter();
    for i in 0..=4 {
        let t = i as f32 / 4.;
        let grid = ui.visuals().widgets.noninteractive.bg_stroke;
        paint.vline(r.left() + t * r.width(), r.y_range(), grid);
        paint.hline(r.x_range(), r.top() + t * r.height(), grid);
    }
    let points: Vec<_> = (0..=4)
        .map(|i| pos2(r.left() + r.width() * i as f32 / 4., r.bottom() - r.height() * adjust::curve(i as f32 * 63.75, curve).clamp(0., 255.) / 255.))
        .collect();
    let color = ui.visuals().text_color();
    paint.add(egui::Shape::line(points.clone(), Stroke::new(1.5, color)));
    for (i, p) in points.into_iter().enumerate() {
        paint.circle_filled(p, if i == panel.knot { 5. } else { 3. }, color);
    }
    ui.horizontal_wrapped(|ui| {
        for i in 0..=4 {
            ui.selectable_value(&mut panel.knot, i, format!("{}", (i * 255 + 2) / 4));
        }
    });
    let base = (panel.knot as i16 * 255 + 2) / 4;
    slider(ui, tr("Point offset"), &mut curve[panel.knot], -base..=255 - base);
    if ui.button(tr("Reset channel")).clicked() {
        *curve = [0; 5];
    }
}
fn histogram(s: &Stack) -> [u32; 128] {
    let mut bins = [0; 128];
    let small = if s.image().width().max(s.image().height()) > 1024 { Some(s.proxy()) } else { None };
    let img = small.as_ref().unwrap_or(s).composite();
    for p in img.pixels().filter(|p| p[3] != 0) {
        bins[(54 * p[0] as usize + 183 * p[1] as usize + 19 * p[2] as usize) / 512] += 1;
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crop_image_tests::setup,
        photo::{open, target},
    };
    #[test]
    fn masked_corrections_match_tiles_and_survive_native_save() {
        let (mut u, id, _) = setup();
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        let original = e.stack.composite();
        let l = &mut e.stack.layers[0];
        l.correction_mask = Some(Arc::new(image::GrayImage::from_fn(40, 20, |x, _| image::Luma([if x < 20 { 0 } else { 255 }]))));
        l.corrections.monochrome = true;
        l.corrections.vignette = -60;
        l.corrections.blur = 2;
        l.corrections.curves[1][2] = 30;
        l.corrections.levels = [10, 20, 15];
        l.corrections.hsl[0] = [25, -20, 10];
        let expected = e.stack.composite();
        assert_eq!(expected.get_pixel(10, 8), original.get_pixel(10, 8));
        let q = expected.get_pixel(31, 8);
        assert_eq!(q[0], q[2]);
        assert_ne!(q, original.get_pixel(31, 8));
        let mut tile = image::RgbaImage::new(8, 7);
        e.stack.render(&mut tile, 17, 5);
        assert_eq!(tile, image::imageops::crop_imm(&expected, 17, 5, 8, 7).to_image());
        assert!(e.apply(&mut u.app));
        let doc = u.app.session.doc().unwrap();
        let data = doc.images[&target(&u.app).unwrap().hash].bytes().unwrap();
        assert_eq!(image::load_from_memory(&data).unwrap().to_rgba8(), expected);
        let (doc, _) = figcraft_format::load_bytes(&figcraft_format::save_bytes(doc, None).unwrap()).unwrap();
        u.app.session = figcraft_engine::Session::with_document(doc);
        u.app.session.set_selection(vec![id]);
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        assert_eq!(e.stack.composite(), expected);
        e.stack.layers[0].corrections.disabled = true;
        assert_eq!(e.stack.composite(), original);
    }
    #[test]
    fn picker_neutralizes_and_history_shares_buffers() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.white_sample(pos2(15., 10.));
        let q = e.stack.composite().get_pixel(15, 10).0;
        assert!(q[0].abs_diff(q[2]) <= 1);
        for i in 1..=90 {
            e.record("Contrast");
            e.stack.adjustments.contrast = i;
        }
        assert!(e.undo.len() > 60);
        while !e.undo.is_empty() {
            e.history(false);
        }
        assert!(!e.changed());
    }
    #[test]
    fn hue_bands_preserve_unrelated_colours() {
        let mut img = image::RgbaImage::from_fn(2, 1, |x, _| if x == 0 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) });
        let mut a = Settings::default();
        a.hsl[0][0] = 120;
        adjust::apply(&mut img, a, 0, 0);
        assert_eq!(img.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }
}

#[cfg(test)]
mod preset_tests {
    use super::*;
    #[test]
    fn presets_reopen_with_the_same_settings_and_can_be_removed() {
        let path = std::env::temp_dir().join(format!("photo-presets-{}.json", std::process::id()));
        assert!(!path.exists());
        let mut panel = Panel::default();
        panel.load(path.clone());
        let mut settings = Settings::default();
        settings.hsl[2][1] = 25;
        panel.persist(BTreeMap::from([("Green".to_owned(), settings)]));
        let mut other = Panel::default();
        other.load(path.clone());
        assert_eq!(other.presets.get("Green"), Some(&settings));
        other.persist(BTreeMap::new());
        panel.load(path.clone());
        assert!(panel.presets.is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
