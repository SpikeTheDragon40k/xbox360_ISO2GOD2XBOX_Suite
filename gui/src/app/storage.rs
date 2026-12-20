//! The "Storage" page (how full each console drive is, what uses the space,
//! leftovers to clean up) and the "Upload to" drive picker.

use std::collections::HashSet;

use eframe::egui::{self, RichText};

use super::{AMBER, App, Confirm, GREEN, RED, empty_state};
use crate::packages::{GAMES_ON_DEMAND, TITLE_UPDATE};
use crate::progress::human_bytes;
use crate::storage::{Finding, Kind};

#[derive(Default, PartialEq, Clone, Copy)]
pub enum View {
    #[default]
    Space,
    Cleanup,
}

#[derive(Default)]
pub struct StorageUi {
    view: View,
    /// Drive whose games are listed.
    drive: Option<String>,
    /// Paths of the leftovers ticked for deletion.
    picked: HashSet<String>,
}

impl App {
    fn title_label(&self, tid: &str) -> String {
        let snap = self.library.data.lock().unwrap();
        if let Some(r) = snap.rows.iter().find(|r| r.title_id.as_deref() == Some(tid)) {
            return r.name.clone();
        }
        drop(snap);
        u32::from_str_radix(tid, 16)
            .ok()
            .and_then(crate::convert::title_name)
            .unwrap_or_else(|| tid.to_string())
    }

    /// Free space of a drive, if the Storage page has read it.
    fn known_free(&self, drive: &str) -> Option<u64> {
        let s = self.storage.state.lock().unwrap();
        s.drives
            .as_ref()?
            .iter()
            .find(|d| d.name == drive)
            .and_then(|d| d.free)
            .map(|f| f.0)
    }

    /// Settings with the games folder on the drive chosen for uploads.
    pub(super) fn upload_cfg(&self) -> crate::config::Config {
        let cfg = self.cfg();
        match self.queue.drive.lock().unwrap().clone() {
            Some(d) => cfg.on_drive(&d),
            None => cfg,
        }
    }

    /// F5 on the Storage page.
    pub(super) fn refresh_storage(&mut self, ctx: &egui::Context) {
        let cfg = self.cfg();
        match self.st.view {
            View::Space => self.storage.scan(&cfg, ctx),
            View::Cleanup => {
                self.st.picked.clear();
                self.storage.find_leftovers(&cfg, ctx);
            }
        }
    }

    /// "Upload to: Hdd1" for new uploads and installs. Shown only when the
    /// console has more than one drive.
    pub(super) fn drive_picker(&mut self, ui: &mut egui::Ui, drives: &[String]) {
        let default = self.cfg().drive();
        let mut list = drives.to_vec();
        if !list.contains(&default) {
            list.insert(0, default.clone());
        }
        let chosen = self.queue.drive.lock().unwrap().clone();
        if list.len() < 2 && chosen.is_none() {
            return;
        }
        let current = chosen.clone().unwrap_or(default.clone());
        let label = |d: &str| {
            let mut t = d.to_string();
            if *d == default {
                t.push_str("  (Settings)");
            }
            if let Some(f) = self.known_free(d) {
                t.push_str(&format!("  ·  {} free", human_bytes(f)));
            }
            t
        };
        let mut pick = None;
        egui::ComboBox::from_id_salt("upload_drive")
            .selected_text(format!("⬆ to {current}"))
            .show_ui(ui, |ui| {
                for d in &list {
                    if ui.selectable_label(*d == current, label(d)).clicked() {
                        pick = Some(d.clone());
                    }
                }
            })
            .response
            .on_hover_text("The drive new uploads and installs go to. Jobs already queued keep theirs.");
        if let Some(d) = pick {
            *self.queue.drive.lock().unwrap() = (d != default).then_some(d);
        }
    }

