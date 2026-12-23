//! Selection actions for the Mac design canvas. All edits use the inspector's commands.
use crate::{
    FigApp, a11y,
    colorpicker::PickerTarget,
    i18n::tr,
    icons::{self, Icon},
    photo, right, theme,
};
use egui::{Context, Rect, Ui, pos2};
use figcraft_doc::{NodeId, NodeKind};
use serde_json::json;

#[derive(Clone, Copy, Hash, Debug)]
enum Tools {
    Image(usize),
    Text,
    Shape(bool),
    Multiple,
}

fn selection(app: &FigApp, ids: &[NodeId]) -> Option<(Rect, Tools)> {
    let ds = app.session.ds().ok()?;
    if ds.text_edit.is_some() || ds.vector_edit.is_some() {
        return None;
    }
    let doc = &ds.doc;
    let mut bounds = Rect::NOTHING;
    for &id in ids {
        let n = doc.node(id)?;
        if n.locked || !n.visible {
            return None;
        }
        let b = doc.world_bounds(id)?;
        bounds = bounds.union(Rect::from_two_pos(app.to_screen(b.x0, b.y0), app.to_screen(b.x1, b.y1)));
    }
    let tools = if let &[id] = ids {
        if let Some(i) = photo::image_index(app) {
            Tools::Image(i)
        } else {
            match doc.node(id)?.kind {
                NodeKind::Text { .. } => Tools::Text,
                NodeKind::Rectangle | NodeKind::Frame | NodeKind::Polygon { .. } | NodeKind::Star { .. } => Tools::Shape(true),
                NodeKind::Ellipse { .. } | NodeKind::Vector { .. } | NodeKind::Line => Tools::Shape(false),
                _ => return None,
            }
        }
    } else {
        Tools::Multiple
    };
    Some((bounds, tools))
}

pub(crate) fn show(app: &mut FigApp, ctx: &Context, rect: Rect, pill: crate::toolbar::Kind, narrow: bool, minimized: bool) {
    if narrow || !matches!(pill, crate::toolbar::Kind::Main(_, false)) {
        return;
    }
    let mut room = rect.shrink(10.);
    room.max.y = crate::toolbar::covered_top(pill, rect) - 8.;
    if minimized {
        room.min.y += 52.;
    }
    if app.session.tool.tool != figcraft_engine::ToolId::Move
        || app.ui.crop.is_some()
        || app.photo.is_some()
        || !matches!(app.ui.right_tab, crate::RightTab::Design)
        || ctx.dragged_id().is_some()
    {
        return;
    }
    let ids = app.session.selection();
    if ids.is_empty() {
        return;
    }
    let Some((bounds, tools)) = selection(app, &ids) else { return };
    if !bounds.is_finite() || !room.intersects(bounds) {
        return;
    }
    let count = match tools {
        Tools::Shape(true) => 3.,
        Tools::Shape(false) => 2.,
        _ => 4.,
    };
    let side = 30. + 2. * f32::from(app.session.prefs.ui_density.signum());
    let width = count * (side + 2.) + 8.;
    let height = side + 10.;
    if room.width() < width || room.height() < height {
        return;
    }
    let x = (bounds.intersect(room).center().x - width / 2.).clamp(room.left(), room.right() - width);
    let above = bounds.top() - height - 18.;
    let below = bounds.bottom() + 26.;
    let y = if above >= room.top() {
        above
    } else if below + height <= room.bottom() {
        below
    } else {
        room.top()
    };
    let t = theme::Tokens::get(ctx);
    egui::Area::new(egui::Id::unique("selection-actions").with((&ids, tools))).order(egui::Order::Middle).fixed_pos(pos2(x, y)).movable(false).show(
        ctx,
        |ui| {
            egui::Frame::NONE
                .fill(theme::floating_fill(&t))
                .stroke(egui::Stroke::new(1., t.border))
                .corner_radius(theme::PANEL_RADIUS)
                .inner_margin(4)
                .shadow(egui::Shadow { offset: [0, 2], blur: 10, spread: 0, color: t.shadow })
                .show(ui, |ui| {
                    a11y::container(ui, egui::accesskit::Role::Toolbar, tr("Selection actions"));
                    ui.spacing_mut().item_spacing.x = 2.;
                    ui.horizontal(|ui| actions(app, ui, &ids, tools, side));
                });
        },
    );
}

