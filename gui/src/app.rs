//! The main window.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{self, Color32, RichText};

use crate::aurora::{Art, ArtGame, Aurora, ImageSource};
use crate::config::{self, Config};
use crate::console::{Console, Op};
use crate::convert;
use crate::covers::Covers;
use crate::discovery::{self, Found};
use crate::jobs::{Queue, Stage};
use crate::library::{Library, Row};
use crate::progress::{human_bytes, human_duration};
use crate::xbox;

mod addons;
mod art;
mod saves;
mod storage;
mod updates;
mod welcome;

const GREEN: Color32 = Color32::from_rgb(0x4c, 0xc2, 0x4c);
const XBOX_GREEN: Color32 = Color32::from_rgb(0x10, 0x7c, 0x10);
const RED: Color32 = Color32::from_rgb(0xe0, 0x5a, 0x4f);
const AMBER: Color32 = Color32::from_rgb(0xe8, 0xb0, 0x3a);

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Library,
    Queue,
    Art,
    Updates,
    Addons,
    Saves,
    Storage,
    Console,
    Settings,
    Log,
}

/// Which games the library shows.
#[derive(PartialEq, Clone, Copy)]
enum LibView {
    All,
    NotConverted,
    NotOnXbox,
    OnXbox,
}

#[derive(Clone, Copy, PartialEq)]
enum FolderField {
    Iso,
    God,
    Saves,
}

enum DialogResult {
    AddIsos(Vec<PathBuf>),
    Folder(FolderField, PathBuf),
    EnvFile(PathBuf),
    Download { remote: String, local: PathBuf },
    AddPackages(Vec<PathBuf>),
    ArtFile { game: ArtGame, art: Art, path: PathBuf },
}

enum Confirm {
    DeleteRemote {
        path: String,
        is_dir: bool,
    },
    DeleteLocal {
        path: PathBuf,
        what: String,
    },
    SendAll {
        converts: Vec<PathBuf>,
        uploads: Vec<(PathBuf, String, String)>,
    },
    RemoveUpdate {
        title_id: String,
        version: u32,
        path: String,
    },
    RestoreSave {
        backup: crate::saves::Backup,
        profile: crate::saves::Profile,
    },
    DeleteBackup(crate::saves::Backup),
    DeleteLeftovers(Vec<crate::storage::Finding>),
}

#[derive(Default)]
struct Discover {
    running: bool,
    result: Option<Result<Vec<Found>, String>>,
}

pub struct App {
    tab: Tab,
    config: Arc<Mutex<Config>>,
    draft: Config,
    queue: Queue,
    library: Library,
    console: Console,
    covers: Covers,
    filter: String,
    view: LibView,
    focus_filter: bool,
    aurora: Aurora,
    art: art::ArtUi,
    updates: crate::updates::Updates,
    tu: updates::UpdatesUi,
    addons: addons::AddonsUi,
    saves: crate::saves::Saves,
    sv: saves::SavesUi,
    storage: crate::storage::Storage,
    st: storage::StorageUi,
    /// Paths given on the command line ("Open with"), handled like a drop.
    opened: Vec<PathBuf>,
    discover: Arc<Mutex<Discover>>,
    show_discover: bool,
    conn_test: Arc<Mutex<Option<Result<String, String>>>>,
    testing: Arc<Mutex<bool>>,
    confirm: Option<Confirm>,
    rename: Option<(String, String)>,
    new_folder: Option<String>,
    dialogs: Arc<Mutex<Vec<DialogResult>>>,
    toast: Option<(String, Instant)>,
    first_run: bool,
    welcome: Option<welcome::Welcome>,
    logo: egui::TextureHandle,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let ctx = cc.egui_ctx.clone();
        ctx.set_theme(egui::Theme::Dark);
        ctx.style_mut_of(egui::Theme::Dark, |s| {
            s.visuals.selection.bg_fill = XBOX_GREEN;
            s.visuals.hyperlink_color = GREEN;
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(8.0, 4.0);
        });

        let first_run = !config::config_path().exists();
        let cfg = Config::load();
        let config = Arc::new(Mutex::new(cfg.clone()));
        let queue = Queue::new(config.clone(), ctx.clone());
        let library = Library::default();
        library.refresh(cfg.clone(), true, ctx.clone());
        let console = Console::default();
        console.state.lock().unwrap().path = cfg.remote_base();

