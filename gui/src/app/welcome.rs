//! The setup guide shown on first start (and from Settings): folders, the
//! Xbox, then the optional automatic behaviours, all off until ticked.

use std::path::Path;

use eframe::egui::{self, RichText};

use super::{AMBER, App, DialogResult, FolderField, GREEN, RED, Tab};

const STEPS: [&str; 4] = ["Folders", "Your Xbox", "Options", "Done"];

/// Which page of the guide is showing; 0 is the welcome page.
#[derive(Default)]
pub struct Welcome {
    step: usize,
    advanced: bool,
}

impl Welcome {
    /// Start at the welcome page.
    pub fn new() -> Self {
        Self::default()
    }
}

/// "12 ISOs", "empty", "will be created".
fn folder_note(dir: &Path, iso: bool) -> (String, egui::Color32) {
    match std::fs::read_dir(dir) {
        Ok(rd) => {
            if iso {
                let n = rd
                    .flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("iso")))
                    .count();
                if n > 0 {
                    return (format!("✔ {n} ISO file(s) here"), GREEN);
                }
                ("✔ Found (no .iso files in it yet)".into(), GREEN)
            } else {
                ("✔ Found".into(), GREEN)
            }
        }
        Err(_) if dir.exists() => ("⚠ Can't be read".into(), AMBER),
        Err(_) => ("Will be created when you finish".into(), egui::Color32::GRAY),
    }
}

impl App {
    pub(super) fn open_welcome(&mut self) {
        self.draft = self.cfg();
        self.welcome = Some(Welcome::new());
    }

    /// Save what the guide set, create the folders, go to the library.
    fn finish_welcome(&mut self, ctx: &egui::Context) {
        for d in [self.draft.iso_dir(), self.draft.god_dir(), self.draft.saves_dir()] {
            if let Err(e) = std::fs::create_dir_all(&d) {
                self.notify(format!("Couldn't create {}: {e}", d.display()));
            }
        }
        self.save_settings(ctx);
        self.welcome = None;
        self.tab = Tab::Library;
        self.notify("All set. Add ISOs or drop them on the window to start.");
    }