fn actions(app: &mut FigApp, ui: &mut Ui, ids: &[NodeId], tools: Tools, side: f32) {
    let button = |ui: &mut Ui, icon, label: &str| icons::button(ui, icon, side, false, tr(label));
    match tools {
        Tools::Image(index) => {
            if button(ui, Icon::Crop, "Crop selected image").clicked() {
                app.run("image.crop", json!({"ids":ids,"index":index}));
            }
            if button(ui, Icon::Adjust, "Edit selected image").clicked() {
                photo::open(app);
            }
            if button(ui, Icon::Mask, "Remove background…").clicked() {
                photo::automatic_cutout(app);
            }
            if button(ui, Icon::Swap, "Replace image…").clicked() {
                crate::colorpicker::upload_image(app, &PickerTarget::Paint { fills: true, index, ids: ids.to_vec() });
            }
        }
        Tools::Text => {
            let font = button(ui, Icon::Text, "Font family");
            if let Some(family) = crate::typography::installed_font_picker(ui, &font, None, 240.).and_then(|f| f.picked) {
                app.set_props(ids, json!({"fontFamily":family}));
            }
            let size = button(ui, Icon::Scale, "Font size");
            numbers(app, ids, &size, "fontSize", &[8, 10, 12, 14, 16, 18, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 96, 128]);
            let weight = button(ui, Icon::Layers, "Font weight");
            numbers(app, ids, &weight, "fontWeight", &[100, 200, 300, 400, 500, 600, 700, 800, 900]);
            paint(app, ids, true, &button(ui, Icon::Fill, "Text color"));
        }
        Tools::Shape(radius) => {
            paint(app, ids, true, &button(ui, Icon::Fill, "Fill color"));
            paint(app, ids, false, &button(ui, Icon::StrokeIcon, "Stroke color"));
            if radius {
                let r = button(ui, Icon::CornerRadius, "Corner radius");
                numbers(app, ids, &r, "cornerRadius", &[0, 2, 4, 6, 8, 10, 12, 16, 20, 24, 32, 48, 64, 100, 999]);
            }
        }
        Tools::Multiple => {
            let align = button(ui, Icon::AlignLeft, "Align selection");
            right::menu_popup(&align).width(212.).show(|ui| {
                for (icon, label, cmd) in [
                    (Icon::AlignLeft, "Align left", "align.left"),
                    (Icon::AlignHCenter, "Align horizontal centers", "align.hcenter"),
                    (Icon::AlignRight, "Align right", "align.right"),
                    (Icon::AlignTop, "Align top", "align.top"),
                    (Icon::AlignVCenter, "Align vertical centers", "align.vcenter"),
                    (Icon::AlignBottom, "Align bottom", "align.bottom"),
                ] {
                    if right::menu_icon_item(ui, Some(icon), None, tr(label), "") {
                        app.run(cmd, json!({"ids":ids}));
                    }
                }
            });
            let distribute = ui
                .add_enabled_ui(ids.len() >= 3, |ui| button(ui, Icon::DistributeH, "Distribute spacing"))
                .inner
                .on_disabled_hover_text(tr("Select at least three layers"));
            right::menu_popup(&distribute).width(218.).show(|ui| {
                for (icon, label, cmd) in [
                    (Icon::DistributeH, "Distribute horizontal spacing", "distribute.horizontal"),
                    (Icon::DistributeV, "Distribute vertical spacing", "distribute.vertical"),
                ] {
                    if right::menu_icon_item(ui, Some(icon), None, tr(label), "") {
                        app.run(cmd, json!({"ids":ids}));
                    }
                }
            });
            if button(ui, Icon::Group, "Group selected layers").clicked() {
                app.run("object.group", json!({"ids":ids}));
            }
            if button(ui, Icon::AutoLayout, "Add auto layout").clicked() {
                app.run("layout.add", json!({"ids":ids}));
            }
        }
    }
}

