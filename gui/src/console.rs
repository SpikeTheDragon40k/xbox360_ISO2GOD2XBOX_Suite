//! State and background operations for the console file manager.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::config::Config;
use crate::xbox::{self, RemoteEntry};

pub enum Op {
    List,
    Delete { path: String, is_dir: bool },
    Rename { from: String, to: String },
    Mkdir(String),
    Download { remote: String, local: PathBuf },
}

#[derive(Default)]
pub struct ConsoleState {
    pub path: String,
    pub entries: Vec<RemoteEntry>,
    pub busy: bool,
    pub status: Option<Result<String, String>>,
    pub loaded_once: bool,
}

#[derive(Clone, Default)]
pub struct Console {
    pub state: Arc<Mutex<ConsoleState>>,
}

impl Console {
    pub fn busy(&self) -> bool {
        self.state.lock().unwrap().busy
    }

    pub fn path(&self) -> String {
        self.state.lock().unwrap().path.clone()
    }

    pub fn go(&self, cfg: &Config, path: String, ctx: &egui::Context) {
        self.state.lock().unwrap().path = path;
        self.run(cfg, Op::List, ctx);
    }

    /// Run an operation on a background thread, then re-list the folder.
    pub fn run(&self, cfg: &Config, op: Op, ctx: &egui::Context) {
        {
            let mut s = self.state.lock().unwrap();
            if s.busy {
                return;
            }
            s.busy = true;
        }
        let cfg = cfg.clone();
        let st = self.state.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let path = st.lock().unwrap().path.clone();
            let res = (|| -> anyhow::Result<(Option<String>, Vec<RemoteEntry>)> {
                let mut ftp = xbox::connect(&cfg)?;
                let msg = match op {
                    Op::List => None,
                    Op::Delete { path, is_dir } => {
                        xbox::delete_recursive(&mut ftp, &path, is_dir)?;
                        Some(format!("Deleted {path}"))
                    }
                    Op::Rename { from, to } => {
                        xbox::rename(&mut ftp, &from, &to)?;
                        Some(format!("Renamed to {to}"))
                    }
                    Op::Mkdir(p) => {
                        xbox::mkdir_p(&mut ftp, &p)?;
                        Some(format!("Created {p}"))
                    }
                    Op::Download { remote, local } => {
                        xbox::download(&mut ftp, &remote, &local)?;
                        Some(format!("Saved {}", local.display()))
                    }
                };
                let entries = xbox::list(&mut ftp, &path)?;
                let _ = ftp.quit();
                Ok((msg, entries))
            })();
            let mut s = st.lock().unwrap();
            s.busy = false;
            s.loaded_once = true;
            match res {
                Ok((msg, entries)) => {
                    s.entries = entries;
                    s.status = msg.map(Ok);
                }
                Err(e) => s.status = Some(Err(format!("{e:#}"))),
            }
            ctx.request_repaint();
        });
    }
}
