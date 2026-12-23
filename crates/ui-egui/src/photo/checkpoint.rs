//! An editor draft is separate from document autosave. Only completed gestures are captured.
use super::{Editor, FigApp, Stack, tr};
use egui::Ui;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Default)]
pub(super) struct Backup {
    file: Option<PathBuf>,
    pending: bool,
    due: Option<f64>,
    worker: Option<mpsc::Receiver<bool>>,
    generation: Arc<Mutex<u64>>,
    offer: bool,
    failed: bool,
}
fn remove(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}
fn restore(path: &Path) -> Option<Stack> {
    if path.metadata().ok()?.len() > 450_000_000 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let (w, h): (u32, u32) = serde_json::from_value(v["size"].clone()).ok()?;
    let origin: [i32; 2] = serde_json::from_value(v["origin"].clone()).ok()?;
    if origin.iter().any(|v| v.unsigned_abs() > 100_000_000) {
        return None;
    }
    let (_, saved, resources) = figcraft_engine::cmd::image::layers::prepare(&v).ok()?;
    let mut doc = figcraft_doc::Document::new("Recovery");
    for bytes in resources {
        doc.images.insert(figcraft_format::image_hash(&bytes), figcraft_doc::ImageData::new(Arc::new(bytes), w, h));
    }
    let mut stack = Stack::restore(&doc, &saved, (w, h))?;
    stack.origin = origin;
    Some(stack)
}
impl Backup {
    pub(super) fn offered(&self) -> bool {
        self.offer
    }
    pub(super) fn changed(&mut self) {
        self.pending = true;
    }
    pub(super) fn clear(&mut self) {
        self.pending = false;
        self.due = None;
        if let Some(path) = &self.file
            && let Ok(mut generation) = self.generation.lock()
        {
            *generation += 1;
            self.failed = !remove(path);
        }
    }
    fn tick(&mut self, ui: &Ui, stack: &Stack, ready: bool) {
        let Some(path) = self.file.clone() else { return };
        if let Some(worker) = &self.worker {
            match worker.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                    return;
                }
                result => {
                    self.failed = !matches!(result, Ok(true));
                    self.worker = None;
                    if self.failed {
                        self.pending = true;
                    }
                }
            }
        }
        if !self.pending {
            return;
        }
        let now = ui.input(|i| i.time);
        let until = *self.due.get_or_insert(now + 5.) - now;
        if until > 0. || !ready {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(until.max(0.25)));
            return;
        }
        let guard = self.generation.clone();
        let Ok(version) = guard.lock().map(|g| *g) else { return };
        let snapshot = stack.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = false;
        self.due = None;
        self.worker = Some(rx);
        let _ = std::thread::Builder::new().name("photo-draft".into()).spawn(move || {
            let bytes = snapshot.encoded().and_then(|v| serde_json::to_vec(&v).ok());
            let ok = bytes.is_some_and(|data| guard.lock().is_ok_and(|g| *g != version || figcraft_format::write_file_atomic(&path, &data).is_ok()));
            let _ = tx.send(ok);
        });
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }
}
impl Editor {
    pub(super) fn attach(mut self, app: &FigApp) -> Self {
        if let Some(base) = app.services.design_image_dir() {
            let root = base.join("photo-edit");
            use std::os::unix::fs::DirBuilderExt;
            if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&root).is_err() {
                self.backup.failed = true;
                return self;
            }
            self.advanced.load(root.join("presets.json"));
            let path = app.session.ds().ok().and_then(|ds| ds.path.as_deref());
            let key = serde_json::json!([path, self.target.node.0, self.target.index, self.target.hash, self.target.saved]);
            let file = root.join(format!("{}.draft", figcraft_format::image_hash(key.to_string().as_bytes())));
            self.backup.offer = file.is_file();
            self.backup.file = Some(file);
        }
        self
    }
    pub(super) fn recovery(&mut self, ui: &Ui) -> bool {
        if !self.backup.offer {
            let ready = self.path.is_empty() && self.transform.is_none() && !ui.input(|i| i.pointer.primary_down());
            self.backup.tick(ui, &self.stack, ready);
            return false;
        }
        egui::Modal::new(egui::Id::unique("photo-recover")).show(ui.ctx(), |ui| {
            ui.set_width(330.);
            ui.heading(tr("Recover image edits?"));
            ui.label(tr("An unfinished edit was found for this image. Restore the layers or discard the draft."));
            if self.backup.failed {
                ui.label(tr("This draft could not be read."));
            }
            ui.horizontal(|ui| {
                if ui.button(tr("Restore edits")).clicked() {
                    if let Some(stack) = self.backup.file.as_deref().and_then(restore) {
                        self.record("Restore edits");
                        self.stack = stack;
                        self.backup.offer = false;
                        self.backup.failed = false;
                    } else {
                        self.backup.failed = true;
                    }
                }
                if ui.button(tr("Discard draft")).clicked() {
                    self.backup.clear();
                    self.backup.offer = false;
                }
            });
        });
        true
    }
    pub(super) fn backup_status(&self, ui: &mut Ui) {
        if self.backup.failed {
            ui.label(tr("Draft unavailable. Apply and save your edits."));
        }
    }
    // Snapshots share pixel and mask buffers. Charge each allocation only once.
    pub(super) fn prune(&mut self) {
        let mut buffers = std::collections::HashSet::new();
        let mut bytes = 0usize;
        let mut keep = 0;
        for (stack, _) in self.undo.iter().rev() {
            for layer in &stack.layers {
                if buffers.insert(Arc::as_ptr(&layer.pixels) as usize) {
                    bytes += layer.pixels.len();
                }
                for mask in [&layer.opacity_mask, &layer.correction_mask].into_iter().flatten() {
                    if buffers.insert(Arc::as_ptr(mask) as usize) {
                        bytes += mask.len();
                    }
                }
            }
            if let Some(m) = &stack.mask
                && buffers.insert(Arc::as_ptr(m) as usize)
            {
                bytes += m.len();
            }
            if keep >= 2 && (bytes > 384_000_000 || buffers.len() > 32 + stack.layers.len() || keep >= 150) {
                break;
            }
            keep += 1;
        }
        if keep < self.undo.len() {
            self.truncated = true;
            self.undo.drain(..self.undo.len() - keep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crop_image_tests::setup, photo::open};
    struct Profile(PathBuf);
    impl crate::Services for Profile {
        fn design_image_dir(&self) -> Option<PathBuf> {
            Some(self.0.clone())
        }
    }
    #[test]
    fn interrupted_session_restores_its_layers_and_clears_the_draft_on_discard() {
        let root = std::env::temp_dir().join(format!("photo-draft-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let (mut u, _, _) = setup();
        u.app.services = Box::new(Profile(root.clone()));
        open(&mut u.app);
        let e = u.app.photo.as_mut().unwrap();
        e.add(false);
        e.stack.layers[0].corrections.exposure = -50;
        e.stack.origin = [-3, 9];
        e.backup.due = Some(0.);
        let path = e.backup.file.clone().unwrap();
        let expected = e.stack.composite();
        u.frame(vec![]);
        let mut e = u.app.photo.take().unwrap();
        assert!(e.backup.worker.take().unwrap().recv().unwrap());
        open(&mut u.app);
        assert!(u.app.photo.as_ref().unwrap().backup.offer);
        let stack = restore(&path).unwrap();
        assert_eq!(stack.origin, [-3, 9]);
        assert_eq!(stack.layers.len(), 2);
        assert_eq!(stack.composite(), expected);
        let e = u.app.photo.as_mut().unwrap();
        e.backup.clear();
        assert!(!path.exists());
        std::fs::remove_dir(root.join("photo-edit")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
