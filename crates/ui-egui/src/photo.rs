//! A modal pixel workspace. Only Done mutates the document, through image.replace.
mod adjustments;
mod advanced;
mod checkpoint;
mod compare;
mod controls;
mod crop;
mod navigation;
mod pixels;
mod preview;
mod repair;
mod retouch;
mod selections;
mod transfer;
mod transform;
mod workspace;
use crate::{
    FigApp,
    i18n::tr,
    icons::{self, Icon},
    theme::Tokens,
};
use base64::Engine as _;
use egui::{Color32, Key, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};
use figcraft_render::images;
use image::RgbaImage;
use pixels::{Ink, Stack};
use serde_json::json;
use std::sync::Arc;

#[derive(PartialEq)]
struct Target {
    file: u64,
    node: figcraft_doc::NodeId,
    index: usize,
    hash: String,
    saved: Option<Box<figcraft_color::PixelLayers>>,
}

fn target(app: &FigApp) -> Option<Target> {
    let ids = app.session.selection();
    let &[node] = ids.as_slice() else { return None };
    let doc = app.session.doc().ok()?;
    let n = doc.node(node)?;
    if n.locked || app.session.active_read_only().is_some() {
        return None;
    }
    let (index, paint) = n.fills.iter().enumerate().rev().find_map(|(i, f)| match &f.kind {
        figcraft_color::PaintKind::Image(img) if f.visible => Some((i, img)),
        _ => None,
    })?;
    let hash = &paint.image;
    let data = doc.images.get(hash)?;
    if !data.bytes_available() || images::is_video(hash, Some(data)) {
        return None;
    }
    Some(Target {
        file: app.session.ds().ok()?.uid,
        node,
        index,
        hash: hash.clone(),
        saved: paint.pixel_layers.clone().filter(|s| s.composite == *hash),
    })
}
pub(super) fn available(app: &FigApp) -> bool {
    target(app).is_some()
}
pub(super) fn image_index(app: &FigApp) -> Option<usize> {
    Some(target(app)?.index)
}

pub(super) fn isolate(app: &mut FigApp) {
    open(app);
    if let Some(editor) = app.photo.as_mut().filter(|editor| !editor.backup.offered()) {
        editor.tool = Tool::Object;
        editor.isolating = true;
        editor.message = tr("Click the subject or drag around it to hide the background on this layer.").into();
    }
}

pub(super) fn automatic_cutout(app: &mut FigApp) {
    isolate(app);
    if let Some(editor) = app.photo.as_mut().filter(|editor| !editor.backup.offered()) {
        editor.start_repair(repair::Task::Cutout);
    }
}
pub(super) fn open(app: &mut FigApp) {
    let Some(t) = target(app) else { return };
    let Some(bytes) = app.session.doc().ok().and_then(|d| d.images.get(&t.hash)?.bytes()) else {
        app.toast(tr("Image unavailable"));
        return;
    };
    if images::dimensions(&bytes).is_some_and(|(w, h)| u64::from(w) * u64::from(h) > 24_000_000 || w.max(h) > 16384) {
        app.toast(tr("Edit supports images up to 24 MP and 16384 pixels per side."));
        return;
    }
    if !figcraft_doc::ImageData::is_still_png_or_jpeg(&bytes) && images::decode_frames(&bytes).is_some() {
        app.toast(tr("Edit supports still images only."));
        return;
    }
    if let Some(saved) = &t.saved {
        let stack = images::dimensions(&bytes).and_then(|size| Stack::restore(app.session.doc().ok()?, saved, size));
        let Some(stack) = stack else {
            app.toast(tr("The saved image layers could not be opened. The document is unchanged."));
            return;
        };
        app.photo = Some(Editor::new(t, stack).attach(app));
        return;
    }
    let Some(pm) = images::decode(&bytes) else {
        app.toast(tr("Cannot decode image"));
        return;
    };
    if u64::from(pm.width()) * u64::from(pm.height()) > 24_000_000 {
        app.toast(tr("Edit supports images up to 24 MP and 16384 pixels per side."));
        return;
    }
    let img = RgbaImage::from_fn(pm.width(), pm.height(), |x, y| {
        let p = pm.pixels()[(y * pm.width() + x) as usize].demultiply();
        image::Rgba([p.red(), p.green(), p.blue(), p.alpha()])
    });
    app.photo = Some(Editor::new(t, Stack::new(img)).attach(app));
}

fn png(bytes: &[u8], w: u32, h: u32, kind: image::ExtendedColorType) -> Option<String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(bytes, w, h, kind).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(out))
}