        App {
            tab: if first_run { Tab::Settings } else { Tab::Library },
            draft: cfg,
            config,
            queue,
            library,
            console,
            covers: Covers::new(ctx),
            filter: String::new(),
            view: LibView::All,
            focus_filter: false,
            aurora: Aurora::default(),
            art: art::ArtUi::default(),
            updates: Default::default(),
            tu: Default::default(),
            addons: Default::default(),
            saves: Default::default(),
            sv: Default::default(),
            storage: Default::default(),
            st: Default::default(),
            opened: std::env::args_os()
                .skip(1)
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect(),
            discover: Arc::default(),
            show_discover: false,
            conn_test: Arc::default(),
            testing: Arc::default(),
            confirm: None,
            rename: None,
            new_folder: None,
            dialogs: Arc::default(),
            toast: None,
            first_run,
            welcome: first_run.then(welcome::Welcome::new),
            logo: {
                let img = image::load_from_memory(include_bytes!("../assets/icon-256.png"))
                    .expect("bundled icon")
                    .to_rgba8();
                let ci = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    img.as_raw(),
                );
                cc.egui_ctx.load_texture("logo", ci, egui::TextureOptions::LINEAR)
            },
        }
    }

    fn cfg(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn refresh_library(&self, ctx: &egui::Context, console: bool) {
        self.library.refresh(self.cfg(), console, ctx.clone());
    }

    fn dialog(&self, f: impl FnOnce() -> Option<DialogResult> + Send + 'static) {
        let slot = self.dialogs.clone();
        std::thread::spawn(move || {
            if let Some(r) = f() {
                slot.lock().unwrap().push(r);
            }
        });
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        let changed_console = {
            let c = self.config.lock().unwrap();
            c.xbox_host != self.draft.xbox_host || c.remote_path != self.draft.remote_path
        };
        *self.config.lock().unwrap() = self.draft.clone();
        match self.draft.save() {
            Ok(()) => self.notify(format!("Settings saved to {}", config::config_path().display())),
            Err(e) => self.notify(format!("Could not save settings: {e:#}")),
        }
        if changed_console {
            self.console.state.lock().unwrap().path = self.draft.remote_base();
        }
        self.first_run = false;
        self.refresh_library(ctx, true);
    }

    fn test_connection(&self, cfg: Config) {
        let out = self.conn_test.clone();
        let testing = self.testing.clone();
        *testing.lock().unwrap() = true;
        *out.lock().unwrap() = None;
        std::thread::spawn(move || {
            let r = (|| -> anyhow::Result<String> {
                let mut ftp = xbox::connect(&cfg)?;
                let welcome = ftp.get_welcome_msg().unwrap_or("").trim().to_string();
                let base = cfg.remote_base();
                let n = xbox::list(&mut ftp, &base).map(|v| v.len());
                let _ = ftp.quit();
                Ok(match n {
                    Ok(n) => format!("Connected. {welcome}  {base} holds {n} item(s)."),
                    Err(_) => format!(
                        "Connected ({welcome}), but {base} does not exist yet. It will be created on the first upload."
                    ),
                })
            })();
            *out.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            *testing.lock().unwrap() = false;
        });
    }

    fn start_discover(&self, ctx: &egui::Context) {
        let d = self.discover.clone();
        {
            let mut g = d.lock().unwrap();
            if g.running {
                return;
            }
            g.running = true;
            g.result = None;
        }
        let port = self.cfg().ftp_port;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = discovery::scan(port);
            let mut g = d.lock().unwrap();
            g.running = false;
            g.result = Some(r);
            ctx.request_repaint();
        });
    }

    /// Queue whatever was dropped: ISOs to convert, GOD folders to upload.
    fn handle_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let upload = self.cfg().upload_after_convert;
        let (mut isos, mut gods) = (0, 0);
        let mut pkgs = Vec::new();
        for p in paths {
            if p.is_file() && convert::is_iso(&p) {
                self.queue.add_convert(p, upload);
                isos += 1;
            } else if p.is_file() && crate::packages::sniff(&p) {
                pkgs.push(p);
            } else if p.is_dir() {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if convert::is_title_id(&name) {
                    self.queue.add_upload(p.clone(), name.clone(), name.to_uppercase());
                    gods += 1;
                    continue;
                }
                for iso in convert::scan_iso_dir(&p) {
                    self.queue.add_convert(iso, upload);
                    isos += 1;
                }
                let before = isos + gods;
                for g in convert::scan_god_dir(&p) {
                    self.queue.add_upload(g.path, g.name.unwrap_or_default(), g.title_id);
                    gods += 1;
                }
                if isos + gods == before && crate::packages::scan(&p).iter().any(|r| r.is_ok()) {
                    pkgs.push(p);
                }
            }
        }
        if !pkgs.is_empty() {
            // Packages are only listed for review; the user presses Install.
            self.add_packages(pkgs, ctx);
            if isos + gods > 0 {
                self.notify(format!(
                    "Queued {isos} ISO(s) to convert and {gods} game(s) to upload. Packages are waiting on the DLC & add-ons page."
                ));
            }
            return;
        }
        if isos + gods == 0 {
            self.notify("Nothing to do: drop .iso files, GOD (Title ID) folders, DLC or other packages.");
        } else {
            self.notify(format!("Queued {isos} ISO(s) to convert and {gods} game(s) to upload."));
            self.tab = Tab::Queue;
        }
    }

    // ---------------------------------------------------------------- tabs

    fn library_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        let snap = self.library.data.lock().unwrap().clone();

        ui.horizontal(|ui| {
            if ui.button("➕ Add ISOs…").clicked() {
                let dir = cfg.iso_dir();
                self.dialog(move || {
                    rfd::FileDialog::new()
                        .set_title("Choose Xbox 360 ISOs")
                        .add_filter("Xbox 360 ISO", &["iso", "ISO"])
                        .set_directory(dir)
                        .pick_files()
                        .map(DialogResult::AddIsos)
                });
            }
            let scanning = self.library.is_scanning();
            if ui.add_enabled(!scanning, egui::Button::new("⟳ Refresh")).clicked() {
                self.refresh_library(&ctx, true);
            }
            if scanning {
                ui.spinner();
                ui.weak("Scanning…");
            }
            ui.separator();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("🔍 Filter by name or Title ID  (Ctrl+F)")
                    .desired_width(240.0),
            );
            if std::mem::take(&mut self.focus_filter) {
                resp.request_focus();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.drive_picker(ui, &snap.drives);
            });
        });

        let to_convert: Vec<&Row> = snap
            .rows
            .iter()
            .filter(|r| !r.isos.is_empty() && r.god.is_none() && r.iso_error.is_none() && !r.on_console)
            .collect();
        let to_upload: Vec<&Row> = snap.rows.iter().filter(|r| r.god.is_some() && !r.on_console).collect();
        ui.horizontal(|ui| {
            let count = |v: LibView| snap.rows.iter().filter(|r| v.shows(r)).count();
            for (v, label) in [
                (LibView::All, "All"),
                (LibView::NotConverted, "Not converted"),
                (LibView::NotOnXbox, "Not on Xbox"),
                (LibView::OnXbox, "On Xbox"),
            ] {
                let text = format!("{label}  {}", count(v));
                ui.selectable_value(&mut self.view, v, text);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let n = to_convert.len() + to_upload.len();
                let send = ui.add_enabled(
                    n > 0,
                    egui::Button::new(RichText::new(format!("🚀 Send everything new to the Xbox ({n})")).strong()),
                );
                if send
                    .on_hover_text(
                        "Convert every ISO that isn't converted yet and upload every game that isn't on the console",
                    )
                    .clicked()
                {
                    self.confirm = Some(Confirm::SendAll {
                        converts: to_convert
                            .iter()
                            .flat_map(|r| r.isos.iter().map(|i| i.0.clone()))
                            .collect(),
                        uploads: to_upload
                            .iter()
                            .map(|r| {
                                let g = r.god.as_ref().unwrap();
                                (g.path.clone(), r.name.clone(), g.title_id.clone())
                            })
                            .collect(),
                    });
                }
            });
        });

        if let Some(e) = &snap.console_error {
            ui.colored_label(AMBER, format!("⚠ Couldn't read the console: {e}"));
        } else if cfg.xbox_host.trim().is_empty() {
            ui.colored_label(AMBER, "⚠ No Xbox address set. Use Discover (bottom left) or Settings.");
        }
        ui.separator();

        if snap.rows.is_empty() && !self.library.is_scanning() {
            empty_state(
                ui,
                "💿",
                "No games yet",
                &format!(
                    "Drag .iso files onto this window, use Add ISOs, or put them in {}.",
                    cfg.iso_dir().display()
                ),
            );
            return;
        }

        let filter = self.filter.to_lowercase();
        let rows: Vec<Row> = snap
            .rows
            .into_iter()
            .filter(|r| self.view.shows(r))
            .filter(|r| {
                filter.is_empty()
                    || r.name.to_lowercase().contains(&filter)
                    || r.title_id.as_deref().unwrap_or("").to_lowercase().contains(&filter)
            })
            .collect();

        egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("library")
                .num_columns(6)
                .striped(true)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("");
                    ui.strong("Game");
                    ui.strong("ISO");
                    ui.strong("Converted");
                    ui.strong("On Xbox");
                    ui.strong("");
                    ui.end_row();
                    for r in &rows {
                        self.library_row(ui, &ctx, &cfg, r);
                        ui.end_row();
                    }
                });
        });
    }

    fn library_row(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cfg: &Config, r: &Row) {
        let drives_known = self.library.data.lock().unwrap().drives.len();
        let default_drive = cfg.drive();
        let size = egui::vec2(40.0, 40.0);
        match r
            .title_id
            .as_deref()
            .and_then(|t| self.covers.get(ctx, t, cfg.fetch_covers))
        {
            Some(tex) => {
                ui.add(
                    egui::Image::from_texture(&tex)
                        .fit_to_exact_size(size)
                        .corner_radius(4.0),
                );
            }
            None => {
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter().rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "🎮",
                    egui::FontId::proportional(18.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }
        ui.vertical(|ui| {
            ui.set_min_width(280.0);
            ui.add(egui::Label::new(RichText::new(&r.name).strong()).truncate());
            match (&r.title_id, &r.iso_error) {
                (_, Some(e)) => {
                    ui.colored_label(RED, "Not a readable Xbox 360 ISO").on_hover_text(e);
                }
                (Some(t), _) => {
                    ui.weak(t);
                }
                _ => {}
            }
        });
        let tick = |ui: &mut egui::Ui, on: bool, detail: Option<String>| {
            if on {
                let resp = ui.colored_label(GREEN, "✔");
                if let Some(d) = detail {
                    resp.on_hover_text(d);
                }
            } else {
                ui.weak("—");
            }
        };
        let iso_size: u64 = r.isos.iter().map(|i| i.1).sum();
        ui.horizontal(|ui| {
            tick(
                ui,
                !r.isos.is_empty(),
                (!r.isos.is_empty()).then(|| {
                    r.isos
                        .iter()
                        .map(|(p, s)| format!("{} ({})", p.display(), human_bytes(*s)))
                        .collect::<Vec<_>>()
                        .join("\n")
                }),
            );
            if iso_size > 0 {
                ui.weak(human_bytes(iso_size));
            }
        });
        ui.horizontal(|ui| {
            tick(
                ui,
                r.god.is_some(),
                r.god.as_ref().map(|g| g.path.display().to_string()),
            );
            if let Some(g) = &r.god {
                ui.weak(human_bytes(g.size));
            }
        });
        ui.horizontal(|ui| {
            tick(ui, r.on_console, None);
            // Name the drive once there is more than one, or it isn't the usual one.
            if r.on_console && (drives_known > 1 || r.drives.iter().any(|d| *d != default_drive)) {
                ui.weak(r.drives.join(", "));
            }
        });

        ui.horizontal(|ui| {
            let readable = r.iso_error.is_none();
            if !r.isos.is_empty() && r.god.is_none() && readable {
                if !r.on_console && ui.button("Convert + upload").clicked() {
                    for (p, _) in &r.isos {
                        self.queue.add_convert(p.clone(), true);
                    }
                    self.notify(format!("Queued {}", r.name));
                }
                if ui.button("Convert").clicked() {
                    for (p, _) in &r.isos {
                        self.queue.add_convert(p.clone(), false);
                    }
                    self.notify(format!("Queued {}", r.name));
                }
            }
            if let Some(g) = &r.god {
                let label = if r.on_console { "Re-upload" } else { "Upload" };
                if ui
                    .button(label)
                    .on_hover_text("Files already on the console are skipped, partial files are resumed")
                    .clicked()
                {
                    self.queue
                        .add_upload(g.path.clone(), r.name.clone(), g.title_id.clone());
                    self.notify(format!("Queued upload of {}", r.name));
                }
            }
            ui.menu_button("☰", |ui| {
                if let Some((p, _)) = r.isos.first()
                    && ui.button("Show ISO in folder").clicked()
                {
                    open_path(p.parent().unwrap_or(Path::new("/")));
                    ui.close();
                }
                if let Some(g) = &r.god {
                    if ui.button("Open converted folder").clicked() {
                        open_path(&g.path);
                        ui.close();
                    }
                    if ui.button(RichText::new("Delete converted copy…").color(RED)).clicked() {
                        self.confirm = Some(Confirm::DeleteLocal {
                            path: g.path.clone(),
                            what: format!("the converted copy of {}", r.name),
                        });
                        ui.close();
                    }
                }
                for (p, _) in &r.isos {
                    if ui
                        .button(
                            RichText::new(format!("Delete {}…", p.file_name().unwrap().to_string_lossy())).color(RED),
                        )
                        .clicked()
                    {
                        self.confirm = Some(Confirm::DeleteLocal {
                            path: p.clone(),
                            what: p.display().to_string(),
                        });
                        ui.close();
                    }
                }
                if r.on_console
                    && let Some(t) = &r.title_id
                {
                    if ui.button("Browse on Xbox").clicked() {
                        let path = xbox::join(&cfg.remote_base(), t);
                        self.console.go(cfg, path, ctx);
                        self.tab = Tab::Console;
                        ui.close();
                    }
                    if ui.button(RichText::new("Delete from Xbox…").color(RED)).clicked() {
                        self.confirm = Some(Confirm::DeleteRemote {
                            path: xbox::join(&cfg.remote_base(), t),
                            is_dir: true,
                        });
                        ui.close();
                    }
                }
            });
        });
    }

    fn queue_tab(&mut self, ui: &mut egui::Ui) {
        let held = self.queue.hold.load(Ordering::Relaxed);
        ui.horizontal(|ui| {
            if ui
                .button(if held { "▶ Resume queue" } else { "⏸ Hold queue" })
                .on_hover_text("While held, no new job starts. Running jobs keep going; pause them individually.")
                .clicked()
            {
                self.queue.hold.store(!held, Ordering::Relaxed);
            }
            if ui.button("🗑 Clear finished").clicked() {
                self.queue.remove_finished();
            }
            ui.weak("Tip: drop .iso files, GOD folders or DLC anywhere on the window.");
        });
        ui.separator();

        let jobs = self.queue.jobs.lock().unwrap();
        if jobs.is_empty() {
            empty_state(
                ui,
                "⏳",
                "The queue is empty",
                "Pick games in the Library, or drop ISOs and GOD folders anywhere on the window.",
            );
            return;
        }
        #[derive(Clone)]
        enum Act {
            Pause(u64),
            Cancel(u64),
            Retry(u64),
            Move(u64, bool),
        }
        let mut acts = Vec::new();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for j in jobs.iter() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (txt, col) = match &j.stage {
                            Stage::Convert if j.running => ("Converting", GREEN),
                            Stage::Convert => ("Waiting to convert", ui.visuals().weak_text_color()),
                            Stage::Upload if j.running => ("Uploading", GREEN),
                            Stage::Upload => ("Waiting to upload", ui.visuals().weak_text_color()),
                            Stage::Done => ("Done", GREEN),
                            Stage::Failed(_) => ("Failed", RED),
                            Stage::Cancelled => ("Cancelled", AMBER),
                        };
                        let paused = j.control.paused() && !j.stage.finished();
                        ui.label(RichText::new(&j.title).strong());
                        if let Some(t) = &j.title_id {
                            ui.weak(t);
                        }
                        ui.colored_label(if paused { AMBER } else { col }, if paused { "Paused" } else { txt });
                        if j.upload && matches!(j.stage, Stage::Convert) {
                            ui.weak("then upload");
                        }
                        if let Some(d) = &j.drive
                            && j.upload
                        {
                            ui.weak(format!("to {d}"));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if j.stage.finished() {
                                if !matches!(j.stage, Stage::Done) && ui.button("↻ Retry").clicked() {
                                    acts.push(Act::Retry(j.id));
                                }
                            } else {
                                if ui.button("✖").on_hover_text("Cancel").clicked() {
                                    acts.push(Act::Cancel(j.id));
                                }
                                if ui
                                    .button(if paused { "▶" } else { "⏸" })
                                    .on_hover_text(if paused { "Resume" } else { "Pause" })
                                    .clicked()
                                {
                                    acts.push(Act::Pause(j.id));
                                }
                                if !j.running {
                                    if ui.small_button("⏷").on_hover_text("Move down").clicked() {
                                        acts.push(Act::Move(j.id, false));
                                    }
                                    if ui.small_button("⏶").on_hover_text("Move up").clicked() {
                                        acts.push(Act::Move(j.id, true));
                                    }
                                }
                            }
                        });
                    });
                    if j.running {
                        let p = &j.progress;
                        let frac = p.fraction();
                        let done = p.done.load(Ordering::Relaxed);
                        let total = p.total.load(Ordering::Relaxed);
                        let mut text = format!("{}  {:.0}%", p.phase(), frac * 100.0);
                        if total > 0 && matches!(j.stage, Stage::Upload) {
                            text += &format!("  {} / {}", human_bytes(done), human_bytes(total));
                        }
                        let speed = p.speed();
                        if speed > 0.0 {
                            let shown = if matches!(j.stage, Stage::Convert) {
                                speed / 2.0
                            } else {
                                speed
                            };
                            text += &format!("  {}/s", human_bytes(shown as u64));
                        }
                        if let Some(eta) = p.eta() {
                            text += &format!("  ETA {}", human_duration(eta));
                        }
                        ui.add(egui::ProgressBar::new(frac).text(text).fill(XBOX_GREEN));
                    } else if let Stage::Failed(e) = &j.stage {
                        ui.colored_label(RED, e);
                    }
                });
            }
        });
        drop(jobs);
        for a in acts {
            match a {
                Act::Pause(id) => self.queue.toggle_pause(id),
                Act::Cancel(id) => self.queue.cancel(id),
                Act::Retry(id) => self.queue.retry(id),
                Act::Move(id, up) => self.queue.move_job(id, up),
            }
        }
    }

    fn console_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let cfg = self.cfg();
        let (path, entries, busy, status, loaded) = {
            let s = self.console.state.lock().unwrap();
            (
                s.path.clone(),
                s.entries.clone(),
                s.busy,
                s.status.clone(),
                s.loaded_once,
            )
        };
        if !loaded && !busy && !cfg.xbox_host.trim().is_empty() {
            self.console.run(&cfg, Op::List, &ctx);
        }

        ui.horizontal(|ui| {
            if ui
                .add_enabled(!busy && path != "/", egui::Button::new("⬆ Up"))
                .clicked()
            {
                self.console.go(&cfg, xbox::parent(&path), &ctx);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("🏠 Games"))
                .on_hover_text(cfg.remote_base())
                .clicked()
            {
                self.console.go(&cfg, cfg.remote_base(), &ctx);
            }
            if ui
                .add_enabled(!busy, egui::Button::new("⟳"))
                .on_hover_text("Refresh")
                .clicked()
            {
                self.console.run(&cfg, Op::List, &ctx);
            }
            if ui.add_enabled(!busy, egui::Button::new("📁 New folder")).clicked() {
                self.new_folder = Some(String::new());
            }
            let mut p = path.clone();
            let resp = ui.add(
                egui::TextEdit::singleline(&mut p)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.console.go(&cfg, p, &ctx);
            }
        });
        match &status {
            Some(Ok(m)) => {
                ui.colored_label(GREEN, m);
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {}
        }
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Working…");
            });
        }
        if cfg.xbox_host.trim().is_empty() {
            ui.colored_label(AMBER, "No Xbox address set. Use Discover (top right) or Settings.");
            return;
        }
        ui.separator();

        let at_games = path.trim_end_matches('/') == cfg.remote_base();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("console")
                .num_columns(3)
                .striped(true)
                .spacing([16.0, 4.0])
                .show(ui, |ui| {
                    for e in &entries {
                        let full = xbox::join(&path, &e.name);
                        let mut label = format!("{} {}", if e.is_dir { "📁" } else { "📄" }, e.name);
                        if e.is_dir
                            && convert::is_title_id(&e.name)
                            && let Some(n) = u32::from_str_radix(&e.name, 16).ok().and_then(convert::title_name)
                        {
                            label += &format!("   — {n}");
                        }
                        let resp = ui.add(egui::Button::new(label).frame(false));
                        if e.is_dir && resp.clicked() && !busy {
                            self.console.go(&cfg, full.clone(), &ctx);
                        }
                        if e.is_dir {
                            ui.weak(if at_games { "game" } else { "folder" });
                        } else {
                            ui.weak(human_bytes(e.size));
                        }
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(!busy, |ui| {
                                if !e.is_dir && ui.small_button("⬇ Download").clicked() {
                                    let remote = full.clone();
                                    let name = e.name.clone();
                                    self.dialog(move || {
                                        rfd::FileDialog::new()
                                            .set_file_name(&name)
                                            .save_file()
                                            .map(|local| DialogResult::Download { remote, local })
                                    });
                                }
                                if ui.small_button("✏ Rename").clicked() {
                                    self.rename = Some((full.clone(), e.name.clone()));
                                }
                                if ui.small_button(RichText::new("🗑 Delete").color(RED)).clicked() {
                                    self.confirm = Some(Confirm::DeleteRemote {
                                        path: full.clone(),
                                        is_dir: e.is_dir,
                                    });
                                }
                            });
                        });
                        ui.end_row();
                    }
                });
            if entries.is_empty() && loaded && !busy {
                ui.weak("(empty folder)");
            }
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if self.first_run {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.heading("Welcome!");
                    ui.label("Set the folders for your ISOs and converted games, then find your Xbox. On the console, start Aurora or FreeStyle Dash with its FTP server enabled.");
                    if ui.button("Open the setup guide").clicked() {
                        self.open_welcome();
                    }
                });
                ui.add_space(8.0);
            }
            let d = &mut self.draft;

            ui.heading("Folders");
            let mut pick = None;
            egui::Grid::new("folders").num_columns(3).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("ISO folder");
                ui.add_sized([420.0, 22.0], egui::TextEdit::singleline(&mut d.iso_dir));
                if ui.button("Browse…").clicked() {
                    pick = Some((FolderField::Iso, d.iso_dir()));
                }
                ui.end_row();
                ui.label("Converted games (GOD)");
                ui.add_sized([420.0, 22.0], egui::TextEdit::singleline(&mut d.god_dir));
                if ui.button("Browse…").clicked() {
                    pick = Some((FolderField::God, d.god_dir()));
                }
                ui.end_row();
                ui.label("Save backups");
                ui.add_sized([420.0, 22.0], egui::TextEdit::singleline(&mut d.saves_dir));
                if ui.button("Browse…").clicked() {
                    pick = Some((FolderField::Saves, d.saves_dir()));
                }
                ui.end_row();
            });

            ui.add_space(10.0);
            ui.heading("Conversion");
            ui.horizontal(|ui| {
                ui.label("Threads");
                ui.add(egui::Slider::new(&mut d.threads, 1..=32));
            });
            ui.weak("More threads are faster on SSDs; use 1–2 on spinning hard drives.");
            ui.checkbox(&mut d.keep_isos, "Keep each ISO after a successful conversion");
            ui.checkbox(&mut d.upload_after_convert, "Upload to the Xbox automatically after converting (drag & drop, Add ISOs)");
            ui.checkbox(&mut d.embed_icon, "Embed the game icon in converted games (downloaded from XboxUnity)");

            ui.add_space(10.0);
            ui.heading("Xbox 360");
            egui::Grid::new("xbox").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                ui.label("Address");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut d.xbox_host).hint_text("192.168.1.x").desired_width(160.0));
                    ui.label("Port");
                    ui.add(egui::DragValue::new(&mut d.ftp_port).range(1..=65535));
                });
                ui.end_row();
                ui.label("FTP user");
                ui.add(egui::TextEdit::singleline(&mut d.ftp_user).desired_width(160.0));
                ui.end_row();
                ui.label("FTP password");
                ui.add(egui::TextEdit::singleline(&mut d.ftp_pass).password(true).desired_width(160.0));
                ui.end_row();
                ui.label("Games folder on the Xbox");
                ui.add_sized([320.0, 22.0], egui::TextEdit::singleline(&mut d.remote_path));
                ui.end_row();
            });
            ui.checkbox(&mut d.delete_after_upload, "Delete the converted copy after a successful upload");
            ui.checkbox(&mut d.fetch_covers, "Show game icons in the library (downloaded from XboxUnity)");

            ui.add_space(6.0);
            let draft = d.clone();
            ui.horizontal(|ui| {
                if ui.button("🔍 Discover Xbox").clicked() {
                    self.show_discover = true;
                    self.start_discover(&ctx);
                }
                let testing = *self.testing.lock().unwrap();
                if ui.add_enabled(!testing, egui::Button::new("🔌 Test connection")).clicked() {
                    self.test_connection(draft.clone());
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

            ui.add_space(14.0);
            ui.separator();
            ui.horizontal(|ui| {
                let dirty = self.draft != self.cfg();
                if ui.add_enabled(dirty || self.first_run, egui::Button::new(RichText::new("💾 Save").strong())).clicked() {
                    self.save_settings(&ctx);
                }
                if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                    self.draft = self.cfg();
                }
                if ui.button("Setup guide…").on_hover_text("Walk through folders, the Xbox and options again").clicked() {
                    self.open_welcome();
                }
                if ui.button("Import .env from the scripts…").clicked() {
                    self.dialog(|| {
                        rfd::FileDialog::new()
                            .set_title("Choose the .env file used by the Bash scripts")
                            .pick_file()
                            .map(DialogResult::EnvFile)
                    });
                }
            });
            ui.weak(format!("Saved in {} (readable only by you).", config::config_path().display()));

            if let Some((field, start)) = pick {
                self.dialog(move || rfd::FileDialog::new().set_directory(start).pick_folder().map(|p| DialogResult::Folder(field, p)));
            }
        });
    }

    fn log_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.queue.log.clear();
            }
            if ui.button("Open log file").clicked() {
                open_path(&config::cache_dir().join("log.txt"));
            }
        });
        ui.separator();
        let lines = self.queue.log.lines();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for l in lines {
                    let col = if l.contains("FAILED") {
                        RED
                    } else {
                        ui.visuals().text_color()
                    };
                    ui.label(RichText::new(l).monospace().color(col));
                }
            });
    }

    // -------------------------------------------------------------- windows

    fn windows(&mut self, ctx: &egui::Context) {
        if self.welcome.is_some() {
            self.welcome_window(ctx);
            return;
        }
        let cfg = self.cfg();

        if self.show_discover {
            let mut open = true;
            let mut chosen: Option<String> = None;
            egui::Window::new("Find your Xbox").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_TOP, [0.0, 90.0]).min_width(420.0).show(ctx, |ui| {
                let d = self.discover.lock().unwrap();
                if d.running {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!(
                            "Scanning {} for FTP servers…",
                            discovery::local_ipv4().map(|ip| {
                                let o = ip.octets();
                                format!("{}.{}.{}.0/24", o[0], o[1], o[2])
                            }).unwrap_or_else(|| "the network".into())
                        ));
                    });
                }
                match &d.result {
                    Some(Ok(v)) if v.is_empty() => {
                        ui.label("No FTP server found. Is the Xbox on, on the same network, with its FTP server enabled?");
                    }
                    Some(Ok(v)) => {
                        for f in v {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(f.ip.to_string()).monospace().strong());
                                if f.likely_xbox {
                                    ui.colored_label(GREEN, "Xbox");
                                }
                                ui.weak(&f.banner);
                                if ui.button("Use").clicked() {
                                    chosen = Some(f.ip.to_string());
                                }
                            });
                        }
                    }
                    Some(Err(e)) => {
                        ui.colored_label(RED, e);
                    }
                    None => {}
                }
                drop(d);
                if !self.discover.lock().unwrap().running && ui.button("Scan again").clicked() {
                    self.start_discover(ctx);
                }
            });
            if let Some(ip) = chosen {
                self.draft.xbox_host = ip.clone();
                {
                    let mut c = self.config.lock().unwrap();
                    c.xbox_host = ip.clone();
                    let _ = c.save();
                }
                self.notify(format!("Xbox set to {ip}"));
                self.refresh_library(ctx, true);
                self.console.go(&self.cfg(), self.cfg().remote_base(), ctx);
                open = false;
            }
            self.show_discover = open;
        }

        if let Some(c) = &self.confirm {
            let (title, body) = match c {
                Confirm::DeleteRemote { path, .. } => (
                    "Delete from the Xbox?",
                    format!("Permanently delete {path} from the console?"),
                ),
                Confirm::DeleteLocal { what, .. } => ("Delete?", format!("Permanently delete {what}?")),
                Confirm::SendAll { converts, uploads } => ("Send everything new to the Xbox?", {
                    let mut parts = Vec::new();
                    if !converts.is_empty() {
                        parts.push(format!("convert and upload {} ISO(s)", converts.len()));
                    }
                    if !uploads.is_empty() {
                        parts.push(format!("upload {} converted game(s)", uploads.len()));
                    }
                    format!("This will {}.", parts.join(" and "))
                }),
                Confirm::RemoveUpdate { version, path, .. } => (
                    "Remove the title update?",
                    format!("Delete title update {version} ({path}) from the console? You can install it again later."),
                ),
                Confirm::RestoreSave { backup, profile } => (
                    "Restore these saves?",
                    format!(
                        "Copy the backup of {} from {} to {} on the Xbox? Save files with the same names there are replaced; other saves are left alone.",
                        if backup.m.game.is_empty() {
                            &backup.m.title_id
                        } else {
                            &backup.m.game
                        },
                        backup.m.created,
                        profile.label()
                    ),
                ),
                Confirm::DeleteLeftovers(items) => (
                    "Delete these leftovers?",
                    format!(
                        "Permanently delete {} item(s), {}, from the console?",
                        items.len(),
                        human_bytes(items.iter().map(|f| f.size).sum())
                    ),
                ),
                Confirm::DeleteBackup(b) => (
                    "Delete this backup?",
                    format!(
                        "Permanently delete the backup of {} from {}?",
                        if b.m.game.is_empty() { &b.m.title_id } else { &b.m.game },
                        b.m.created
                    ),
                ),
            };
            let has_saves_now = match c {
                Confirm::RestoreSave { backup, profile } => {
                    profile.games.iter().any(|g| g.title_id == backup.m.title_id)
                }
                _ => false,
            };
            let (yes_label, yes_color) = match c {
                Confirm::SendAll { .. } => ("Send", GREEN),
                Confirm::RemoveUpdate { .. } => ("Remove", RED),
                Confirm::RestoreSave { .. } => ("Restore", AMBER),
                _ => ("Delete", RED),
            };
            let mut decision = None;
            egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
                ui.heading(title);
                ui.label(body);
                if has_saves_now {
                    ui.checkbox(&mut self.sv.safety, "Back up the saves on the Xbox first");
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new(yes_label).color(yes_color)).clicked() {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        decision = Some(false);
                    }
                });
            });
            if let Some(yes) = decision {
                let c = self.confirm.take().unwrap();
                if yes {
                    match c {
                        Confirm::DeleteRemote { path, is_dir } => {
                            if self.console.path().starts_with(&path) {
                                self.console.state.lock().unwrap().path = xbox::parent(&path);
                            }
                            self.console.run(&cfg, Op::Delete { path, is_dir }, ctx);
                            // Refresh the library once the delete has finished.
                            let console = self.console.clone();
                            let dirty = self.queue.library_dirty.clone();
                            let ctx2 = ctx.clone();
                            std::thread::spawn(move || {
                                while console.busy() {
                                    std::thread::sleep(std::time::Duration::from_millis(200));
                                }
                                dirty.store(true, Ordering::Relaxed);
                                ctx2.request_repaint();
                            });
                        }
                        Confirm::RemoveUpdate {
                            title_id,
                            version,
                            path,
                        } => {
                            self.updates.remove(&cfg, ctx, title_id, version, path);
                        }
                        Confirm::RestoreSave { backup, profile } => {
                            self.saves.restore(&cfg, ctx, backup, profile, self.sv.safety);
                        }
                        Confirm::DeleteLeftovers(items) => {
                            self.storage.delete(&cfg, ctx, items);
                        }
                        Confirm::DeleteBackup(b) => {
                            if let Err(e) = self.saves.delete_backup(&cfg, &b) {
                                self.notify(format!("{e:#}"));
                            }
                        }
                        Confirm::SendAll { converts, uploads } => {
                            for (path, name, tid) in uploads {
                                self.queue.add_upload(path, name, tid);
                            }
                            for p in converts {
                                self.queue.add_convert(p, true);
                            }
                            self.tab = Tab::Queue;
                        }
                        Confirm::DeleteLocal { path, what } => {
                            let r = if path.is_dir() {
                                std::fs::remove_dir_all(&path)
                            } else {
                                std::fs::remove_file(&path)
                            };
                            match r {
                                Ok(()) => self.notify(format!("Deleted {what}")),
                                Err(e) => self.notify(format!("Could not delete {what}: {e}")),
                            }
                            self.refresh_library(ctx, false);
                        }
                    }
                }
            }
        }

        if let Some((from, name)) = &mut self.rename {
            let mut done = None;
            egui::Modal::new(egui::Id::unique("rename")).show(ctx, |ui| {
                ui.heading("Rename");
                let r = ui.text_edit_singleline(name);
                r.request_focus();
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
            if let Some(ok) = done {
                if ok && !name.trim().is_empty() && !name.contains('/') {
                    let to = xbox::join(&xbox::parent(from), name.trim());
                    self.console.run(&cfg, Op::Rename { from: from.clone(), to }, ctx);
                }
                self.rename = None;
            }
        }

        if let Some(name) = &mut self.new_folder {
            let mut done = None;
            egui::Modal::new(egui::Id::unique("mkdir")).show(ctx, |ui| {
                ui.heading("New folder");
                let r = ui.text_edit_singleline(name);
                r.request_focus();
                ui.horizontal(|ui| {
                    if ui.button("Create").clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        done = Some(false);
                    }
                });
            });
            if let Some(ok) = done {
                if ok && !name.trim().is_empty() && !name.contains('/') {
                    let p = xbox::join(&self.console.path(), name.trim());
                    self.console.run(&cfg, Op::Mkdir(p), ctx);
                }
                self.new_folder = None;
            }
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (active, waiting, failed) = {
            let jobs = self.queue.jobs.lock().unwrap();
            (
                jobs.iter().filter(|j| j.running).count(),
                jobs.iter().filter(|j| !j.stage.finished()).count(),
                jobs.iter().filter(|j| matches!(j.stage, Stage::Failed(_))).count(),
            )
        };
        let snap = self.library.data.lock().unwrap().clone();
        let art_games = self.aurora.state.lock().unwrap().games.len();
        let cfg = self.cfg();

        egui::Panel::left("nav")
            .resizable(false)
            .exact_size(200.0)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_gray(22))
                    .inner_margin(egui::Margin::symmetric(10, 12)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Image::from_texture(&self.logo).fit_to_exact_size(egui::vec2(30.0, 30.0)));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new("Xbox 360").strong().size(15.0).color(GREEN));
                        ui.label(RichText::new("Suite").size(12.0).weak());
                    });
                });
                ui.add_space(16.0);

                let badge = |n: usize| (n > 0).then(|| n.to_string());
                let queue_badge = if failed > 0 && waiting == 0 {
                    Some((format!("{failed} failed"), RED))
                } else {
                    badge(waiting).map(|b| (b, if active > 0 { GREEN } else { AMBER }))
                };
                #[allow(clippy::type_complexity)]
                let items: [(Tab, &str, &str, Option<(String, Color32)>, &str); 10] = [
                    (
                        Tab::Library,
                        "📚",
                        "Library",
                        badge(snap.rows.len()).map(|b| (b, Color32::GRAY)),
                        "Ctrl+1",
                    ),
                    (Tab::Queue, "⏳", "Queue", queue_badge, "Ctrl+2"),
                    (
                        Tab::Art,
                        "🎨",
                        "Aurora art",
                        badge(art_games).map(|b| (b, Color32::GRAY)),
                        "Ctrl+3",
                    ),
                    (Tab::Updates, "⬇", "Title updates", None, "Ctrl+4"),
                    (
                        Tab::Addons,
                        "📦",
                        "DLC & add-ons",
                        badge(self.addons.items.len()).map(|b| (b, Color32::GRAY)),
                        "Ctrl+5",
                    ),
                    (Tab::Saves, "💾", "Saves", None, "Ctrl+6"),
                    (Tab::Storage, "🗄", "Storage", None, "Ctrl+7"),
                    (Tab::Console, "📁", "Xbox files", None, "Ctrl+8"),
                    (Tab::Settings, "⚙", "Settings", None, "Ctrl+9"),
                    (Tab::Log, "📜", "Log", None, "Ctrl+0"),
                ];
                for (tab, icon, label, badge, keys) in items {
                    if nav_item(ui, self.tab == tab, icon, label, badge)
                        .on_hover_text(keys)
                        .clicked()
                    {
                        self.tab = tab;
                    }
                }

                ui.add_space((ui.available_height() - 98.0).max(8.0));
                ui.scope(|ui| {
                    let (dot, state, tip) = if cfg.xbox_host.trim().is_empty() {
                        (AMBER, "Not set up", "No Xbox address set".to_string())
                    } else if let Some(e) = &snap.console_error {
                        (RED, "Can't connect", e.clone())
                    } else if snap.console_checked {
                        (GREEN, "Connected", "The console answered".to_string())
                    } else {
                        (
                            ui.visuals().weak_text_color(),
                            "Checking…",
                            "Not checked yet".to_string(),
                        )
                    };
                    egui::Frame::new()
                        .fill(Color32::from_gray(30))
                        .corner_radius(6.0)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (rect, _) =
                                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                                    ui.painter().circle_filled(rect.center(), 4.5, dot);
                                    ui.label(RichText::new("Xbox").strong());
                                    ui.weak(state);
                                })
                                .response
                                .on_hover_text(tip);
                                ui.label(
                                    RichText::new(if cfg.xbox_host.trim().is_empty() {
                                        "—"
                                    } else {
                                        cfg.xbox_host.as_str()
                                    })
                                    .monospace(),
                                );
                                if ui
                                    .add_sized([ui.available_width(), 22.0], egui::Button::new("🔍 Discover"))
                                    .on_hover_text("Find the Xbox on your network")
                                    .clicked()
                                {
                                    self.show_discover = true;
                                    self.start_discover(ctx);
                                }
                            })
                        });
                });
            });
    }

    fn drain_dialogs(&mut self, ctx: &egui::Context) {
        let results: Vec<DialogResult> = std::mem::take(&mut *self.dialogs.lock().unwrap());
        for r in results {
            match r {
                DialogResult::AddIsos(v) => self.handle_paths(v, ctx),
                DialogResult::AddPackages(v) => self.add_packages(v, ctx),
                DialogResult::Folder(FolderField::Iso, p) => self.draft.iso_dir = p.display().to_string(),
                DialogResult::Folder(FolderField::God, p) => self.draft.god_dir = p.display().to_string(),
                DialogResult::Folder(FolderField::Saves, p) => self.draft.saves_dir = p.display().to_string(),
                DialogResult::EnvFile(p) => match self.draft.import_env(&p) {
                    Ok(()) => self.notify("Imported. Review the settings, then Save."),
                    Err(e) => self.notify(format!("Could not read {}: {e}", p.display())),
                },
                DialogResult::Download { remote, local } => {
                    let cfg = self.cfg();
                    self.console.run(&cfg, Op::Download { remote, local }, ctx);
                }
                DialogResult::ArtFile { game, art, path } => {
                    let cfg = self.cfg();
                    self.aurora.apply(&cfg, ctx, game, art, ImageSource::File(path));
                }
            }
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_dialogs(&ctx);

        if self.queue.library_dirty.swap(false, Ordering::Relaxed) {
            self.refresh_library(&ctx, true);
        }

        // Drag and drop.
        let mut dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        dropped.append(&mut self.opened);
        if !dropped.is_empty() {
            self.handle_paths(dropped, &ctx);
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        // Keyboard shortcuts.
        let mut refresh = false;
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::COMMAND, egui::Key::F) {
                self.tab = Tab::Library;
                self.focus_filter = true;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::F5) {
                refresh = true;
            }
            for (key, tab) in [
                (egui::Key::Num1, Tab::Library),
                (egui::Key::Num2, Tab::Queue),
                (egui::Key::Num3, Tab::Art),
                (egui::Key::Num4, Tab::Updates),
                (egui::Key::Num5, Tab::Addons),
                (egui::Key::Num6, Tab::Saves),
                (egui::Key::Num7, Tab::Storage),
                (egui::Key::Num8, Tab::Console),
                (egui::Key::Num9, Tab::Settings),
                (egui::Key::Num0, Tab::Log),
            ] {
                if i.consume_key(egui::Modifiers::COMMAND, key) {
                    self.tab = tab;
                }
            }
        });
        if refresh {
            let cfg = self.cfg();
            match self.tab {
                Tab::Art => self.aurora.refresh(&cfg, &ctx),
                Tab::Updates => {
                    if let Some(t) = self.tu.selected.clone() {
                        self.updates.check(&cfg, &ctx, t);
                    }
                }
                Tab::Console => self.console.go(&cfg, self.console.path(), &ctx),
                Tab::Addons => self.addons.check(&self.upload_cfg(), &ctx),
                Tab::Storage => self.refresh_storage(&ctx),
                Tab::Saves => {
                    self.saves.reload_backups(&cfg);
                    if !cfg.xbox_host.trim().is_empty() {
                        self.saves.scan(&cfg, &ctx);
                    }
                }
                _ => self.refresh_library(&ctx, true),
            }
        }

        self.sidebar(ui, &ctx);

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let jobs = self.queue.jobs.lock().unwrap();
                let active: Vec<_> = jobs.iter().filter(|j| j.running).collect();
                if active.is_empty() {
                    let waiting = jobs.iter().filter(|j| !j.stage.finished()).count();
                    if waiting > 0 && self.queue.hold.load(Ordering::Relaxed) {
                        ui.colored_label(AMBER, format!("Queue held: {waiting} waiting"));
                    } else {
                        ui.weak("Idle");
                    }
                } else {
                    for j in active {
                        let verb = if matches!(j.stage, Stage::Convert) {
                            "Converting"
                        } else {
                            "Uploading"
                        };
                        ui.label(format!("{verb} {}", j.title));
                        ui.add(
                            egui::ProgressBar::new(j.progress.fraction())
                                .desired_width(160.0)
                                .show_percentage(),
                        );
                    }
                }
                drop(jobs);
                if let Some((msg, at)) = &self.toast
                    && at.elapsed().as_secs() < 6
                {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(msg);
                    });
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
            });
        });

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Library => self.library_tab(ui),
            Tab::Queue => self.queue_tab(ui),
            Tab::Art => self.art_tab(ui),
            Tab::Updates => self.updates_tab(ui),
            Tab::Addons => self.addons_tab(ui),
            Tab::Saves => self.saves_tab(ui),
            Tab::Storage => self.storage_tab(ui),
            Tab::Console => self.console_tab(ui),
            Tab::Settings => self.settings_tab(ui),
            Tab::Log => self.log_tab(ui),
        });

        if hovering {
            let rect = ctx.content_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(180));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Drop ISOs or GOD folders to queue them",
                egui::FontId::proportional(26.0),
                Color32::WHITE,
            );
        }

        self.windows(&ctx);
    }
}

