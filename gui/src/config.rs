//! Persistent settings, stored as TOML in the user's config folder
//! (`~/.config/xbox360-suite/config.toml`, mode 600 because it holds the FTP
//! password). Settings from the Bash scripts' `.env` file can be imported.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Folder that holds the `.iso` files.
    pub iso_dir: String,
    /// Folder the converted GOD games are written to.
    pub god_dir: String,
    /// Worker threads for the conversion.
    pub threads: usize,
    /// Keep each ISO after a successful conversion.
    pub keep_isos: bool,
    /// Delete the local GOD copy after a successful upload.
    pub delete_after_upload: bool,
    /// Queue an upload automatically after each conversion.
    pub upload_after_convert: bool,

    pub xbox_host: String,
    pub ftp_port: u16,
    pub ftp_user: String,
    pub ftp_pass: String,
    /// Where GOD games live on the console.
    pub remote_path: String,

    /// Download game icons from XboxUnity for the library view.
    pub fetch_covers: bool,
    /// Embed the downloaded icon into the GOD header when converting,
    /// so the dashboard shows it.
    pub embed_icon: bool,
    /// Where save backups are kept.
    pub saves_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let iso = home.join("xbox360").join("isos");
        Config {
            god_dir: iso.join("god").display().to_string(),
            iso_dir: iso.display().to_string(),
            threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(16),
            keep_isos: true,
            delete_after_upload: false,
            // Nothing happens on its own unless the user turns it on.
            upload_after_convert: false,
            xbox_host: String::new(),
            ftp_port: 21,
            ftp_user: "xboxftp".into(),
            ftp_pass: "xboxftp".into(),
            remote_path: "/Hdd1/Content/0000000000000000".into(),
            fetch_covers: false,
            embed_icon: false,
            saves_dir: home.join("xbox360").join("saves").display().to_string(),
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("xbox360-suite")
        .join("config.toml")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("xbox360-suite")
}

pub fn expand_tilde(s: &str) -> PathBuf {
    if s == "~" {
        return dirs::home_dir().unwrap_or_default();
    }
    if let Some(rest) = s.strip_prefix("~/") {
        return dirs::home_dir().unwrap_or_default().join(rest);
    }
    PathBuf::from(s)
}

impl Config {
    pub fn iso_dir(&self) -> PathBuf {
        expand_tilde(&self.iso_dir)
    }
    pub fn god_dir(&self) -> PathBuf {
        expand_tilde(&self.god_dir)
    }
    pub fn saves_dir(&self) -> PathBuf {
        expand_tilde(&self.saves_dir)
    }
    /// Remote base path, always starting with `/` and without a trailing `/`.
    pub fn remote_base(&self) -> String {
        let p = self.remote_path.trim().trim_end_matches('/');
        if p.starts_with('/') {
            p.to_string()
        } else {
            format!("/{p}")
        }
    }

    /// The console drive in the games folder path: "Hdd1" in
    /// `/Hdd1/Content/0000000000000000`.
    pub fn drive(&self) -> String {
        self.remote_base()
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap_or("Hdd1")
            .to_string()
    }

    /// The same settings with the games folder on another drive.
    pub fn on_drive(&self, drive: &str) -> Config {
        let base = self.remote_base();
        let rest = base.trim_start_matches('/').split_once('/').map(|x| x.1).unwrap_or("");
        let mut c = self.clone();
        c.remote_path = if rest.is_empty() {
            format!("/{drive}")
        } else {
            format!("/{drive}/{rest}")
        };
        c
    }

    pub fn load() -> Config {
        let path = config_path();
        match fs::read_to_string(&path) {
            Ok(s) => toml::from_str(&s).unwrap_or_default(),
            Err(_) => {
                // First run: pick up the Bash scripts' .env if one is around.
                let mut cfg = Config::default();
                for env in env_candidates() {
                    if cfg.import_env(&env).is_ok() {
                        break;
                    }
                }
                cfg
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp).context("cannot write settings")?;
            f.write_all(text.as_bytes())?;
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Read the `KEY=value` settings file used by the Bash scripts.
    /// Like the scripts, the file is parsed, never executed.
    pub fn import_env(&mut self, path: &Path) -> Result<()> {
        let text = fs::read_to_string(path)?;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = line.strip_prefix("export ").unwrap_or(line);
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let val = val.trim();
            let val = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
                || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
            {
                val[1..val.len() - 1].to_string()
            } else {
                val.split(" #").next().unwrap_or("").trim().to_string()
            };
            let on = |v: &str| matches!(v, "1" | "yes" | "true" | "on");
            match key.trim() {
                "ISO_DIR" => self.iso_dir = val,
                "GOD_DIR" => self.god_dir = val,
                "ISO2GOD_THREADS" => {
                    if let Ok(n) = val.parse() {
                        self.threads = n
                    }
                }
                "KEEP_ISOS" => self.keep_isos = on(&val),
                "XBOX_HOST" => self.xbox_host = val,
                "XBOX_FTP_USER" => self.ftp_user = val,
                "XBOX_FTP_PASS" => self.ftp_pass = val,
                "XBOX_REMOTE_PATH" => self.remote_path = val,
                "DELETE_AFTER_UPLOAD" => self.delete_after_upload = on(&val),
                _ => {}
            }
        }
        Ok(())
    }
}

fn env_candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("ENV_FILE") {
        v.push(PathBuf::from(p));
    }
    if let Ok(cwd) = std::env::current_dir() {
        v.push(cwd.join(".env"));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives() {
        let c = Config::default();
        assert_eq!(c.drive(), "Hdd1");
        let u = c.on_drive("Usb0");
        assert_eq!(u.remote_base(), "/Usb0/Content/0000000000000000");
        assert_eq!(u.drive(), "Usb0");
        assert_eq!(c.remote_base(), "/Hdd1/Content/0000000000000000");
    }

    #[test]
    fn imports_env_file() {
        let dir = std::env::temp_dir().join(format!("x360cfg{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join(".env");
        fs::write(
            &f,
            "# comment\nISO_DIR=~/isos\nXBOX_HOST=192.168.1.188 # console\nXBOX_FTP_PASS=\"p #w\"\nKEEP_ISOS=0\nDELETE_AFTER_UPLOAD=1\nISO2GOD_THREADS=8\n",
        )
        .unwrap();
        let mut c = Config::default();
        c.import_env(&f).unwrap();
        assert_eq!(c.iso_dir, "~/isos");
        assert_eq!(c.xbox_host, "192.168.1.188");
        assert_eq!(c.ftp_pass, "p #w");
        assert!(!c.keep_isos);
        assert!(c.delete_after_upload);
        assert_eq!(c.threads, 8);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn remote_base_is_normalised() {
        let mut c = Config::default();
        c.remote_path = "Hdd1/Content/0000000000000000/".into();
        assert_eq!(c.remote_base(), "/Hdd1/Content/0000000000000000");
    }
}