    pub(super) fn storage_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        let (busy, status, drives, leftovers) = {
            let s = self.storage.state.lock().unwrap();
            (s.busy.clone(), s.status.clone(), s.drives.clone(), s.leftovers.clone())
        };
        let no_host = cfg.xbox_host.trim().is_empty();

        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.st.view, View::Space, "Space");
            ui.selectable_value(&mut self.st.view, View::Cleanup, "Clean up");
            ui.separator();
            match self.st.view {
                View::Space => {
                    if ui
                        .add_enabled(busy.is_none() && !no_host, egui::Button::new("⟳ Scan the Xbox"))
                        .on_hover_text("Read every drive and add up what each game uses")
                        .clicked()
                    {
                        self.storage.scan(&cfg, &ctx);
                    }
                }
                View::Cleanup => {
                    if ui
                        .add_enabled(busy.is_none() && !no_host, egui::Button::new("🔍 Find leftovers"))
                        .on_hover_text("Look for unfinished uploads, updates without their game and empty folders")
                        .clicked()
                    {
                        self.st.picked.clear();
                        self.storage.find_leftovers(&cfg, &ctx);
                    }
                }
            }
            if let Some(b) = &busy {
                ui.spinner();
                ui.weak(b);
            }
        });
        if no_host {
            ui.colored_label(AMBER, "⚠ No Xbox address set. Use Discover (bottom left) or Settings.");
        }
        match &status {
            Some(Ok(m)) => {
                ui.colored_label(GREEN, format!("✔ {m}"));
            }
            Some(Err(e)) => {
                ui.colored_label(AMBER, format!("⚠ {e}"));
            }
            None => {}
        }
        ui.separator();

        match self.st.view {
            View::Space => self.space_view(ui, &ctx, drives),
            View::Cleanup => self.cleanup_view(ui, &ctx, leftovers, busy.is_some()),
        }
    }

    fn space_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, drives: Option<Vec<crate::storage::DriveReport>>) {
        let Some(drives) = drives else {
            empty_state(
                ui,
                "🗄",
                "Storage",
                "Press Scan the Xbox to see how full each drive is and which games use the most space.",
            );
            return;
        };
        let cfg = self.cfg();
        for d in &drives {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&d.name).strong().size(16.0));
                    if d.name.eq_ignore_ascii_case("hdd1") {
                        ui.weak("internal hard drive");
                    } else if d.name.to_ascii_lowercase().starts_with("usb") {
                        ui.weak("USB drive");
                    }
                    if d.name == cfg.drive() {
                        ui.weak("·  games folder in Settings");
                    }
                });
                match d.free {
                    Some((free, total)) => {
                        let used = total.saturating_sub(free);
                        let frac = used as f32 / total.max(1) as f32;
                        let col = if frac > 0.95 {
                            RED
                        } else if frac > 0.85 {
                            AMBER
                        } else {
                            super::XBOX_GREEN
                        };
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .fill(col)
                                .text(format!(
                                    "{} used of {}  ·  {} free",
                                    human_bytes(used),
                                    human_bytes(total),
                                    human_bytes(free)
                                )),
                        );
                    }
                    None => {
                        ui.weak("Free space unknown: the console must run XBDM (a DashLaunch plugin) to report it. Uploads aren't checked for room.");
                    }
                }
                let sum = |t: u32| d.games.iter().map(|g| g.of(t)).sum::<u64>();
                let other: u64 = d.games.iter().map(|g| g.other()).sum();
                let mut parts = vec![
                    format!("Games {}", human_bytes(sum(GAMES_ON_DEMAND))),
                    format!("Title updates {}", human_bytes(sum(TITLE_UPDATE))),
                    format!("DLC {}", human_bytes(sum(2))),
                    format!("Other {}", human_bytes(other)),
                ];
                if d.cache > 0 {
                    parts.push(format!("Cache {}", human_bytes(d.cache)));
                }
                ui.weak(format!(
                    "{} game folder(s), {}:  {}",
                    d.games.len(),
                    human_bytes(d.used_by_games()),
                    parts.join("  ·  ")
                ));
            });
            ui.add_space(4.0);
        }

        // Games on one drive, biggest first.
        let names: Vec<String> = drives.iter().map(|d| d.name.clone()).collect();
        if self.st.drive.as_ref().is_none_or(|d| !names.contains(d)) {
            self.st.drive = names.first().cloned();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.strong("Biggest on");
            for n in &names {
                ui.selectable_value(&mut self.st.drive, Some(n.clone()), n);
            }
        });
        let Some(d) = drives.iter().find(|d| Some(&d.name) == self.st.drive.as_ref()) else {
            return;
        };
        if d.games.is_empty() {
            ui.weak("No game folders on this drive.");
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("storage_games")
                .num_columns(7)
                .striped(true)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    ui.label("");
                    ui.strong("Game");
                    ui.strong("Game data");
                    ui.strong("Updates");
                    ui.strong("DLC");
                    ui.strong("Other");
                    ui.strong("Total");
                    ui.end_row();
                    let cell = |ui: &mut egui::Ui, n: u64| {
                        if n == 0 {
                            ui.weak("—");
                        } else {
                            ui.label(human_bytes(n));
                        }
                    };
                    for g in &d.games {
                        let size = egui::vec2(24.0, 24.0);
                        match self.covers.get(ctx, &g.title_id, cfg.fetch_covers) {
                            Some(t) => {
                                ui.add(egui::Image::from_texture(&t).fit_to_exact_size(size));
                            }
                            None => {
                                ui.allocate_exact_size(size, egui::Sense::hover());
                            }
                        }
                        ui.horizontal(|ui| {
                            ui.label(self.title_label(&g.title_id));
                            ui.weak(&g.title_id);
                        });
                        cell(ui, g.of(GAMES_ON_DEMAND));
                        cell(ui, g.of(TITLE_UPDATE));
                        cell(ui, g.of(2));
                        cell(ui, g.other());
                        ui.strong(human_bytes(g.total()));
                        ui.end_row();
                    }
                });
        });
    }

    fn cleanup_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, leftovers: Option<Vec<Finding>>, busy: bool) {
        let Some(items) = leftovers else {
            empty_state(
                ui,
                "🔍",
                "Clean up",
                "Find leftovers lists unfinished uploads, title updates whose game isn't on the console,\n\
                 and empty folders. Nothing is deleted until you tick it and confirm.",
            );
            return;
        };
        if items.is_empty() {
            empty_state(
                ui,
                "✔",
                "Nothing to clean up",
                "No unfinished uploads, stray updates or empty folders were found.",
            );
            return;
        }
        self.st.picked.retain(|p| items.iter().any(|f| &f.path == p));
        let chosen: Vec<Finding> = items
            .iter()
            .filter(|f| self.st.picked.contains(&f.path))
            .cloned()
            .collect();
        let size: u64 = chosen.iter().map(|f| f.size).sum();
        ui.horizontal(|ui| {
            ui.label(format!("{} item(s) found.", items.len()));
            if ui.small_button("Select all").clicked() {
                self.st.picked = items.iter().map(|f| f.path.clone()).collect();
            }
            if ui.small_button("Select none").clicked() {
                self.st.picked.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !chosen.is_empty() && !busy,
                        egui::Button::new(
                            RichText::new(format!("🗑 Delete selected ({}, {})", chosen.len(), human_bytes(size)))
                                .color(RED),
                        ),
                    )
                    .clicked()
                {
                    self.confirm = Some(Confirm::DeleteLeftovers(chosen.clone()));
                }
            });
        });
        ui.add_space(4.0);
        let cfg = self.cfg();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for f in &items {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut on = self.st.picked.contains(&f.path);
                        if ui.checkbox(&mut on, "").changed() {
                            if on {
                                self.st.picked.insert(f.path.clone());
                            } else {
                                self.st.picked.remove(&f.path);
                            }
                        }
                        match self.covers.get(ctx, &f.title_id, cfg.fetch_covers) {
                            Some(t) => {
                                ui.add(egui::Image::from_texture(&t).fit_to_exact_size(egui::vec2(32.0, 32.0)));
                            }
                            None => {
                                ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                            }
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let col = match f.kind {
                                    Kind::Unfinished => AMBER,
                                    Kind::LoneUpdate => egui::Color32::LIGHT_BLUE,
                                    Kind::Empty => egui::Color32::GRAY,
                                };
                                ui.colored_label(col, RichText::new(f.kind.label()).strong());
                                ui.label(self.title_label(&f.title_id));
                                ui.weak(&f.title_id);
                                if f.size > 0 {
                                    ui.weak(format!("·  {}", human_bytes(f.size)));
                                }
                            });
                            ui.label(RichText::new(&f.path).monospace().small().weak());
                            if let Some(d) = &f.also {
                                ui.label(
                                    RichText::new(format!("{d}  (its data files)"))
                                        .monospace()
                                        .small()
                                        .weak(),
                                );
                            }
                            ui.weak(&f.detail);
                        });
                    });
                });
                ui.add_space(2.0);
            }
        });
    }
}
