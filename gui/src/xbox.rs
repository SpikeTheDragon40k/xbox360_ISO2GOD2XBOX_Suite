//! FTP access to the console (Aurora / FreeStyle Dash / DashLaunch servers).
//!
//! Notes on these servers:
//! * they support neither SITE CHMOD nor MFF, so we never try to set
//!   permissions (that is what broke `lftp mirror`);
//! * the PASV reply can carry a useless address, so the data connection
//!   always goes to the address we used for the control connection;
//! * the transfer type must be binary (suppaftp defaults to ASCII).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use suppaftp::FtpStream;
use suppaftp::types::FileType;

use crate::config::Config;
use crate::progress::{Control, Progress};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const CHUNK: usize = 256 * 1024;

#[derive(Clone, Debug)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

pub fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    let host = host.trim();
    if host.is_empty() {
        bail!("no Xbox address set (Settings, or use Discover)");
    }
    (host, port)
        .to_socket_addrs()
        .context("cannot resolve the Xbox address")?
        .next()
        .ok_or_else(|| anyhow!("cannot resolve the Xbox address"))
}

fn tcp(addr: SocketAddr) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    s.set_read_timeout(Some(IO_TIMEOUT))?;
    s.set_write_timeout(Some(IO_TIMEOUT))?;
    s.set_nodelay(true).ok();
    Ok(s)
}

pub fn connect(cfg: &Config) -> Result<FtpStream> {
    let addr = resolve(&cfg.xbox_host, cfg.ftp_port)?;
    let stream = tcp(addr).with_context(|| format!("cannot reach {addr} (is the FTP server on?)"))?;
    let mut ftp = FtpStream::connect_with_stream(stream)
        .map_err(|e| anyhow!("FTP handshake failed: {e}"))?
        .passive_stream_builder(|a| tcp(a).map_err(suppaftp::FtpError::ConnectionError));
    ftp.set_passive_nat_workaround(true);
    ftp.login(cfg.ftp_user.as_str(), cfg.ftp_pass.as_str())
        .map_err(|e| anyhow!("login failed (check user and password): {e}"))?;
    ftp.transfer_type(FileType::Binary)
        .map_err(|e| anyhow!("cannot switch to binary mode: {e}"))?;
    Ok(ftp)
}

pub fn join(a: &str, b: &str) -> String {
    if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

pub fn parent(p: &str) -> String {
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => t[..i].to_string(),
    }
}

pub fn list(ftp: &mut FtpStream, path: &str) -> Result<Vec<RemoteEntry>> {
    // Some servers list the current folder only, so cd first.
    ftp.cwd(path).map_err(|e| anyhow!("cannot open {path}: {e}"))?;
    let lines = ftp.list(None).map_err(|e| anyhow!("cannot list {path}: {e}"))?;
    let mut v: Vec<RemoteEntry> = lines.iter().filter_map(|l| parse_list_line(l)).collect();
    v.retain(|e| e.name != "." && e.name != "..");
    v.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(v)
}

fn parse_list_line(line: &str) -> Option<RemoteEntry> {
    if let Ok(f) = suppaftp::list::File::from_str(line) {
        return Some(RemoteEntry {
            name: f.name().to_string(),
            is_dir: f.is_directory(),
            size: f.size() as u64,
        });
    }
    // Fallback for minimal Unix-style listings: "drwxr-xr-x 1 root root 0 Jan 1 2000 name"
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() >= 9 && (line.starts_with('d') || line.starts_with('-')) {
        let name = parts[8..].join(" ");
        return Some(RemoteEntry {
            name,
            is_dir: line.starts_with('d'),
            size: parts[4].parse().unwrap_or(0),
        });
    }
    None
}

pub fn mkdir_p(ftp: &mut FtpStream, path: &str) -> Result<()> {
    let mut cur = String::new();
    for comp in path.split('/').filter(|c| !c.is_empty()) {
        cur = format!("{cur}/{comp}");
        if ftp.cwd(&cur).is_err() {
            ftp.mkdir(&cur).map_err(|e| anyhow!("cannot create {cur}: {e}"))?;
        }
    }
    Ok(())
}

pub fn delete_recursive(ftp: &mut FtpStream, path: &str, is_dir: bool) -> Result<()> {
    if !is_dir {
        return ftp.rm(path).map_err(|e| anyhow!("cannot delete {path}: {e}"));
    }
    for e in list(ftp, path)? {
        delete_recursive(ftp, &join(path, &e.name), e.is_dir)?;
    }
    ftp.cwd("/").ok();
    ftp.rmdir(path).map_err(|e| anyhow!("cannot delete {path}: {e}"))
}

pub fn rename(ftp: &mut FtpStream, from: &str, to: &str) -> Result<()> {
    ftp.rename(from, to).map_err(|e| anyhow!("cannot rename: {e}"))
}

