//! The "Saves" page: back up a profile's game saves to this PC and put them back.

use std::collections::BTreeMap;

use eframe::egui::{self, RichText};

use super::{AMBER, App, Confirm, GREEN, empty_state, open_path};
use crate::progress::human_bytes;
use crate::saves::{self, Backup, ConsoleGame, Profile};

pub struct SavesUi {
    /// Selected profile ID.
    profile: Option<String>,
    /// Games ticked for "Back up selected".
    picked: std::collections::HashSet<String>,
    /// "Back up what's on the Xbox first" in the restore dialog.
    pub safety: bool,
}

impl Default for SavesUi {
    fn default() -> Self {
        SavesUi {
            profile: None,
            picked: Default::default(),
            safety: true,
        }
    }
}

/// One game of the selected profile: its saves on the console and its backups.
struct GameRow {
    title_id: String,
    name: String,
    console: Option<ConsoleGame>,
    backups: Vec<Backup>,
}

impl App {
    fn game_name(&self, title_id: &str, console: Option<&ConsoleGame>, backups: &[Backup]) -> String {
        let snap = self.library.data.lock().unwrap();
        if let Some(r) = snap.rows.iter().find(|r| r.title_id.as_deref() == Some(title_id)) {
            return r.name.clone();
        }
        drop(snap);
        u32::from_str_radix(title_id, 16)
            .ok()
            .and_then(crate::convert::title_name)
            .or_else(|| console.map(|g| g.name.clone()).filter(|n| !n.is_empty()))
            .or_else(|| backups.iter().map(|b| b.m.game.clone()).find(|g| !g.is_empty()))
            .unwrap_or_default()
    }

    pub(super) fn saves_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        if self.saves.state.lock().unwrap().backups.is_none() {
            self.saves.reload_backups(&cfg);
        }
        let (busy, status, console, all_backups) = {
            let s = self.saves.state.lock().unwrap();
            (
                s.busy.clone(),
                s.status.clone(),
                s.console.clone(),
                s.backups.clone().unwrap_or_default(),
            )
        };
        let no_host = cfg.xbox_host.trim().is_empty();

