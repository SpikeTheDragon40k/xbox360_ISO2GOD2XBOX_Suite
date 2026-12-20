//! The game library: ISOs, converted GOD games and games on the console,
//! merged by Title ID. Scanning runs in the background.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use eframe::egui;

use crate::config::Config;
use crate::convert::{self, GodGame, IsoInfo};
use crate::xbox;

#[derive(Clone, Debug, Default)]
pub struct Row {
    /// Title ID, or the file name for ISOs that could not be read.
    pub key: String,
    pub title_id: Option<String>,
    pub name: String,
    pub isos: Vec<(PathBuf, u64)>,
    pub iso_error: Option<String>,
    pub god: Option<GodGame>,
    pub on_console: bool,
    /// Console drives the game's folder is on ("Hdd1", "Usb0").
    pub drives: Vec<String>,
    /// Media IDs of the local copies (ISOs and converted games), 8 hex digits.
    pub media_ids: Vec<String>,
}

impl Row {
    fn add_media(&mut self, m: String) {
        if !self.media_ids.contains(&m) {
            self.media_ids.push(m);
        }
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    pub console_error: Option<String>,
    pub console_checked: bool,
    /// Drives found on the console that can hold games.
    pub drives: Vec<String>,
}

type IsoCacheKey = (PathBuf, u64, Option<SystemTime>);

#[derive(Default)]
pub struct Library {
    pub data: Arc<Mutex<Snapshot>>,
    pub scanning: Arc<Mutex<bool>>,
    iso_cache: Arc<Mutex<HashMap<IsoCacheKey, Result<IsoInfo, String>>>>,
}

impl Library {
    pub fn is_scanning(&self) -> bool {
        *self.scanning.lock().unwrap()
    }

    pub fn refresh(&self, cfg: Config, include_console: bool, ctx: egui::Context) {
        {
            let mut s = self.scanning.lock().unwrap();
            if *s {
                return;
            }
            *s = true;
        }
        let data = self.data.clone();
        let scanning = self.scanning.clone();
        let cache = self.iso_cache.clone();
        std::thread::spawn(move || {
            let snap = scan(&cfg, include_console, &cache, &data);
            *data.lock().unwrap() = snap;
            *scanning.lock().unwrap() = false;
            ctx.request_repaint();
        });
    }
}

fn scan(
    cfg: &Config,
    include_console: bool,
    cache: &Mutex<HashMap<IsoCacheKey, Result<IsoInfo, String>>>,
    previous: &Mutex<Snapshot>,
) -> Snapshot {
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();

    for iso in convert::scan_iso_dir(&cfg.iso_dir()) {
        let meta = std::fs::metadata(&iso).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let key = (iso.clone(), size, meta.and_then(|m| m.modified().ok()));
        let cached = cache.lock().unwrap().get(&key).cloned();
        let info = cached.unwrap_or_else(|| {
            let r = convert::read_iso_info(&iso).map_err(|e| format!("{e:#}"));
            cache.lock().unwrap().insert(key, r.clone());
            r
        });
        match info {
            Ok(info) => {
                let tid = info.title_id_str();
                let row = rows.entry(tid.clone()).or_insert_with(|| Row {
                    key: tid.clone(),
                    title_id: Some(tid.clone()),
                    name: info.name.clone().unwrap_or_default(),
                    ..Default::default()
                });
                if row.name.is_empty() {
                    row.name = iso.file_stem().unwrap().to_string_lossy().to_string();
                }
                row.isos.push((iso, size));
                if info.media_id != 0 {
                    row.add_media(format!("{:08X}", info.media_id));
                }
            }
            Err(e) => {
                let name = iso.file_name().unwrap().to_string_lossy().to_string();
                rows.insert(
                    format!("~{name}"),
                    Row {
                        key: format!("~{name}"),
                        name,
                        isos: vec![(iso, size)],
                        iso_error: Some(e),
                        ..Default::default()
                    },
                );
            }
        }
    }

    for g in convert::scan_god_dir(&cfg.god_dir()) {
        let row = rows.entry(g.title_id.clone()).or_insert_with(|| Row {
            key: g.title_id.clone(),
            title_id: Some(g.title_id.clone()),
            ..Default::default()
        });
        if let Some(n) = &g.name {
            row.name = n.clone();
        }
        if let Some(m) = &g.media_id {
            row.add_media(m.clone());
        }
        row.god = Some(g);
    }

    let mut snap = Snapshot::default();
    if include_console && !cfg.xbox_host.trim().is_empty() {
        snap.console_checked = true;
        match console_titles(cfg) {
            Ok((drives, list)) => {
                snap.drives = drives;
                for (drive, tid) in list {
                    let row = rows.entry(tid.clone()).or_insert_with(|| Row {
                        key: tid.clone(),
                        title_id: Some(tid.clone()),
                        name: u32::from_str_radix(&tid, 16)
                            .ok()
                            .and_then(convert::title_name)
                            .unwrap_or_default(),
                        ..Default::default()
                    });
                    row.on_console = true;
                    if !row.drives.contains(&drive) {
                        row.drives.push(drive);
                    }
                }
            }
            Err(e) => snap.console_error = Some(format!("{e:#}")),
        }
    } else {
        // Keep the last known console state when only the local side is refreshed.
        let prev = previous.lock().unwrap();
        snap.console_checked = prev.console_checked;
        snap.console_error = prev.console_error.clone();
        snap.drives = prev.drives.clone();
        for r in prev.rows.iter().filter(|r| r.on_console) {
            let row = rows.entry(r.key.clone()).or_insert_with(|| Row {
                key: r.key.clone(),
                title_id: r.title_id.clone(),
                name: r.name.clone(),
                ..Default::default()
            });
            row.on_console = true;
            row.drives = r.drives.clone();
        }
    }

    let mut v: Vec<Row> = rows.into_values().collect();
    for r in &mut v {
        if r.name.is_empty() {
            r.name = "(unknown title)".into();
        }
    }
    v.sort_by_key(|a| a.name.to_lowercase());
    snap.rows = v;
    snap
}

/// The console's drives, and every game folder on them as (drive, Title ID).
type ConsoleTitles = (Vec<String>, Vec<(String, String)>);

/// Every game folder on every drive, plus the drives.
/// Falls back to the games folder from Settings when the root can't be read.
fn console_titles(cfg: &Config) -> anyhow::Result<ConsoleTitles> {
    let mut ftp = xbox::connect(cfg)?;
    let mut drives = crate::storage::drives(&mut ftp).unwrap_or_default();
    let mut out = Vec::new();
    if drives.is_empty() {
        let d = cfg.drive();
        for e in xbox::list(&mut ftp, &cfg.remote_base())? {
            if e.is_dir && convert::is_title_id(&e.name) {
                out.push((d.clone(), e.name.to_uppercase()));
            }
        }
        drives.push(d);
    } else {
        for d in &drives {
            let base = cfg.on_drive(d).remote_base();
            for e in xbox::list(&mut ftp, &base).unwrap_or_default() {
                if e.is_dir && convert::is_title_id(&e.name) {
                    out.push((d.clone(), e.name.to_uppercase()));
                }
            }
        }
    }
    let _ = ftp.quit();
    Ok((drives, out))
}