/// Download a remote file into `dest`.
pub fn download(ftp: &mut FtpStream, remote: &str, dest: &Path) -> Result<()> {
    let mut stream = ftp
        .retr_as_stream(remote)
        .map_err(|e| anyhow!("cannot download {remote}: {e}"))?;
    let mut f = File::create(dest)?;
    std::io::copy(&mut stream, &mut f)?;
    stream.finish().map_err(|e| anyhow!("download failed: {e}"))?;
    Ok(())
}

/// Read a small remote file into memory (at most `max` bytes are kept).
pub fn read(ftp: &mut FtpStream, remote: &str, max: u64) -> Result<Vec<u8>> {
    let mut stream = ftp
        .retr_as_stream(remote)
        .map_err(|e| anyhow!("cannot download {remote}: {e}"))?;
    let mut buf = Vec::new();
    (&mut stream).take(max).read_to_end(&mut buf)?;
    std::io::copy(&mut stream, &mut std::io::sink())?;
    stream.finish().map_err(|e| anyhow!("download failed: {e}"))?;
    Ok(buf)
}

/// Title ID folders already on the console.
#[cfg(test)]
pub fn remote_titles(cfg: &Config) -> Result<Vec<RemoteEntry>> {
    let mut ftp = connect(cfg)?;
    let v = list(&mut ftp, &cfg.remote_base())?;
    let _ = ftp.quit();
    Ok(v.into_iter()
        .filter(|e| e.is_dir && crate::convert::is_title_id(&e.name))
        .collect())
}

