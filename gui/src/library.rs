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
        match xbox::remote_titles(cfg) {
            Ok(list) => {
                for e in list {
                    let tid = e.name.to_uppercase();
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
                }
            }
            Err(e) => snap.console_error = Some(format!("{e:#}")),
        }
    } else {
        // Keep the last known console state when only the local side is refreshed.
        let prev = previous.lock().unwrap();
        snap.console_checked = prev.console_checked;
        snap.console_error = prev.console_error.clone();
        for r in prev.rows.iter().filter(|r| r.on_console) {
            let row = rows.entry(r.key.clone()).or_insert_with(|| Row {
                key: r.key.clone(),
                title_id: r.title_id.clone(),
                name: r.name.clone(),
                ..Default::default()
            });
            row.on_console = true;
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
