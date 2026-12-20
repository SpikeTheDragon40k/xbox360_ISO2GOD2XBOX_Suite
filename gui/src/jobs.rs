//! The job queue. Two workers run side by side, one converting and one
//! uploading, so the next game converts while the previous one uploads.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;

use crate::config::Config;
use crate::convert::{self, ConvertOptions};
use crate::progress::{Control, Progress, human_bytes};
use crate::{covers, xbox};

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Convert,
    Upload,
    Done,
    Failed(String),
    Cancelled,
}

impl Stage {
    pub fn finished(&self) -> bool {
        matches!(self, Stage::Done | Stage::Failed(_) | Stage::Cancelled)
    }
}

pub struct Job {
    pub id: u64,
    pub title: String,
    pub title_id: Option<String>,
    pub iso: Option<PathBuf>,
    /// The `<god_dir>/<TitleID>` folder, once converted.
    pub god: Option<PathBuf>,
    /// A DLC or other content package to install.
    pub package: Option<crate::packages::Package>,
    /// Console drive to upload to; `None` means the one in Settings.
    pub drive: Option<String>,
    pub upload: bool,
    pub stage: Stage,
    pub running: bool,
    pub progress: Arc<Progress>,
    pub control: Arc<Control>,
}

/// Messages shown in the Log tab, also appended to `~/.cache/xbox360-suite/log.txt`.
#[derive(Default)]
pub struct Log {
    lines: Mutex<Vec<String>>,
}

impl Log {
    pub fn push(&self, msg: impl Into<String>) {
        let now = jiff::ZonedDateTime::now();
        let line = format!("{} {}", now.strftime("%H:%M:%S"), msg.into());
        let path = crate::config::cache_dir().join("log.txt");
        if let Some(d) = path.parent() {
            let _ = fs::create_dir_all(d);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{} {}", now.strftime("%Y-%m-%d"), line);
        }
        let mut l = self.lines.lock().unwrap();
        l.push(line);
        let len = l.len();
        if len > 5000 {
            l.drain(..len - 5000);
        }
    }
    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
    pub fn clear(&self) {
        self.lines.lock().unwrap().clear();
    }
}

#[derive(Clone)]
pub struct Queue {
    pub jobs: Arc<Mutex<Vec<Job>>>,
    pub config: Arc<Mutex<Config>>,
    pub log: Arc<Log>,
    /// Set when the queue finishes something that changes the library.
    pub library_dirty: Arc<AtomicBool>,
    /// While set, no new job starts (running ones are paused separately).
    pub hold: Arc<AtomicBool>,
    /// Drive new jobs upload to (chosen on the Library and DLC pages).
    pub drive: Arc<Mutex<Option<String>>>,
    next_id: Arc<AtomicU64>,
}

