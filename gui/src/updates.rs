//! Title updates from XboxUnity: find the ones for a game's exact disc
//! release (its Media ID), download them, and put them where the console
//! looks for them.
//!
//! XboxUnity serves two kinds of file, told apart by the file name:
//! - `TU_…` (upper case) goes in `Hdd1:\Cache`;
//! - `tu…` (lower case) goes in `Content\0000000000000000\<TitleID>\000B0000`.

use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use eframe::egui;
use serde::Deserialize;

use crate::config::{self, Config};
use crate::xbox;

const INFO_URL: &str = "https://xboxunity.net/Resources/Lib/TitleUpdateInfo.php?titleid=";
const FILE_URL: &str = "https://xboxunity.net/Resources/Lib/TitleUpdate.php?tuid=";
/// Where the console keeps `TU_…` files. Always the internal drive.
pub const CACHE_DIR: &str = "/Hdd1/Cache";
/// Content type folder for title updates.
const TU_FOLDER: &str = "000B0000";

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    /// XboxUnity's id for the file.
    pub id: String,
    /// The update's number, as in "Title Update 3".
    pub version: u32,
    pub size: u64,
    pub date: String,
    pub base_version: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub media_id: String,
    /// Newest first.
    pub updates: Vec<Update>,
}

#[derive(Deserialize)]
struct RawInfo {
    #[serde(rename = "MediaIDS", default)]
    media_ids: Vec<RawMedia>,
    #[serde(rename = "Updates", default)]
    updates: Vec<RawUpdate>,
}

#[derive(Deserialize)]
struct RawMedia {
    #[serde(rename = "MediaID")]
    media_id: String,
    #[serde(rename = "Updates", default)]
    updates: Vec<RawUpdate>,
}

#[derive(Deserialize)]
struct RawUpdate {
    #[serde(rename = "TitleUpdateID")]
    id: String,
    #[serde(rename = "Version", default)]
    version: String,
    #[serde(rename = "Size", default)]
    size_kb: String,
    #[serde(rename = "UploadDate", default)]
    date: String,
    #[serde(rename = "BaseVersion", default)]
    base_version: String,
}

impl From<RawUpdate> for Update {
    fn from(r: RawUpdate) -> Update {
        Update {
            id: r.id,
            version: r.version.trim().parse().unwrap_or(0),
            size: r.size_kb.trim().parse::<u64>().unwrap_or(0) * 1024,
            date: r.date.split(' ').next().unwrap_or("").to_string(),
            base_version: r.base_version,
        }
    }
}

/// Parse XboxUnity's answer. Updates without a Media ID (if it ever sends
/// them) are listed under an empty one.
pub fn parse_info(json: &str) -> Result<Vec<Release>> {
    let raw: RawInfo = serde_json::from_str(json).context("XboxUnity sent an answer this app doesn't understand")?;
    let mut releases: Vec<Release> = raw
        .media_ids
        .into_iter()
        .map(|m| Release {
            media_id: m.media_id.to_uppercase(),
            updates: m.updates.into_iter().map(Update::from).collect(),
        })
        .collect();
    if !raw.updates.is_empty() {
        releases.push(Release {
            media_id: String::new(),
            updates: raw.updates.into_iter().map(Update::from).collect(),
        });
    }
    for r in &mut releases {
        r.updates
            .sort_by(|a, b| b.version.cmp(&a.version).then(b.date.cmp(&a.date)));
    }
    releases.retain(|r| !r.updates.is_empty());
    Ok(releases)
}

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .build()
        .into()
}

pub fn lookup(title_id: &str) -> Result<Vec<Release>> {
    let url = format!("{INFO_URL}{title_id}");
    let body = agent(30)
        .get(&url)
        .call()
        .context("couldn't reach XboxUnity")?
        .into_body()
        .read_to_string()
        .context("couldn't read XboxUnity's answer")?;
    parse_info(&body)
}

/// The file name from a `Content-Disposition` header, if it is a plain one.
pub fn disposition_name(header: &str) -> Option<String> {
    let at = header.to_ascii_lowercase().find("filename=")?;
    let name = header[at + 9..].split(';').next()?.trim().trim_matches('"');
    let ok = !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    ok.then(|| name.to_string())
}