        // ---- toolbar
        ui.horizontal(|ui| {
            if ui
                .add_enabled(busy.is_none() && !no_host, egui::Button::new("⟳ Scan the Xbox"))
                .on_hover_text("List the profiles on the console and the games they have saves for")
                .clicked()
            {
                self.saves.reload_backups(&cfg);
                self.saves.scan(&cfg, &ctx);
            }
            if ui
                .button("📁 Backups folder")
                .on_hover_text(cfg.saves_dir().display().to_string())
                .clicked()
            {
                let _ = std::fs::create_dir_all(cfg.saves_dir());
                open_path(&cfg.saves_dir());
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

        // ---- profiles: those on the console plus those with backups here
        let on_console: Vec<Profile> = console
            .as_ref()
            .and_then(|c| c.as_ref().ok())
            .cloned()
            .unwrap_or_default();
        let mut profiles: BTreeMap<String, String> = BTreeMap::new();
        for p in &on_console {
            profiles.insert(p.id.clone(), p.label());
        }
        for b in &all_backups {
            profiles
                .entry(b.m.profile.clone())
                .or_insert_with(|| saves::label(&b.m.profile, b.m.gamertag.as_deref()));
        }
        if profiles.is_empty() {
            empty_state(
                ui,
                "💾",
                "Saves",
                "Press Scan the Xbox to see your profiles and the games they have saves for.\n\
                 You choose what to back up; backups are kept on this PC and can be put back any time.",
            );
            return;
        }
        if self.sv.profile.as_ref().is_none_or(|p| !profiles.contains_key(p)) {
            // Prefer a real profile on the console over the shared folder.
            self.sv.profile = on_console
                .iter()
                .find(|p| p.id != saves::SHARED)
                .map(|p| p.id.clone())
                .or_else(|| profiles.keys().next().cloned());
            self.sv.picked.clear();
        }
        let pid = self.sv.profile.clone().unwrap();
        let profile = on_console.iter().find(|p| p.id == pid).cloned();

        // ---- the profile's games
        let mut rows: BTreeMap<String, GameRow> = BTreeMap::new();
        if let Some(p) = &profile {
            for g in &p.games {
                rows.insert(
                    g.title_id.clone(),
                    GameRow {
                        title_id: g.title_id.clone(),
                        name: String::new(),
                        console: Some(g.clone()),
                        backups: Vec::new(),
                    },
                );
            }
        }
        for b in all_backups.iter().filter(|b| b.m.profile == pid) {
            rows.entry(b.m.title_id.clone())
                .or_insert_with(|| GameRow {
                    title_id: b.m.title_id.clone(),
                    name: String::new(),
                    console: None,
                    backups: Vec::new(),
                })
                .backups
                .push(b.clone());
        }
        let mut rows: Vec<GameRow> = rows.into_values().collect();
        for r in &mut rows {
            r.name = self.game_name(&r.title_id, r.console.as_ref(), &r.backups);
        }
        rows.sort_by_key(|r| (r.name.is_empty(), r.name.to_lowercase()));
        self.sv
            .picked
            .retain(|t| rows.iter().any(|r| &r.title_id == t && r.console.is_some()));

        ui.horizontal(|ui| {
            ui.label("Profile:");
            egui::ComboBox::from_id_salt("save_profile")
                .selected_text(RichText::new(&profiles[&pid]).strong())
                .show_ui(ui, |ui| {
                    for (id, label) in &profiles {
                        let text = if on_console.iter().any(|p| &p.id == id) {
                            label.clone()
                        } else {
                            format!("{label}   (backups only)")
                        };
                        if ui.selectable_label(*id == pid, text).clicked() && *id != pid {
                            self.sv.profile = Some(id.clone());
                            self.sv.picked.clear();
                        }
                    }
                });
            if pid != saves::SHARED {
                ui.weak(&pid);
            }
            let n = self.sv.picked.len();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        n > 0 && busy.is_none() && profile.is_some(),
                        egui::Button::new(RichText::new(format!("💾 Back up selected ({n})")).strong()),
                    )
                    .clicked()
                    && let Some(p) = &profile
                {
                    let games: Vec<(ConsoleGame, String)> = rows
                        .iter()
                        .filter(|r| self.sv.picked.contains(&r.title_id))
                        .filter_map(|r| r.console.clone().map(|c| (c, r.name.clone())))
                        .collect();
                    self.saves.backup(&cfg, &ctx, p.clone(), games);
                    self.sv.picked.clear();
                }
                let can_pick = rows.iter().filter(|r| r.console.is_some()).count();
                if can_pick > 0 && ui.small_button("Select all").clicked() {
                    self.sv.picked = rows
                        .iter()
                        .filter(|r| r.console.is_some())
                        .map(|r| r.title_id.clone())
                        .collect();
                }
            });
        });
        if profile.is_none() {
            let why = if console.is_none() {
                "Showing backups on this PC. Scan the Xbox to back up or restore."
            } else {
                "This profile isn't on the Xbox, so its backups can't be restored there."
            };
            ui.colored_label(AMBER, why);
        }
        ui.add_space(4.0);

