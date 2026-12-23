use super::{Editor, Stack, Tokens, Tool, tr};
use crate::{
    icons::{self, Icon},
    right, theme, widgets,
};
use egui::{Align, Layout, Rect, RichText, Ui, vec2};
use figcraft_color::BlendMode;

impl Editor {
    pub(super) fn header(&mut self, ui: &mut Ui, t: Tokens) {
        egui::Panel::top("photo-header").exact_size(48.).resizable(false).frame(egui::Frame::NONE.fill(t.panel)).show(ui, |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.), egui::Sense::hover());
            ui.painter().hline(r.x_range(), r.bottom() - 1., egui::Stroke::new(1., t.border));
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_max(r.min + vec2(88., 0.), r.max - vec2(14., 0.)))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if r.width() > 1000. {
                row.label(RichText::new(tr("Edit image")).font(theme::semibold(14.)));
                let (w, h) = self.stack.image().dimensions();
                row.label(RichText::new(format!("{w} × {h} px")).color(t.text_secondary));
            }
            row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::button(ui, tr("Fit"), false, true).clicked() {
                    self.nav.fit();
                }
                if icons::button(ui, Icon::Plus, 28., false, tr("Zoom in")).clicked() {
                    self.nav.step(1.3);
                }
                ui.add_sized([55., 24.], egui::Label::new(format!("{:.0}%", self.nav.percent))).on_hover_text(tr("Actual pixels"));
                if icons::button(ui, Icon::Minus, 28., false, tr("Zoom out")).clicked() {
                    self.nav.step(1. / 1.3);
                }
                ui.separator();
                self.view_buttons(ui);
                if self.transform.is_some() {
                    return;
                }
                let mut before = self.before;
                if ui.selectable_label(!before && self.view.split.is_none(), tr("After")).clicked() {
                    before = false;
                    self.view.split = None;
                }
                ui.selectable_value(&mut before, true, tr("Before"));
                if self.before != before && self.path.is_empty() {
                    self.view.split = None;
                    self.before = before;
                    self.dirty = true;
                }
            });
        });
    }
    pub(super) fn actions(&mut self, ui: &mut Ui) -> (bool, bool) {
        ui.horizontal(|ui| {
            let cancel = widgets::button(ui, tr("Cancel"), false, true).clicked();
            let done = ui.with_layout(Layout::right_to_left(Align::Center), |ui| widgets::button(ui, tr("Done"), true, !self.before).clicked()).inner;
            (done, cancel)
        })
        .inner
    }
    pub(super) fn history_panel(&mut self, ui: &mut Ui, height: f32) {
        ui.label(RichText::new(tr("History")).font(theme::semibold(13.)));
        let start = if self.truncated { "Oldest available state" } else { "Original" };
        let current = self.undo.len();
        let mut next = current;
        egui::ScrollArea::vertical().id_salt("edit-history").max_height(height * 0.26).show(ui, |ui| {
            let labels = std::iter::once(start).chain(self.undo.iter().map(|s| s.1)).chain(self.redo.iter().rev().map(|s| s.1));
            for (i, label) in labels.enumerate() {
                let resp = ui.selectable_label(i == current, format!("{}  {}", i, tr(label)));
                if resp.clicked() {
                    next = i;
                }
            }
        });
        if next != current {
            self.reset_crop();
            for _ in 0..current.abs_diff(next) {
                self.history(next > current);
            }
        }
    }

    pub(super) fn layer_options(&mut self, ui: &mut Ui) {
        if !ui.input(|s| s.pointer.primary_down()) {
            self.dragging_layer = None;
        }
        let i = self.stack.active;
        if let Some((idx, mut name)) = self.rename.take()
            && i == idx
        {
            let field = ui.add(egui::TextEdit::singleline(&mut name).char_limit(128).hint_text(tr("Layer name")));
            if !ui.input(|k| k.key_pressed(egui::Key::Escape)) {
                if field.lost_focus() || ui.input(|k| k.key_pressed(egui::Key::Enter)) {
                    if !name.trim().is_empty() && self.stack.layers[i].name != name.trim() {
                        self.record("Rename layer");
                        self.stack.layers[i].name = name.trim().to_owned();
                    }
                } else {
                    field.request_focus();
                    self.rename = Some((i, name));
                }
            }
        }
        let locked = self.stack.layers[i].locked;
        ui.horizontal(|ui| {
            if icons::button(
                ui,
                if locked { Icon::Lock } else { Icon::Unlock },
                26.,
                locked,
                if locked { tr("Unlock layer") } else { tr("Lock layer") },
            )
            .clicked()
            {
                self.record(if locked { "Unlock layer" } else { "Lock layer" });
                self.stack.layers[i].locked = !locked;
            }
            if icons::button(ui, Icon::Pencil, 26., false, tr("Rename layer")).clicked() {
                self.rename = Some((i, self.stack.layers[i].name.clone()));
            }
            if widgets::button(ui, tr("Duplicate"), false, true).clicked() {
                self.duplicate();
            }
        });
        let i = self.stack.active;
        let l = &self.stack.layers[i];
        let (locked, mode, alpha) = (l.locked, l.blend, l.opacity);
        if let Some(mask) = l.opacity_mask.as_deref() {
            mask_preview(ui, mask);
        }
        ui.add_enabled_ui(!locked, |ui| {
            let menu = widgets::dropdown(ui, tr(mode.label()), ui.available_width(), Some(Icon::Blend));
            crate::a11y::describe(&menu, tr("Layer blend mode"));
            right::menu_popup(&menu).show(|ui| {
                for blend in BlendMode::ALL.into_iter().skip(1) {
                    if right::menu_check(ui, mode == blend, tr(blend.label()), "") && mode != blend {
                        self.record("Blend mode");
                        self.stack.layers[i].blend = blend;
                    }
                }
            });
            let mut opacity = (f32::from(alpha) * 100. / 255.).round();
            let resp = ui.add(egui::Slider::new(&mut opacity, 0.0..=100.0).integer().suffix("%").text(tr("Opacity")));
            if resp.changed() {
                if !self.opacity_drag {
                    self.record("Layer opacity");
                }
                self.opacity_drag = ui.input(|s| s.pointer.primary_down());
                self.stack.layers[i].opacity = (opacity * 255. / 100.).round() as u8;
                self.dirty = true;
            }
            if !ui.input(|s| s.pointer.primary_down()) {
                self.opacity_drag = false;
            }
            if i > 0 && widgets::button(ui, tr("Merge down"), false, true).clicked() {
                self.merge_down();
            }
        });
    }
    pub(super) fn move_layer(&mut self, from: usize, to: usize) {
        if from != to && from < self.stack.layers.len() && to < self.stack.layers.len() {
            self.record("Move layer");
            let l = self.stack.layers.remove(from);
            self.stack.layers.insert(to, l);
            self.stack.active = to;
        }
    }
    pub(super) fn duplicate(&mut self) {
        if !figcraft_engine::cmd::image::layers::valid_stack(self.stack.image().dimensions(), self.stack.layers.len() + 1, self.stack.active) {
            self.message = tr("Layer memory limit reached").into();
            return;
        }
        self.record("Duplicate layer");
        let i = self.stack.active;
        let mut copy = self.stack.layers[i].clone();
        copy.locked = false;
        copy.name = crate::i18n::trf("{name} copy", &[("name", &copy.name.chars().take(120).collect::<String>())]);
        self.stack.layers.insert(i + 1, copy);
        self.stack.active = i + 1;
    }
    pub(super) fn merge_down(&mut self) {
        let i = self.stack.active;
        if i == 0 {
            return;
        }
        let pair = &self.stack.layers[i - 1..=i];
        if pair.iter().any(|l| l.locked || !l.visible) {
            self.message = tr("Show and unlock both layers before merging.").into();
            return;
        }
        if i > 1 && pair.iter().any(|l| l.blend != BlendMode::Normal) {
            self.message = tr("Set both layers to Normal before merging over other layers.").into();
            return;
        }
        let merged = Stack { adjustments: Default::default(), layers: pair.to_vec(), active: 0, origin: [0, 0], mask: None }.composite();
        self.record("Merge down");
        self.stack.layers.remove(i);
        let base = &mut self.stack.layers[i - 1];
        base.pixels = std::sync::Arc::new(merged);
        base.corrections = Default::default();
        base.correction_mask = None;
        base.opacity_mask = None;
        base.opacity = 255;
        base.blend = BlendMode::Normal;
        self.stack.active = i - 1;
    }
    pub(super) fn brush_options(&mut self, ui: &mut Ui) {
        ui.add(egui::Slider::new(&mut self.radius, 1.0..=256.).logarithmic(true).text(tr("Radius")));
        if matches!(self.tool, Tool::Brush | Tool::Eraser) {
            for (key, value) in [("Hardness", &mut self.stroke.hardness), ("Opacity", &mut self.stroke.opacity), ("Flow", &mut self.stroke.flow)] {
                ui.add(egui::Slider::new(value, 0.0..=100.0).integer().suffix("%").text(tr(key)));
            }
            ui.small(tr("[ and ] resize the tip. Shift-click draws a straight line."));
            if self.tool == Tool::Brush {
                ui.small(tr("Option-click samples a color."));
            }
        }
    }
}

fn mask_preview(ui: &mut Ui, mask: &image::GrayImage) {
    ui.horizontal(|ui| {
        let (rect, resp) = ui.allocate_exact_size(vec2(32., 32.), egui::Sense::hover());
        crate::a11y::image(&resp, tr("Layer mask"));
        let (w, h) = mask.dimensions();
        let scale = 32. / w.max(h) as f32;
        let view = Rect::from_center_size(rect.center(), vec2(w as f32, h as f32) * scale);
        for y in 0..16 {
            for x in 0..16 {
                let xy = vec2(x as f32, y as f32);
                let cell = view.size() / 16.;
                let gray = mask.get_pixel((2 * x + 1) * w / 32, (2 * y + 1) * h / 32)[0];
                ui.painter().rect_filled(Rect::from_min_size(view.min + xy * cell, cell), 0., egui::Color32::from_gray(gray));
            }
        }
        ui.label(tr("Layer mask"));
    });
}
