//! Console drives: which ones there are, how full they are, what uses the
//! space, and leftovers that can be cleaned up. Everything here runs only
//! when the user asks.
//!
//! Used space is counted by walking the content folders over FTP, which
//! works with any console FTP server. Free space needs XBDM, the debug
//! monitor many consoles load as a DashLaunch plugin; without it, free space
//! is simply unknown.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use eframe::egui;
use suppaftp::FtpStream;

use crate::config::Config;
use crate::packages::{GAMES_ON_DEMAND, TITLE_UPDATE};
use crate::progress::human_bytes;
use crate::xbox;

const XBDM_PORT: u16 = 730;
const CONTENT: &str = "Content/0000000000000000";
/// Room kept free on top of what an upload needs.
pub const MARGIN: u64 = 32 * 1024 * 1024;

/// Drives that can hold games: the internal hard drive and USB drives or
/// memory units, as Aurora and FreeStyle Dash name them.
pub fn is_drive_name(n: &str) -> bool {
    let l = n.to_ascii_lowercase();
    l == "hdd1" || l.starts_with("usb") || l.starts_with("mu") || l.starts_with("intusb")
}

/// The drives at the console's root that can hold games, Hdd1 first.
pub fn drives(ftp: &mut FtpStream) -> Result<Vec<String>> {
    let mut v: Vec<String> = xbox::list(ftp, "/")?
        .into_iter()
        .filter(|e| e.is_dir && is_drive_name(&e.name))
        .map(|e| e.name)
        .collect();
    v.sort_by_key(|d| (!d.eq_ignore_ascii_case("hdd1"), d.to_lowercase()));
    Ok(v)
}

pub fn content_dir(drive: &str) -> String {
    format!("/{drive}/{CONTENT}")
}

// ---------------------------------------------------------------- XBDM

/// (free, total) bytes of a drive, from XBDM. `None` when XBDM isn't
/// running or doesn't know the drive.
pub fn free_space(cfg: &Config, drive: &str) -> Option<(u64, u64)> {
    let addr = xbox::resolve(&cfg.xbox_host, XBDM_PORT).ok()?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(4))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(4))).ok()?;
    let mut w = s.try_clone().ok()?;
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    if !line.starts_with("201") {
        return None;
    }
    let mut out = None;
    for name in xbdm_names(drive) {
        if write!(w, "drivefreespace name=\"{name}:\\\"\r\n").is_err() {
            break;
        }
        let Ok(text) = read_reply(&mut r) else { break };
        if let Some(v) = parse_free(&text) {
            out = Some(v);
            break;
        }
    }
    let _ = write!(w, "bye\r\n");
    out
}

/// XBDM's names for a drive Aurora calls `drive`.
fn xbdm_names(drive: &str) -> Vec<String> {
    let l = drive.to_ascii_lowercase();
    let mut v = Vec::new();
    if l == "hdd1" {
        v.push("HDD".to_string());
    }
    v.push(drive.to_uppercase());
    v.push(drive.to_string());
    v.dedup();
    v
}

/// One XBDM reply: a single "2xx- …" line, or a multi-line "202-" block
/// ending with ".".
fn read_reply(r: &mut impl BufRead) -> Result<String> {
    let mut first = String::new();
    r.read_line(&mut first)?;
    if !first.starts_with('2') {
        bail!("XBDM: {}", first.trim());
    }
    if !first.starts_with("202") {
        return Ok(first);
    }
    let mut text = String::new();
    loop {
        let mut l = String::new();
        if r.read_line(&mut l)? == 0 || l.trim_end() == "." {
            break;
        }
        text.push_str(&l);
    }
    Ok(text)
}

