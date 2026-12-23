use super::{Editor, TOOLS, Tool};
use crate::{
    a11y::{self, Tip},
    i18n::{tr, trf},
    icons::{self, Icon},
    theme::{self, Tokens},
    widgets,
};
use egui::{Align, Align2, Layout, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, vec2};

impl Editor {
    pub(super) fn layer_header(&mut self, ui: &mut Ui, t: Tokens) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(tr("Layers")).font(theme::semibold(15.)));
            ui.label(egui::RichText::new(self.stack.layers.len().to_string()).color(t.text_secondary));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icons::button(ui, Icon::Plus, 28., false, tr("New layer")).clicked() && self.apply_crop() {
                    self.add(false);
                }
            });
        });
    }
    pub(super) fn layer_row(&mut self, ui: &mut Ui, i: usize) {
        let t = Tokens::get(ui.ctx());
        let l = &self.stack.layers[i];
        let active = i == self.stack.active;
        let label = if l.opacity_mask.is_some() { trf("{name} · Mask", &[("name", &l.name)]) } else { l.name.clone() };
        let hint = trf(if l.visible { "Hide {name}" } else { "Show {name}" }, &[("name", &l.name)]);
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36. + theme::density(ui) * 4.), Sense::hover());
        let (main, eye) = r.split_left_right_at_x(r.right() - 32.);
        let resp = ui.interact(main, ui.scope_id().with(("layer", i)), Sense::click_and_drag()).tip(&label);
        a11y::toggle(&resp, &label, active);
        if active || resp.hovered() {
            ui.painter().rect_filled(r, theme::CONTROL_RADIUS as f32, if active { t.selected_row } else { t.hover });
        }
        let color = if active {
            t.accent_text
        } else if l.visible {
            t.text
        } else {
            t.text_secondary
        };
        let glyph = Rect::from_center_size(r.left_center() + vec2(17., 0.), Vec2::splat(16.));
        icons::paint(
            ui.painter(),
            glyph,
            if l.opacity_mask.is_some() {
                Icon::Mask
            } else if i == 0 {
                Icon::Image
            } else {
                Icon::Layers
            },
            color,
        );
        if l.locked {
            icons::paint(ui.painter(), Rect::from_center_size(main.right_center() - vec2(10., 0.), Vec2::splat(14.)), Icon::Lock, color);
        }
        let text = widgets::elide(ui, &label, main.width() - 58.);
        ui.painter().text(
            r.left_center() + vec2(34., 0.),
            Align2::LEFT_CENTER,
            text,
            if active { theme::semibold(12.) } else { theme::regular(12.) },
            color,
        );
        if resp.clicked() || resp.drag_started() {
            self.stack.active = i;
            self.last_end = None;
        }
        if resp.double_clicked() {
            self.rename = Some((i, l.name.clone()));
        }
        if resp.drag_started() {
            self.dragging_layer = Some(i);
        }
        if let Some(from) = self.dragging_layer
            && ui.rect_contains_pointer(r)
            && from != i
        {
            let y = if from < i { r.top() } else { r.bottom() };
            ui.painter().hline(r.x_range(), y, Stroke::new(2., t.accent_text));
        }
        let visible = l.visible;
        let toggle = ui.interact(eye, ui.scope_id().with(("eye", i)), Sense::click()).tip(&hint);
        a11y::toggle(&toggle, &hint, visible);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(eye.center(), Vec2::splat(16.)),
            if visible { Icon::Eye } else { Icon::EyeOff },
            if toggle.hovered() { t.accent_text } else { t.icon_secondary },
        );
        if let Some(from) = self.dragging_layer
            && ui.rect_contains_pointer(r)
            && ui.input(|k| k.pointer.primary_released())
        {
            self.move_layer(from, i);
            self.dragging_layer = None;
        }
        if toggle.clicked() {
            self.record("Layer visibility");
            self.stack.layers[i].visible = !visible;
        }
    }
    pub(super) fn toolbar(&mut self, ui: &mut Ui, bar: Rect, t: Tokens) {
        let r = Rect::from_center_size(bar.center(), vec2(bar.width().min(495.), 48.));
        let p = ui.painter();
        p.rect_filled(r, theme::PANEL_RADIUS as f32, theme::floating_fill(&t));
        p.rect_stroke(r, theme::PANEL_RADIUS as f32, Stroke::new(1., t.border), egui::StrokeKind::Inside);
        let tools = r.shrink(8.);
        let mut strip = ui.new_child(UiBuilder::new().max_rect(tools).layout(Layout::top_down(Align::Min)));
        if self.before {
            strip.disable();
        }
        a11y::container(&strip, egui::accesskit::Role::Toolbar, tr("Image tools"));
        egui::ScrollArea::horizontal().scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(&mut strip, |ui| {
            let (line, _) = ui.allocate_exact_size(vec2(479., 32.), Sense::hover());
            let mut row = ui.new_child(UiBuilder::new().max_rect(line).layout(Layout::left_to_right(Align::Center)));
            row.spacing_mut().item_spacing = vec2(3., 0.);
            for (tool, icon, name, _) in TOOLS {
                if tool == Tool::Healing {
                    let current = TOOLS.iter().find(|x| x.0 == self.tool && x.0.retouch());
                    let button = icons::button(&mut row, current.map_or(Icon::Chevron, |x| x.1), 32., current.is_some(), tr("Retouch tools"));
                    egui::Popup::menu(&button).style(crate::right::menu_style).show(|ui| {
                        for (choice, _, name, _) in TOOLS.into_iter().filter(|x| x.0.retouch()) {
                            if ui.selectable_label(choice == self.tool, tr(name)).clicked() {
                                self.choose(choice);
                                ui.close();
                            }
                        }
                    });
                }
                if tool.retouch() || matches!(tool, Tool::Quick | Tool::Wand) {
                    continue;
                }
                if tool == Tool::Polygon {
                    let current = TOOLS.iter().find(|x| x.0 == self.tool && matches!(x.0, Tool::Polygon | Tool::Quick | Tool::Wand));
                    let button = icons::button(&mut row, current.map_or(Icon::Chevron, |x| x.1), 32., current.is_some(), tr("More selection tools"));
                    egui::Popup::menu(&button).style(crate::right::menu_style).show(|ui| {
                        for (choice, _, label, _) in TOOLS.into_iter().filter(|x| matches!(x.0, Tool::Polygon | Tool::Quick | Tool::Wand)) {
                            if ui.selectable_label(self.tool == choice, tr(label)).clicked() {
                                self.choose(choice);
                                ui.close();
                            }
                        }
                    });
                    continue;
                }
                if tool == Tool::Lasso {
                    if icons::button(&mut row, Icon::Scale, 32., false, tr("Transform")).clicked() {
                        self.start_transform();
                    }
                    row.separator();
                }
                if tool == Tool::Brush {
                    row.separator();
                }
                let active = self.tool == tool;
                let clicked = if matches!(tool, Tool::Lasso | Tool::Object) {
                    selection_button(&mut row, t, tool, active, tr(name))
                } else {
                    icons::button(&mut row, icon, 32., active, tr(name)).clicked()
                };
                if clicked {
                    self.choose(tool);
                }
            }
            row.separator();
            if icons::button(&mut row, Icon::Undo, 32., false, tr("Undo")).clicked() {
                self.history(false);
            }
            if icons::button(&mut row, Icon::Redo, 32., false, tr("Redo")).clicked() {
                self.history(true);
            }
        });
    }
    pub(super) fn discard_dialog(&mut self, ui: &Ui, t: Tokens) -> bool {
        let frame = egui::Frame::NONE
            .fill(t.panel)
            .inner_margin(20)
            .corner_radius(theme::PANEL_RADIUS)
            .stroke(Stroke::new(1., t.border))
            .shadow(egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: t.shadow });
        let mut discard = false;
        let modal = egui::Modal::new(egui::Id::unique("photo-discard")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((ui.ctx().content_rect().width() - 64.).clamp(220., 340.));
            ui.spacing_mut().item_spacing = vec2(10., 10.);
            ui.label(egui::RichText::new(tr("Discard image edits?")).font(theme::semibold(16.)));
            ui.label(egui::RichText::new(tr("Changes made since you opened Edit will be lost.")).font(theme::regular(12.)).color(t.text_secondary));
            ui.add_space(6.);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
                    if widgets::button(ui, tr("Keep editing"), true, true).clicked() {
                        self.confirming = false;
                    }
                    let ink = theme::text_ink(t.danger, t.panel);
                    discard = ui
                        .add(
                            egui::Button::new(egui::RichText::new(tr("Discard changes")).color(ink))
                                .fill(t.panel)
                                .stroke(Stroke::new(1., t.border_strong))
                                .min_size(vec2(116., 24.)),
                        )
                        .clicked();
                });
            });
        });
        if modal.should_close() {
            self.confirming = false;
        }
        discard
    }
}