impl LibView {
    fn shows(self, r: &Row) -> bool {
        match self {
            LibView::All => true,
            LibView::NotConverted => !r.isos.is_empty() && r.god.is_none(),
            LibView::NotOnXbox => !r.on_console,
            LibView::OnXbox => r.on_console,
        }
    }
}

/// One entry of the sidebar.
fn nav_item(
    ui: &mut egui::Ui,
    selected: bool,
    icon: &str,
    label: &str,
    badge: Option<(String, Color32)>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 6.0, Color32::from_rgb(0x1d, 0x3a, 0x1d));
        painter.rect_filled(
            egui::Rect::from_min_size(rect.left_top() + egui::vec2(0.0, 7.0), egui::vec2(3.0, 20.0)),
            2.0,
            GREEN,
        );
    } else if resp.hovered() {
        painter.rect_filled(rect, 6.0, Color32::from_gray(34));
    }
    let fg = if selected {
        Color32::WHITE
    } else {
        Color32::from_gray(200)
    };
    painter.text(
        rect.left_center() + egui::vec2(14.0, 0.0),
        egui::Align2::LEFT_CENTER,
        icon,
        egui::FontId::proportional(16.0),
        if selected { GREEN } else { Color32::from_gray(160) },
    );
    painter.text(
        rect.left_center() + egui::vec2(42.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(15.0),
        fg,
    );
    if let Some((text, color)) = badge {
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(12.0), Color32::WHITE);
        let size = galley.size() + egui::vec2(12.0, 4.0);
        let r = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 8.0 - size.x, rect.center().y - size.y / 2.0),
            size,
        );
        painter.rect_filled(r, size.y / 2.0, color.gamma_multiply(0.45));
        painter.galley(r.min + egui::vec2(6.0, 2.0), galley, Color32::WHITE);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A friendly placeholder for pages with nothing to show yet.
fn empty_state(ui: &mut egui::Ui, icon: &str, title: &str, body: &str) {
    ui.add_space(ui.available_height().min(400.0) * 0.18);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(icon).size(44.0).color(Color32::from_gray(110)));
        ui.add_space(6.0);
        ui.label(RichText::new(title).size(20.0).strong());
        ui.add_space(2.0);
        ui.label(RichText::new(body).weak());
        ui.add_space(10.0);
    });
}

fn open_path(p: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(p).spawn();
}