impl Queue {
    pub fn new(config: Arc<Mutex<Config>>, ctx: egui::Context) -> Self {
        let q = Queue {
            jobs: Arc::default(),
            config,
            log: Arc::default(),
            library_dirty: Arc::default(),
            hold: Arc::default(),
            drive: Arc::default(),
            next_id: Arc::new(AtomicU64::new(1)),
        };
        for stage in [Stage::Convert, Stage::Upload] {
            let q2 = q.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || q2.worker(stage, ctx));
        }
        // Repaint regularly while something runs, so progress bars move.
        let q3 = q.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                if q3.jobs.lock().unwrap().iter().any(|j| j.running) {
                    ctx.request_repaint();
                }
            }
        });
        q
    }

    fn add(&self, title: String, title_id: Option<String>, iso: Option<PathBuf>, god: Option<PathBuf>, upload: bool) {
        let stage = if iso.is_some() { Stage::Convert } else { Stage::Upload };
        let drive = self.drive.lock().unwrap().clone();
        let mut jobs = self.jobs.lock().unwrap();
        // Don't queue the same thing twice.
        if jobs
            .iter()
            .any(|j| !j.stage.finished() && j.package.is_none() && j.iso == iso && j.god == god)
        {
            return;
        }
        jobs.push(Job {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            title,
            title_id,
            iso,
            god,
            package: None,
            drive,
            upload,
            stage,
            running: false,
            progress: Arc::default(),
            control: Arc::default(),
        });
    }

    pub fn add_convert(&self, iso: PathBuf, upload: bool) {
        let title = iso
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        self.add(title, None, Some(iso), None, upload);
    }

    pub fn add_upload(&self, god: PathBuf, title: String, title_id: String) {
        self.add(title, Some(title_id), None, Some(god), true);
    }

    pub fn add_package(&self, pkg: crate::packages::Package) {
        let drive = self.drive.lock().unwrap().clone();
        let mut jobs = self.jobs.lock().unwrap();
        if jobs
            .iter()
            .any(|j| !j.stage.finished() && j.package.as_ref().is_some_and(|p| p.path == pkg.path))
        {
            return;
        }
        jobs.push(Job {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            title: format!("{} ({})", pkg.name(), crate::packages::type_name(pkg.content_type)),
            title_id: Some(pkg.title_id.clone()),
            iso: None,
            god: None,
            package: Some(pkg),
            drive,
            upload: true,
            stage: Stage::Upload,
            running: false,
            progress: Arc::default(),
            control: Arc::default(),
        });
    }

    pub fn retry(&self, id: u64) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.id == id && !j.running) {
            j.stage = if j.god.is_some() || j.package.is_some() {
                Stage::Upload
            } else {
                Stage::Convert
            };
            j.control = Arc::default();
            j.progress = Arc::default();
        }
    }

    pub fn cancel(&self, id: u64) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
            j.control.cancel.store(true, Ordering::Relaxed);
            if !j.running && !j.stage.finished() {
                j.stage = Stage::Cancelled;
            }
        }
    }

    pub fn toggle_pause(&self, id: u64) {
        let jobs = self.jobs.lock().unwrap();
        if let Some(j) = jobs.iter().find(|j| j.id == id) {
            let p = !j.control.paused();
            j.control.pause.store(p, Ordering::Relaxed);
        }
    }

    pub fn remove_finished(&self) {
        self.jobs.lock().unwrap().retain(|j| !j.stage.finished());
    }

    pub fn move_job(&self, id: u64, up: bool) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(i) = jobs.iter().position(|j| j.id == id) {
            let k = if up {
                i.checked_sub(1)
            } else {
                Some(i + 1).filter(|&k| k < jobs.len())
            };
            if let Some(k) = k {
                jobs.swap(i, k);
            }
        }
    }

    fn worker(&self, stage: Stage, ctx: egui::Context) {
        loop {
            std::thread::sleep(Duration::from_millis(300));
            if self.hold.load(Ordering::Relaxed) {
                continue;
            }
            // Claim the next job for this stage.
            let claimed = {
                let mut jobs = self.jobs.lock().unwrap();
                jobs.iter_mut()
                    .find(|j| j.stage == stage && !j.running && !j.control.paused())
                    .map(|j| {
                        j.running = true;
                        (
                            j.id,
                            j.iso.clone(),
                            j.god.clone(),
                            j.package.clone(),
                            j.drive.clone(),
                            j.title.clone(),
                            j.progress.clone(),
                            j.control.clone(),
                        )
                    })
            };
            let Some((id, iso, god, package, drive, title, progress, control)) = claimed else {
                continue;
            };
            let mut cfg = self.config.lock().unwrap().clone();
            if let Some(d) = &drive {
                cfg = cfg.on_drive(d);
            }
            ctx.request_repaint();

            // A panic must fail the job, not kill the worker and hang the queue.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match stage {
                Stage::Convert => self.run_convert(id, iso.unwrap(), &cfg, &progress, &control),
                _ => match package {
                    Some(p) => self.run_package(&p, &cfg, &progress, &control),
                    None => self.run_upload(god.unwrap(), &title, &cfg, &progress, &control),
                },
            }))
            .unwrap_or_else(|p| {
                let msg = p
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| p.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown error".into());
                Err(anyhow::anyhow!("internal error: {msg}"))
            });

            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                j.running = false;
                j.stage = match (result, &stage) {
                    (Ok(()), _) if control.cancelled() => Stage::Cancelled,
                    (Ok(()), Stage::Convert) if j.upload => Stage::Upload,
                    (Ok(()), _) => Stage::Done,
                    (Err(_), _) if control.cancelled() => {
                        self.log.push(format!("{}: cancelled", j.title));
                        Stage::Cancelled
                    }
                    (Err(e), _) => {
                        let msg = format!("{e:#}");
                        self.log.push(format!("{}: FAILED: {msg}", j.title));
                        Stage::Failed(msg)
                    }
                };
                if j.stage == Stage::Upload {
                    j.progress = Arc::default();
                }
            }
            self.library_dirty.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        }
    }

    fn run_convert(
        &self,
        id: u64,
        iso: PathBuf,
        cfg: &Config,
        progress: &Progress,
        control: &Control,
    ) -> anyhow::Result<()> {
        let info = convert::read_iso_info(&iso)?;
        let tid = info.title_id_str();
        let name = info
            .name
            .clone()
            .unwrap_or_else(|| iso.file_stem().unwrap().to_string_lossy().to_string());
        let mut disc = if info.disc_count > 1 {
            format!(" (disc {}/{})", info.disc_number, info.disc_count)
        } else {
            String::new()
        };
        if info.xbox_original {
            disc += " (original Xbox)";
        }
        {
            let mut jobs = self.jobs.lock().unwrap();
            if let Some(j) = jobs.iter_mut().find(|j| j.id == id) {
                j.title = format!("{name}{disc}");
                j.title_id = Some(tid.clone());
            }
        }
        self.log.push(format!("Converting {} [{tid}] {}", iso.display(), name));
        let icon = if cfg.embed_icon { covers::icon_png(&tid) } else { None };
        let opts = ConvertOptions {
            threads: cfg.threads,
            icon_png: icon.as_deref(),
        };
        let start = std::time::Instant::now();
        let out = convert::convert(&iso, &cfg.god_dir(), &opts, progress, control)?;
        self.log.push(format!(
            "Converted {name} in {} → {}",
            crate::progress::human_duration(start.elapsed()),
            out.display()
        ));
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            j.god = Some(out);
        }
        if !cfg.keep_isos {
            match fs::remove_file(&iso) {
                Ok(()) => self.log.push(format!("Deleted {}", iso.display())),
                Err(e) => self.log.push(format!("Could not delete {}: {e}", iso.display())),
            }
        }
        Ok(())
    }

    fn run_package(
        &self,
        pkg: &crate::packages::Package,
        cfg: &Config,
        progress: &Progress,
        control: &Control,
    ) -> anyhow::Result<()> {
        if let Some(p) = pkg.problem() {
            anyhow::bail!(p);
        }
        let files = pkg.files(cfg);
        let remote = pkg.remote_path(cfg);
        let drive = remote
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("Hdd1")
            .to_string();
        self.log.push(format!(
            "{}: {}",
            pkg.name(),
            crate::storage::check_room(cfg, &drive, pkg.size)?
        ));
        self.log.push(format!(
            "Installing {} ({}, {}) [{}] to {}:{remote}",
            pkg.name(),
            crate::packages::type_name(pkg.content_type),
            human_bytes(pkg.size),
            pkg.title_id,
            cfg.xbox_host
        ));
        let log = self.log.clone();
        xbox::upload_files(cfg, &files, progress, control, &move |m| log.push(m))?;
        self.log.push(format!("Installed {}", pkg.name()));
        Ok(())
    }

    fn run_upload(
        &self,
        god: PathBuf,
        title: &str,
        cfg: &Config,
        progress: &Progress,
        control: &Control,
    ) -> anyhow::Result<()> {
        let tid = god.file_name().unwrap().to_string_lossy().to_string();
        let remote = xbox::join(&cfg.remote_base(), &tid);
        let size = convert::dir_size(&god);
        // Only what isn't on the console yet needs room.
        let present = xbox::connect(cfg)
            .map(|mut ftp| {
                let n = crate::storage::tree_size(&mut ftp, &remote);
                let _ = ftp.quit();
                n
            })
            .unwrap_or(0);
        let note = crate::storage::check_room(cfg, &cfg.drive(), size.saturating_sub(present))?;
        self.log.push(format!("{title}: {note}"));
        self.log.push(format!(
            "Uploading {title} [{tid}] ({}) to {}:{remote}",
            human_bytes(size),
            cfg.xbox_host
        ));
        let start = std::time::Instant::now();
        let log = self.log.clone();
        xbox::upload_dir(cfg, &god, &remote, progress, control, &move |m| log.push(m))?;
        let secs = start.elapsed().as_secs_f64().max(1.0);
        self.log.push(format!(
            "Uploaded {title} in {} ({}/s)",
            crate::progress::human_duration(start.elapsed()),
            human_bytes((size as f64 / secs) as u64)
        ));
        if cfg.delete_after_upload {
            match fs::remove_dir_all(&god) {
                Ok(()) => self.log.push(format!("Deleted local copy {}", god.display())),
                Err(e) => self.log.push(format!("Could not delete {}: {e}", god.display())),
            }
        }
        Ok(())
    }
}
