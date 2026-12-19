//! The "Aurora art" page: covers, backgrounds, icons and banners on the console.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use eframe::egui::{self, Color32, RichText};

use super::{AMBER, App, DialogResult, GREEN, RED, Tab, empty_state};
use crate::aurora::{Art, ArtGame, ImageSource};

#[derive(Default)]
pub struct ArtUi {
    pub selected: Option<String>,
    pub filter: String,
    pub only_missing: bool,
    pub replace: bool,
    pub icons: bool,
    tex: HashMap<String, egui::TextureHandle>,
    generation: u64,
    requested: Option<(String, u64)>,
}

fn texture(
    tex: &mut HashMap<String, egui::TextureHandle>,
    ctx: &egui::Context,
    key: &str,
    img: &image::RgbaImage,
) -> egui::TextureHandle {
    tex.entry(key.to_string())
        .or_insert_with(|| {
            let ci =
                egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            ctx.load_texture(key, ci, egui::TextureOptions::LINEAR)
        })
        .clone()
}

/// Draw a small "has it / hasn't" chip.
fn chip(ui: &mut egui::Ui, label: &str, on: Option<bool>, tip: &str) {
    let (fg, bg) = match on {
        Some(true) => (Color32::WHITE, super::XBOX_GREEN),
        Some(false) => (ui.visuals().weak_text_color(), ui.visuals().faint_bg_color),
        None => (ui.visuals().weak_text_color(), Color32::TRANSPARENT),
    };
    egui::Frame::new()
        .fill(bg)
        .corner_radius(3.0)
        .inner_margin(egui::Margin::symmetric(4, 0))
        .show(ui, |ui| ui.label(RichText::new(label).small().color(fg)))
        .response
        .on_hover_text(tip);
}

impl App {
    pub(super) fn art_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        let aurora = self.aurora.clone();

        // Rebuild textures when the art changed underneath us.
        let (generation, busy, loaded) = {
            let s = aurora.state.lock().unwrap();
            (s.generation, s.busy.is_some(), s.loaded)
        };
        if generation != self.art.generation {
            self.art.tex.clear();
            self.art.generation = generation;
        }

        if cfg.xbox_host.trim().is_empty() {
            empty_state(
                ui,
                "🖼",
                "Set your Xbox's address first",
                "Aurora art is read from and written to the console over FTP.",
            );
            if ui.vertical_centered(|ui| ui.button("Open settings")).inner.clicked() {
                self.tab = Tab::Settings;
            }
            return;
        }