    pub(super) fn welcome_window(&mut self, ctx: &egui::Context) {
        let Some(w) = &self.welcome else { return };
        let step = w.step;
        let mut next: Option<usize> = None;
        let mut finish = false;
        let mut skip = false;
        let mut pick = None;

        egui::Modal::new(egui::Id::unique("welcome")).show(ctx, |ui| {
            ui.set_width(600.0);
            // Progress through the steps.
            if step > 0 {
                ui.horizontal(|ui| {
                    for (i, name) in STEPS.iter().enumerate() {
                        let n = i + 1;
                        let text = RichText::new(format!("{n} {name}"));
                        let text = match n.cmp(&step) {
                            std::cmp::Ordering::Less => text.color(GREEN),
                            std::cmp::Ordering::Equal => text.strong(),
                            std::cmp::Ordering::Greater => text.weak(),
                        };
                        ui.label(text);
                        if n < STEPS.len() {
                            ui.weak("›");
                        }
                    }
                });
                ui.separator();
            }

            ui.scope(|ui| {
                ui.set_min_height(if step == 0 { 408.0 } else { 370.0 });
            match step {
                0 => {
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::from_texture(&self.logo).fit_to_exact_size(egui::vec2(72.0, 72.0)));
                        ui.heading("Welcome to Xbox 360 Suite");
                    });
                    ui.add_space(6.0);
                    ui.label(
                        "This app converts your Xbox 360 ISOs to Games on Demand and copies them to a modded \
                         console over your network. It also handles cover art for Aurora, title updates, DLC \
                         and save backups.",
                    );
                    ui.add_space(4.0);
                    ui.label("A few quick steps get you ready:");
                    for (i, s) in [
                        "choose where your ISOs and converted games are kept,",
                        "find your Xbox on the network,",
                        "pick which things, if any, the app may do on its own.",
                    ]
                    .iter()
                    .enumerate()
                    {
                        ui.label(format!("   {}. {s}", i + 1));
                    }
                    ui.add_space(4.0);
                    ui.weak("Nothing is converted, uploaded or downloaded until you ask. You can change everything later in Settings.");
                }
                1 => {
                    ui.heading("Where are your games?");
                    ui.label("Pick the folders the app works with. The defaults are fine if you have nothing set up yet.");
                    ui.add_space(6.0);
                    let d = &mut self.draft;
                    let rows: [(&str, &str, FolderField); 3] = [
                        ("ISO folder", "Where your .iso files are (or will be).", FolderField::Iso),
                        (
                            "Converted games",
                            "Where converted (Games on Demand) copies are written before they go to the Xbox.",
                            FolderField::God,
                        ),
                        ("Save backups", "Where backups of your game saves are kept.", FolderField::Saves),
                    ];
                    for (label, help, field) in rows {
                        ui.label(RichText::new(label).strong());
                        ui.weak(help);
                        let (text, dir, iso) = match field {
                            FolderField::Iso => { let dir = crate::config::expand_tilde(&d.iso_dir); (&mut d.iso_dir, dir, true) },
                            FolderField::God => { let dir = crate::config::expand_tilde(&d.god_dir); (&mut d.god_dir, dir, false) },
                            FolderField::Saves => { let dir = crate::config::expand_tilde(&d.saves_dir); (&mut d.saves_dir, dir, false) },
                        };
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(text).desired_width(440.0));
                            if ui.button("Browse…").clicked() {
                                pick = Some((field, dir.clone()));
                            }
                        });
                        let (note, col) = folder_note(&dir, iso);
                        ui.colored_label(col, RichText::new(note).small());
                        ui.add_space(6.0);
                    }
                }
                2 => {
                    ui.heading("Find your Xbox");
                    ui.label(
                        "On the console, start Aurora or FreeStyle Dash with its FTP server on. Then search for it, \
                         or type its IP address (Aurora shows it at the bottom of the screen).",
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Address");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft.xbox_host)
                                .hint_text("192.168.1.x")
                                .desired_width(160.0),
                        );
                        let running = self.discover.lock().unwrap().running;
                        if ui.add_enabled(!running, egui::Button::new("🔍 Search the network")).clicked() {
                            self.start_discover(ctx);
                        }
                        if running {
                            ui.spinner();
                        }
                    });
                    {
                        let d = self.discover.lock().unwrap();
                        match &d.result {
                            Some(Ok(v)) if v.is_empty() && !d.running => {
                                ui.colored_label(
                                    AMBER,
                                    "No FTP server found. Is the Xbox on, on the same network, with its FTP server on?",
                                );
                            }
                            Some(Ok(v)) => {
                                for f in v {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(f.ip.to_string()).monospace().strong());
                                        if f.likely_xbox {
                                            ui.colored_label(GREEN, "Xbox");
                                        }
                                        ui.add(egui::Label::new(RichText::new(&f.banner).weak()).truncate());
                                        if ui.button("Use").clicked() {
                                            self.draft.xbox_host = f.ip.to_string();
                                        }
                                    });
                                }
                            }
                            Some(Err(e)) => {
                                ui.colored_label(RED, e);
                            }
                            None => {}
                        }
                    }
                    ui.add_space(4.0);
                    let advanced = &mut self.welcome.as_mut().unwrap().advanced;
                    ui.checkbox(advanced, "Show FTP login and folder");
                    if *advanced {
                        let d = &mut self.draft;
                        egui::Grid::new("welcome_ftp").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            ui.label("Port");
                            ui.add(egui::DragValue::new(&mut d.ftp_port).range(1..=65535));
                            ui.end_row();
                            ui.label("FTP user");
                            ui.add(egui::TextEdit::singleline(&mut d.ftp_user).desired_width(160.0));
                            ui.end_row();
                            ui.label("FTP password");
                            ui.add(egui::TextEdit::singleline(&mut d.ftp_pass).password(true).desired_width(160.0));
                            ui.end_row();
                            ui.label("Games folder on the Xbox");
                            ui.add(egui::TextEdit::singleline(&mut d.remote_path).desired_width(320.0));
                            ui.end_row();
                        });
                        ui.weak("Aurora and FreeStyle Dash use xboxftp / xboxftp unless you changed it.");
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let testing = *self.testing.lock().unwrap();
                        let has_host = !self.draft.xbox_host.trim().is_empty();
                        if ui
                            .add_enabled(!testing && has_host, egui::Button::new("🔌 Test the connection"))
                            .clicked()
                        {
                            self.test_connection(self.draft.clone());
                        }
                        if testing {
                            ui.spinner();
                        }
                    });
                    if let Some(r) = self.conn_test.lock().unwrap().as_ref() {
                        match r {
                            Ok(m) => ui.colored_label(GREEN, format!("✔ {m}")),
                            Err(e) => ui.colored_label(RED, format!("✖ {e}")),
                        };
                    }
                    if self.draft.xbox_host.trim().is_empty() {
                        ui.weak("No Xbox at hand? Go on; you can set it later with Discover (bottom left).");
                    }
                }
                3 => {
                    ui.heading("What may the app do on its own?");
                    ui.label("All of these are off unless you tick them. You can change them any time in Settings.");
                    ui.add_space(6.0);
                    let d = &mut self.draft;
                    let opt = |ui: &mut egui::Ui, v: &mut bool, title: &str, help: &str| {
                        ui.checkbox(v, RichText::new(title).strong());
                        ui.indent(title, |ui| ui.weak(help));
                        ui.add_space(4.0);
                    };
                    opt(
                        ui,
                        &mut d.upload_after_convert,
                        "Upload games after converting them",
                        "Otherwise converted games wait in the library until you press Upload.",
                    );
                    opt(
                        ui,
                        &mut d.fetch_covers,
                        "Show game icons",
                        "Downloads each game's icon from XboxUnity for the library and other pages.",
                    );
                    opt(
                        ui,
                        &mut d.embed_icon,
                        "Put the game's icon in converted games",
                        "Downloads the icon from XboxUnity while converting, so the dashboard shows it.",
                    );
                    opt(
                        ui,
                        &mut d.delete_after_upload,
                        "Delete the converted copy after uploading",
                        "Frees disk space once the game is safely on the Xbox.",
                    );
                    let mut delete_isos = !d.keep_isos;
                    opt(
                        ui,
                        &mut delete_isos,
                        "Delete each ISO after converting it",
                        "Frees disk space; the converted game is kept.",
                    );
                    d.keep_isos = !delete_isos;
                }
                _ => {
                    ui.heading("You're ready");
                    let d = &self.draft;
                    let yes_no = |b: bool| if b { "on" } else { "off" };
                    egui::Grid::new("welcome_sum").num_columns(2).spacing([14.0, 4.0]).show(ui, |ui| {
                        ui.weak("ISOs");
                        ui.label(&d.iso_dir);
                        ui.end_row();
                        ui.weak("Converted games");
                        ui.label(&d.god_dir);
                        ui.end_row();
                        ui.weak("Save backups");
                        ui.label(&d.saves_dir);
                        ui.end_row();
                        ui.weak("Xbox");
                        ui.label(if d.xbox_host.trim().is_empty() { "not set yet" } else { d.xbox_host.as_str() });
                        ui.end_row();
                        ui.weak("Upload after converting");
                        ui.label(yes_no(d.upload_after_convert));
                        ui.end_row();
                        ui.weak("Game icons");
                        ui.label(yes_no(d.fetch_covers));
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                    ui.label("Next: open the Library, add your ISOs (or drop them on the window), then Convert and Upload.");
                    ui.weak("You can run this guide again from Settings.");
                }
            }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                // Skip on the left; Back then the main button on the right,
                // so the main button always sits in the corner.
                if ui
                    .button("Skip for now")
                    .on_hover_text("Keep the defaults; you can set things up in Settings")
                    .clicked()
                {
                    skip = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if step == 0 {
                        if ui.button(RichText::new("Get started").strong().color(GREEN)).clicked() {
                            next = Some(1);
                        }
                    } else if step < STEPS.len() {
                        if ui.button(RichText::new("Next ›").strong()).clicked() {
                            next = Some(step + 1);
                        }
                    } else if ui.button(RichText::new("✔ Finish").strong().color(GREEN)).clicked() {
                        finish = true;
                    }
                    if step > 0 && ui.button("‹ Back").clicked() {
                        next = Some(step - 1);
                    }
                });
            });
        });

        if let Some((field, start)) = pick {
            self.dialog(move || {
                rfd::FileDialog::new()
                    .set_directory(start)
                    .pick_folder()
                    .map(|p| DialogResult::Folder(field, p))
            });
        }
        if let Some(n) = next
            && let Some(w) = &mut self.welcome
        {
            w.step = n;
        }
        if finish {
            self.finish_welcome(ctx);
        } else if skip {
            self.welcome = None;
            self.draft = self.cfg();
            self.tab = Tab::Settings;
        }
    }
}
