//! Mac resource browser. All four categories share the existing Assets query.
use super::{Arc, Color32, Document, FigApp, HashSet, Id, NodeKind, Rect, Sense, Tokens, Ui, json, pos2, regular, semibold, tr, vec2};
use base64::Engine as _;
use figcraft_color::{ImageFilters, PaintKind};

#[derive(Clone, Copy, Default, PartialEq)]
enum Category {
    #[default]
    Assets,
    Icons,
    Images,
    Fonts,
}

pub(super) fn browse(app: &mut FigApp, ui: &mut Ui, q: &str) -> bool {
    let id = Id::unique("resources_category");
    let mut tab = ui.data(|d| d.get_temp::<Category>(id)).unwrap_or_default();
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(2., 4.);
            ui.spacing_mut().button_padding = vec2(5., 5.);
            for (choice, label) in
                [(Category::Assets, tr("Assets")), (Category::Icons, tr("Icons")), (Category::Images, tr("Images")), (Category::Fonts, tr("Fonts"))]
            {
                ui.selectable_value(&mut tab, choice, label);
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(id, tab));
    match tab {
        Category::Assets => return false,
        Category::Icons => crate::icons_panel::browse(app, ui, Some(q)),
        Category::Fonts => fonts(app, ui, q),
        Category::Images => images(app, ui, q),
    }
    true
}

fn fonts(app: &mut FigApp, ui: &mut Ui, q: &str) {
    let t = Tokens::get(ui.ctx());
    let Ok(ds) = app.session.ds() else { return };
    let (x, y) = (ds.view.cx, ds.view.cy);
    let ids = app.session.selection();
    let apply = !ids.is_empty() && ids.iter().all(|id| ds.doc.node(*id).is_some_and(|n| matches!(n.kind, NodeKind::Text(_))));
    crate::widgets::note(ui, if apply { tr("Apply to selected text") } else { tr("Insert a text sample") }, t.text_secondary);
    let mut names = figcraft_text::installed_families();
    names.retain(|f| f.to_lowercase().contains(q));
    if names.is_empty() {
        crate::widgets::note(ui, tr("No matching installed fonts."), t.text_secondary);
        return;
    }
    let mut budget = 5;
    egui::ScrollArea::vertical().id_salt(("resource-fonts", q)).show_rows(ui, 36., names.len(), |ui, range| {
        for family in &names[range] {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click());
            crate::a11y::button(&r, family);
            if r.hovered() || r.has_focus() {
                ui.painter().rect_filled(rect.shrink2(vec2(8., 1.)), 6., t.selected_row);
            }
            let left = rect.left_center() + vec2(16., 0.);
            let width = (rect.width() - 32.).max(0.);
            if let Some(texture) = crate::font_preview::family(ui.ctx(), family, 15., &mut budget) {
                crate::font_preview::paint(ui.painter(), &texture, left, width, 32., t.text);
            } else {
                ui.painter().text(left, egui::Align2::LEFT_CENTER, crate::widgets::elide_font(ui, family, width, regular(13.)), regular(13.), t.text);
            }
            if r.on_hover_text(family).clicked() {
                if apply {
                    app.run("text.style", json!({"ids":ids,"fontFamily":family}));
                } else {
                    app.run("text.create", json!({"text":family,"x":x,"y":y,"props":{"fontSize":32,"fontFamily":family}}));
                }
            }
        }
    });
}

#[derive(Clone)]
struct Entry {
    key: String,
    name: String,
}

// Only rendered fills are reusable. Never surface hidden pixel sources, masks or undo assets.
fn catalog(doc: &Document, q: &str) -> Vec<Entry> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for n in doc.nodes() {
        for paint in n.fills.iter().filter(|p| p.visible) {
            let PaintKind::Image(img) = &paint.kind else { continue };
            if !q.is_empty() && !n.name.to_lowercase().contains(q) && !img.alt.to_lowercase().contains(q) {
                continue;
            }
            if !seen.insert(&img.image) {
                continue;
            }
            let Some(data) = doc.images.get(&img.image) else { continue };
            if data.bytes_available() && !figcraft_render::images::is_video(&img.image, Some(data)) {
                found.push(Entry { key: img.image.clone(), name: n.name.clone() });
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.key.cmp(&b.key)));
    found
}