/// Ask XboxUnity for the file name of an update without downloading it.
pub fn file_name(update_id: &str) -> Result<String> {
    let resp = agent(30)
        .head(&format!("{FILE_URL}{update_id}"))
        .call()
        .context("couldn't reach XboxUnity")?;
    resp.headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .and_then(disposition_name)
        .ok_or_else(|| anyhow!("XboxUnity didn't name update {update_id}"))
}

fn cache_path(update_id: &str, name: &str) -> PathBuf {
    config::cache_dir().join("title-updates").join(update_id).join(name)
}

/// Download an update (or take it from the cache). Returns its file name and bytes.
pub fn fetch(update_id: &str) -> Result<(String, Vec<u8>)> {
    let name = file_name(update_id)?;
    let cached = cache_path(update_id, &name);
    if let Ok(bytes) = std::fs::read(&cached)
        && is_package(&bytes)
    {
        return Ok((name, bytes));
    }
    let mut bytes = Vec::new();
    agent(600)
        .get(&format!("{FILE_URL}{update_id}"))
        .call()
        .context("couldn't download the update")?
        .into_body()
        .with_config()
        .limit(512 * 1024 * 1024)
        .reader()
        .read_to_end(&mut bytes)
        .context("the download broke off")?;
    if !is_package(&bytes) {
        bail!("XboxUnity sent something that isn't an Xbox 360 update package");
    }
    if let Some(dir) = cached.parent() {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(&cached, &bytes);
    }
    Ok((name, bytes))
}

/// Xbox 360 packages start with LIVE, PIRS or "CON ".
pub fn is_package(b: &[u8]) -> bool {
    b.len() > 0x1000 && matches!(&b[..4], b"LIVE" | b"PIRS" | b"CON ")
}

/// Where an update file goes on the console.
pub fn remote_path(cfg: &Config, title_id: &str, name: &str) -> String {
    if name.starts_with("tu") {
        let dir = xbox::join(&xbox::join(&cfg.remote_base(), title_id), TU_FOLDER);
        xbox::join(&dir, name)
    } else {
        xbox::join(CACHE_DIR, name)
    }
}

/// What the console has for one game.
#[derive(Clone, Debug, Default)]
pub struct OnConsole {
    /// Media IDs of the installed game (names of its GOD headers).
    pub media_ids: Vec<String>,
    /// Files (name, size) in the game's 000B0000 folder.
    pub content: Vec<(String, u64)>,
    /// Files (name, size) in the cache.
    pub cache: Vec<(String, u64)>,
}

/// What occupies the place an update file would go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slot {
    Empty,
    /// This very update is there.
    Installed,
    /// Another update with the same file name is there; installing replaces it.
    Other,
}

impl OnConsole {
    pub fn slot(&self, name: &str, update: &Update) -> Slot {
        let files = if name.starts_with("tu") {
            &self.content
        } else {
            &self.cache
        };
        // The console's file systems ignore case, so match names that way within one folder.
        match files.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            None => Slot::Empty,
            // XboxUnity gives sizes in whole KB.
            Some((_, size)) if size.div_ceil(1024) * 1024 == update.size => Slot::Installed,
            Some(_) => Slot::Other,
        }
    }
}

pub fn on_console(cfg: &Config, title_id: &str) -> Result<OnConsole> {
    let mut ftp = xbox::connect(cfg)?;
    let game = xbox::join(&cfg.remote_base(), title_id);
    let files = |ftp: &mut _, path: &str| -> Vec<(String, u64)> {
        xbox::list(ftp, path)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| (e.name, e.size))
            .collect()
    };
    let mut out = OnConsole::default();
    for (name, _) in files(&mut ftp, &xbox::join(&game, "00007000")) {
        if crate::convert::is_title_id(&name) {
            out.media_ids.push(name.to_uppercase());
        }
    }
    out.content = files(&mut ftp, &xbox::join(&game, TU_FOLDER));
    out.cache = files(&mut ftp, CACHE_DIR);
    let _ = ftp.quit();
    Ok(out)
}