fn parse_free(text: &str) -> Option<(u64, u64)> {
    let mut map = BTreeMap::new();
    for kv in text.split_whitespace() {
        if let Some((k, v)) = kv.split_once('=') {
            let v = v.trim_start_matches("0x").trim_start_matches("0X");
            if let Ok(n) = u64::from_str_radix(v, 16) {
                map.insert(k.to_ascii_lowercase(), n);
            }
        }
    }
    let pair = |hi: &str, lo: &str| Some((map.get(hi)? << 32) | map.get(lo)?);
    let total = pair("totalbyteshi", "totalbyteslo")?;
    let free = pair("freetocallerhi", "freetocallerlo").or_else(|| pair("totalfreebyteshi", "totalfreebyteslo"))?;
    (total > 0).then_some((free, total))
}

/// Refuse an upload of `need` bytes to `drive` if XBDM says it won't fit.
/// Returns a note for the log.
pub fn check_room(cfg: &Config, drive: &str, need: u64) -> Result<String> {
    match free_space(cfg, drive) {
        Some((free, _)) if need + MARGIN > free => bail!(
            "not enough space on {drive}: this needs {}, and {} is free. Free some space (Storage page) or pick another drive",
            human_bytes(need),
            human_bytes(free)
        ),
        Some((free, _)) => Ok(format!(
            "{drive} has {} free, {} needed",
            human_bytes(free),
            human_bytes(need)
        )),
        None => Ok(format!(
            "free space on {drive} unknown (XBDM isn't running), so it wasn't checked"
        )),
    }
}

// ---------------------------------------------------------------- walking

/// Total size of everything under `path`.
pub fn tree_size(ftp: &mut FtpStream, path: &str) -> u64 {
    let mut n = 0;
    for e in xbox::list(ftp, path).unwrap_or_default() {
        let p = xbox::join(path, &e.name);
        n += if e.is_dir { tree_size(ftp, &p) } else { e.size };
    }
    n
}

/// What one game uses on one drive, by content type.
#[derive(Clone, Debug, Default)]
pub struct GameUsage {
    pub title_id: String,
    pub by_type: BTreeMap<u32, u64>,
}

impl GameUsage {
    pub fn total(&self) -> u64 {
        self.by_type.values().sum()
    }
    pub fn of(&self, t: u32) -> u64 {
        self.by_type.get(&t).copied().unwrap_or(0)
    }
    /// Everything but games, title updates and DLC.
    pub fn other(&self) -> u64 {
        self.total() - self.of(GAMES_ON_DEMAND) - self.of(TITLE_UPDATE) - self.of(2)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DriveReport {
    pub name: String,
    pub free: Option<(u64, u64)>,
    pub games: Vec<GameUsage>,
    /// `Cache` folder at the drive's root (title updates live there on Hdd1).
    pub cache: u64,
}

impl DriveReport {
    pub fn used_by_games(&self) -> u64 {
        self.games.iter().map(|g| g.total()).sum()
    }
}

/// Read a drive: free space and what each game uses.
fn drive_report(ftp: &mut FtpStream, cfg: &Config, drive: &str, say: &dyn Fn(String)) -> DriveReport {
    let base = content_dir(drive);
    let mut games = Vec::new();
    let tids: Vec<String> = xbox::list(ftp, &base)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.is_dir && crate::convert::is_title_id(&e.name))
        .map(|e| e.name)
        .collect();
    for (i, tid) in tids.iter().enumerate() {
        say(format!("Reading {drive}: game {} of {}…", i + 1, tids.len()));
        let dir = xbox::join(&base, tid);
        let mut g = GameUsage {
            title_id: tid.to_uppercase(),
            ..Default::default()
        };
        for e in xbox::list(ftp, &dir).unwrap_or_default() {
            let p = xbox::join(&dir, &e.name);
            let size = if e.is_dir { tree_size(ftp, &p) } else { e.size };
            let t = u32::from_str_radix(&e.name, 16).unwrap_or(u32::MAX);
            *g.by_type.entry(t).or_default() += size;
        }
        games.push(g);
    }
    games.sort_by_key(|g| std::cmp::Reverse(g.total()));
    say(format!("Reading {drive}…"));
    let cache = tree_size(ftp, &format!("/{drive}/Cache"));
    DriveReport {
        name: drive.to_string(),
        free: free_space(cfg, drive),
        games,
        cache,
    }
}

// ---------------------------------------------------------------- clean-up

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A converted game whose data files are missing or short.
    Unfinished,
    /// A title update in a game folder with nothing else of the game.
    LoneUpdate,
    /// A folder with no files in it.
    Empty,
}