impl Stack {
    fn halo(&self) -> f32 {
        use figcraft_engine::cmd::image::layers::adjust::halo;
        (halo(self.adjustments) + halo(self.layers[self.active].corrections)) as f32
    }
    fn encoded(&self) -> Option<serde_json::Value> {
        let (w, h) = self.image().dimensions();
        let mut layers = Vec::new();
        for l in &self.layers {
            let data = png(&l.pixels, w, h, image::ExtendedColorType::Rgba8)?;
            let mut v = json!({"visible":l.visible,"name":l.name,"opacity":l.opacity,"blend":l.blend,"locked":l.locked,"corrections":l.corrections});
            v["data"] = data.into();
            for (key, m) in [("mask", &l.opacity_mask), ("correctionMask", &l.correction_mask)] {
                if let Some(m) = m {
                    v[key] = png(m, w, h, image::ExtendedColorType::L8)?.into();
                }
            }
            layers.push(v);
        }
        let mut v = json!({"active":self.active,"adjustments":self.adjustments,"origin":self.origin,"size":[w,h]});
        v["layers"] = layers.into();
        Some(v)
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Crop,
    Move,
    Lasso,
    Polygon,
    Wand,
    Quick,
    Object,
    Brush,
    Eraser,
    Heal,
    Healing,
    Patch,
    Dodge,
    Burn,
    Blur,
    Sharpen,
    Clone,
}
const TOOLS: [(Tool, Icon, &str, &str); 17] = [
    (Tool::Move, Icon::Move, "Move", "Drag the active layer"),
    (Tool::Crop, Icon::Crop, "Crop", "Drag edges inward to trim or outward to add transparent space."),
    (Tool::Lasso, Icon::Lasso, "Lasso", "Trace an outline. Backspace clears the selection."),
    (Tool::Polygon, Icon::Polygon, "Polygonal lasso", "Click corners. Close at the first point or press Return. Delete removes a point."),
    (Tool::Wand, Icon::SelectColor, "Color selection", "Click a color on the active layer."),
    (Tool::Quick, Icon::PenNib, "Selection brush", "Paint inside an object and release to follow its edges."),
    (Tool::Object, Icon::Actions, "Object selection", "Click an object or drag a box around it"),
    (Tool::Brush, Icon::Pencil, "Brush", "Paint on the active layer"),
    (Tool::Eraser, Icon::Eraser, "Eraser", "Erase to transparency"),
    (Tool::Heal, Icon::Effects, "Spot healing", "Click a blemish to repair it from nearby pixels"),
    (Tool::Healing, Icon::Effects, "Healing brush", "Option-click a source on the active layer and paint. Release to blend the texture."),
    (Tool::Patch, Icon::Lasso, "Patch", "Make a selection, then drag from inside it to a clean area on this layer."),
    (Tool::Dodge, Icon::Sun, "Dodge", "Paint to lighten midtones."),
    (Tool::Burn, Icon::Moon, "Burn", "Paint to darken midtones."),
    (Tool::Blur, Icon::Adjust, "Blur brush", "Paint to soften detail."),
    (Tool::Sharpen, Icon::Scale, "Sharpen brush", "Paint to enhance local detail."),
    (Tool::Clone, Icon::Stamp, "Clone stamp", "Option-click a source, then paint"),
];

pub(super) struct Editor {
    target: Target,
    original_size: (u32, u32),
    job: Option<repair::Job>,
    retouch: retouch::Settings,
    crop: Option<Rect>,
    grip: Option<(Rect, Pos2, [i8; 2])>,
    stack: Stack,
    undo: Vec<(Stack, &'static str)>,
    redo: Vec<(Stack, &'static str)>,
    original: Stack,
    before: bool,
    view: compare::View,
    transform: Option<transform::Transform>,
    transfer: Option<transfer::Action>,
    nav: navigation::Navigation,
    rename: Option<(usize, String)>,
    dragging_layer: Option<usize>,
    selection: selections::Settings,
    advanced: advanced::Panel,
    backup: checkpoint::Backup,
    gpu: preview::Cache,
    moving_correction: Option<Arc<image::GrayImage>>,
    adjustment_drag: bool,
    opacity_drag: bool,
    stroke: pixels::StrokeSettings,
    last_end: Option<Pos2>,
    tool: Tool,
    radius: f32,
    color: Color32,
    path: Vec<Pos2>,
    sample: Option<Pos2>,
    source: Option<Arc<RgbaImage>>,
    tiles: std::collections::HashMap<(u32, u32), egui::TextureHandle>,
    damage: Rect,
    dirty: bool,
    confirming: bool,
    truncated: bool,
    keep_layers: bool,
    moving_mask: Option<Arc<image::GrayImage>>,
    zoom: f32,
    pan: Vec2,
    message: String,
    isolating: bool,
}

/// Resolve the temporary image before the regular document-close flow.
pub(super) fn hold_close(app: &mut FigApp, ctx: &egui::Context) -> bool {
    if let Some(editor) = app.photo.as_mut() {
        if editor.changed() {
            editor.confirming = true;
            ctx.request_repaint();
            return true;
        }
        if !editor.backup.offered() {
            editor.backup.clear();
        }
        app.photo = None;
    }
    false
}

pub(super) fn show(app: &mut FigApp, ui: &mut Ui) {
    app.poll_dialog(ui.ctx());
    let Some(mut e) = app.photo.take() else { return };
    if e.recovery(ui) {
        app.photo = Some(e);
        return;
    }
    let t = Tokens::get(ui.ctx());
    let mut done = false;
    let mut cancel = false;
    crate::framework::return_window_escape(ui.ctx());
    let busy = e.job.is_some();
    if busy {
        ui.disable();
    }
    let transforming = e.transform.is_some();
    if !busy && !e.confirming {
        e.view_keys(ui);
    }
    if !busy && !transforming && !e.confirming && !e.before && !e.view.hold && e.transform.is_none() {
        e.keys(ui);
    }
    e.header(ui, t);
    let narrow = ui.available_width() < 820.;
    if !e.view.hidden {
        let panel = egui::Frame::NONE.fill(t.panel).inner_margin(12);
        egui::Panel::left("photo-layers").exact_size(232.).resizable(false).frame(panel).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6., 8.);
            let height = ui.available_height();
            if narrow {
                (done, cancel) = e.actions(ui);
            }
            egui::ScrollArea::vertical().id_salt("photo-left").show(ui, |ui| {
                ui.add_enabled_ui(!e.before, |ui| {
                    ui.add_enabled_ui(e.transform.is_none(), |ui| {
                        e.layer_header(ui, t);
                        e.layers(ui, height);
                        e.layer_options(ui);
                        ui.separator();
                        e.history_panel(ui, height);
                    });
                    if narrow {
                        ui.separator();
                        e.options(ui, t);
                    }
                });
            });
        });
        if !narrow {
            egui::Panel::right("photo-properties").exact_size(232.).resizable(false).frame(panel).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6., 10.);
                egui::Panel::bottom("photo-apply").exact_size(48.).resizable(false).frame(egui::Frame::NONE).show(ui, |ui| {
                    ui.painter().hline(ui.max_rect().x_range(), ui.max_rect().top(), Stroke::new(1., t.border));
                    ui.add_space(12.);
                    (done, cancel) = e.actions(ui);
                });
                egui::ScrollArea::vertical().id_salt("photo-right").show(ui, |ui| {
                    ui.add_enabled_ui(!e.before, |ui| e.options(ui, t));
                });
            });
        }
    }
    egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(t.canvas)).show(ui, |ui| {
        let area = ui.available_rect_before_wrap();
        let (work, bar) = area.split_top_bottom_at_y(area.bottom() - 72.);
        if busy {
            if let Some(rect) = e.nav.image {
                let p = ui.painter().with_clip_rect(work);
                e.preview(&p, rect, work, rect.width() / e.stack.image().width() as f32, t.accent);
            }
        } else {
            e.canvas(ui, work, t);
        }
        ui.add_enabled_ui(e.transform.is_none(), |ui| e.toolbar(ui, bar, t));
    });
    if e.job.is_some() {
        if !e.progress(ui) {
            ui.ctx().request_repaint();
        }
        app.photo = Some(e);
        return;
    }
    if !e.confirming && !e.before && !e.view.hold && e.transform.is_none() {
        e.transfers(app, ui);
    }
    if done && e.transform.is_some() {
        e.finish_transform(true);
    }
    if cancel && e.changed() {
        e.confirming = true;
        cancel = false;
    }
    if e.confirming {
        done = false;
        cancel = e.discard_dialog(ui, t);
    }
    if cancel {
        e.backup.clear();
        ui.ctx().request_repaint();
        return;
    }
    if done && e.apply_crop() {
        if target(app).as_ref() != Some(&e.target) {
            e.message = tr("The original selection changed. Cannot replace this image.").into();
        } else if !e.changed() || e.apply(app) {
            e.backup.clear();
            ui.ctx().request_repaint();
            return;
        } else {
            e.message = tr("Could not apply the image. Your edits are still open.").into();
        }
    }
    app.photo = Some(e);
}

