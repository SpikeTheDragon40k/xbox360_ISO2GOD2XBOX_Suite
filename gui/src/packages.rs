//! Xbox 360 content packages (STFS: `CON `, `LIVE`, `PIRS`): DLC, Arcade
//! games, themes, gamer pictures, avatar items, demos and the like.
//!
//! The header says which game a package belongs to and what kind of content
//! it is; together they decide its folder on the console:
//! `Content/0000000000000000/<TitleID>/<ContentType>/<file name>`.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::xbox;

/// Enough of the header for everything read here (thumbnail included).
const HEADER_LEN: usize = 0x971A;
/// FATX, the console's file system, allows at most 42 characters per name.
const FATX_NAME_MAX: usize = 42;

pub const SAVED_GAME: u32 = 0x0000_0001;
pub const GAMES_ON_DEMAND: u32 = 0x0000_7000;
pub const XBOX_ORIGINAL: u32 = 0x0000_5000;
pub const PROFILE: u32 = 0x0001_0000;
pub const TITLE_UPDATE: u32 = 0x000B_0000;

/// A readable name for a content type.
pub fn type_name(t: u32) -> &'static str {
    match t {
        0x0000_0001 => "Saved game",
        0x0000_0002 => "DLC",
        0x0000_0003 => "Publisher content",
        0x0000_1000 => "Xbox 360 game",
        0x0000_4000 => "Installed game",
        0x0000_5000 => "Original Xbox game",
        0x0000_7000 => "Games on Demand",
        0x0000_9000 => "Avatar item",
        0x0001_0000 => "Profile",
        0x0002_0000 => "Gamer picture",
        0x0003_0000 => "Theme",
        0x0004_0000 => "Cache file",
        0x0005_0000 => "Storage download",
        0x0006_0000 => "Original Xbox save",
        0x0007_0000 => "Original Xbox download",
        0x0008_0000 => "Game demo",
        0x0009_0000 => "Video",
        0x000A_0000 => "Game title",
        0x000B_0000 => "Title update",
        0x000C_0000 => "Game trailer",
        0x000D_0000 => "Arcade game",
        0x000E_0000 => "XNA game",
        0x000F_0000 => "License",
        0x0010_0000 => "Movie",
        0x0020_0000 => "TV show",
        0x0030_0000 => "Music video",
        0x0040_0000 => "Game video",
        0x0050_0000 => "Podcast video",
        0x0060_0000 => "Viral video",
        0x0200_0000 => "Community game",
        _ => "Other content",
    }
}

#[derive(Clone, Debug)]
pub struct Package {
    pub path: PathBuf,
    pub file_name: String,
    pub title_id: String,
    pub content_type: u32,
    /// The package's own name, e.g. the DLC's.
    pub display_name: String,
    /// The game's name, if the package carries it.
    pub title_name: String,
    /// The package file plus its `.data` folder, if it has one.
    pub size: u64,
    /// Some packages keep their contents in a `<name>.data` folder beside them.
    pub data_dir: Option<PathBuf>,
    pub thumbnail: Option<Vec<u8>>,
}

pub(crate) fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub(crate) fn utf16_at(b: &[u8], at: usize, len: usize) -> String {
    let units: Vec<u16> = b[at..at + len]
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16_lossy(&units).trim().to_string()
}

/// Does this look like an Xbox 360 package? Reads only the first bytes.
pub fn sniff(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && matches!(&magic, b"CON " | b"LIVE" | b"PIRS")
}

