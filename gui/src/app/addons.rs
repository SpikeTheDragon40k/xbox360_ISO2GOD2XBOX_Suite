//! The "DLC & add-ons" page: pick content packages, see where each goes, then install.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText};

use super::{AMBER, App, DialogResult, GREEN, RED, Tab, empty_state};
use crate::config::Config;
use crate::packages::{self, Package};
use crate::progress::human_bytes;
use crate::xbox;

pub struct Item {
    pub pkg: Result<Package, (PathBuf, String)>,
    pub selected: bool,
}

impl Item {
    fn path(&self) -> &Path {
        match &self.pkg {
            Ok(p) => &p.path,
            Err((p, _)) => p,
        }
    }
}

/// Files found in the folders the packages go to: folder → [(name, size)].
type Listing = HashMap<String, Vec<(String, u64)>>;

#[derive(Default)]
pub struct AddonsUi {
    pub items: Vec<Item>,
    checking: Arc<Mutex<bool>>,
    console: Arc<Mutex<Option<Result<Listing, String>>>>,
    thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
}

#[derive(PartialEq)]
enum OnXbox {
    Unknown,
    No,
    Yes,
    Different,
}

impl AddonsUi {
    /// Add packages from files and folders; returns how many were added.
    pub fn add_paths(&mut self, paths: &[PathBuf]) -> usize {
        let known: HashSet<PathBuf> = self.items.iter().map(|i| i.path().to_path_buf()).collect();
        let mut found = Vec::new();
        for p in paths {
            if p.is_dir() {
                found.extend(packages::scan(p));
            } else if packages::sniff(p) {
                found.push(packages::read(p).map_err(|e| (p.clone(), format!("{e:#}"))));
            } else {
                found.push(Err((p.clone(), "not an Xbox 360 package".into())));
            }
        }
        let mut n = 0;
        for f in found {
            let path = match &f {
                Ok(p) => p.path.clone(),
                Err((p, _)) => p.clone(),
            };
            if known.contains(&path) || self.items.iter().any(|i| i.path() == path) {
                continue;
            }
            let selected = f.as_ref().is_ok_and(|p| p.problem().is_none());
            self.items.push(Item { pkg: f, selected });
            n += 1;
        }
        n
    }

    /// Read the console's folders that the listed packages go to.
    pub fn check(&self, cfg: &Config, ctx: &egui::Context) {
        if cfg.xbox_host.trim().is_empty() {
            return;
        }
        {
            let mut c = self.checking.lock().unwrap();
            if *c {
                return;
            }
            *c = true;
        }
        let dirs: HashSet<String> = self
            .items
            .iter()
            .filter_map(|i| i.pkg.as_ref().ok())
            .map(|p| xbox::parent(&p.remote_path(cfg)))
            .collect();
        let (cfg, ctx) = (cfg.clone(), ctx.clone());
        let (checking, out) = (self.checking.clone(), self.console.clone());
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<Listing> {
                let mut ftp = xbox::connect(&cfg)?;
                let mut map = Listing::new();
                for d in dirs {
                    let files = xbox::list(&mut ftp, &d)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|e| !e.is_dir)
                        .map(|e| (e.name, e.size))
                        .collect();
                    map.insert(d, files);
                }
                let _ = ftp.quit();
                Ok(map)
            })();
            *out.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            *checking.lock().unwrap() = false;
            ctx.request_repaint();
        });
    }

    fn on_xbox(&self, cfg: &Config, p: &Package) -> OnXbox {
        let c = self.console.lock().unwrap();
        let Some(Ok(listing)) = c.as_ref() else {
            return OnXbox::Unknown;
        };
        let remote = p.remote_path(cfg);
        let Some(files) = listing.get(&xbox::parent(&remote)) else {
            return OnXbox::Unknown;
        };
        let size = std::fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0);
        match files.iter().find(|(n, _)| n.eq_ignore_ascii_case(&p.file_name)) {
            None => OnXbox::No,
            Some((_, s)) if *s == size => OnXbox::Yes,
            Some(_) => OnXbox::Different,
        }
    }

    fn thumb(&mut self, ctx: &egui::Context, p: &Package) -> Option<egui::TextureHandle> {
        self.thumbs
            .entry(p.path.clone())
            .or_insert_with(|| {
                let png = p.thumbnail.as_ref()?;
                let img = image::load_from_memory(png).ok()?.to_rgba8();
                let ci = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    img.as_raw(),
                );
                Some(ctx.load_texture(p.path.display().to_string(), ci, egui::TextureOptions::LINEAR))
            })
            .clone()
    }
}

impl App {
    pub(super) fn add_packages(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let n = self.addons.add_paths(&paths);
        self.notify(if n == 0 {
            "No new Xbox 360 packages found there.".to_string()
        } else {
            format!("Found {n} package(s). Check them, then press Install.")
        });
        self.tab = Tab::Addons;
        if n > 0 {
            let cfg = self.upload_cfg();
            self.addons.check(&cfg, ctx);
        }
    }

    pub(super) fn addons_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Destinations follow the drive chosen for uploads.
        let cfg = self.upload_cfg();
        let drives = self.library.data.lock().unwrap().drives.clone();

