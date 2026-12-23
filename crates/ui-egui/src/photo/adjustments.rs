use super::{Editor, tr};
use egui::{Slider, Ui};

impl Editor {
    pub(super) fn adjustments(&mut self, ui: &mut Ui) {
        self.scope(ui);
        let current = self.settings();
        let mut a = current;
        if self.advanced.local && self.stack.layers[self.stack.active].locked {
            ui.label(tr("Unlock this layer to adjust it."));
            return;
        }
        ui.horizontal(|ui| {
            ui.strong(tr("Adjustments"));
            if ui.add_enabled(a != Default::default(), egui::Button::new(tr("Reset"))).clicked() {
                a = Default::default();
            }
        });
        let mut enabled = !a.disabled;
        ui.checkbox(&mut enabled, tr("Apply adjustments"));
        a.disabled = !enabled;
        let mut label = "Adjustments";
        ui.add_enabled_ui(enabled, |ui| {
            ui.spacing_mut().slider_width = ui.available_width() - 66.;
            ui.spacing_mut().item_spacing.y = 4.;
            for (group, items) in [
                (
                    "Light",
                    vec![
                        ("Exposure", &mut a.exposure, -300..=300),
                        ("Contrast", &mut a.contrast, -100..=100),
                        ("Highlights", &mut a.highlights, -100..=100),
                        ("Shadows", &mut a.shadows, -100..=100),
                    ],
                ),
                (
                    "Color",
                    vec![
                        ("Temperature", &mut a.temperature, -100..=100),
                        ("Saturation", &mut a.saturation, -100..=100),
                        ("Vibrance", &mut a.vibrance, -100..=100),
                    ],
                ),
                ("Detail", vec![("Sharpness", &mut a.sharpness, 0..=100), ("Blur", &mut a.blur, 0..=20)]),
                ("Effects", vec![("Grain", &mut a.grain, 0..=100)]),
            ] {
                ui.separator();
                egui::CollapsingHeader::new(tr(group)).default_open(true).show(ui, |ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 62.).max(40.);
                    for (name, value, range) in items {
                        let title = ui.label(tr(name));
                        let response = if name == "Exposure" {
                            let mut ev = *value as f32 / 100.;
                            let r = ui.add(Slider::new(&mut ev, -3.0..=3.).fixed_decimals(2));
                            if r.changed() {
                                *value = (ev * 100.).round() as i16;
                            }
                            r
                        } else {
                            ui.add(Slider::new(value, range))
                        };
                        if matches!(name, "Temperature" | "Saturation" | "Vibrance") {
                            let mut bar = response.rect;
                            bar.max.x = bar.left() + ui.spacing().slider_width;
                            let warm = name == "Temperature";
                            for i in 0..48 {
                                let f = i as f32 / 47.;
                                let c = if warm {
                                    egui::Color32::from_rgb((55. + 200. * f) as u8, 154, (255. - 211. * f) as u8)
                                } else {
                                    egui::Color32::from(egui::ecolor::Hsva::new(f, 0.83, 0.88, 1.))
                                };
                                ui.painter().hline(
                                    egui::Rangef::new(bar.left() + bar.width() * i as f32 / 48., bar.left() + bar.width() * (i + 1) as f32 / 48.),
                                    bar.bottom(),
                                    egui::Stroke::new(2., c),
                                );
                            }
                        }
                        if enabled
                            && response.contains_pointer()
                            && ui.input(|i| {
                                i.pointer.button_double_clicked(egui::PointerButton::Primary)
                                    && i.pointer.interact_pos().is_some_and(|p| p.x <= response.rect.left() + ui.spacing().slider_width)
                            })
                        {
                            *value = 0;
                            label = name;
                        }
                        if response.labelled_by(title.id).changed() {
                            label = name;
                        }
                    }
                });
            }
        });
        self.more(ui, &mut a, &mut label);
        if current != a {
            if !self.adjustment_drag {
                self.record(label);
            }
            self.set_settings(a);
            self.dirty = true;
            self.adjustment_drag = ui.input(|s| s.pointer.primary_down());
        }
        if !ui.input(|s| s.pointer.primary_down()) {
            if self.adjustment_drag {
                self.dirty = true;
            }
            self.adjustment_drag = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        crop_image_tests::setup,
        photo::{open, target},
    };
    use figcraft_color::PixelAdjustments;
    #[test]
    fn adjusted_tiles_match_saved_composite_and_reopen_with_original_pixels() {
        let (mut u, id, _) = setup();
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        let original = e.stack.composite();
        e.record("Adjustments");
        e.stack.adjustments = PixelAdjustments {
            exposure: -40,
            temperature: 35,
            contrast: 15,
            highlights: -20,
            shadows: 8,
            saturation: 3,
            vibrance: 15,
            grain: 28,
            sharpness: 100,
            blur: 3,
            disabled: false,
            ..Default::default()
        };
        let expected = e.stack.composite();
        assert_ne!(expected, original);
        for (x, y) in [(0, 0), (13, 8), (30, 10)] {
            let mut tile = image::RgbaImage::new(10, 10);
            e.stack.render(&mut tile, x, y);
            assert_eq!(tile, image::imageops::crop_imm(&expected, x, y, 10, 10).to_image());
        }
        e.history(false);
        assert_eq!(e.stack.composite(), original);
        e.history(true);
        assert!(e.apply(&mut u.app));
        let doc = u.app.session.doc().unwrap();
        let png = doc.images[&target(&u.app).unwrap().hash].bytes().unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().into_rgba8(), expected);
        let bytes = figcraft_format::save_bytes(doc, None).unwrap();
        let (doc, _) = figcraft_format::load_bytes(&bytes).unwrap();
        u.app.session = figcraft_engine::Session::with_document(doc);
        u.app.session.set_selection(vec![id]);
        open(&mut u.app);
        let back = u.app.photo.as_mut().unwrap();
        assert_eq!(back.stack.composite(), expected);
        back.stack.adjustments.disabled = true;
        assert_eq!(back.stack.composite(), original);
    }
}