pub fn parse_header(path: &Path, h: &[u8]) -> Result<Package> {
    if h.len() < 0x1700 || !matches!(&h[..4], b"CON " | b"LIVE" | b"PIRS") {
        bail!("not an Xbox 360 package");
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .context("no file name")?;
    let tid = be32(h, 0x360);
    if tid == 0 {
        bail!("the package doesn't say which game it belongs to");
    }
    let thumbnail = (h.len() >= 0x171A + 0x4000)
        .then(|| be32(h, 0x1712) as usize)
        .filter(|&n| n > 8 && n <= 0x4000)
        .map(|n| h[0x171A..0x171A + n].to_vec())
        .filter(|png| png.starts_with(b"\x89PNG"));
    let data_dir = path.with_file_name(format!("{file_name}.data"));
    let data_dir = data_dir.is_dir().then_some(data_dir);
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        + data_dir.as_deref().map(crate::convert::dir_size).unwrap_or(0);
    Ok(Package {
        path: path.to_path_buf(),
        file_name,
        title_id: format!("{tid:08X}"),
        content_type: be32(h, 0x344),
        display_name: utf16_at(h, 0x411, 0x80),
        title_name: utf16_at(h, 0x1691, 0x80),
        size,
        data_dir,
        thumbnail,
    })
}

pub fn read(path: &Path) -> Result<Package> {
    let mut h = Vec::with_capacity(HEADER_LEN);
    File::open(path)
        .with_context(|| format!("cannot open {}", path.display()))?
        .take(HEADER_LEN as u64)
        .read_to_end(&mut h)?;
    parse_header(path, &h)
}

impl Package {
    /// Why this package can't be installed from here, if it can't.
    pub fn problem(&self) -> Option<String> {
        match self.content_type {
            GAMES_ON_DEMAND | XBOX_ORIGINAL => {
                Some("This is part of a converted game. Add its Title ID folder in the Library instead.".into())
            }
            SAVED_GAME | PROFILE => {
                Some("Saves and profiles belong to a profile and aren't installed this way.".into())
            }
            _ if self.file_name.len() > FATX_NAME_MAX => Some(format!(
                "The file name is longer than the {FATX_NAME_MAX} characters the console allows."
            )),
            _ => None,
        }
    }

    /// Where the package goes on the console.
    pub fn remote_path(&self, cfg: &Config) -> String {
        if self.content_type == TITLE_UPDATE {
            return crate::updates::remote_path(cfg, &self.title_id, &self.file_name);
        }
        let dir = xbox::join(
            &xbox::join(&cfg.remote_base(), &self.title_id),
            &format!("{:08X}", self.content_type),
        );
        xbox::join(&dir, &self.file_name)
    }

    /// Every file to upload: (remote path, local path, size).
    pub fn files(&self, cfg: &Config) -> Vec<(String, PathBuf, u64)> {
        let remote = self.remote_path(cfg);
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let mut v = vec![(remote.clone(), self.path.clone(), size)];
        if let Some(d) = &self.data_dir {
            for (rel, path, size) in xbox::local_files(d).unwrap_or_default() {
                v.push((xbox::join(&format!("{remote}.data"), &rel), path, size));
            }
        }
        v
    }

    pub fn name(&self) -> &str {
        if self.display_name.is_empty() {
            &self.file_name
        } else {
            &self.display_name
        }
    }
}

/// Find packages in a folder and its subfolders (a few levels deep), skipping
/// converted games, which the Library handles.
pub fn scan(dir: &Path) -> Vec<Result<Package, (PathBuf, String)>> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<Result<Package, (PathBuf, String)>>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                let is_data = p.extension().is_some_and(|e| e == "data");
                if depth < 5 && !is_data {
                    walk(&p, depth + 1, out);
                }
            } else if sniff(&p) {
                match read(&p) {
                    Ok(pkg) if matches!(pkg.content_type, GAMES_ON_DEMAND | XBOX_ORIGINAL) => {}
                    Ok(pkg) => out.push(Ok(pkg)),
                    Err(e) => out.push(Err((p, format!("{e:#}")))),
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out
}

#[cfg(test)]
pub fn fake_header(content_type: u32, title_id: u32, name: &str) -> Vec<u8> {
    let mut h = vec![0u8; HEADER_LEN];
    h[..4].copy_from_slice(b"LIVE");
    h[0x344..0x348].copy_from_slice(&content_type.to_be_bytes());
    h[0x360..0x364].copy_from_slice(&title_id.to_be_bytes());
    for (i, u) in name.encode_utf16().enumerate() {
        h[0x411 + i * 2..0x411 + i * 2 + 2].copy_from_slice(&u.to_be_bytes());
    }
    for (i, u) in "Halo 3".encode_utf16().enumerate() {
        h[0x1691 + i * 2..0x1691 + i * 2 + 2].copy_from_slice(&u.to_be_bytes());
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_headers_and_places_packages() {
        let dir = std::env::temp_dir().join(format!("pkgtest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let dlc = dir.join("sub").join("6AC4BC8C3C5E9C4A1F5D3C7E2B5C3E2A1D0C9B8A07");
        std::fs::write(&dlc, fake_header(2, 0x4D5307E6, "Heroic Map Pack")).unwrap();
        std::fs::write(dir.join("notes.txt"), b"hello").unwrap();
        // A converted game's header is skipped when scanning.
        std::fs::write(dir.join("ABCDEF01"), fake_header(GAMES_ON_DEMAND, 0x4D5307E6, "Halo 3")).unwrap();

        let found = scan(&dir);
        assert_eq!(found.len(), 1);
        let p = found[0].as_ref().unwrap();
        assert_eq!(p.title_id, "4D5307E6");
        assert_eq!(p.content_type, 2);
        assert_eq!(p.name(), "Heroic Map Pack");
        assert_eq!(p.title_name, "Halo 3");
        assert_eq!(type_name(p.content_type), "DLC");
        assert!(p.problem().is_none());

        let cfg = Config {
            remote_path: "/Hdd1/Content/0000000000000000".into(),
            ..Config::default()
        };
        assert_eq!(
            p.remote_path(&cfg),
            "/Hdd1/Content/0000000000000000/4D5307E6/00000002/6AC4BC8C3C5E9C4A1F5D3C7E2B5C3E2A1D0C9B8A07"
        );
        assert_eq!(p.files(&cfg).len(), 1);

        // With a .data folder, its files go along.
        let data = dir.join("sub").join("6AC4BC8C3C5E9C4A1F5D3C7E2B5C3E2A1D0C9B8A07.data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("Data0000"), vec![7u8; 100]).unwrap();
        let p = read(&dlc).unwrap();
        let files = p.files(&cfg);
        assert_eq!(files.len(), 2);
        assert!(
            files[1]
                .0
                .ends_with("/00000002/6AC4BC8C3C5E9C4A1F5D3C7E2B5C3E2A1D0C9B8A07.data/Data0000")
        );

        let god = read(&dir.join("ABCDEF01")).unwrap();
        assert!(god.problem().is_some());
        assert!(read(&dir.join("notes.txt")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
