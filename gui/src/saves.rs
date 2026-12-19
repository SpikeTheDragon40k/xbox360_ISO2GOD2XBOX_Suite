//! Game saves: find them on the console, back them up to this PC and put
//! them back. Nothing here runs unless the user asks for it.
//!
//! On the console a profile's saves live in
//! `Content/<profile ID>/<Title ID>/00000001/`, and the profile itself (whose
//! package name is the gamertag) in `Content/<profile ID>/FFFE07D1/00010000/`.
//! Saves are signed for their profile, so they are only restored to the
//! profile they came from.
//!
//! A backup is a folder `<saves dir>/<gamertag>/<Title ID> <game>/<date time>/`
//! holding the save files and a `backup.json` that describes them.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::progress::{Control, Progress, human_bytes};
use crate::xbox;

pub const SAVES_FOLDER: &str = "00000001";
pub const DASHBOARD: &str = "FFFE07D1";
pub const PROFILE_FOLDER: &str = "00010000";
pub const SHARED: &str = "0000000000000000";
const MANIFEST: &str = "backup.json";
/// Profile packages are small; anything bigger is not one.
const PROFILE_MAX: u64 = 8 * 1024 * 1024;
/// Saves read only for their game's name are at most this big.
const HEADER_READ_MAX: u64 = 4 * 1024 * 1024;

/// `/Hdd1/Content`, the parent of the games folder in the settings.
pub fn content_root(cfg: &Config) -> String {
    xbox::parent(&cfg.remote_base())
}