// Original line drawings in a 20-point square. Keep the loop and the marquee distinct at 1×.
fn selection_button(ui: &mut Ui, t: Tokens, tool: Tool, active: bool, name: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.), Sense::click());
    let resp = resp.tip(name);
    a11y::toggle(&resp, name, active);
    let p = ui.painter();
    if active || resp.hovered() {
        p.rect_filled(r, theme::CONTROL_RADIUS as f32, if active { t.selected_row } else { t.hover });
    }
    let c = if active { t.accent_text } else { t.icon };
    let stroke = Stroke::new(1.45, c);
    let pt = |x: f32, y: f32| r.center() + vec2(x - 10., y - 10.);
    if tool == Tool::Lasso {
        let points = (0..36)
            .map(|i| {
                let (s, k) = (i as f32 * std::f32::consts::TAU / 36.).sin_cos();
                pt(10. + 7.7 * k, 8. + 5.7 * s - 1.6 * k)
            })
            .collect();
        p.add(egui::Shape::closed_line(points, stroke));
        p.circle_stroke(pt(6., 14.), 2., stroke);
        p.add(egui::Shape::line(vec![pt(7., 15.), pt(9., 17.), pt(12., 18.), pt(14., 17.)], stroke));
    } else {
        for i in [2., 7., 12.] {
            p.line_segment([pt(i, 2.), pt(i + 3., 2.)], stroke);
            p.line_segment([pt(2., i), pt(2., i + 3.)], stroke);
        }
        for i in [2., 7.] {
            p.line_segment([pt(i, 15.), pt(i + 2., 15.)], stroke);
            p.line_segment([pt(15., i), pt(15., i + 2.)], stroke);
        }
        p.add(egui::Shape::closed_line(vec![pt(8., 8.), pt(17., 12.), pt(13., 13.), pt(12., 17.)], stroke));
        p.line_segment([pt(13., 13.), pt(18., 18.)], stroke);
    }
    resp.clicked()
}