        if rows.is_empty() {
            empty_state(
                ui,
                "💾",
                "No saves",
                "This profile has no game saves on the Xbox and no backups here.",
            );
            return;
        }

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for r in &rows {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let mut on = self.sv.picked.contains(&r.title_id);
                        if ui
                            .add_enabled(r.console.is_some(), egui::Checkbox::without_text(&mut on))
                            .changed()
                        {
                            if on {
                                self.sv.picked.insert(r.title_id.clone());
                            } else {
                                self.sv.picked.remove(&r.title_id);
                            }
                        }
                        let size = egui::vec2(40.0, 40.0);
                        match self.covers.get(&ctx, &r.title_id, cfg.fetch_covers) {
                            Some(t) => {
                                ui.add(egui::Image::from_texture(&t).fit_to_exact_size(size).corner_radius(4.0));
                            }
                            None => {
                                ui.allocate_exact_size(size, egui::Sense::hover());
                            }
                        }
                        ui.vertical(|ui| {
                            let name = if r.name.is_empty() {
                                r.title_id.clone()
                            } else {
                                r.name.clone()
                            };
                            ui.label(RichText::new(name).strong());
                            let there = match (&r.console, &console) {
                                (Some(g), _) => {
                                    let size: u64 = g.files.iter().map(|f| f.size).sum();
                                    format!("On Xbox: {} file(s), {}", g.files.len(), human_bytes(size))
                                }
                                (None, Some(Ok(_))) if profile.is_some() => "No saves on the Xbox".into(),
                                _ => String::new(),
                            };
                            let latest = r
                                .backups
                                .first()
                                .map(|b| format!("{} backup(s), latest {}", r.backups.len(), b.m.created))
                                .unwrap_or_else(|| "No backups".into());
                            let line = [r.title_id.as_str(), there.as_str(), latest.as_str()]
                                .iter()
                                .filter(|s| !s.is_empty())
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("   ·   ");
                            let resp = ui.weak(line);
                            if let Some(g) = &r.console {
                                resp.on_hover_text(
                                    g.files
                                        .iter()
                                        .map(|f| format!("{}  ({})", f.name, human_bytes(f.size)))
                                        .collect::<Vec<_>>()
                                        .join("\n"),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let (Some(g), Some(p)) = (&r.console, &profile)
                                && ui
                                    .add_enabled(busy.is_none(), egui::Button::new("💾 Back up"))
                                    .on_hover_text("Copy this game's saves to this PC")
                                    .clicked()
                            {
                                self.saves
                                    .backup(&cfg, &ctx, p.clone(), vec![(g.clone(), r.name.clone())]);
                            }
                        });
                    });
                    if !r.backups.is_empty() {
                        egui::CollapsingHeader::new(format!("Backups ({})", r.backups.len()))
                            .id_salt(("save_backups", &pid, &r.title_id))
                            .show(ui, |ui| {
                                for b in &r.backups {
                                    ui.horizontal(|ui| {
                                        ui.label(&b.m.created);
                                        let names: Vec<String> =
                                            b.m.files
                                                .iter()
                                                .map(|f| {
                                                    if f.display.is_empty() {
                                                        f.name.clone()
                                                    } else {
                                                        format!("{} — {}", f.display, f.name)
                                                    }
                                                })
                                                .collect();
                                        ui.weak(format!("{} file(s), {}", b.m.files.len(), human_bytes(b.m.size())))
                                            .on_hover_text(names.join("\n"));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.small_button("🗑").on_hover_text("Delete this backup").clicked() {
                                                self.confirm = Some(Confirm::DeleteBackup(b.clone()));
                                            }
                                            if ui
                                                .small_button("📁")
                                                .on_hover_text(b.dir.display().to_string())
                                                .clicked()
                                            {
                                                open_path(&b.dir);
                                            }
                                            let can = busy.is_none() && !no_host && profile.is_some();
                                            if ui
                                                .add_enabled(can, egui::Button::new("↩ Restore…").small())
                                                .on_hover_text("Put these saves back on the Xbox")
                                                .on_disabled_hover_text(
                                                    "Scan the Xbox first; the profile must be on the console",
                                                )
                                                .clicked()
                                                && let Some(p) = &profile
                                            {
                                                self.confirm = Some(Confirm::RestoreSave {
                                                    backup: b.clone(),
                                                    profile: p.clone(),
                                                });
                                            }
                                        });
                                    });
                                }
                            });
                    }
                });
                ui.add_space(4.0);
            }
        });
    }
}