fn images(app: &mut FigApp, ui: &mut Ui, q: &str) {
    let t = Tokens::get(ui.ctx());
    let Ok(ds) = app.session.ds() else { return };
    let (x, y) = (ds.view.cx, ds.view.cy);
    let doc = ds.doc.clone();
    let key = (ds.uid, ds.revision, q.to_owned());
    let id = Id::unique("resource-images");
    type ListingKey = (u64, u64, String);
    let entries = match ui.data(|d| d.get_temp::<(ListingKey, Arc<Vec<Entry>>)>(id)) {
        Some((k, v)) if k == key => v,
        _ => {
            let list = Arc::new(catalog(&doc, q));
            ui.data_mut(|d| d.insert_temp(id, (key, list.clone())));
            list
        }
    };
    if entries.is_empty() {
        crate::widgets::note(ui, tr("No matching image fills in this document."), t.text_secondary);
        return;
    }
    crate::widgets::note(ui, tr("Insert a copy of the source image"), t.text_secondary);
    let mut budget = 3;
    let uid = ds.uid;
    egui::ScrollArea::vertical().id_salt(("resource-images-list", q)).show_rows(ui, 60., entries.len(), |ui, range| {
        for entry in &entries[range] {
            let Some(data) = doc.images.get(&entry.key) else { continue };
            let (row, r) = ui.allocate_exact_size(vec2(ui.available_width(), 60.), Sense::click());
            crate::a11y::button(&r, &entry.name);
            if r.hovered() || r.has_focus() {
                ui.painter().rect_filled(row.shrink2(vec2(8., 1.)), 6., t.selected_row);
            }
            let thumb = Rect::from_center_size(row.left_center() + vec2(40., 0.), vec2(48., 48.));
            crate::widgets::checker(ui.painter(), thumb, 6.);
            let id = Id::unique(("resource-thumb", uid, &entry.key, doc.color_profile));
            let mut tex = ui.data(|d| d.get_temp::<Option<egui::TextureHandle>>(id));
            if tex.is_none() {
                if budget > 0 {
                    budget -= 1;
                    tex = Some(figcraft_render::images::shown(&entry.key, Some(data), &ImageFilters::default(), doc.color_profile, 96.).map(|pix| {
                        ui.ctx().load_texture("resource", crate::render_worker::screen_image(&pix, doc.color_profile), egui::TextureOptions::LINEAR)
                    }));
                    ui.data_mut(|d| d.insert_temp(id, tex.clone().flatten()));
                } else {
                    ui.ctx().request_repaint();
                }
            }
            if let Some(texture) = tex.flatten() {
                let size = texture.size_vec2();
                ui.painter().image(
                    texture.id(),
                    Rect::from_center_size(thumb.center(), size * (48. / size.x.max(size.y).max(1.))),
                    Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                    Color32::WHITE,
                );
            }
            let at = row.left_center() + vec2(76., 0.);
            let name = crate::widgets::elide_font(ui, &entry.name, (row.width() - 92.).max(0.), semibold(12.));
            ui.painter().text(at - vec2(0., 9.), egui::Align2::LEFT_CENTER, name, semibold(12.), t.text);
            ui.painter().text(
                at + vec2(0., 9.),
                egui::Align2::LEFT_CENTER,
                format!("{} × {}", data.width, data.height),
                regular(11.),
                t.text_secondary,
            );
            if r.on_hover_text(&entry.name).clicked() {
                if let Some(raw) = data.bytes() {
                    let width = f64::from(data.width).min(480.);
                    let height = width * f64::from(data.height) / f64::from(data.width.max(1));
                    let mut params = json!({"name":entry.name,"x":x-width/2.,"y":y-height/2.,"width":width});
                    params["data"] = base64::engine::general_purpose::STANDARD.encode(raw.as_slice()).into();
                    app.run("image.place", params);
                } else {
                    app.toast(tr("Image unavailable"));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        crop_image_tests::setup,
        live_tests::{flat, text_center},
    };
    #[test]
    fn resources_insert_an_independent_image_and_do_not_list_the_duplicate_twice() {
        let (mut u, original, _) = setup();
        u.app.session.doc_mut().unwrap().get_mut(original).unwrap().name = "Summer coast".into();
        u.app.ui.left_tab = crate::LeftTab::Assets;
        u.frame(vec![]);
        let at = text_center(&flat(&u.frame_output(vec![]).shapes), "Images");
        u.button(at, true);
        u.button(at, false);
        u.frame(vec![]);
        let row = text_center(&flat(&u.frame_output(vec![]).shapes), "Summer coast");
        u.button(row, true);
        u.button(row, false);
        assert_ne!(u.app.session.selection(), vec![original]);
        let doc = u.app.session.doc().unwrap();
        assert_eq!(catalog(doc, "coast").len(), 1);
        assert!(catalog(doc, "forest").is_empty());
        assert_eq!(doc.node(u.app.session.selection()[0]).unwrap().fills, doc.node(original).unwrap().fills);
    }
}