impl Editor {
    fn new(target: Target, stack: Stack) -> Self {
        Self {
            target,
            original_size: stack.image().dimensions(),
            job: None,
            retouch: Default::default(),
            crop: None,
            grip: None,
            original: stack.clone(),
            before: false,
            view: Default::default(),
            transform: None,
            transfer: None,
            nav: Default::default(),
            rename: None,
            dragging_layer: None,
            selection: Default::default(),
            advanced: Default::default(),
            backup: Default::default(),
            gpu: Default::default(),
            moving_correction: None,
            adjustment_drag: false,
            opacity_drag: false,
            stroke: Default::default(),
            last_end: None,
            stack,
            undo: vec![],
            redo: vec![],
            tool: Tool::Brush,
            radius: 12.,
            color: Color32::BLACK,
            path: vec![],
            sample: None,
            source: None,
            tiles: Default::default(),
            damage: Rect::NOTHING,
            dirty: true,
            confirming: false,
            truncated: false,
            keep_layers: true,
            moving_mask: None,
            zoom: 1.,
            pan: Vec2::ZERO,
            message: String::new(),
            isolating: false,
        }
    }
    fn options(&mut self, ui: &mut Ui, t: Tokens) {
        if self.transform.is_some() {
            self.transform_options(ui);
            return;
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        self.backup_status(ui);
        self.repair_options(ui);
        self.selection_options(ui);
        let selection = self.stack.mask.is_some();
        let masked = self.stack.layers[self.stack.active].opacity_mask.is_some();
        if (selection || masked) && self.tool != Tool::Crop {
            ui.strong(tr("Selection and mask"));
            let label = if masked { tr("Remove layer mask") } else { tr("Mask from selection") };
            if ui
                .button(label)
                .on_hover_text(if masked { tr("Reveal the original pixels") } else { tr("Hide pixels outside the selection without deleting them") })
                .clicked()
            {
                self.toggle_mask();
            }
        }
        if selection && self.tool != Tool::Crop {
            if ui.button(tr("Copy to new layer")).clicked() {
                self.add(true);
            }
            if ui
                .button(tr("Clear outside selection"))
                .on_hover_text(tr("Keep the selection and clear everything outside it on this layer"))
                .clicked()
            {
                self.remove_background();
            }
            if ui.button(tr("Clear pixels")).clicked() {
                self.delete();
            }
            if ui.button(tr("Deselect")).clicked() {
                self.deselect();
            }
            ui.separator();
        }
        for (tool, _, name, hint) in TOOLS {
            if self.tool == tool {
                let key = match tool {
                    Tool::Crop => "C",
                    Tool::Move => "V",
                    Tool::Lasso => "L",
                    Tool::Polygon => "P",
                    Tool::Wand => "A",
                    Tool::Quick => "Q",
                    Tool::Object => "W",
                    Tool::Brush => "B",
                    Tool::Eraser => "E",
                    Tool::Heal => "J",
                    Tool::Healing => "H",
                    Tool::Patch => "K",
                    Tool::Dodge => "D",
                    Tool::Burn => "R",
                    Tool::Blur => "U",
                    Tool::Sharpen => "Y",
                    Tool::Clone => "S",
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tr(name)).font(crate::theme::semibold(13.)));
                    ui.label(egui::RichText::new(key).color(t.text_secondary).background_color(t.field));
                });
                ui.label(egui::RichText::new(tr(hint)).color(t.text_secondary));
            }
        }
        if self.tool.local() || matches!(self.tool, Tool::Brush | Tool::Eraser | Tool::Clone | Tool::Heal | Tool::Healing) {
            self.brush_options(ui);
            if self.tool.local() {
                ui.add(egui::Slider::new(&mut self.retouch.strength, 1.0..=100.).suffix("%").text(tr("Strength")));
            }
        }
        if self.tool == Tool::Brush {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgba(&mut self.color);
                ui.label(tr("Color"));
            });
        }
        ui.separator();
        if self.tool == Tool::Crop {
            self.crop_controls(ui);
        }

        ui.checkbox(&mut self.keep_layers, tr("Keep editable layers"));
        if !self.keep_layers && self.has_layers() {
            ui.label(tr("Done merges visible layers and applies adjustments permanently."));
        }
        ui.separator();
        self.adjustments(ui);
    }
    fn apply(&self, app: &mut FigApp) -> bool {
        let (w, h) = self.stack.image().dimensions();
        let mut params = json!({"ids":[self.target.node.0],"index":self.target.index});
        if self.stack.origin != [0, 0] || (w, h) != self.original_size {
            params["cropOrigin"] = json!(self.stack.origin);
        }
        if self.keep_layers && self.has_layers() {
            let Some(stack) = self.stack.encoded() else {
                return false;
            };
            params["pixelLayers"] = stack;
        } else {
            let Some(data) = png(&self.stack.composite(), w, h, image::ExtendedColorType::Rgba8) else {
                return false;
            };
            params["data"] = data.into();
        }
        app.run("image.replace", params).is_some()
    }
    fn has_layers(&self) -> bool {
        self.stack.adjustments != Default::default()
            || self.stack.layers.len() > 1
            || self.stack.layers.iter().any(|l| {
                !l.visible
                    || l.corrections != Default::default()
                    || l.opacity_mask.is_some()
                    || l.locked
                    || l.opacity != 255
                    || l.blend != figcraft_color::BlendMode::Normal
                    || l.name != tr("Image")
            })
    }
    fn locked(&mut self) -> bool {
        if self.stack.layers[self.stack.active].locked {
            self.message = tr("Unlock this layer to edit it.").into();
            true
        } else {
            false
        }
    }
    fn toggle_mask(&mut self) {
        if self.locked() {
            return;
        }
        let index = self.stack.active;
        if self.stack.layers[index].opacity_mask.is_some() {
            self.record("Remove layer mask");
            self.stack.layers[index].opacity_mask = None;
        } else if let Some(mask) = self.stack.mask.clone() {
            let (w, h) = self.stack.image().dimensions();
            self.record("Mask from selection");
            self.stack.mask = None;
            self.stack.layers[index].opacity_mask = image::GrayImage::from_raw(w, h, (*mask).clone()).map(Arc::new);
        }
    }
    // After pruning, the oldest reachable snapshot is no longer the original.
    fn changed(&self) -> bool {
        self.transform.is_some()
            || self.crop.is_some()
            || self.truncated
            || !self.undo.is_empty()
            || (!self.keep_layers && self.target.saved.is_some())
    }

    fn checkpoint(&mut self) {
        let label = TOOLS.iter().find(|t| t.0 == self.tool).map_or("Edit", |t| t.2);
        self.record(label);
    }
    fn record(&mut self, label: &'static str) {
        self.message.clear();
        self.redo.clear();
        self.backup.changed();
        self.undo.push((self.stack.clone(), label));
        self.prune();
        self.dirty = true;
    }
    fn history(&mut self, redo: bool) {
        if self.crop.take().is_some() {
            self.grip = None;
            return;
        }
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some((s, label)) = from.pop() {
            if s.image().dimensions() != self.stack.image().dimensions() {
                self.sample = None;
                self.pan = Vec2::ZERO;
            }
            to.push((std::mem::replace(&mut self.stack, s), label));
            if self.changed() {
                self.backup.changed();
            } else {
                self.backup.clear();
            }
            self.rename = None;
            self.last_end = None;
            self.dirty = true;
            self.path.clear();
            self.source = None;
        }
    }
    fn add(&mut self, copy: bool) {
        if !figcraft_engine::cmd::image::layers::valid_stack(self.stack.image().dimensions(), self.stack.layers.len() + 1, self.stack.active) {
            self.message = tr("Layer memory limit reached").into();
            return;
        }
        self.record("New layer");
        self.last_end = None;
        self.stack.add(copy);
        self.tool = if copy { Tool::Move } else { Tool::Brush };
    }
    fn delete(&mut self) {
        if self.locked() {
            return;
        }
        if self.stack.mask.is_some() && self.stack.layers[self.stack.active].visible {
            self.record("Clear pixels");
            self.stack.clear();
        }
    }
    fn remove_background(&mut self) {
        if self.locked() {
            return;
        }
        if !self.stack.layers[self.stack.active].visible {
            self.message = tr("Show the active layer first.").into();
            return;
        }
        if self.stack.mask.is_some() {
            self.record("Remove background");
            if let Some(mask) = &mut self.stack.mask {
                for a in Arc::make_mut(mask) {
                    *a = 255 - *a;
                }
            }
            self.stack.clear();
        }
    }
    fn deselect(&mut self) {
        self.stack.mask = None;
        self.dirty = true;
    }
    fn keys(&mut self, ui: &Ui) {
        if ui.ctx().text_edit_focused() || !self.path.is_empty() || ui.ctx().current_pass_index() != 0 {
            return;
        }
        if self.advanced.pick && ui.input(|i| i.key_pressed(Key::Escape)) {
            self.advanced.pick = false;
            return;
        }
        if self.selection_keys(ui) {
            return;
        }
        if ui.input(|i| i.key_pressed(Key::OpenBracket)) {
            self.radius = (self.radius / 1.2).floor().max(1.);
        }
        if ui.input(|i| i.key_pressed(Key::CloseBracket)) {
            self.radius = (self.radius * 1.2).ceil().min(256.);
        }
        if let Some(tool) = ui.input(|i| {
            if i.modifiers.any() {
                return None;
            }
            [
                (Key::C, Tool::Crop),
                (Key::V, Tool::Move),
                (Key::L, Tool::Lasso),
                (Key::P, Tool::Polygon),
                (Key::A, Tool::Wand),
                (Key::Q, Tool::Quick),
                (Key::W, Tool::Object),
                (Key::B, Tool::Brush),
                (Key::E, Tool::Eraser),
                (Key::J, Tool::Heal),
                (Key::H, Tool::Healing),
                (Key::K, Tool::Patch),
                (Key::D, Tool::Dodge),
                (Key::R, Tool::Burn),
                (Key::U, Tool::Blur),
                (Key::Y, Tool::Sharpen),
                (Key::S, Tool::Clone),
            ]
            .into_iter()
            .find(|(k, _)| i.key_pressed(*k))
            .map(|(_, tool)| tool)
        }) {
            self.choose(tool);
        }
        let (del, esc, copy, undo, shift) = ui.input(|i| {
            let cmd = i.modifiers.command;
            (
                i.key_pressed(Key::Backspace) || i.key_pressed(Key::Delete),
                i.key_pressed(Key::Escape) || cmd && i.key_pressed(Key::D),
                cmd && i.key_pressed(Key::J),
                cmd && i.key_pressed(Key::Z),
                i.modifiers.shift,
            )
        });
        if self.tool == Tool::Crop && ui.input(|i| i.key_pressed(Key::Enter)) && !ui.ctx().memory(|m| m.focused().is_some()) {
            self.apply_crop();
        } else if esc && self.tool == Tool::Crop {
            self.reset_crop();
        } else if del {
            self.delete()
        } else if esc {
            self.deselect()
        } else if copy && self.stack.mask.is_some() {
            self.add(true)
        } else if undo {
            self.history(shift)
        }
    }
    fn layers(&mut self, ui: &mut Ui, height: f32) {
        egui::ScrollArea::vertical().max_height(height * 0.35).show(ui, |ui| {
            for i in (0..self.stack.layers.len()).rev() {
                self.layer_row(ui, i);
            }
        });
        if self.stack.layers.len() > 1 {
            ui.horizontal(|ui| {
                let i = self.stack.active;
                for (icon, tip, to) in [(Icon::ChevronUp, tr("Move layer up"), i + 1), (Icon::Chevron, tr("Move layer down"), i.wrapping_sub(1))] {
                    ui.add_enabled_ui(to < self.stack.layers.len(), |ui| {
                        if icons::button(ui, icon, 26., false, tip).clicked() {
                            self.record("Move layer");
                            self.stack.layers.swap(i, to);
                            self.stack.active = to;
                        }
                    });
                }
                if ui.add_enabled(!self.stack.layers[i].locked, egui::Button::new(tr("Remove layer"))).clicked() {
                    self.record("Remove layer");
                    self.stack.layers.remove(self.stack.active);
                    self.stack.active = self.stack.active.saturating_sub(1);
                }
            });
        }
    }
    // Keep source pixels at full resolution, even beyond the GPU's texture limit.
    // A brush drag only uploads the portion it crossed.
    fn preview(&mut self, painter: &egui::Painter, rect: Rect, area: Rect, scale: f32, accent: Color32) {
        if self.fast_preview(painter, rect, area, scale) {
            return;
        }
        const TILE: u32 = 512;
        if self.dirty {
            self.tiles.clear();
        }
        let (w, h) = self.stack.image().dimensions();
        for top in (0..h).step_by(TILE as usize) {
            for left in (0..w).step_by(TILE as usize) {
                let bounds = Rect::from_min_max(pos2(left as f32, top as f32), pos2((left + TILE).min(w) as f32, (top + TILE).min(h) as f32));
                let screen = Rect::from_min_size(rect.min + bounds.min.to_vec2() * scale, bounds.size() * scale);
                let key = (left, top);
                if !screen.intersects(area) {
                    self.tiles.remove(&key);
                    continue;
                }
                let part = if self.tiles.contains_key(&key) { bounds.intersect(self.damage) } else { bounds };
                if part.is_positive() {
                    let (x, y) = (part.left() as u32, part.top() as u32);
                    let (width, height) = (part.width() as u32, part.height() as u32);
                    let mut shown = RgbaImage::new(width, height);
                    self.stack.render(&mut shown, x, y);
                    if let Some(m) = &self.stack.mask {
                        use image::Pixel;
                        for (dx, dy, p) in shown.enumerate_pixels_mut() {
                            let a = m[((y + dy) * w + x + dx) as usize];
                            if a != 0 {
                                p.blend(&image::Rgba([accent.r(), accent.g(), accent.b(), a / 3]));
                            }
                        }
                    }
                    let data = egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], shown.as_raw());
                    if let Some(tex) = self.tiles.get_mut(&key) {
                        tex.set_partial([(x - left) as usize, (y - top) as usize], data, egui::TextureOptions::NEAREST);
                    } else {
                        self.tiles.insert(key, painter.ctx().load_texture("photo-preview", data, egui::TextureOptions::NEAREST));
                    }
                }
                if let Some(tex) = self.tiles.get(&key) {
                    painter.image(tex.id(), screen, Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)), Color32::WHITE);
                }
            }
        }
        self.damage = Rect::NOTHING;
        self.dirty = false;
    }
    fn canvas(&mut self, ui: &mut Ui, area: Rect, t: Tokens) {
        let response = ui.allocate_rect(area, Sense::click_and_drag());
        crate::framework::host_canvas(ui.ctx(), response.id, false);
        crate::a11y::image(&response, tr("Edit image"));
        if response.is_pointer_button_down_on() {
            response.request_focus();
        }
        let img = if self.before || self.view.hold { self.original.image() } else { self.stack.image() };
        let size = vec2(img.width() as f32, img.height() as f32);
        let (rect, scale, hand) = self.navigate(ui, &response, area, size);
        let point = |p: Pos2| ((p - rect.min) / scale).clamp(Vec2::ZERO, size - Vec2::splat(0.001)).to_pos2();
        let (pressed, released, alt, cur, origin, down) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.modifiers.alt,
                i.pointer.latest_pos(),
                i.pointer.press_origin(),
                i.pointer.primary_down(),
            )
        });
        if self.view.hold || self.before || self.view.split.is_some() {
            self.compare(ui, &response, rect, area, scale, t);
            return;
        }
        if self.transform.is_some() {
            self.draw_transform(ui, &response, rect, area, scale, t, hand);
            return;
        }
        if !self.before
            && !hand
            && self.tool != Tool::Crop
            && pressed
            && (response.is_pointer_button_down_on() || response.clicked())
            && let Some(p) = origin.or(cur).filter(|p| rect.contains(*p) && area.contains(*p))
        {
            let end = point(p);
            if self.selection.points.is_empty() {
                self.selection.subtract = alt;
                self.selection.add = ui.input(|i| i.modifiers.shift);
            }
            if self.advanced.pick {
                self.white_sample(end);
            } else if self.tool == Tool::Polygon {
                self.vertex(end, scale);
            } else if ui.input(|k| k.modifiers.shift)
                && !alt
                && matches!(self.tool, Tool::Brush | Tool::Eraser)
                && let Some(start) = self.last_end
            {
                self.begin(start, false);
                self.drag(end);
            } else {
                self.begin(end, alt);
            }
        }
        if !self.path.is_empty() {
            if let Some(p) = cur {
                self.drag(point(p));
            }
            if released || !down {
                self.finish();
            }
        }
        let p = ui.painter().with_clip_rect(area);
        let preview = self
            .crop
            .filter(|_| !self.before && self.tool == Tool::Crop)
            .map(|r| Rect::from_min_size(rect.min + r.min.to_vec2() * scale, r.size() * scale));
        let clip = preview.map_or(rect, |c| c.union(rect)).intersect(area);
        p.rect_filled(clip, 0., t.panel);
        let cell = 12.;
        for y in 0..(clip.height() / cell).ceil() as i32 {
            for x in (y % 2..(clip.width() / cell).ceil() as i32).step_by(2) {
                p.rect_filled(Rect::from_min_size(clip.min + vec2(x as f32, y as f32) * cell, Vec2::splat(cell)).intersect(clip), 0., t.border);
            }
        }
        self.preview(&p, rect, area, scale, t.accent);
        if hand {
            return;
        }
        if self.tool == Tool::Crop {
            self.crop_overlay(&response, &p, rect, scale, t);
            return;
        }
        self.selection_overlay(ui, &p, rect, scale, cur);
        if self.tool != Tool::Patch && self.stack.mask.is_some() && self.path.is_empty() && self.selection.points.is_empty() {
            self.context_bar(ui, rect, area, scale, t);
        }
        let map = |a: &Pos2| rect.min + a.to_vec2() * scale;
        if let (Some(a), Some(b)) = (self.path.first(), self.path.last()) {
            for s in [Stroke::new(3., Color32::BLACK), Stroke::new(1., Color32::WHITE)] {
                if self.tool == Tool::Object {
                    p.rect_stroke(Rect::from_two_pos(map(a), map(b)), 0., s, egui::StrokeKind::Middle);
                }
                if self.tool == Tool::Lasso {
                    p.add(egui::Shape::closed_line(self.path.iter().map(map).collect(), s));
                }
            }
        }
        self.retouch_overlay(&p, rect, scale, t);
        if matches!(self.tool, Tool::Clone | Tool::Healing)
            && let Some(a) = self.sample
        {
            p.circle_stroke(map(&a), 5., Stroke::new(2., t.accent));
        }
        if response.hovered()
            && let Some(at) = cur.filter(|q| rect.contains(*q))
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            if self.tool == Tool::Clone {
                self.clone_preview(ui, &p, at, scale);
            }
            if self.tool.local() || matches!(self.tool, Tool::Brush | Tool::Eraser | Tool::Heal | Tool::Healing | Tool::Clone | Tool::Quick) {
                p.circle_stroke(at, self.radius * scale, Stroke::new(2.5, Color32::BLACK));
                p.circle_stroke(at, self.radius * scale, Stroke::new(1., Color32::WHITE));
            }
        }
    }

    fn begin(&mut self, p: Pos2, alt: bool) {
        self.message.clear();

        if self.tool == Tool::Brush && alt {
            let mut sample = RgbaImage::new(1, 1);
            self.stack.raw(&mut sample, p.x as u32, p.y as u32);
            let [r, g, b, a] = sample.get_pixel(0, 0).0;
            self.color = Color32::from_rgba_unmultiplied(r, g, b, a);
            return;
        }
        if !self.tool.selects() && self.locked() {
            return;
        }
        if matches!(self.tool, Tool::Clone | Tool::Healing) && alt {
            self.sample = Some(p);
            return;
        }
        if matches!(self.tool, Tool::Clone | Tool::Healing) && self.sample.is_none() {
            self.message = tr("Option-click to set a clone source.").into();
            return;
        }
        if !self.stack.layers[self.stack.active].visible {
            self.message = tr("Show the active layer first.").into();
            return;
        }
        if self.tool == Tool::Patch {
            let i = (p.y as u32 * self.stack.image().width() + p.x as u32) as usize;
            if self.stack.mask.as_ref().and_then(|m| m.get(i)).is_some_and(|&a| a > 0) {
                self.path.push(p);
            } else {
                self.message = tr("Start inside a selection.").into();
            }
            return;
        }
        if self.tool == Tool::Healing {
            self.retouch.coverage = Some(vec![0; self.stack.image().len() / 4]);
            self.path.push(p);
            self.paint(p, p);
            return;
        }
        if !self.tool.selects() {
            let previous = self.dirty;
            self.checkpoint();
            if self.tool.local() || matches!(self.tool, Tool::Brush | Tool::Eraser | Tool::Clone) {
                self.dirty = previous;
            }
        }
        match self.tool {
            Tool::Heal => {
                self.stack.heal(p, self.radius, &self.stack.raw_composite());
                return;
            }
            tool if tool.local() => self.source = Some(self.stack.layers[self.stack.active].pixels.clone()),
            Tool::Clone => self.source = Some(Arc::new(self.stack.raw_composite())),
            Tool::Move => {
                self.deselect();
                self.source = Some(self.stack.layers[self.stack.active].pixels.clone());
                self.moving_correction = self.stack.layers[self.stack.active].correction_mask.clone();
                self.moving_mask = self.stack.layers[self.stack.active].opacity_mask.clone();
            }
            _ => {}
        }
        if matches!(self.tool, Tool::Brush | Tool::Eraser) {
            self.stroke.start(self.stack.image().len() / 4);
        }
        self.path.push(p);
        self.paint(p, p);
    }

    fn drag(&mut self, p: Pos2) {
        let Some(&last) = self.path.last() else { return };
        if p == last {
            return;
        }
        self.paint(last, p);
        self.path.push(p);
    }
    fn paint(&mut self, a: Pos2, b: Pos2) {
        if self.tool == Tool::Healing || self.tool.local() {
            self.local_stroke(a, b);
            return;
        }
        let ink = match self.tool {
            Tool::Brush => Ink::Brush(self.color),
            Tool::Eraser => Ink::Erase,
            Tool::Clone => {
                let (Some(src), Some(point)) = (&self.source, self.sample) else { return };
                let delta = point - self.path[0];
                Ink::Clone(src, delta.x.round() as i32, delta.y.round() as i32)
            }
            Tool::Move => {
                if let Some(src) = &self.source {
                    let delta = b - self.path[0];
                    let (dx, dy) = (delta.x.round() as i64, delta.y.round() as i64);
                    self.stack.translate(src, dx, dy);
                    if let Some(mask) = &self.moving_correction {
                        let mut moved = image::GrayImage::new(mask.width(), mask.height());
                        image::imageops::replace(&mut moved, mask.as_ref(), dx, dy);
                        self.stack.layers[self.stack.active].correction_mask = Some(Arc::new(moved));
                    }
                    if let Some(mask) = &self.moving_mask {
                        let mut moved = image::GrayImage::new(mask.width(), mask.height());
                        image::imageops::replace(&mut moved, mask.as_ref(), dx, dy);
                        self.stack.layers[self.stack.active].opacity_mask = Some(Arc::new(moved));
                    }
                    self.dirty = true;
                }
                return;
            }
            _ => return,
        };
        self.stack.stroke(a, b, self.radius, ink, &mut self.stroke);
        let region = Rect::from_two_pos(a, b).expand(self.radius + 2. + self.stack.halo());
        self.damage = self.damage.union(Rect::from_min_max(region.min.floor(), region.max.ceil()));
    }
    fn finish(&mut self) {
        if matches!(self.tool, Tool::Patch | Tool::Healing) {
            self.finish_retouch();
            return;
        }
        if matches!(self.tool, Tool::Brush | Tool::Eraser) {
            self.last_end = self.path.last().copied();
        }
        if self.tool.selects() {
            self.make_selection();
            if self.stack.mask.is_none() {
                self.message = tr("Nothing selected. Try drawing around the object.").into();
            } else if self.isolating && self.tool == Tool::Object {
                self.isolating = false;
                if self.stack.layers[self.stack.active].opacity_mask.is_none() {
                    self.toggle_mask();
                    if self.stack.layers[self.stack.active].opacity_mask.is_some() {
                        self.message = tr("Background masked on this layer. Undo to try again.").into();
                    }
                } else {
                    self.message = tr("This layer already has a mask. Remove it before applying a new one.").into();
                }
            }
            self.dirty = true;
        }
        self.path.clear();
        self.moving_correction = None;
        self.moving_mask = None;
        self.source = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crop_image_tests::setup;

    #[test]
    fn layer_rows_can_be_dragged_and_history_restores_the_order() {
        use crate::panel_width_tests::control;
        use egui::accesskit::Role;
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.add(false);
        e.stack.layers[1].name = "Retouch".into();
        let top = control(&mut u, Role::Button, "Retouch").unwrap();
        let bottom = control(&mut u, Role::Button, "Image").unwrap();
        assert!(top.y < bottom.y);
        u.drag_to(top, bottom);
        u.button(bottom, false);
        let e = u.app.photo.as_mut().unwrap();
        assert_eq!(e.stack.layers[0].name, "Retouch");
        e.history(false);
        assert_eq!(e.stack.layers[1].name, "Retouch");
        e.history(true);
        assert_eq!(e.stack.layers[0].name, "Retouch");
    }

    #[test]
    fn shortcuts_pan_and_zoom_without_painting_and_shift_draws_a_line() {
        use egui::{Event, Modifiers};
        let (mut u, _, _) = setup();
        open(&mut u.app);
        u.frame(vec![]);
        let key = |key, pressed, modifiers| Event::Key { key, pressed, physical_key: None, repeat: false, modifiers };
        let rect = |u: &crate::layers_drag_tests::Ui| u.app.photo.as_ref().unwrap().nav.image.unwrap();
        let initial = rect(&u);
        let start = initial.center();
        u.frame(vec![key(Key::Space, true, Modifiers::NONE)]);
        let to = start + vec2(60., 40.);
        u.drag_to(start, to);
        u.button(to, false);
        u.frame(vec![key(Key::Space, false, Modifiers::NONE)]);
        assert!(rect(&u).center().distance(to) < 1.);
        assert!(!u.app.photo.as_ref().unwrap().changed());
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        for k in [Key::Num1, Key::Num0] {
            u.frame_with(vec![key(k, true, cmd)], cmd);
            u.frame_with(vec![key(k, false, cmd)], cmd);
            for _ in 0..32 {
                u.frame(vec![]);
            }
            if k == Key::Num1 {
                assert!((rect(&u).width() * u.ctx.pixels_per_point() - 40.).abs() < 0.1);
            }
        }
        assert!(rect(&u).center().distance(start) < 1.);
        assert!((rect(&u).width() - initial.width()).abs() < 1.);
        u.app.photo.as_mut().unwrap().radius = 1.5;
        let a = start - vec2(170., 0.);
        let b = start + vec2(170., 0.);
        u.button(a, true);
        u.button(a, false);
        u.frame_with(
            vec![
                Event::PointerMoved(b),
                Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT },
            ],
            Modifiers::SHIFT,
        );
        u.button(b, false);
        let e = u.app.photo.as_ref().unwrap();
        assert_eq!(e.stack.image().get_pixel(20, 10).0, [0, 0, 0, 255]);
    }

    #[test]
    fn layer_settings_round_trip_and_locked_pixels_resist_edits() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        e.duplicate();
        let top = &mut e.stack.layers[1];
        top.locked = true;
        top.opacity = 128;
        top.blend = figcraft_color::BlendMode::Multiply;
        top.name = "Retouch".into();
        let composite = e.stack.composite();
        assert!(composite.get_pixel(10, 10)[0] < e.original.image().get_pixel(10, 10)[0]);
        e.begin(pos2(10., 10.), false);
        e.finish();
        assert_eq!(e.stack.composite(), composite);
        assert!(e.apply(&mut u.app));
        open(&mut u.app);
        let back = u.app.photo.as_mut().unwrap();
        assert_eq!(back.stack.composite(), composite);
        assert!(back.stack.layers[1].locked);
        assert_eq!(back.stack.layers[1].name, "Retouch");
        back.stack.layers[1].locked = false;
        back.merge_down();
        assert_eq!(back.stack.layers.len(), 1);
        assert_eq!(back.stack.composite(), composite);
        back.history(false);
        assert_eq!(back.stack.layers.len(), 2);
    }

    #[test]
    fn brush_flow_builds_up_without_exceeding_opacity_and_option_samples() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let sample = e.stack.image().get_pixel(4, 4).0;
        e.begin(pos2(4., 4.), true);
        assert_eq!(e.color.to_srgba_unmultiplied(), sample);
        assert!(!e.changed());
        e.add(false);
        e.stroke.opacity = 50.;
        e.stroke.flow = 40.;
        e.radius = 4.;
        e.begin(pos2(10., 10.), false);
        let first = e.stack.image().get_pixel(10, 10)[3];
        for x in [15., 10., 15., 10.] {
            e.drag(pos2(x, 10.));
        }
        e.finish();
        let built = e.stack.image().get_pixel(10, 10)[3];
        assert!(first > 0 && built > first && built <= 129, "{first} to {built}");
        e.stroke.hardness = 0.;
        e.begin(pos2(30., 10.), false);
        e.finish();
        assert!(e.stack.image().get_pixel(33, 10)[3] < e.stack.image().get_pixel(30, 10)[3]);
    }

    #[test]
    fn crop_reframes_layers_and_masks_in_one_document_undo() {
        let (mut u, layer, _) = setup();
        let bounds = |app: &FigApp| app.session.doc().unwrap().world_bounds(layer).unwrap();
        let before = bounds(&u.app);
        let original = target(&u.app).unwrap().hash;
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        let pixel = *e.stack.image().get_pixel(2, 4);
        e.add(false);
        e.stack.layers[1].opacity_mask = Some(Arc::new(image::GrayImage::from_pixel(40, 20, image::Luma([222]))));
        e.crop = Some(Rect::from_min_max(pos2(-8., 3.), pos2(40., 20.)));
        assert!(e.apply_crop());
        assert_eq!(e.stack.composite().get_pixel(0, 0)[3], 0);
        assert_eq!(*e.stack.composite().get_pixel(10, 1), pixel);
        let mask = e.stack.layers[1].opacity_mask.as_ref().unwrap();
        assert_eq!(mask.get_pixel(10, 1)[0], 222);
        assert_eq!(mask.get_pixel(0, 1)[0], 0);
        e.history(false);
        assert_eq!(e.stack.image().dimensions(), (40, 20));
        e.history(true);
        assert!(e.apply(&mut u.app));
        let after = bounds(&u.app);
        assert!(after.x0 < before.x0 && after.y0 > before.y0);
        assert!((after.x1 - before.x1).abs() < 0.001 && (after.y1 - before.y1).abs() < 0.001);
        open(&mut u.app);
        let back = u.app.photo.take().unwrap();
        assert_eq!(back.stack.composite(), e.stack.composite());
        u.app.session.undo().unwrap();
        assert_eq!(bounds(&u.app), before);
        assert_eq!(target(&u.app).unwrap().hash, original);
    }

    #[test]
    fn edit_controls_clear_window_buttons_and_crop_drags_beyond_fit() {
        use crate::panel_width_tests::control;
        use egui::accesskit::Role;
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let find = |u: &mut crate::layers_drag_tests::Ui, name: &str| control(u, Role::Button, name).unwrap_or_else(|| panic!("{name}"));
        let add = find(&mut u, "New layer");
        assert!(add.y > 40.);
        let done = find(&mut u, "Done");
        for name in ["Move", "Lasso", "Object selection", "Crop", "Brush", "Undo", "Redo"] {
            let at = find(&mut u, name);
            assert!((at.y - done.y).abs() <= 1., "{name} at {at:?}, Done at {done:?}");
        }
        let minus = find(&mut u, "Zoom out");
        u.button(minus, true);
        u.button(minus, false);
        let zoom = u.app.photo.as_ref().unwrap().zoom;
        assert!(zoom < 1.);
        let crop = find(&mut u, "Crop");
        u.button(crop, true);
        u.button(crop, false);
        u.frame(vec![]);
        let left = u.app.photo.as_ref().unwrap().nav.image.unwrap().left_center();
        let to = left - vec2(80., 0.);
        u.drag_to(left, to);
        u.button(to, false);
        let e = u.app.photo.as_ref().unwrap();
        assert!(e.crop.is_some_and(|r| r.left() < 0. && r.width() > 40.), "{:?}", e.crop);
        let apply = find(&mut u, "Apply crop");
        u.button(apply, true);
        u.button(apply, false);
        assert!(u.app.photo.as_ref().unwrap().stack.image().width() > 40);
    }

    #[test]
    fn native_round_trip_preserves_hidden_and_masked_layers_without_changing_a_copy() {
        let (mut u, layer, copy) = setup();
        let original = target(&u.app).unwrap().hash;
        let doc = u.app.session.doc_mut().unwrap();
        doc.get_mut(copy).unwrap().fills = doc.node(layer).unwrap().fills.clone();
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        e.add(false);
        e.stack.layers[0].visible = false;
        Arc::make_mut(&mut e.stack.layers[1].pixels).fill(255);
        let mut selection = vec![0; 800];
        selection[1] = 128;
        e.stack.mask = Some(Arc::new(selection));
        e.toggle_mask();
        let expected = e.stack.composite();
        assert_eq!(expected.get_pixel(1, 0)[3], 128);
        assert!(e.apply(&mut u.app));
        let doc = u.app.session.doc().unwrap();
        let png = doc.images[&target(&u.app).unwrap().hash].bytes().unwrap();
        assert_eq!(image::load_from_memory(&png).unwrap().into_rgba8(), expected);
        let bytes = figcraft_format::save_bytes(doc, None).unwrap();
        let (loaded, _) = figcraft_format::load_bytes(&bytes).unwrap();
        u.app.session = figcraft_engine::Session::with_document(loaded);
        u.app.session.set_selection(vec![copy]);
        let untouched = target(&u.app).unwrap();
        assert_eq!(untouched.hash, original);
        assert!(untouched.saved.is_none());
        u.app.session.set_selection(vec![layer]);
        open(&mut u.app);
        let mut back = u.app.photo.take().unwrap();
        assert_eq!(back.stack.active, 1);
        assert!(!back.stack.layers[0].visible);
        assert_eq!(back.stack.composite(), expected);
        back.toggle_mask();
        assert_eq!(back.stack.composite().get_pixel(0, 0)[3], 255);
        back.history(false);
        back.keep_layers = false;
        assert!(back.apply(&mut u.app));
        assert!(target(&u.app).unwrap().saved.is_none());
        u.app.session.undo().unwrap();
        assert!(target(&u.app).unwrap().saved.is_some());
    }

    #[test]
    fn shortcut_moves_the_mask_with_its_source_and_undo_restores_both() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let mut selection = vec![0; 800];
        selection[2] = 255;
        e.stack.mask = Some(Arc::new(selection));
        e.toggle_mask();
        let before = e.stack.composite();
        u.frame(vec![]);
        u.frame(vec![egui::Event::Key { key: Key::V, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        let e = u.app.photo.as_mut().unwrap();
        e.begin(pos2(2., 0.), false);
        e.drag(pos2(4., 1.));
        e.finish();
        let after = e.stack.composite();
        assert_eq!(after.get_pixel(4, 1), before.get_pixel(2, 0));
        assert_eq!(after.get_pixel(2, 0)[3], 0);
        e.history(false);
        assert_eq!(e.stack.composite(), before);
    }

    #[test]
    fn edit_chip_paints_original_and_done_is_one_undo() {
        let (mut u, _, rect) = setup();
        let original = target(&u.app).unwrap().hash;
        let bar = crate::toolbar::bar_rect(&u.app, &u.ctx);
        let hit = pos2(bar.right() - 8. - 3.5 * 32., bar.center().y);
        u.button(hit, true);
        u.button(hit, false);
        assert!(u.app.photo.is_some());
        u.frame(vec![]);
        let at = u.app.photo.as_ref().unwrap().nav.image.unwrap().center();
        u.button(at, true);
        u.button(at, false);
        let mut editor = u.app.photo.take().unwrap();
        assert_eq!(editor.stack.image().get_pixel(20, 10).0, [0, 0, 0, 255]);
        assert_eq!(target(&u.app).unwrap().hash, original);
        editor.history(false);
        assert_ne!(editor.stack.image().get_pixel(20, 10).0, [0, 0, 0, 255]);
        editor.history(true);
        u.app.photo = Some(editor);
        let shapes = crate::live_tests::flat(&u.frame_output(vec![]).shapes);
        let done = crate::live_tests::text_center(&shapes, "Done");
        u.button(done, true);
        u.button(done, false);
        assert!(u.app.photo.is_none());
        assert_ne!(target(&u.app).unwrap().hash, original);
        u.app.session.undo().unwrap();
        assert_eq!(target(&u.app).unwrap().hash, original);
        u.app.run("select.set", json!({"ids":[rect]}));
        assert!(!available(&u.app));
    }

    #[test]
    fn backspace_clears_only_the_selected_pixels_and_cancel_preserves_original() {
        let (mut u, _, _) = setup();
        let original = target(&u.app).unwrap().hash;
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.tool = Tool::Lasso;
        u.frame(vec![]);
        let center = u.app.photo.as_ref().unwrap().nav.image.unwrap().center();
        let start = center - vec2(80., 55.);
        u.button(start, true);
        for at in [center + vec2(80., -55.), center + vec2(80., 55.), center + vec2(-80., 55.)] {
            u.frame(vec![egui::Event::PointerMoved(at)]);
        }
        u.button(start, false);
        u.frame(vec![egui::Event::Key { key: Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        let img = u.app.photo.as_ref().unwrap().stack.image();
        assert_eq!(img.get_pixel(20, 10)[3], 0);
        assert_eq!(img.get_pixel(2, 2)[3], 255);
        let shapes = crate::live_tests::flat(&u.frame_output(vec![]).shapes);
        let cancel = crate::live_tests::text_center(&shapes, "Cancel");
        u.button(cancel, true);
        u.button(cancel, false);
        assert!(u.app.photo.as_ref().unwrap().confirming);
        u.frame(vec![]);
        let shapes = crate::live_tests::flat(&u.frame_output(vec![]).shapes);
        let discard = crate::live_tests::text_center(&shapes, "Discard changes");
        u.button(discard, true);
        u.button(discard, false);
        assert!(u.app.photo.is_none());
        assert_eq!(target(&u.app).unwrap().hash, original);
    }

    #[test]
    fn pruned_history_still_protects_unsaved_edits_on_window_close() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        for _ in 0..35 {
            e.checkpoint();
            let pixel = Arc::make_mut(&mut e.stack.layers[0].pixels).get_pixel_mut(0, 0);
            pixel[0] = pixel[0].wrapping_add(1);
        }
        while !e.undo.is_empty() {
            e.history(false);
        }
        assert!(matches!(crate::windows::close_decision(&mut u.app, &u.ctx), craft_ui::shell::embed::CloseDecision::Hold));
        assert!(u.app.photo.as_ref().unwrap().confirming);
    }

    #[test]
    fn background_removal_keeps_subject_and_undo_restores_selection() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        let original = e.stack.image().clone();
        let mut mask = vec![0; original.len() / 4];
        mask[0] = 255;
        mask[1] = 128;
        e.stack.mask = Some(Arc::new(mask));
        e.remove_background();
        assert_eq!(e.stack.image().get_pixel(0, 0), original.get_pixel(0, 0));
        assert_eq!(e.stack.image().get_pixel(1, 0)[3], 128);
        assert_eq!(e.stack.image().get_pixel(2, 0)[3], 0);
        e.history(false);
        assert_eq!(e.stack.image(), &original);
        assert!(e.stack.mask.is_some());
    }

    #[test]
    fn lasso_copy_move_erase_and_clone() {
        let (mut u, _, _) = setup();
        open(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        e.tool = Tool::Lasso;
        e.begin(pos2(2., 2.), false);
        for p in [pos2(10., 2.), pos2(10., 12.), pos2(2., 12.)] {
            e.drag(p);
        }
        e.finish();
        let source = *e.stack.image().get_pixel(5, 5);
        e.add(true);
        e.begin(pos2(5., 5.), false);
        e.drag(pos2(15., 5.));
        e.finish();
        assert_eq!(*e.stack.image().get_pixel(15, 5), source);
        assert_eq!(e.stack.image().get_pixel(5, 5)[3], 0);
        e.history(false);
        e.history(false);
        e.delete();
        assert_eq!(e.stack.image().get_pixel(5, 5)[3], 0);
        assert_eq!(e.stack.image().get_pixel(15, 5)[3], 255);
        e.tool = Tool::Clone;
        e.radius = 2.;
        e.begin(pos2(15., 5.), true);
        e.begin(pos2(5., 5.), false);
        e.finish();
        assert_eq!(e.stack.image().get_pixel(5, 5), e.stack.image().get_pixel(15, 5));
        e.tool = Tool::Eraser;
        e.begin(pos2(5., 5.), false);
        e.finish();
        assert_eq!(e.stack.image().get_pixel(5, 5)[3], 0);
    }

    #[test]
    fn isolate_masks_the_subject_and_undo_restores_the_original() {
        let (mut u, _, _) = setup();
        isolate(&mut u.app);
        let mut e = u.app.photo.take().unwrap();
        e.stack = Stack::new(RgbaImage::from_fn(80, 80, |x, y| {
            if (20..60).contains(&x) && (20..60).contains(&y) { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([255; 4]) }
        }));
        let original = e.stack.composite();
        e.begin(pos2(14., 14.), false);
        e.drag(pos2(65., 65.));
        e.finish();
        let masked = e.stack.composite();
        assert_eq!(masked.get_pixel(35, 35), original.get_pixel(35, 35));
        assert_eq!(masked.get_pixel(5, 5)[3], 0);
        e.history(false);
        assert_eq!(e.stack.composite(), original);
    }

    #[test]
    fn object_selection_and_spot_repair() {
        let mut s = Stack::new(RgbaImage::from_fn(80, 80, |x, y| {
            if (20..60).contains(&x) && (20..60).contains(&y) { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([255; 4]) }
        }));
        s.select(&[pos2(14., 14.), pos2(65., 65.)], true);
        s.clear();
        assert_eq!(s.image().get_pixel(35, 35)[3], 0);
        assert_eq!(s.image().get_pixel(15, 15)[3], 255);
        let mut img = RgbaImage::from_pixel(32, 32, image::Rgba([255; 4]));
        img.put_pixel(16, 16, image::Rgba([0, 0, 0, 255]));
        let mut s = Stack::new(img);
        s.heal(pos2(16., 16.), 3., &s.composite());
        assert!(s.image().get_pixel(16, 16)[0] > 240);
    }
}
