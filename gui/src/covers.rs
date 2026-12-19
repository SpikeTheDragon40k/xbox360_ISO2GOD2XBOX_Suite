//! Game icons from XboxUnity, cached on disk in `~/.cache/xbox360-suite/covers`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;

fn cache_path(tid: &str) -> PathBuf {
    crate::config::cache_dir().join("covers").join(format!("{tid}.png"))
}

fn missing_marker(tid: &str) -> PathBuf {
    crate::config::cache_dir().join("covers").join(format!("{tid}.none"))
}

/// Get the icon PNG for a Title ID: from the cache, else from XboxUnity.
/// Blocking; returns None when the title has no icon or the network fails.
pub fn icon_png(tid: &str) -> Option<Vec<u8>> {
    let p = cache_path(tid);
    if let Ok(b) = fs::read(&p) {
        return Some(b);
    }
    if missing_marker(tid).exists() {
        return None;
    }
    let url = format!("https://xboxunity.net/Resources/Lib/Icon.php?tid={tid}");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let resp = agent.get(&url).call().ok()?;
    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .take(1 << 20)
        .read_to_end(&mut bytes)
        .ok()?;
    let _ = fs::create_dir_all(p.parent()?);
    if bytes.starts_with(b"\x89PNG") {
        let _ = fs::write(&p, &bytes);
        Some(bytes)
    } else {
        // Remember titles without an icon so we don't ask every time.
        let _ = fs::write(missing_marker(tid), b"");
        None
    }
}

/// Loads icons in the background and turns them into textures for the UI.
pub struct Covers {
    tx: Sender<String>,
    done: Arc<Mutex<Vec<(String, Option<Vec<u8>>)>>>,
    requested: HashSet<String>,
    textures: HashMap<String, Option<egui::TextureHandle>>,
}

impl Covers {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx): (Sender<String>, Receiver<String>) = channel();
        let done = Arc::new(Mutex::new(Vec::new()));
        let d = done.clone();
        std::thread::spawn(move || {
            while let Ok(tid) = rx.recv() {
                let r = icon_png(&tid);
                d.lock().unwrap().push((tid, r));
                ctx.request_repaint();
            }
        });
        Covers {
            tx,
            done,
            requested: HashSet::new(),
            textures: HashMap::new(),
        }
    }

    /// The icon for `tid`, if loaded. Starts loading it otherwise.
    pub fn get(&mut self, ctx: &egui::Context, tid: &str, fetch: bool) -> Option<egui::TextureHandle> {
        for (t, bytes) in self.done.lock().unwrap().drain(..) {
            let tex = bytes.and_then(|b| {
                let img = image::load_from_memory(&b).ok()?.to_rgba8();
                let size = [img.width() as usize, img.height() as usize];
                let ci = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                Some(ctx.load_texture(format!("cover-{t}"), ci, egui::TextureOptions::LINEAR))
            });
            self.textures.insert(t, tex);
        }
        if let Some(t) = self.textures.get(tid) {
            return t.clone();
        }
        let cached = cache_path(tid).exists();
        if (fetch || cached) && self.requested.insert(tid.to_string()) {
            let _ = self.tx.send(tid.to_string());
        }
        None
    }
}