impl Kind {
    pub fn label(&self) -> &'static str {
        match self {
            Kind::Unfinished => "Unfinished upload",
            Kind::LoneUpdate => "Update without its game",
            Kind::Empty => "Empty folder",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub kind: Kind,
    pub title_id: String,
    pub path: String,
    pub is_dir: bool,
    /// A folder deleted along with it (a game's data files).
    pub also: Option<String>,
    pub size: u64,
    pub detail: String,
}

/// Data file count and combined size from a GOD header (offsets 0x39D, 0x3A1).
pub fn god_expected(h: &[u8]) -> Option<(u32, u64)> {
    if h.len() < 0x3A9 || !matches!(&h[..4], b"CON " | b"LIVE" | b"PIRS") {
        return None;
    }
    let n = u32::from_be_bytes(h[0x39D..0x3A1].try_into().ok()?);
    let size = u64::from_be_bytes(h[0x3A1..0x3A9].try_into().ok()?);
    Some((n, size))
}

/// Check one game's GOD folder (`…/<TID>/00007000`).
fn check_god(ftp: &mut FtpStream, tid: &str, dir: &str, out: &mut Vec<Finding>) {
    let entries = xbox::list(ftp, dir).unwrap_or_default();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let data = format!("{}.data", e.name);
        let header = xbox::join(dir, &e.name);
        let files: Vec<xbox::RemoteEntry> = if entries.iter().any(|d| d.is_dir && d.name == data) {
            xbox::list(ftp, &xbox::join(dir, &data))
                .unwrap_or_default()
                .into_iter()
                .filter(|f| !f.is_dir)
                .collect()
        } else {
            Vec::new()
        };
        let have: u64 = files.iter().map(|f| f.size).sum();
        let Ok(h) = xbox::read(ftp, &header, 0x400) else {
            continue;
        };
        let Some((n, size)) = god_expected(&h) else { continue };
        if n == 0 {
            continue;
        }
        if (files.len() as u32) < n || have < size {
            let has_data = entries.iter().any(|d| d.is_dir && d.name == data);
            out.push(Finding {
                kind: Kind::Unfinished,
                title_id: tid.to_string(),
                path: header.clone(),
                is_dir: false,
                also: has_data.then(|| xbox::join(dir, &data)),
                size: e.size + have,
                detail: format!(
                    "{} of {} data files, {} of {}. Upload the game again to finish it, or delete it.",
                    files.len(),
                    n,
                    human_bytes(have),
                    human_bytes(size)
                ),
            });
        }
    }
    // Data folders whose header is gone.
    for d in entries.iter().filter(|e| e.is_dir) {
        let Some(stem) = d.name.strip_suffix(".data") else {
            continue;
        };
        if !entries.iter().any(|e| !e.is_dir && e.name == stem) {
            let p = xbox::join(dir, &d.name);
            let size = tree_size(ftp, &p);
            out.push(Finding {
                kind: Kind::Unfinished,
                title_id: tid.to_string(),
                path: p,
                is_dir: true,
                also: None,
                size,
                detail: "Data files without the game's header file; the console can't use them.".into(),
            });
        }
    }
}