/// Every regular file under `dir`, as (relative path with `/`, size).
pub fn local_files(dir: &Path) -> Result<Vec<(String, PathBuf, u64)>> {
    fn walk(base: &Path, p: &Path, out: &mut Vec<(String, PathBuf, u64)>) -> Result<()> {
        for e in fs::read_dir(p)? {
            let e = e?;
            let path = e.path();
            if e.file_type()?.is_dir() {
                walk(base, &path, out)?;
            } else {
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.push((rel, path.clone(), e.metadata()?.len()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Upload a local folder to `remote_dir`, resuming partial files and skipping
/// complete ones. Reconnects and resumes on network errors.
pub fn upload_dir(
    cfg: &Config,
    local: &Path,
    remote_dir: &str,
    progress: &Progress,
    control: &Control,
    log: &dyn Fn(String),
) -> Result<()> {
    let files: Vec<(String, PathBuf, u64)> = local_files(local)
        .context("cannot read the local game folder")?
        .into_iter()
        .map(|(rel, path, size)| (join(remote_dir, &rel), path, size))
        .collect();
    upload_files(cfg, &files, progress, control, log)
}

/// Upload files, each given as (remote path, local path, size), resuming
/// partial files and skipping complete ones. Reconnects and resumes on
/// network errors.
pub fn upload_files(
    cfg: &Config,
    files: &[(String, PathBuf, u64)],
    progress: &Progress,
    control: &Control,
    log: &dyn Fn(String),
) -> Result<()> {
    let total: u64 = files.iter().map(|f| f.2).sum();
    progress.start("Uploading", total);

    let mut ftp = connect(cfg)?;
    let mut idx = 0;
    let mut failures = 0;
    while idx < files.len() {
        let (remote, path, size) = &files[idx];
        let rel = remote.rsplit('/').next().unwrap_or(remote);
        let before = progress.done.load(std::sync::atomic::Ordering::Relaxed);
        match upload_file(&mut ftp, path, remote, *size, progress, control) {
            Ok(()) => {
                idx += 1;
                failures = 0;
            }
            Err(e) => {
                if control.cancelled() {
                    let _ = ftp.quit();
                    bail!("cancelled");
                }
                failures += 1;
                // Undo the partial count for this file; the retry re-counts it.
                progress.done.store(before, std::sync::atomic::Ordering::Relaxed);
                if failures > 4 {
                    return Err(e.context(format!("upload of {rel} failed")));
                }
                log(format!("  {rel}: {e:#} — reconnecting (attempt {failures}/4)"));
                std::thread::sleep(Duration::from_secs(3 * failures as u64));
                ftp = match connect(cfg) {
                    Ok(f) => f,
                    Err(e2) => {
                        if failures >= 4 {
                            return Err(e2);
                        }
                        continue;
                    }
                };
            }
        }
    }
    let _ = ftp.quit();
    progress.set_phase("Done");
    Ok(())
}

fn upload_file(
    ftp: &mut FtpStream,
    local: &Path,
    remote: &str,
    size: u64,
    progress: &Progress,
    control: &Control,
) -> Result<()> {
    let dir = parent(remote);
    let name = &remote[dir.len()..].trim_start_matches('/').to_string();
    mkdir_p(ftp, &dir)?;
    ftp.cwd(&dir).map_err(|e| anyhow!("cannot open {dir}: {e}"))?;

    // How much of the file is already there?
    let existing: HashMap<String, u64> = list(ftp, &dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !e.is_dir)
        .map(|e| (e.name, e.size))
        .collect();
    let mut offset = existing.get(name.as_str()).copied().unwrap_or(0);
    if offset == size {
        progress.add(size);
        return Ok(());
    }
    if offset > size {
        offset = 0;
    }

    let mut f = File::open(local)?;
    if offset > 0 {
        if ftp.resume_transfer(offset as usize).is_ok() {
            f.seek(SeekFrom::Start(offset))?;
            progress.add(offset);
        } else {
            offset = 0;
        }
    }
    let _ = offset;

    let mut stream = ftp
        .put_with_stream(name.as_str())
        .map_err(|e| anyhow!("cannot start upload: {e}"))?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if let Err(e) = control.checkpoint() {
            let _ = ftp.abort(stream);
            return Err(e.into());
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        progress.add(n as u64);
    }
    stream
        .finish()
        .map_err(|e| anyhow!("server did not confirm the upload: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(join("/Hdd1/Content", "X"), "/Hdd1/Content/X");
        assert_eq!(parent("/Hdd1/Content/X/f"), "/Hdd1/Content/X");
        assert_eq!(parent("/Hdd1"), "/");
    }
    #[test]
    fn parses_listings() {
        let e = parse_list_line("drwxr-xr-x   1 root  root         0 Jan 01  2000 454108CF").unwrap();
        assert!(e.is_dir);
        assert_eq!(e.name, "454108CF");
        let e = parse_list_line("-rw-r--r--   1 root  root      1234 Jan 01  2000 Data0000").unwrap();
        assert!(!e.is_dir);
        assert_eq!(e.size, 1234);
    }
}

/// Runs against a local test FTP server:
/// `XBOX_TEST_FTP=127.0.0.1:2121 cargo test -- --ignored upload_roundtrip`
#[cfg(test)]
mod live_tests {
    use super::*;

    #[test]
    #[ignore]
    fn upload_roundtrip() {
        let Ok(addr) = std::env::var("XBOX_TEST_FTP") else {
            return;
        };
        let (host, port) = addr.split_once(':').unwrap();
        let mut cfg = Config::default();
        cfg.xbox_host = host.into();
        cfg.ftp_port = port.parse().unwrap();
        cfg.remote_path = "/Hdd1/Content/0000000000000000".into();

        // A fake GOD folder: header + two data parts.
        let tmp = std::env::temp_dir().join(format!("godtest{}", std::process::id()));
        let game = tmp.join("454108CF");
        let data = game.join("00007000").join("ABCDEF01.data");
        fs::create_dir_all(&data).unwrap();
        fs::write(game.join("00007000").join("ABCDEF01"), vec![7u8; 45_056]).unwrap();
        let big: Vec<u8> = (0..8_000_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(data.join("Data0000"), &big).unwrap();
        fs::write(data.join("Data0001"), &big[..1_234_567]).unwrap();

        let progress = Progress::default();
        let control = Control::default();
        let remote = join(&cfg.remote_base(), "454108CF");
        upload_dir(&cfg, &game, &remote, &progress, &control, &|m| eprintln!("{m}")).unwrap();
        assert_eq!(
            progress.done.load(std::sync::atomic::Ordering::Relaxed),
            8_000_000 + 1_234_567 + 45_056
        );

        // Byte-for-byte check by downloading back.
        let mut ftp = connect(&cfg).unwrap();
        let back = tmp.join("back");
        download(&mut ftp, &join(&remote, "00007000/ABCDEF01.data/Data0000"), &back).unwrap();
        assert!(fs::read(&back).unwrap() == big);

        // A second run skips everything.
        let p2 = Progress::default();
        upload_dir(&cfg, &game, &remote, &p2, &control, &|m| eprintln!("{m}")).unwrap();

        // Listing, rename, delete.
        let titles = remote_titles(&cfg).unwrap();
        assert!(titles.iter().any(|t| t.name == "454108CF"));
        let mut ftp = connect(&cfg).unwrap();
        rename(&mut ftp, &remote, &join(&cfg.remote_base(), "RENAMED")).unwrap();
        delete_recursive(&mut ftp, &join(&cfg.remote_base(), "RENAMED"), true).unwrap();
        let left = remote_titles(&cfg).unwrap();
        assert!(left.iter().all(|t| t.name != "RENAMED" && t.name != "454108CF"));
        fs::remove_dir_all(tmp).ok();
    }
}