        // ---- toolbar
        ui.horizontal(|ui| {
            let label = if loaded {
                "⟳ Reload from Xbox"
            } else {
                "Load games from Aurora"
            };
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                aurora.refresh(&cfg, &ctx);
            }
            if let Some(rev) = &aurora.state.lock().unwrap().revision {
                ui.weak(format!("Aurora {rev}"));
            }
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.art.filter)
                    .hint_text("🔍 Filter")
                    .desired_width(160.0),
            );
            ui.checkbox(&mut self.art.only_missing, "Missing a cover");
        });

        // ---- bulk
        ui.horizontal(|ui| {
            let bulk_running = busy && aurora.state.lock().unwrap().bulk.as_ref().is_some_and(|b| !b.done);
            if bulk_running {
                if ui.button("⏹ Stop").clicked() {
                    aurora.bulk_cancel.store(true, Ordering::Relaxed);
                }
            } else if ui
                .add_enabled(
                    loaded && !busy,
                    egui::Button::new(RichText::new("✨ Fetch missing art for every game").strong()),
                )
                .on_hover_text("Downloads covers from XboxUnity (or the Internet Archive's copy of it) and uploads them in Aurora's format")
                .clicked()
            {
                aurora.bulk(&cfg, &ctx, self.art.replace, self.art.icons);
            }
            ui.checkbox(&mut self.art.icons, "Icons too");
            ui.checkbox(&mut self.art.replace, "Replace existing art");
        });

        // ---- status line
        {
            let s = aurora.state.lock().unwrap();
            if let Some(b) = s.bulk.as_ref().filter(|b| !b.done)
                && b.total > 0
            {
                ui.add(
                    egui::ProgressBar::new(b.position as f32 / b.total as f32)
                        .text(format!("{}/{}  {}", b.position, b.total, b.current)),
                );
            }
            match (&s.busy, &s.status) {
                (Some(what), _) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak(what);
                    });
                }
                (None, Some(Ok(msg))) => {
                    ui.colored_label(GREEN, format!("✔ {msg}"));
                }
                (None, Some(Err(e))) => {
                    ui.colored_label(RED, format!("⚠ {e}"));
                }
                _ => {}
            }
            if let Some(b) = s.bulk.as_ref().filter(|b| b.done && !b.failed.is_empty()) {
                ui.collapsing(
                    RichText::new(format!("{} game(s) failed", b.failed.len())).color(AMBER),
                    |ui| {
                        for f in &b.failed {
                            ui.weak(f);
                        }
                    },
                );
            }
        }
        ui.separator();

        if !loaded {
            empty_state(
                ui,
                "🖼",
                "Cover art for Aurora",
                "Load the game list from Aurora, then pick covers from XboxUnity, use your own pictures,\n\
                 or fetch everything that's missing in one go. Aurora must be running on the console.",
            );
            return;
        }

        let games: Vec<ArtGame> = aurora.state.lock().unwrap().games.clone();
        if games.is_empty() {
            empty_state(
                ui,
                "🎮",
                "Aurora has no games yet",
                "Let Aurora scan its paths, then reload.",
            );
            return;
        }

        // ---- game list
        let filter = self.art.filter.to_lowercase();
        egui::Panel::left("art_games")
            .resizable(true)
            .default_size(270.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for g in &games {
                        let name = g.game.title_name.to_lowercase();
                        if !filter.is_empty()
                            && !name.contains(&filter)
                            && !g.title_id().to_lowercase().contains(&filter)
                        {
                            continue;
                        }
                        if self.art.only_missing && g.presence.is_some_and(|p| p.cover) {
                            continue;
                        }
                        let key = g.key();
                        let selected = self.art.selected.as_deref() == Some(key.as_str());
                        let resp = ui
                            .horizontal(|ui| {
                                let tex = self.covers.get(&ctx, &g.title_id(), cfg.fetch_covers);
                                match tex {
                                    Some(t) => {
                                        ui.add(egui::Image::from_texture(&t).fit_to_exact_size(egui::vec2(28.0, 28.0)));
                                    }
                                    None => {
                                        ui.add_space(32.0);
                                    }
                                }
                                ui.vertical(|ui| {
                                    let mut name = RichText::new(&g.game.title_name);
                                    if selected {
                                        name = name.color(GREEN).strong();
                                    }
                                    ui.add(egui::Label::new(name).truncate().selectable(false));
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        let p = g.presence;
                                        chip(ui, "Cover", p.map(|p| p.cover), "Cover (GC file)");
                                        chip(ui, "Back", p.map(|p| p.background), "Background (BK file)");
                                        chip(ui, "Icon", p.map(|p| p.icon_banner), "Icon and banner (GL file)");
                                        chip(ui, "Shots", p.map(|p| p.screenshots), "Screenshots (SS file)");
                                    });
                                });
                            })
                            .response;
                        let resp =
                            ui.interact(resp.rect, ui.make_persistent_id(("artrow", &key)), egui::Sense::click());
                        if selected {
                            ui.painter().rect_stroke(
                                resp.rect.expand(2.0),
                                4.0,
                                egui::Stroke::new(1.0, super::XBOX_GREEN),
                                egui::StrokeKind::Outside,
                            );
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(resp.rect.expand(2.0), 4.0, Color32::from_white_alpha(8));
                        }
                        if resp.clicked() {
                            self.art.selected = Some(key);
                        }
                        ui.add_space(2.0);
                    }
                });
            });

        // ---- details of the selected game
        let Some(game) = self
            .art
            .selected
            .as_ref()
            .and_then(|k| games.iter().find(|g| &g.key() == k))
            .cloned()
        else {
            empty_state(
                ui,
                "👈",
                "Pick a game",
                "Its cover, background, icon and banner show here.",
            );
            return;
        };
        let key = game.key();

        // Load the selected game's art once per change.
        let have = aurora
            .state
            .lock()
            .unwrap()
            .previews
            .contains_key(&(key.clone(), Art::Cover));
        let want = (key.clone(), generation);
        if !have && !busy && self.art.requested.as_ref() != Some(&want) {
            self.art.requested = Some(want);
            aurora.load_previews(&cfg, &ctx, game.clone());
        }

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.heading(&game.game.title_name);
            ui.weak(format!(
                "Title ID {}   ·   Aurora folder GameData/{}",
                game.title_id(),
                game.game.ids.folder_name()
            ));
            ui.add_space(6.0);

            let previews: Vec<(Art, Option<Option<image::RgbaImage>>)> = {
                let s = aurora.state.lock().unwrap();
                Art::ALL
                    .iter()
                    .map(|a| (*a, s.previews.get(&(key.clone(), *a)).cloned()))
                    .collect()
            };

            for pair in previews.chunks(2) {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                    for (art, img) in pair.iter().cloned() {
                        let box_size = match art {
                            Art::Cover => egui::vec2(240.0, 160.0),
                            Art::Background => egui::vec2(240.0, 135.0),
                            Art::Icon => egui::vec2(64.0, 64.0),
                            Art::Banner => egui::vec2(240.0, 54.0),
                        };
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(240.0);
                                ui.strong(art.label());
                                match &img {
                                    Some(Some(img)) => {
                                        let t = texture(&mut self.art.tex, &ctx, &format!("{key}/{art:?}"), img);
                                        ui.add(egui::Image::from_texture(&t).max_size(box_size).corner_radius(3.0));
                                    }
                                    other => {
                                        let (rect, _) = ui.allocate_exact_size(box_size, egui::Sense::hover());
                                        ui.painter().rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
                                        let text = if other.is_none() { "…" } else { "none" };
                                        ui.painter().text(
                                            rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            text,
                                            egui::FontId::proportional(14.0),
                                            ui.visuals().weak_text_color(),
                                        );
                                    }
                                }
                                ui.horizontal(|ui| {
                                    ui.add_enabled_ui(!busy, |ui| {
                                        if ui.small_button("From file…").clicked() {
                                            let g = game.clone();
                                            self.dialog(move || {
                                                rfd::FileDialog::new()
                                                    .set_title(format!(
                                                        "Choose a {} picture",
                                                        art.label().to_lowercase()
                                                    ))
                                                    .add_filter(
                                                        "Pictures",
                                                        &[
                                                            "png", "jpg", "jpeg", "bmp", "webp", "gif", "PNG", "JPG",
                                                            "JPEG",
                                                        ],
                                                    )
                                                    .pick_file()
                                                    .map(|path| DialogResult::ArtFile { game: g, art, path })
                                            });
                                        }
                                        if art == Art::Cover && ui.small_button("Search online").clicked() {
                                            aurora.search_covers(&cfg, &ctx, game.title_id());
                                        }
                                        if art == Art::Icon
                                            && ui
                                                .small_button("From XboxUnity")
                                                .on_hover_text("The same icon the library shows")
                                                .clicked()
                                        {
                                            aurora.apply(
                                                &cfg,
                                                &ctx,
                                                game.clone(),
                                                Art::Icon,
                                                ImageSource::XboxUnityIcon,
                                            );
                                        }
                                        if matches!(img, Some(Some(_)))
                                            && ui.small_button(RichText::new("Remove").color(RED)).clicked()
                                        {
                                            aurora.remove(&cfg, &ctx, game.clone(), art);
                                        }
                                    });
                                });
                            })
                        });
                    }
                });
            }

            // Online results for this game.
            let tid = game.title_id();
            let candidates: Vec<(String, String, Option<image::RgbaImage>)> = {
                let s = aurora.state.lock().unwrap();
                if s.candidates_for.as_deref() == Some(tid.as_str()) {
                    s.candidates
                        .iter()
                        .map(|c| (c.label.clone(), c.image_url.clone(), c.thumb.clone()))
                        .collect()
                } else {
                    Vec::new()
                }
            };
            if !candidates.is_empty() {
                ui.add_space(8.0);
                ui.heading("Covers found online");
                for (row, chunk) in candidates.chunks(3).enumerate() {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        for (j, (label, url, thumb)) in chunk.iter().enumerate() {
                            let i = row * 3 + j;
                            egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.set_width(165.0);
                                ui.vertical(|ui| {
                                    let size = egui::vec2(165.0, 110.0);
                                    match &thumb {
                                        Some(img) => {
                                            let t = texture(&mut self.art.tex, &ctx, &format!("cand/{tid}/{i}"), img);
                                            ui.add(egui::Image::from_texture(&t).max_size(size).corner_radius(3.0));
                                        }
                                        None => {
                                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                            ui.painter().rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
                                        }
                                    }
                                    ui.add(egui::Label::new(RichText::new(label).small()).truncate());
                                    if ui.add_enabled(!busy, egui::Button::new("Use as cover")).clicked() {
                                        aurora.apply(
                                            &cfg,
                                            &ctx,
                                            game.clone(),
                                            Art::Cover,
                                            ImageSource::Url(url.clone()),
                                        );
                                    }
                                });
                            });
                        }
                    });
                }
            }
        });
    }
}