fn upload(cfg: &Config, remote: &str, bytes: &[u8]) -> Result<()> {
    let mut ftp = xbox::connect(cfg)?;
    let dir = xbox::parent(remote);
    let name = remote.rsplit('/').next().unwrap_or(remote);
    xbox::mkdir_p(&mut ftp, &dir)?;
    ftp.cwd(&dir)
        .with_context(|| format!("cannot open {dir} on the console"))?;
    ftp.put_file(name, &mut Cursor::new(bytes))
        .with_context(|| format!("cannot write {remote}"))?;
    let size = xbox::list(&mut ftp, &dir)?
        .into_iter()
        .find(|e| e.name.eq_ignore_ascii_case(name))
        .map(|e| e.size);
    let _ = ftp.quit();
    if size != Some(bytes.len() as u64) {
        bail!("{remote} has the wrong size on the console after uploading; try again");
    }
    Ok(())
}

// ------------------------------------------------------------------ state

#[derive(Default)]
pub struct State {
    /// The game the rest refers to.
    pub title_id: Option<String>,
    pub releases: Option<Vec<Release>>,
    /// File names by update id, as XboxUnity names them.
    pub names: HashMap<String, String>,
    pub console: Option<Result<OnConsole, String>>,
    pub busy: Option<String>,
    pub status: Option<Result<String, String>>,
}

#[derive(Clone, Default)]
pub struct Updates {
    pub state: Arc<Mutex<State>>,
}

impl Updates {
    fn run(
        &self,
        ctx: &egui::Context,
        what: &str,
        f: impl FnOnce(&Arc<Mutex<State>>) -> Result<Option<String>> + Send + 'static,
    ) {
        {
            let mut s = self.state.lock().unwrap();
            if s.busy.is_some() {
                return;
            }
            s.busy = Some(what.to_string());
            s.status = None;
        }
        let state = self.state.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&state)))
                .unwrap_or_else(|_| Err(anyhow!("internal error")));
            let mut s = state.lock().unwrap();
            s.busy = None;
            match r {
                Ok(Some(m)) => s.status = Some(Ok(m)),
                Ok(None) => {}
                Err(e) => s.status = Some(Err(format!("{e:#}"))),
            }
            ctx.request_repaint();
        });
    }

    /// Look up a game's updates and what the console has.
    pub fn check(&self, cfg: &Config, ctx: &egui::Context, title_id: String) {
        {
            let mut s = self.state.lock().unwrap();
            if s.busy.is_some() {
                return;
            }
            *s = State {
                title_id: Some(title_id.clone()),
                ..Default::default()
            };
        }
        let cfg = cfg.clone();
        let c2 = ctx.clone();
        self.run(ctx, "Asking XboxUnity…", move |state| {
            let releases = lookup(&title_id)?;
            state.lock().unwrap().releases = Some(releases.clone());
            c2.request_repaint();

            if !cfg.xbox_host.trim().is_empty() {
                state.lock().unwrap().busy = Some("Checking the Xbox…".into());
                c2.request_repaint();
                let c = on_console(&cfg, &title_id).map_err(|e| format!("{e:#}"));
                state.lock().unwrap().console = Some(c);
            }

            // File names tell where each update goes and whether it's installed.
            state.lock().unwrap().busy = Some("Reading update details…".into());
            c2.request_repaint();
            use rayon::prelude::*;
            let ids: Vec<String> = releases
                .iter()
                .flat_map(|r| r.updates.iter().map(|u| u.id.clone()))
                .collect();
            let names: Vec<(String, String)> = ids
                .par_iter()
                .filter_map(|id| file_name(id).ok().map(|n| (id.clone(), n)))
                .collect();
            let mut s = state.lock().unwrap();
            if s.title_id.as_deref() == Some(title_id.as_str()) {
                s.names.extend(names);
            }
            Ok(None)
        });
    }

    pub fn install(&self, cfg: &Config, ctx: &egui::Context, title_id: String, update: Update) {
        let cfg = cfg.clone();
        let what = format!("Downloading title update {}…", update.version);
        let c2 = ctx.clone();
        self.run(ctx, &what, move |state| {
            let (name, bytes) = fetch(&update.id)?;
            let remote = remote_path(&cfg, &title_id, &name);
            state.lock().unwrap().busy = Some(format!("Sending title update {} to the Xbox…", update.version));
            c2.request_repaint();
            upload(&cfg, &remote, &bytes)?;
            refresh_console(&cfg, state, &title_id);
            Ok(Some(format!("Title update {} installed to {remote}", update.version)))
        });
    }

    pub fn remove(&self, cfg: &Config, ctx: &egui::Context, title_id: String, version: u32, remote: String) {
        let cfg = cfg.clone();
        self.run(ctx, "Removing…", move |state| {
            let mut ftp = xbox::connect(&cfg)?;
            ftp.rm(&remote).with_context(|| format!("cannot delete {remote}"))?;
            let _ = ftp.quit();
            refresh_console(&cfg, state, &title_id);
            Ok(Some(format!("Title update {version} removed")))
        });
    }
}

