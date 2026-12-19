//! The "Title updates" page.

use eframe::egui::{self, RichText};

use super::{AMBER, App, Confirm, GREEN, RED, empty_state};
use crate::library::Row;
use crate::progress::human_bytes;
use crate::updates::{self, Release};

#[derive(Default)]
pub struct UpdatesUi {
    pub selected: Option<String>,
    pub filter: String,
}

impl App {
    pub(super) fn updates_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        let snap = self.library.data.lock().unwrap().clone();
        let games: Vec<Row> = snap.rows.into_iter().filter(|r| r.title_id.is_some()).collect();

        if games.is_empty() {
            empty_state(
                ui,
                "⬇",
                "No games yet",
                "Title updates are looked up for the games in your library and on your Xbox.",
            );
            return;
        }

        // ---- game list
        let filter = self.tu.filter.to_lowercase();
        egui::Panel::left("tu_games")
            .resizable(true)
            .default_size(270.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.tu.filter)
                        .hint_text("🔍 Filter")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for g in &games {
                        let tid = g.title_id.clone().unwrap();
                        if !filter.is_empty()
                            && !g.name.to_lowercase().contains(&filter)
                            && !tid.to_lowercase().contains(&filter)
                        {
                            continue;
                        }
                        let selected = self.tu.selected.as_deref() == Some(tid.as_str());
                        let resp = ui
                            .horizontal(|ui| {
                                match self.covers.get(&ctx, &tid, cfg.fetch_covers) {
                                    Some(t) => {
                                        ui.add(egui::Image::from_texture(&t).fit_to_exact_size(egui::vec2(28.0, 28.0)));
                                    }
                                    None => {
                                        ui.add_space(32.0);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let mut name = RichText::new(&g.name);
                                    if selected {
                                        name = name.color(GREEN).strong();
                                    }
                                    ui.add(egui::Label::new(name).truncate().selectable(false));
                                    let place = match (g.on_console, !g.isos.is_empty() || g.god.is_some()) {
                                        (true, _) => "On Xbox",
                                        (false, true) => "On this PC only",
                                        _ => "",
                                    };
                                    ui.label(RichText::new(format!("{tid}   {place}")).small().weak());
                                });
                            })
                            .response;
                        let resp =
                            ui.interact(resp.rect, ui.make_persistent_id(("tu_row", &tid)), egui::Sense::click());
                        if selected {
                            ui.painter().rect_stroke(
                                resp.rect.expand(2.0),
                                4.0,
                                egui::Stroke::new(1.0, super::XBOX_GREEN),
                                egui::StrokeKind::Outside,
                            );
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(resp.rect.expand(2.0), 4.0, egui::Color32::from_white_alpha(8));
                        }
                        if resp.clicked() {
                            self.tu.selected = Some(tid);
                        }
                        ui.add_space(2.0);
                    }
                });
            });

        let Some(row) = self
            .tu
            .selected
            .as_ref()
            .and_then(|t| games.iter().find(|g| g.title_id.as_ref() == Some(t)))
            .cloned()
        else {
            empty_state(
                ui,
                "👈",
                "Pick a game",
                "Its title updates on XboxUnity show here, matched to your copy of the game.",
            );
            return;
        };
        let tid = row.title_id.clone().unwrap();

        // Look the game up once each time it is picked.
        let (busy, for_this) = {
            let s = self.updates.state.lock().unwrap();
            (s.busy.is_some(), s.title_id.as_deref() == Some(tid.as_str()))
        };
        if !for_this && !busy {
            self.updates.check(&cfg, &ctx, tid.clone());
        }
        let (releases, names, console, busy_text, status) = {
            let s = self.updates.state.lock().unwrap();
            if s.title_id.as_deref() != Some(tid.as_str()) {
                (None, Default::default(), None, s.busy.clone(), None)
            } else {
                (
                    s.releases.clone(),
                    s.names.clone(),
                    s.console.clone(),
                    s.busy.clone(),
                    s.status.clone(),
                )
            }
        };
        let console_ok = console.as_ref().and_then(|c| c.as_ref().ok()).cloned();

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(&row.name);
                if ui.add_enabled(busy_text.is_none(), egui::Button::new("⟳ Check again")).clicked() {
                    self.updates.check(&cfg, &ctx, tid.clone());
                }
            });

            // Which releases of the game do we have?
            let mut mine: Vec<(String, &str)> = Vec::new();
            for m in &row.media_ids {
                let from = if row.god.as_ref().and_then(|g| g.media_id.as_ref()) == Some(m) {
                    "converted"
                } else {
                    "ISO"
                };
                mine.push((m.clone(), from));
            }
            if let Some(c) = &console_ok {
                for m in &c.media_ids {
                    if let Some(e) = mine.iter_mut().find(|e| &e.0 == m) {
                        e.1 = "on Xbox";
                    } else {
                        mine.push((m.clone(), "on Xbox"));
                    }
                }
            }
            ui.weak(format!(
                "Title ID {tid}   ·   your copy: {}",
                if mine.is_empty() {
                    "release unknown".to_string()
                } else {
                    mine.iter().map(|(m, f)| format!("Media ID {m} ({f})")).collect::<Vec<_>>().join(", ")
                }
            ));

            if let Some(what) = &busy_text {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak(what);
                });
            }
            match &status {
                Some(Ok(m)) => {
                    ui.colored_label(GREEN, format!("✔ {m}"));
                }
                Some(Err(e)) => {
                    ui.colored_label(RED, format!("⚠ {e}"));
                }
                None => {}
            }
            if cfg.xbox_host.trim().is_empty() {
                ui.colored_label(AMBER, "⚠ No Xbox address set: you can see the updates, but not install them.");
            } else if let Some(Err(e)) = &console {
                ui.colored_label(AMBER, format!("⚠ Couldn't check the Xbox: {e}"));
            } else if console_ok.is_some() && !row.on_console {
                ui.colored_label(AMBER, "⚠ This game isn't on the Xbox yet. Install the game first; the update needs it.");
            }
            ui.add_space(6.0);

            let Some(releases) = releases else { return };
            if releases.is_empty() {
                empty_state(ui, "✔", "No title updates", "XboxUnity has no updates for this game.");
                return;
            }

            let known: Vec<&String> = mine.iter().map(|(m, _)| m).collect();
            let (matching, others): (Vec<&Release>, Vec<&Release>) =
                releases.iter().partition(|r| known.contains(&&r.media_id));

            // An update is useless without the game, so wait until the game is on the console.
            let game_missing = console_ok.is_some() && !row.on_console;
            let can_install = !cfg.xbox_host.trim().is_empty() && busy_text.is_none() && !game_missing;
            let mut draw = |ui: &mut egui::Ui, r: &Release, yours: bool| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width().min(640.0));
                    ui.horizontal(|ui| {
                        if r.media_id.is_empty() {
                            ui.strong("Any release");
                        } else {
                            ui.strong(format!("Media ID {}", r.media_id));
                        }
                        if yours {
                            ui.colored_label(GREEN, "your copy");
                        }
                    });
                    egui::Grid::new(("tu", &r.media_id)).num_columns(5).spacing([14.0, 6.0]).show(ui, |ui| {
                        for u in &r.updates {
                            ui.label(RichText::new(format!("Title update {}", u.version)).strong());
                            ui.weak(&u.date);
                            ui.weak(human_bytes(u.size));
                            let name = names.get(&u.id);
                            let slot = match (name, &console_ok) {
                                    (Some(n), Some(c)) => c.slot(n, u),
                                    _ => updates::Slot::Empty,
                                };
                                let installed = slot == updates::Slot::Installed;
                            let dest = name.map(|n| updates::remote_path(&cfg, &tid, n));
                            if installed {
                                ui.colored_label(GREEN, "✔ Installed")
                                    .on_hover_text(dest.clone().unwrap_or_default());
                            } else if slot == updates::Slot::Other {
                                ui.weak("another version installed").on_hover_text(
                                    "An update with the same file name is on the console. Installing this one replaces it.",
                                );
                            } else {
                                ui.weak("—");
                            }
                            ui.horizontal(|ui| {
                                let label = if installed { "Reinstall" } else { "Install" };
                                let mut b = ui.add_enabled(can_install, egui::Button::new(label));
                                if let Some(d) = &dest {
                                    let replaces = if slot == updates::Slot::Other {
                                        ", replacing the version installed there"
                                    } else {
                                        ""
                                    };
                                    b = b.on_hover_text(format!("Goes to {d}{replaces}"));
                                }
                                if b.clicked() {
                                    self.updates.install(&cfg, &ctx, tid.clone(), u.clone());
                                }
                                if installed
                                    && let Some(d) = &dest
                                    && ui
                                        .add_enabled(busy_text.is_none(), egui::Button::new(RichText::new("Remove").color(RED)))
                                        .clicked()
                                {
                                    self.confirm = Some(Confirm::RemoveUpdate {
                                        title_id: tid.clone(),
                                        version: u.version,
                                        path: d.clone(),
                                    });
                                }
                            });
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(4.0);
            };

            if matching.is_empty() {
                if !mine.is_empty() {
                    ui.colored_label(
                        AMBER,
                        "XboxUnity has no updates for your release of this game. The ones below are for other releases and won't work with yours.",
                    );
                } else {
                    ui.label(
                        "Which release you have isn't known (convert or upload the game first), so all releases are shown. \
                         An update only works with the release it was made for.",
                    );
                }
                for r in &others {
                    draw(ui, r, false);
                }
            } else {
                for r in &matching {
                    draw(ui, r, true);
                }
                if !others.is_empty() {
                    ui.add_space(4.0);
                    egui::CollapsingHeader::new(format!("Other releases of this game ({})", others.len()))
                        .id_salt(("tu_others", &tid))
                        .show(ui, |ui| {
                            ui.weak("These are for other disc versions and won't work with yours.");
                            for r in &others {
                                draw(ui, r, false);
                            }
                        });
                }
            }
            ui.add_space(8.0);
            ui.weak("Usually only the newest update is needed. The Xbox loads it the next time the game starts.");
        });
    }
}
