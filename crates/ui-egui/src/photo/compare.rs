use super::{Editor, Tokens, tr, transfer::Action};
use egui::{Color32, Key, Rect, Response, Stroke, Ui, pos2};

#[derive(Default)]
pub(super) struct View {
    pub hidden: bool,
    pub selection_bounds: Option<(std::sync::Weak<Vec<u8>>, Rect)>,
    pub hold: bool,
    pub split: Option<f32>,
    tiles: std::collections::HashMap<(u32, u32), egui::TextureHandle>,
}
impl Editor {
    pub(super) fn view_keys(&mut self, ui: &Ui) {
        let free = !ui.ctx().text_edit_focused() && self.path.is_empty();
        self.view.hold = free && self.transform.is_none() && ui.input(|i| i.key_down(Key::Backslash));
        if !free || ui.ctx().current_pass_index() != 0 {
            return;
        }
        if ui.input(|i| i.key_pressed(Key::Tab) && i.modifiers.is_none()) {
            self.view.hidden = !self.view.hidden;
        }
        if self.transform.is_some() {
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.finish_transform(false);
            } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                self.finish_transform(true);
            }
        } else if !self.before && !self.view.hold && ui.input(|i| i.modifiers.command && i.key_pressed(Key::T)) {
            self.start_transform();
        }
    }
    pub(super) fn view_buttons(&mut self, ui: &mut Ui) {
        if ui.selectable_label(self.view.hidden, tr("Panels")).on_hover_text(tr("Toggle side panels · Tab")).clicked() {
            self.view.hidden = !self.view.hidden;
        }
        if self.transform.is_some() {
            return;
        }
        ui.menu_button(tr("File"), |ui| {
            for (name, action) in [
                ("Paste as layer", Action::Paste),
                ("Copy pixels", Action::Copy),
                ("Place selection in design", Action::Place),
                ("Export PNG", Action::Export),
            ] {
                if ui.add_enabled(!self.before && (action != Action::Place || self.stack.mask.is_some()), egui::Button::new(tr(name))).clicked() {
                    self.transfer = Some(action);
                    ui.close();
                }
            }
        });
        if ui.selectable_label(self.view.split.is_some(), tr("Split")).on_hover_text(tr("Drag to compare. Hold \\ to see the original.")).clicked()
            && self.path.is_empty()
        {
            self.before = false;
            self.view.split = if self.view.split.is_some() { None } else { Some(0.5) };
        }
    }
    pub(super) fn compare(&mut self, ui: &Ui, r: &Response, rect: Rect, area: Rect, scale: f32, t: Tokens) {
        let painter = ui.painter().with_clip_rect(area);
        let mut clip = area;
        let mut divider = None;
        if let Some(f) = &mut self.view.split
            && !self.view.hold
            && !self.before
        {
            let visible = rect.intersect(area);
            if visible.is_positive() {
                if r.dragged()
                    && !ui.input(|i| i.key_down(Key::Space))
                    && let Some(p) = r.interact_pointer_pos()
                {
                    *f = ((p.x - visible.left()) / visible.width()).clamp(0., 1.);
                }
                let x = visible.left() + *f * visible.width();
                clip.max.x = x;
                divider = Some((x, visible));
                if r.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
            self.preview(&painter, rect, area, scale, t.accent);
        }
        let size = self.original.image().dimensions();
        // Preserve pixel alignment after asymmetric cropping or transparent padding.
        let origin = if divider.is_some() {
            clip = clip.intersect(rect);
            self.stack.origin
        } else {
            [0, 0]
        };
        let original =
            Rect::from_min_size(rect.min - egui::vec2(origin[0] as f32, origin[1] as f32) * scale, egui::vec2(size.0 as f32, size.1 as f32) * scale);
        let left = painter.with_clip_rect(clip);
        left.rect_filled(clip, 0., t.canvas);
        std::mem::swap(&mut self.stack, &mut self.original);
        std::mem::swap(&mut self.tiles, &mut self.view.tiles);
        let dirty = std::mem::take(&mut self.dirty);
        let damage = std::mem::replace(&mut self.damage, Rect::NOTHING);
        self.preview(&left, original, clip, scale, t.accent);
        self.dirty = dirty;
        self.damage = damage;
        std::mem::swap(&mut self.tiles, &mut self.view.tiles);
        std::mem::swap(&mut self.stack, &mut self.original);
        if let Some((x, v)) = divider {
            for (width, color) in [(3., Color32::BLACK), (1., Color32::WHITE)] {
                painter.vline(x, v.y_range(), Stroke::new(width, color));
            }
            let center = pos2(x, v.center().y);
            painter.circle(center, 13., t.panel, Stroke::new(1., t.border));
            painter.text(center, egui::Align2::CENTER_CENTER, "↔", egui::FontId::proportional(15.), t.text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, photo::open};
    use egui::{Event, Modifiers, vec2};
    #[test]
    fn view_shortcuts_and_divider_do_not_paint_and_transform_drag_is_undoable() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        u.frame(vec![]);
        let key = |key, pressed, modifiers| Event::Key { key, pressed, physical_key: None, repeat: false, modifiers };
        let initial = u.app.photo.as_ref().unwrap().nav.image.unwrap();
        for pressed in [true, false] {
            u.frame(vec![key(Key::Tab, pressed, Modifiers::NONE)]);
        }
        assert!(u.app.photo.as_ref().unwrap().nav.image.unwrap().width() > initial.width());
        u.frame(vec![key(Key::Backslash, true, Modifiers::NONE)]);
        assert!(u.app.photo.as_ref().unwrap().view.hold);
        u.frame(vec![key(Key::Backslash, false, Modifiers::NONE)]);
        let e = u.app.photo.as_mut().unwrap();
        assert!(!e.view.hold);
        e.view.split = Some(0.5);
        let center = e.nav.image.unwrap().center();
        u.frame(vec![]);
        let end = center + vec2(80., 0.);
        u.drag_to(center, end);
        u.button(end, false);
        let e = u.app.photo.as_ref().unwrap();
        assert!(e.view.split.unwrap() > 0.5);
        assert!(!e.changed());
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        u.frame_with(vec![key(Key::T, true, cmd)], cmd);
        u.frame_with(vec![key(Key::T, false, cmd)], cmd);
        let e = u.app.photo.as_ref().unwrap();
        assert!(e.transform.is_some());
        let center = e.nav.image.unwrap().center();
        let end = center + vec2(80., 0.);
        u.drag_to(center, end);
        u.button(end, false);
        u.frame(vec![key(Key::Enter, true, Modifiers::NONE)]);
        let e = u.app.photo.as_mut().unwrap();
        assert!(e.transform.is_none());
        assert_eq!(e.stack.image().get_pixel(0, 0)[3], 0);
        e.history(false);
        assert_eq!(e.stack.image(), e.original.image());
    }
}