fn refresh_console(cfg: &Config, state: &Arc<Mutex<State>>, title_id: &str) {
    let c = on_console(cfg, title_id).map_err(|e| format!("{e:#}"));
    let mut s = state.lock().unwrap();
    if s.title_id.as_deref() == Some(title_id) {
        s.console = Some(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xboxunity_answers() {
        let json = r#"{"Type":1,"MediaIDS":[{"MediaID":"699e0227","Updates":[
            {"TitleUpdateID":"21583","Version":"3","hash":"x","Size":"952","UploadDate":"2011-06-08 00:00:00","Name":"Halo 3","BaseVersion":"0000002A"},
            {"TitleUpdateID":"23500","Version":"1","hash":"y","Size":"952","UploadDate":"2014-02-15 00:00:00","Name":"Halo 3","BaseVersion":"0000002F"}],"Count":2}]}"#;
        let r = parse_info(json).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].media_id, "699E0227");
        assert_eq!(r[0].updates[0].version, 3, "newest first");
        assert_eq!(r[0].updates[0].size, 952 * 1024);
        assert_eq!(r[0].updates[0].date, "2011-06-08");
        assert!(parse_info(r#"{"Type":2,"Updates":[]}"#).unwrap().is_empty());
        assert!(parse_info("<html>").is_err());
    }

    #[test]
    fn slots_tell_versions_apart() {
        let u = |kb: u64| Update {
            id: "1".into(),
            version: 1,
            size: kb * 1024,
            date: String::new(),
            base_version: String::new(),
        };
        let c = OnConsole {
            media_ids: vec![],
            content: vec![("tu00000004_00000000".into(), 37228 * 1024)],
            cache: vec![("TU_16L61V6_0000058000000.00000000000PA".into(), 974_848)],
        };
        assert_eq!(c.slot("tu00000004_00000000", &u(37228)), Slot::Installed);
        assert_eq!(
            c.slot("tu00000004_00000000", &u(37220)),
            Slot::Other,
            "same name, other version"
        );
        assert_eq!(
            c.slot("TU00000004_00000000", &u(37228)),
            Slot::Empty,
            "upper case goes to the cache"
        );
        assert_eq!(
            c.slot("TU_16L61V6_0000058000000.00000000000PA", &u(952)),
            Slot::Installed
        );
        assert_eq!(c.slot("tu00000003_00000000", &u(1)), Slot::Empty);
    }

    #[test]
    fn file_names_and_places() {
        assert_eq!(
            disposition_name("attachment; filename=TU_16L61V6_0000058000000.00000000000PA").as_deref(),
            Some("TU_16L61V6_0000058000000.00000000000PA")
        );
        assert_eq!(
            disposition_name("attachment; filename=\"tu00000004_00000000\"").as_deref(),
            Some("tu00000004_00000000")
        );
        assert_eq!(disposition_name("attachment; filename=../../etc/passwd"), None);
        assert_eq!(disposition_name("attachment"), None);

        let cfg = Config {
            remote_path: "/Hdd1/Content/0000000000000000".into(),
            ..Config::default()
        };
        assert_eq!(
            remote_path(&cfg, "5841128F", "tu00000004_00000000"),
            "/Hdd1/Content/0000000000000000/5841128F/000B0000/tu00000004_00000000"
        );
        assert_eq!(
            remote_path(&cfg, "4D5307E6", "TU_16L61V6_0000058000000.00000000000PA"),
            "/Hdd1/Cache/TU_16L61V6_0000058000000.00000000000PA"
        );
    }
}