/// Look for leftovers on every drive. Games present on any drive count, so
/// an update on Hdd1 for a game on Usb0 is not reported.
fn find_leftovers(ftp: &mut FtpStream, drives: &[String], say: &dyn Fn(String)) -> Vec<Finding> {
    let mut out = Vec::new();
    // Title ID → content types present (with files) on any drive.
    let mut present: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    let mut lone: Vec<(String, String, u64)> = Vec::new();
    for drive in drives {
        let base = content_dir(drive);
        let tids: Vec<String> = xbox::list(ftp, &base)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.is_dir && crate::convert::is_title_id(&e.name))
            .map(|e| e.name)
            .collect();
        for (i, tid) in tids.iter().enumerate() {
            say(format!("Checking {drive}: game {} of {}…", i + 1, tids.len()));
            let dir = xbox::join(&base, tid);
            let types = xbox::list(ftp, &dir).unwrap_or_default();
            let mut any = false;
            for t in &types {
                let p = xbox::join(&dir, &t.name);
                let size = if t.is_dir { tree_size(ftp, &p) } else { t.size };
                if size == 0 && t.is_dir {
                    out.push(Finding {
                        kind: Kind::Empty,
                        title_id: tid.to_uppercase(),
                        path: p,
                        is_dir: true,
                        also: None,
                        size: 0,
                        detail: "Nothing in it.".into(),
                    });
                    continue;
                }
                any = true;
                if let Ok(code) = u32::from_str_radix(&t.name, 16) {
                    present.entry(tid.to_uppercase()).or_default().push(code);
                    if code == GAMES_ON_DEMAND && t.is_dir {
                        check_god(ftp, &tid.to_uppercase(), &p, &mut out);
                    }
                    if code == TITLE_UPDATE {
                        lone.push((tid.to_uppercase(), p, size));
                    }
                }
            }
            if !any {
                // The whole game folder is empty: report it instead of its parts.
                out.retain(|f| !(f.kind == Kind::Empty && f.path.starts_with(&format!("{dir}/"))));
                out.push(Finding {
                    kind: Kind::Empty,
                    title_id: tid.to_uppercase(),
                    path: dir,
                    is_dir: true,
                    also: None,
                    size: 0,
                    detail: "A game folder with no files in it.".into(),
                });
            }
        }
    }
    for (tid, path, size) in lone {
        let types = present.get(&tid).cloned().unwrap_or_default();
        if types.iter().all(|&t| t == TITLE_UPDATE) {
            out.push(Finding {
                kind: Kind::LoneUpdate,
                title_id: tid,
                path,
                is_dir: true,
                also: None,
                size,
                detail: "The game itself isn't on the console. Keep it if you play this game from the disc.".into(),
            });
        }
    }
    out
}

// ---------------------------------------------------------------- page state

#[derive(Default)]
pub struct State {
    pub busy: Option<String>,
    pub status: Option<Result<String, String>>,
    pub drives: Option<Vec<DriveReport>>,
    pub leftovers: Option<Vec<Finding>>,
}

#[derive(Default)]
pub struct Storage {
    pub state: Arc<Mutex<State>>,
}