        ui.horizontal(|ui| {
            if ui.button("➕ Add files…").clicked() {
                self.dialog(|| {
                    rfd::FileDialog::new()
                        .set_title("Choose DLC or other Xbox 360 packages")
                        .pick_files()
                        .map(DialogResult::AddPackages)
                });
            }
            if ui.button("📁 Add a folder…").clicked() {
                self.dialog(|| {
                    rfd::FileDialog::new()
                        .set_title("Choose a folder with DLC or other Xbox 360 packages")
                        .pick_folder()
                        .map(|p| DialogResult::AddPackages(vec![p]))
                });
            }
            let checking = *self.addons.checking.lock().unwrap();
            if !self.addons.items.is_empty() {
                if ui
                    .add_enabled(
                        !checking && !cfg.xbox_host.trim().is_empty(),
                        egui::Button::new("⟳ Check the Xbox"),
                    )
                    .on_hover_text("See which of these are already on the console")
                    .clicked()
                {
                    self.addons.check(&cfg, &ctx);
                }
                if ui.button("Clear list").clicked() {
                    self.addons.items.clear();
                    *self.addons.console.lock().unwrap() = None;
                }
            }
            if checking {
                ui.spinner();
                ui.weak("Checking the Xbox…");
            }
            let n = self
                .addons
                .items
                .iter()
                .filter(|i| i.selected && i.pkg.as_ref().is_ok_and(|p| p.problem().is_none()))
                .count();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let enabled = n > 0 && !cfg.xbox_host.trim().is_empty();
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(RichText::new(format!("⬆ Install selected ({n})")).strong()),
                    )
                    .on_hover_text("Adds them to the queue. Files already on the console are skipped.")
                    .clicked()
                {
                    for i in &self.addons.items {
                        if let Ok(p) = &i.pkg
                            && i.selected
                            && p.problem().is_none()
                        {
                            self.queue.add_package(p.clone());
                        }
                    }
                    self.notify(format!("Queued {n} package(s) to install."));
                    self.tab = Tab::Queue;
                }
                let before = self.queue.drive.lock().unwrap().clone();
                self.drive_picker(ui, &drives);
                if *self.queue.drive.lock().unwrap() != before {
                    let c = self.upload_cfg();
                    self.addons.check(&c, &ctx);
                }
            });
        });
        if cfg.xbox_host.trim().is_empty() {
            ui.colored_label(AMBER, "⚠ No Xbox address set. Use Discover (bottom left) or Settings.");
        } else if let Some(Err(e)) = self.addons.console.lock().unwrap().as_ref() {
            ui.colored_label(AMBER, format!("⚠ Couldn't check the Xbox: {e}"));
        }
        ui.separator();

        if self.addons.items.is_empty() {
            empty_state(
                ui,
                "📦",
                "DLC & add-ons",
                "Add DLC, Arcade games, themes, gamer pictures, avatar items or demos (files, or a folder of them),\n\
                 or drop them on the window. You'll see what each one is and where it goes before anything is installed.",
            );
            return;
        }

        let mut remove = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("addons").num_columns(7).striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("");
                ui.label("");
                ui.strong("Content");
                ui.strong("Type");
                ui.strong("Size");
                ui.strong("On Xbox");
                ui.label("");
                ui.end_row();
                for idx in 0..self.addons.items.len() {
                    let pkg = self.addons.items[idx].pkg.clone();
                    match pkg {
                        Ok(p) => {
                            let problem = p.problem();
                            ui.add_enabled(problem.is_none(), egui::Checkbox::without_text(&mut self.addons.items[idx].selected));
                            let size = egui::vec2(40.0, 40.0);
                            match self.addons.thumb(&ctx, &p) {
                                Some(t) => {
                                    ui.add(egui::Image::from_texture(&t).fit_to_exact_size(size).corner_radius(4.0));
                                }
                                None => {
                                    let tex = self.covers.get(&ctx, &p.title_id, cfg.fetch_covers);
                                    match tex {
                                        Some(t) => {
                                            ui.add(egui::Image::from_texture(&t).fit_to_exact_size(size).corner_radius(4.0));
                                        }
                                        None => {
                                            ui.allocate_exact_size(size, egui::Sense::hover());
                                        }
                                    }
                                }
                            }
                            ui.vertical(|ui| {
                                ui.set_min_width(260.0);
                                ui.add(egui::Label::new(RichText::new(p.name()).strong()).truncate())
                                    .on_hover_text(format!("{}\ngoes to {}", p.path.display(), p.remote_path(&cfg)));
                                let game = if p.title_name.is_empty() {
                                    p.title_id.clone()
                                } else {
                                    format!("{}  ·  {}", p.title_name, p.title_id)
                                };
                                ui.weak(game);
                                if let Some(pr) = &problem {
                                    ui.colored_label(RED, pr);
                                }
                            });
                            ui.label(packages::type_name(p.content_type));
                            ui.weak(human_bytes(p.size));
                            match self.addons.on_xbox(&cfg, &p) {
                                OnXbox::Yes => {
                                    ui.colored_label(GREEN, "✔");
                                }
                                OnXbox::Different => {
                                    ui.colored_label(AMBER, "different")
                                        .on_hover_text("A file with this name is on the console, but its size differs. Installing replaces it.");
                                }
                                OnXbox::No => {
                                    ui.weak("—");
                                }
                                OnXbox::Unknown => {
                                    ui.weak("?");
                                }
                            }
                        }
                        Err((path, e)) => {
                            ui.add_enabled(false, egui::Checkbox::without_text(&mut false));
                            ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(path.file_name().unwrap_or_default().to_string_lossy()).truncate())
                                    .on_hover_text(path.display().to_string());
                                ui.colored_label(RED, e);
                            });
                            ui.label("");
                            ui.label("");
                            ui.label("");
                        }
                    }
                    if ui.small_button("✖").on_hover_text("Remove from this list").clicked() {
                        remove = Some(idx);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = remove {
            self.addons.items.remove(i);
        }
    }
}