fn numbers(app: &mut FigApp, ids: &[NodeId], anchor: &egui::Response, field: &str, values: &[i32]) {
    right::menu_popup(anchor).width(88.).show(|ui| {
        for &v in values {
            if right::menu_item(ui, &v.to_string(), "") {
                app.set_props(ids, json!({(field):v}));
            }
        }
    });
}

fn paint(app: &mut FigApp, ids: &[NodeId], fills: bool, resp: &egui::Response) {
    let Some(n) = app.session.doc().ok().and_then(|d| d.node(ids[0])) else { return };
    let list = if fills { &n.fills } else { &n.strokes };
    let index = list.iter().rposition(|p| p.visible).unwrap_or(list.len());
    if index == list.len() && (!resp.clicked() || app.run(if fills { "fill.add" } else { "stroke.add" }, json!({"ids":ids})).is_none()) {
        return;
    }
    app.picker_control(PickerTarget::Paint { fills, index, ids: ids.to_vec() }, resp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, panel_width_tests::control};
    use egui::accesskit::Role;

    #[test]
    fn image_actions_enter_crop_then_leave_the_canvas_to_its_handles() {
        let (mut u, _, _) = setup();
        let at = control(&mut u, Role::Button, "Crop selected image").unwrap();
        assert!(u.app.canvas.rect.contains(at));
        u.button(at, true);
        u.button(at, false);
        assert!(u.app.ui.crop.is_some());
        assert!(control(&mut u, Role::Button, "Crop selected image").is_none());
    }

    #[test]
    fn multiple_selection_groups_and_undo_restores_both_objects() {
        let (mut u, image, rect) = setup();
        u.app.run("select.set", json!({"ids":[image,rect]}));
        let at = control(&mut u, Role::Button, "Group selected layers").unwrap();
        u.button(at, true);
        u.button(at, false);
        let parent = |app: &FigApp, id| app.session.doc().unwrap().node(id).unwrap().parent;
        let group = parent(&u.app, image).unwrap();
        assert_eq!(parent(&u.app, rect), Some(group));
        assert!(matches!(u.app.session.doc().unwrap().node(group).unwrap().kind, NodeKind::Group));
        u.app.run("edit.undo", json!({}));
        assert_ne!(parent(&u.app, image), Some(group));
        assert_ne!(parent(&u.app, rect), Some(group));
    }

    #[test]
    fn font_size_menu_formats_the_selected_text() {
        let (mut u, _, _) = setup();
        u.app.run("text.create", json!({"text":"Sample","x":0,"y":0,"props":{"fontSize":14}}));
        let ids = u.app.session.selection();
        let size = |app: &FigApp| crate::typography::target_styles(app.session.doc().unwrap(), &ids, None)[0].font_size;
        let before = size(&u.app);
        let at = control(&mut u, Role::Button, "Font size").unwrap();
        u.button(at, true);
        u.button(at, false);
        let pick = control(&mut u, Role::MenuItem, "32").unwrap();
        u.button(pick, true);
        u.button(pick, false);
        assert!(size(&u.app) > before);
        u.app.session.undo().unwrap();
        assert_eq!(size(&u.app), before);
    }

    #[test]
    fn spacing_changes_without_zoom_and_stroke_opens_the_paint_picker() {
        let (mut u, _, rect) = setup();
        u.app.run("select.set", json!({"ids":[rect]}));
        let before = u.app.session.prefs.ui_scale;
        let gap = |u: &mut crate::layers_drag_tests::Ui, key: &str| {
            u.app.run("pref.uiDensity", json!({"density":key}));
            let a = control(u, Role::Button, "Fill color").unwrap();
            let b = control(u, Role::Button, "Stroke color").unwrap();
            a.distance(b)
        };
        let compact = gap(&mut u, "compact");
        let medium = gap(&mut u, "comfortable");
        let large = gap(&mut u, "spacious");
        assert!(compact < medium && medium < large);
        assert_eq!(u.app.session.prefs.ui_scale, before);
        let at = control(&mut u, Role::Button, "Stroke color").unwrap();
        u.button(at, true);
        u.button(at, false);
        assert!(matches!(&u.app.ui.picker,Some(PickerTarget::Paint{fills:false,ids,..}) if ids==&[rect]));
    }
}