impl Storage {
    fn run(
        &self,
        ctx: &egui::Context,
        what: &str,
        f: impl FnOnce(&Arc<Mutex<State>>, &dyn Fn(String)) -> Result<Option<String>> + Send + 'static,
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

    pub fn scan(&self, cfg: &Config, ctx: &egui::Context) {
        let cfg = cfg.clone();
        self.run(ctx, "Connecting to the Xbox…", move |state, say| {
            let mut ftp = xbox::connect(&cfg)?;
            let mut names = drives(&mut ftp)?;
            if names.is_empty() {
                names.push(cfg.drive());
            }
            let mut v = Vec::new();
            for d in &names {
                v.push(drive_report(&mut ftp, &cfg, d, say));
            }
            let _ = ftp.quit();
            state.lock().unwrap().drives = Some(v);
            Ok(None)
        });
    }

    pub fn find_leftovers(&self, cfg: &Config, ctx: &egui::Context) {
        let cfg = cfg.clone();
        self.run(ctx, "Connecting to the Xbox…", move |state, say| {
            let mut ftp = xbox::connect(&cfg)?;
            let mut names = drives(&mut ftp)?;
            if names.is_empty() {
                names.push(cfg.drive());
            }
            let v = find_leftovers(&mut ftp, &names, say);
            let _ = ftp.quit();
            let msg = if v.is_empty() {
                Some("Nothing to clean up.".to_string())
            } else {
                None
            };
            state.lock().unwrap().leftovers = Some(v);
            Ok(msg)
        });
    }

    /// Delete the chosen leftovers, then look again.
    pub fn delete(&self, cfg: &Config, ctx: &egui::Context, items: Vec<Finding>) {
        let cfg = cfg.clone();
        self.run(ctx, "Deleting…", move |state, say| {
            let mut ftp = xbox::connect(&cfg)?;
            let mut freed = 0;
            for (i, f) in items.iter().enumerate() {
                say(format!("Deleting {} of {}…", i + 1, items.len()));
                xbox::delete_recursive(&mut ftp, &f.path, f.is_dir)?;
                if let Some(d) = &f.also {
                    xbox::delete_recursive(&mut ftp, d, true)?;
                }
                // Remove the type and game folders if that left them empty.
                // rmdir only succeeds on empty folders, and only 8-hex-digit
                // folders (game and type folders) are tried.
                let mut p = xbox::parent(&f.path);
                for _ in 0..2 {
                    let last = p.rsplit('/').next().unwrap_or("");
                    if !crate::convert::is_title_id(last) || ftp.rmdir(&p).is_err() {
                        break;
                    }
                    p = xbox::parent(&p);
                }
                freed += f.size;
            }
            let mut names = drives(&mut ftp)?;
            if names.is_empty() {
                names.push(cfg.drive());
            }
            let v = find_leftovers(&mut ftp, &names, say);
            let _ = ftp.quit();
            let mut s = state.lock().unwrap();
            s.leftovers = Some(v);
            s.drives = None;
            Ok(Some(format!(
                "Deleted {} item(s), {} freed.",
                items.len(),
                human_bytes(freed)
            )))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_and_xbdm() {
        assert!(is_drive_name("Hdd1"));
        assert!(is_drive_name("Usb0"));
        assert!(is_drive_name("UsbMu0"));
        assert!(!is_drive_name("Game"));
        assert!(!is_drive_name("HddX"));
        assert!(!is_drive_name("Flash"));
        assert_eq!(xbdm_names("Hdd1"), vec!["HDD", "HDD1", "Hdd1"]);
        assert_eq!(xbdm_names("Usb0"), vec!["USB0", "Usb0"]);

        let r = "freetocallerhi=0x00000001 freetocallerlo=0x00000000 totalbyteshi=0x00000003 \
                 totalbyteslo=0x80000000 totalfreebyteshi=0x00000001 totalfreebyteslo=0x00000000\r\n";
        assert_eq!(parse_free(r), Some((1 << 32, (3 << 32) + 0x8000_0000)));
        assert_eq!(parse_free("nothing here"), None);

        let mut reply = std::io::Cursor::new(b"202- multiline response follows\r\nfreetocallerlo=0x10 freetocallerhi=0x0 totalbyteslo=0x20 totalbyteshi=0x0\r\n.\r\n".to_vec());
        let text = read_reply(&mut reply).unwrap();
        assert_eq!(parse_free(&text), Some((16, 32)));
        let mut bad = std::io::Cursor::new(b"402- file not found\r\n".to_vec());
        assert!(read_reply(&mut bad).is_err());
    }

    #[test]
    fn god_header_counts() {
        let mut h = crate::packages::fake_header(GAMES_ON_DEMAND, 0x4D5307E6, "Halo 3");
        h[0x39D..0x3A1].copy_from_slice(&3u32.to_be_bytes());
        h[0x3A1..0x3A9].copy_from_slice(&426_901_504u64.to_be_bytes());
        assert_eq!(god_expected(&h), Some((3, 426_901_504)));
        assert_eq!(god_expected(b"nope"), None);
    }
}