pub fn is_profile_id(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn saves_path(cfg: &Config, profile: &str, title_id: &str) -> String {
    format!("{}/{profile}/{title_id}/{SAVES_FOLDER}", content_root(cfg))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SaveFile {
    pub name: String,
    pub size: u64,
    /// The save's own name, from its package header (e.g. "Campaign").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display: String,
}

#[derive(Clone, Debug)]
pub struct ConsoleGame {
    pub title_id: String,
    /// The game's name, from the title list or else the save's own header.
    pub name: String,
    pub files: Vec<SaveFile>,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub id: String,
    pub gamertag: Option<String>,
    pub games: Vec<ConsoleGame>,
}

impl Profile {
    pub fn label(&self) -> String {
        label(&self.id, self.gamertag.as_deref())
    }
}

pub fn label(id: &str, gamertag: Option<&str>) -> String {
    match gamertag {
        _ if id == SHARED => "Shared (no profile)".into(),
        Some(g) if !g.is_empty() => g.to_string(),
        _ => id.to_string(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub profile: String,
    #[serde(default)]
    pub gamertag: Option<String>,
    pub title_id: String,
    #[serde(default)]
    pub game: String,
    /// Local time the backup was made, "YYYY-MM-DD HH:MM:SS".
    pub created: String,
    pub files: Vec<SaveFile>,
}

impl Manifest {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

#[derive(Clone, Debug)]
pub struct Backup {
    pub dir: PathBuf,
    pub m: Manifest,
}

// ---------------------------------------------------------------- console

/// Every profile on the console with the games it has saves for.
pub fn scan_console(cfg: &Config, status: &dyn Fn(String)) -> Result<Vec<Profile>> {
    let mut ftp = xbox::connect(cfg)?;
    let root = content_root(cfg);
    let ids: Vec<String> = xbox::list(&mut ftp, &root)?
        .into_iter()
        .filter(|e| e.is_dir && is_profile_id(&e.name))
        .map(|e| e.name.to_uppercase())
        .collect();
    let mut out = Vec::new();
    for id in ids {
        status(format!("Reading {}…", label(&id, None)));
        let dir = xbox::join(&root, &id);
        let tids: Vec<String> = xbox::list(&mut ftp, &dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.is_dir && crate::convert::is_title_id(&e.name) && !e.name.eq_ignore_ascii_case(DASHBOARD))
            .map(|e| e.name)
            .collect();
        let mut games = Vec::new();
        for tid in tids {
            let Ok(entries) = xbox::list(&mut ftp, &format!("{dir}/{tid}/{SAVES_FOLDER}")) else {
                continue;
            };
            let files: Vec<SaveFile> = entries
                .into_iter()
                .filter(|e| !e.is_dir)
                .map(|e| SaveFile {
                    name: e.name,
                    size: e.size,
                    display: String::new(),
                })
                .collect();
            if files.is_empty() {
                continue;
            }
            let mut name = u32::from_str_radix(&tid, 16)
                .ok()
                .and_then(crate::convert::title_name)
                .unwrap_or_default();
            if name.is_empty()
                && let Some(f) = files
                    .iter()
                    .filter(|f| f.size <= HEADER_READ_MAX)
                    .min_by_key(|f| f.size)
                && let Ok(h) = xbox::read(&mut ftp, &format!("{dir}/{tid}/{SAVES_FOLDER}/{}", f.name), 0x1800)
            {
                name = package_title(&h).unwrap_or_default();
            }
            games.push(ConsoleGame {
                title_id: tid.to_uppercase(),
                name,
                files,
            });
        }
        let gamertag = if id == SHARED {
            None
        } else {
            gamertag(&mut ftp, &format!("{dir}/{DASHBOARD}/{PROFILE_FOLDER}"))
        };
        if id != SHARED || !games.is_empty() {
            out.push(Profile { id, gamertag, games });
        }
    }
    let _ = ftp.quit();
    Ok(out)
}

/// The gamertag is the profile package's display name.
fn gamertag(ftp: &mut suppaftp::FtpStream, dir: &str) -> Option<String> {
    let file = xbox::list(ftp, dir)
        .ok()?
        .into_iter()
        .find(|e| !e.is_dir && e.size > 0x500 && e.size <= PROFILE_MAX)?;
    let bytes = xbox::read(ftp, &xbox::join(dir, &file.name), PROFILE_MAX).ok()?;
    package_name(&bytes).filter(|n| !n.is_empty())
}

/// Display name of an Xbox 360 package (a save, a profile).
fn package_name(h: &[u8]) -> Option<String> {
    (h.len() >= 0x411 + 0x80 && matches!(&h[..4], b"CON " | b"LIVE" | b"PIRS"))
        .then(|| crate::packages::utf16_at(h, 0x411, 0x80))
}

fn package_title(h: &[u8]) -> Option<String> {
    (h.len() >= 0x1691 + 0x80 && matches!(&h[..4], b"CON " | b"LIVE" | b"PIRS"))
        .then(|| crate::packages::utf16_at(h, 0x1691, 0x80))
        .filter(|n| !n.is_empty())
}

fn head(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut h = Vec::new();
    if let Ok(f) = fs::File::open(path) {
        let _ = f.take(0x1800).read_to_end(&mut h);
    }
    h
}

// ---------------------------------------------------------------- backups

/// File and folder names that are safe on any file system.
fn clean(s: &str) -> String {
    let c: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.'()&!,".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let c = c.trim().trim_matches('.').to_string();
    if c.is_empty() {
        "_".into()
    } else {
        c.chars().take(60).collect()
    }
}

/// All backups under `root`, newest first.
pub fn backups(root: &Path) -> Vec<Backup> {
    let mut out = Vec::new();
    let Ok(profiles) = fs::read_dir(root) else { return out };
    for p in profiles.flatten() {
        for g in fs::read_dir(p.path()).into_iter().flatten().flatten() {
            for b in fs::read_dir(g.path()).into_iter().flatten().flatten() {
                let dir = b.path();
                let Ok(text) = fs::read_to_string(dir.join(MANIFEST)) else {
                    continue;
                };
                if let Ok(m) = serde_json::from_str::<Manifest>(&text) {
                    out.push(Backup { dir, m });
                }
            }
        }
    }
    out.sort_by(|a, b| b.m.created.cmp(&a.m.created));
    out
}

fn now() -> (String, String) {
    let t = jiff::ZonedDateTime::now();
    (
        t.strftime("%Y-%m-%d %H:%M:%S").to_string(),
        t.strftime("%Y-%m-%d %H-%M-%S").to_string(),
    )
}

/// Copy a game's saves from the console into a new backup folder.
pub fn backup(
    cfg: &Config,
    profile: &Profile,
    game: &ConsoleGame,
    game_name: &str,
    status: &dyn Fn(String),
) -> Result<Backup> {
    let (created, stamp) = now();
    let gdir = cfg
        .saves_dir()
        .join(clean(&profile.label()))
        .join(clean(&format!("{} {game_name}", game.title_id).trim()));
    let mut dir = gdir.join(&stamp);
    let mut n = 2;
    while dir.exists() {
        dir = gdir.join(format!("{stamp} ({n})"));
        n += 1;
    }
    let part = dir.with_extension("partial");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part).with_context(|| format!("cannot create {}", part.display()))?;

    let r = (|| -> Result<Manifest> {
        let mut ftp = xbox::connect(cfg)?;
        let remote = saves_path(cfg, &profile.id, &game.title_id);
        let mut files = Vec::new();
        let mut title = String::new();
        for f in &game.files {
            status(format!("Copying {} ({})…", f.name, human_bytes(f.size)));
            let local = part.join(clean(&f.name));
            if clean(&f.name) != f.name {
                bail!("the save file name {:?} can't be stored on this PC", f.name);
            }
            xbox::download(&mut ftp, &xbox::join(&remote, &f.name), &local)?;
            let size = fs::metadata(&local)?.len();
            if size != f.size {
                bail!("{} came back as {size} bytes, expected {}", f.name, f.size);
            }
            let h = head(&local);
            if title.is_empty() {
                title = package_title(&h).unwrap_or_default();
            }
            files.push(SaveFile {
                name: f.name.clone(),
                size,
                display: package_name(&h).unwrap_or_default(),
            });
        }
        let _ = ftp.quit();
        let name = if game_name.is_empty() {
            title
        } else {
            game_name.to_string()
        };
        Ok(Manifest {
            profile: profile.id.clone(),
            gamertag: profile.gamertag.clone(),
            title_id: game.title_id.clone(),
            game: name,
            created,
            files,
        })
    })();
    let m = match r {
        Ok(m) => m,
        Err(e) => {
            let _ = fs::remove_dir_all(&part);
            return Err(e);
        }
    };
    fs::write(part.join(MANIFEST), serde_json::to_vec_pretty(&m)?)?;
    fs::rename(&part, &dir)?;
    Ok(Backup { dir, m })
}

/// Put a backup's files back in its profile's save folder on the console,
/// replacing files with the same names. Other saves there are left alone.
pub fn restore(cfg: &Config, b: &Backup, log: &dyn Fn(String)) -> Result<()> {
    let remote = saves_path(cfg, &b.m.profile, &b.m.title_id);
    let mut files = Vec::new();
    for f in &b.m.files {
        let local = b.dir.join(&f.name);
        let size = fs::metadata(&local)
            .with_context(|| format!("{} is missing from the backup", f.name))?
            .len();
        files.push((xbox::join(&remote, &f.name), local, size));
    }
    // Same-size files would be taken as already uploaded, so clear them first.
    {
        let mut ftp = xbox::connect(cfg)?;
        let there: Vec<String> = xbox::list(&mut ftp, &remote)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.name)
            .collect();
        for f in &b.m.files {
            if there.iter().any(|n| n == &f.name) {
                xbox::delete_recursive(&mut ftp, &xbox::join(&remote, &f.name), false)?;
            }
        }
        let _ = ftp.quit();
    }
    xbox::upload_files(cfg, &files, &Progress::default(), &Control::default(), log)
}

// ---------------------------------------------------------------- page state

#[derive(Default)]
pub struct State {
    pub busy: Option<String>,
    pub status: Option<Result<String, String>>,
    pub console: Option<Result<Vec<Profile>, String>>,
    pub backups: Option<Vec<Backup>>,
}

#[derive(Default)]
pub struct Saves {
    pub state: Arc<Mutex<State>>,
}

impl Saves {
    fn run(
        &self,
        ctx: &egui::Context,
        what: String,
        f: impl FnOnce(&Arc<Mutex<State>>, &dyn Fn(String)) -> Result<Option<String>> + Send + 'static,
    ) {
        {
            let mut s = self.state.lock().unwrap();
            if s.busy.is_some() {
                return;
            }
            s.busy = Some(what);
            s.status = None;
        }
        let state = self.state.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let st = state.clone();
            let c2 = ctx.clone();
            let say = move |m: String| {
                st.lock().unwrap().busy = Some(m);
                c2.request_repaint();
            };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&state, &say)))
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

    /// Re-read the backups folder (quick, local).
    pub fn reload_backups(&self, cfg: &Config) {
        self.state.lock().unwrap().backups = Some(backups(&cfg.saves_dir()));
    }

    pub fn scan(&self, cfg: &Config, ctx: &egui::Context) {
        let cfg = cfg.clone();
        self.run(ctx, "Connecting to the Xbox…".into(), move |state, say| {
            let r = scan_console(&cfg, say).map_err(|e| format!("{e:#}"));
            let err = r.as_ref().err().cloned();
            state.lock().unwrap().console = Some(r);
            match err {
                Some(e) => Err(anyhow!(e)),
                None => Ok(None),
            }
        });
    }

    /// Back up the given games of a profile, one backup folder each.
    pub fn backup(&self, cfg: &Config, ctx: &egui::Context, profile: Profile, games: Vec<(ConsoleGame, String)>) {
        let cfg = cfg.clone();
        let n = games.len();
        self.run(ctx, "Backing up…".into(), move |state, say| {
            let mut done = 0;
            let mut size = 0;
            for (g, name) in &games {
                let b = backup(&cfg, &profile, g, name, say)
                    .with_context(|| format!("backing up {}", if name.is_empty() { &g.title_id } else { name }))?;
                size += b.m.size();
                done += 1;
                state.lock().unwrap().backups = Some(backups(&cfg.saves_dir()));
            }
            Ok(Some(format!(
                "Backed up {done} of {n} game(s), {} in all, to {}.",
                human_bytes(size),
                cfg.saves_dir().display()
            )))
        });
    }

    /// Put a backup back on the console, optionally backing up what is
    /// there first.
    pub fn restore(&self, cfg: &Config, ctx: &egui::Context, b: Backup, profile: Profile, safety: bool) {
        let cfg = cfg.clone();
        self.run(ctx, "Restoring…".into(), move |state, say| {
            if safety && let Some(g) = profile.games.iter().find(|g| g.title_id == b.m.title_id) {
                say("Backing up the saves on the Xbox first…".into());
                backup(&cfg, &profile, g, &b.m.game, say).context("backing up the saves on the Xbox first")?;
            }
            say(format!("Copying {} file(s) to the Xbox…", b.m.files.len()));
            restore(&cfg, &b, &|m| say(m))?;
            // Show the console as it is now.
            say("Reading the Xbox again…".into());
            let r = scan_console(&cfg, &|_| {}).map_err(|e| format!("{e:#}"));
            let mut s = state.lock().unwrap();
            s.console = Some(r);
            s.backups = Some(backups(&cfg.saves_dir()));
            Ok(Some(format!(
                "Restored {} from {} to {}.",
                if b.m.game.is_empty() { &b.m.title_id } else { &b.m.game },
                b.m.created,
                label(&b.m.profile, b.m.gamertag.as_deref())
            )))
        });
    }

    pub fn delete_backup(&self, cfg: &Config, b: &Backup) -> Result<()> {
        // Only ever delete a folder that is a backup inside the saves folder.
        let root = cfg.saves_dir();
        if !b.dir.starts_with(&root) || !b.dir.join(MANIFEST).is_file() {
            bail!("{} is not a backup folder", b.dir.display());
        }
        fs::remove_dir_all(&b.dir).with_context(|| format!("cannot delete {}", b.dir.display()))?;
        // Tidy up the game and profile folders if they are now empty.
        for d in b.dir.ancestors().skip(1).take(2) {
            if d != root.as_path() {
                let _ = fs::remove_dir(d);
            }
        }
        self.reload_backups(cfg);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_paths_and_backups() {
        assert!(is_profile_id("E00001D5D85ED487"));
        assert!(is_profile_id(SHARED));
        assert!(!is_profile_id("4D5307E6"));
        assert_eq!(label(SHARED, None), "Shared (no profile)");
        assert_eq!(label("E00001D5D85ED487", Some("Spike")), "Spike");
        assert_eq!(label("E00001D5D85ED487", None), "E00001D5D85ED487");
        assert_eq!(clean("Halo 3: ODST / Firefight"), "Halo 3_ ODST _ Firefight");
        assert_eq!(clean(".."), "_");

        let cfg = Config::default();
        assert_eq!(
            saves_path(&cfg, "E00001D5D85ED487", "4D5307E6"),
            "/Hdd1/Content/E00001D5D85ED487/4D5307E6/00000001"
        );

        let mut h = crate::packages::fake_header(1, 0x4D5307E6, "Campaign");
        h[..4].copy_from_slice(b"CON ");
        assert_eq!(package_name(&h).as_deref(), Some("Campaign"));
        assert_eq!(package_title(&h).as_deref(), Some("Halo 3"));

        let root = std::env::temp_dir().join(format!("savestest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (stamp, created) in [("a", "2026-01-01 10:00:00"), ("b", "2026-02-01 10:00:00")] {
            let d = root.join("Spike").join("4D5307E6 Halo 3").join(stamp);
            fs::create_dir_all(&d).unwrap();
            let m = Manifest {
                profile: "E00001D5D85ED487".into(),
                gamertag: Some("Spike".into()),
                title_id: "4D5307E6".into(),
                game: "Halo 3".into(),
                created: created.into(),
                files: vec![SaveFile {
                    name: "S0".into(),
                    size: 3,
                    display: String::new(),
                }],
            };
            fs::write(d.join(MANIFEST), serde_json::to_vec(&m).unwrap()).unwrap();
        }
        fs::create_dir_all(root.join("Spike").join("junk").join("x")).unwrap();
        let b = backups(&root);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].m.created, "2026-02-01 10:00:00");
        fs::remove_dir_all(&root).ok();
    }
}
