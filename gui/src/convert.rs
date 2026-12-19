//! ISO -> Games on Demand conversion, built on the iso2god-rs library.
//! It does the same as the `iso2god` command line tool, plus byte-level
//! progress, pause/cancel and an optional embedded icon.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use iso2god::executable::TitleInfo;
use iso2god::god::{self, ContentType};
use iso2god::{game_list, iso};

use crate::progress::{Control, Progress, Tracked};

#[derive(Clone, Debug)]
pub struct IsoInfo {
    pub title_id: u32,
    /// Identifies the exact disc release; title updates are matched on it.
    pub media_id: u32,
    pub name: Option<String>,
    pub xbox_original: bool,
    pub disc_number: u8,
    pub disc_count: u8,
}

impl IsoInfo {
    pub fn title_id_str(&self) -> String {
        format!("{:08X}", self.title_id)
    }
}

pub fn title_name(title_id: u32) -> Option<String> {
    game_list::find_title_by_id(title_id).map(|s| s.trim().to_string())
}

/// Read the Title ID and friends from an ISO without converting it.
pub fn read_iso_info(path: &Path) -> Result<IsoInfo> {
    let f = File::open(path).context("cannot open ISO")?;
    let mut reader = iso::IsoReader::read(f).context("not a valid Xbox 360 ISO")?;
    let info = TitleInfo::from_image(&mut reader).context("cannot read the game executable")?;
    let e = info.execution_info;
    Ok(IsoInfo {
        title_id: e.title_id,
        media_id: e.media_id,
        name: title_name(e.title_id),
        xbox_original: matches!(info.content_type, ContentType::XboxOriginal),
        disc_number: e.disc_number,
        disc_count: e.disc_count,
    })
}

pub struct ConvertOptions<'a> {
    pub threads: usize,
    pub icon_png: Option<&'a [u8]>,
}

/// Convert `iso_path` into `dest_dir/<TitleID>/...`. Returns the title folder.
pub fn convert(
    iso_path: &Path,
    dest_dir: &Path,
    opts: &ConvertOptions,
    progress: &Progress,
    control: &Control,
) -> Result<PathBuf> {
    progress.start("Reading ISO", 0);
    let iso_len = fs::metadata(iso_path).context("cannot read ISO")?.len();
    let mut source = iso::IsoReader::read(File::open(iso_path)?).context("not a valid Xbox 360 ISO")?;
    let title_info = TitleInfo::from_image(&mut source).context("cannot read the game executable")?;
    let exe_info = title_info.execution_info;
    let content_type = title_info.content_type;

    let root_offset = source.volume_descriptor.root_offset;
    // Same default as iso2god: trim unused space from the end of the image.
    let data_size = source
        .get_max_used_prefix_size()
        .min(iso_len.saturating_sub(root_offset));
    let block_count = data_size.div_ceil(god::BLOCK_SIZE);
    let part_count = block_count.div_ceil(god::BLOCKS_PER_PART);
    if part_count == 0 {
        bail!("the ISO contains no data");
    }

    // Rough free-space check: the GOD output is about the size of the used data.
    fs::create_dir_all(dest_dir).context("cannot create the output folder")?;
    if let Some(free) = free_space(dest_dir)
        && free < data_size + 64 * 1024 * 1024
    {
        bail!(
            "not enough free space in {} (need about {}, have {})",
            dest_dir.display(),
            crate::progress::human_bytes(data_size),
            crate::progress::human_bytes(free)
        );
    }

    let layout = god::FileLayout::new(dest_dir, &exe_info, content_type);
    let data_dir = layout.data_dir_path();
    if data_dir.exists() {
        fs::remove_dir_all(&data_dir).context("cannot clear the old data folder")?;
    }
    fs::create_dir_all(&data_dir).context("cannot create the data folder")?;

    let result = (|| -> Result<()> {
        // write_part reads every block twice (hash pass, then copy), up to the
        // end of the last part or of the image, whichever comes first.
        let read_total =
            2 * (part_count * god::BLOCKS_PER_PART * god::BLOCK_SIZE).min(iso_len.saturating_sub(root_offset));
        progress.start(&format!("Writing {part_count} part files"), read_total);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(opts.threads.max(1))
            .build()?;
        pool.install(|| {
            (0..part_count)
                .into_par_iter()
                .try_for_each(|part_index| -> Result<()> {
                    control.checkpoint()?;
                    let mut f = File::open(iso_path)?;
                    f.seek(SeekFrom::Start(root_offset))?;
                    let reader = Tracked {
                        inner: f,
                        progress,
                        control,
                    };
                    let out = File::options()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .open(layout.part_file_path(part_index))
                        .context("cannot create a part file")?;
                    god::write_part(reader, part_index, out).context("error writing a part file")?;
                    Ok(())
                })
        })?;
        control.checkpoint()?;

        progress.set_phase("Calculating hash chain");
        let mut mht = read_mht(&layout, part_count - 1)?;
        for prev in (0..part_count - 1).rev() {
            let mut prev_mht = read_mht(&layout, prev)?;
            prev_mht.add_hash(&mht.digest());
            let mut f = File::options().write(true).open(layout.part_file_path(prev))?;
            prev_mht.write(&mut f)?;
            mht = prev_mht;
        }

        let last_part_size = fs::metadata(layout.part_file_path(part_count - 1))?.len();

        progress.set_phase("Writing header");
        let mut header = god::ConHeaderBuilder::new()
            .with_execution_info(&exe_info)
            .with_block_counts(block_count as u32, 0)
            .with_data_parts_info(
                part_count as u32,
                last_part_size + (part_count - 1) * god::BLOCK_SIZE * 0xa290,
            )
            .with_content_type(content_type)
            .with_mht_hash(&mht.digest());
        if let Some(name) = title_name(exe_info.title_id) {
            header = header.with_game_title(&name);
        }
        let mut header = header.finalize();
        if let Some(png) = opts.icon_png.and_then(fit_icon) {
            embed_icon(&mut header, &png);
        }
        let mut f = File::create(layout.con_header_file_path()).context("cannot write the header")?;
        f.write_all(&header)?;
        progress.done.store(read_total, std::sync::atomic::Ordering::Relaxed);
        progress.set_phase("Done");
        Ok(())
    })();

    if let Err(e) = result {
        // Don't leave a half-written game behind: it would look complete.
        let _ = fs::remove_dir_all(&data_dir);
        let _ = fs::remove_file(layout.con_header_file_path());
        // And the <TitleID>/<type> folders, if nothing else is in them.
        if let Some(ct) = data_dir.parent() {
            let _ = fs::remove_dir(ct);
            if let Some(title) = ct.parent() {
                let _ = fs::remove_dir(title);
            }
        }
        return Err(e);
    }
    Ok(dest_dir.join(format!("{:08X}", exe_info.title_id)))
}

/// Largest thumbnail a CON header has room for.
const MAX_ICON: usize = 0x4000;

/// Make the icon fit the header: as-is if small enough, else shrunk to 64x64.
pub fn fit_icon(png: &[u8]) -> Option<Vec<u8>> {
    if png.len() <= MAX_ICON {
        return Some(png.to_vec());
    }
    let img = image::load_from_memory(png).ok()?.thumbnail(64, 64);
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    let out = out.into_inner();
    (out.len() <= MAX_ICON).then_some(out)
}

/// Write the icon into a finished CON header and re-sign it. iso2god's own
/// `with_game_icon` only accepts icons up to 1 KB, which real icons exceed.
fn embed_icon(header: &mut [u8], png: &[u8]) {
    use sha1::{Digest, Sha1};
    let len = (png.len() as u32).to_be_bytes();
    header[0x1712..0x1716].copy_from_slice(&len); // thumbnail size
    header[0x1716..0x171a].copy_from_slice(&len); // title thumbnail size
    header[0x171a..0x171a + png.len()].copy_from_slice(png);
    header[0x571a..0x571a + png.len()].copy_from_slice(png);
    let digest: [u8; 20] = Sha1::digest(&header[0x0344..0x0344 + 0xacbc]).into();
    header[0x032c..0x032c + 20].copy_from_slice(&digest);
}

fn read_mht(layout: &god::FileLayout, part: u64) -> Result<god::HashList> {
    let f = File::open(layout.part_file_path(part)).context("cannot read a part file")?;
    god::HashList::read(f)
}

/// Free bytes on the filesystem holding `path` (via `df`-style statvfs).
pub fn free_space(path: &Path) -> Option<u64> {
    let out = std::process::Command::new("df")
        .args(["-Pk", "--"])
        .arg(path)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let avail_kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kb * 1024)
}

/// A converted game found in the GOD output folder.
#[derive(Clone, Debug)]
pub struct GodGame {
    pub title_id: String,
    pub name: Option<String>,
    /// From the CON header, as 8 hex digits.
    pub media_id: Option<String>,
    pub path: PathBuf,
    pub size: u64,
}

/// List `<god_dir>/<TitleID>` folders.
pub fn scan_god_dir(dir: &Path) -> Vec<GodGame> {
    let mut v = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else { return v };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !is_title_id(&name) || !e.path().is_dir() {
            continue;
        }
        let tid = u32::from_str_radix(&name, 16).unwrap_or(0);
        let path = e.path();
        let size = dir_size(&path);
        if size == 0 {
            continue; // empty leftover folder, not a game
        }
        let (title, media_id) = read_god_header(&path);
        v.push(GodGame {
            name: title.or_else(|| title_name(tid)),
            media_id,
            size,
            title_id: name.to_uppercase(),
            path,
        });
    }
    v.sort_by(|a, b| a.title_id.cmp(&b.title_id));
    v
}

pub fn is_title_id(s: &str) -> bool {
    s.len() == 8 && s.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

/// Read the display name (UTF-16BE at 0x411) and the Media ID (0x354) from
/// the CON header of a GOD title folder.
fn read_god_header(title_dir: &Path) -> (Option<String>, Option<String>) {
    let Ok(types) = fs::read_dir(title_dir) else {
        return (None, None);
    };
    for ct in types.flatten() {
        let Ok(files) = fs::read_dir(ct.path()) else { continue };
        for f in files.flatten() {
            let p = f.path();
            if !p.is_file() {
                continue;
            }
            let Ok(data) = fs::read(&p) else { continue };
            if data.len() < 0x411 + 0x80 || &data[0..4] != b"LIVE" && &data[0..4] != b"CON " && &data[0..4] != b"PIRS" {
                continue;
            }
            let raw = &data[0x411..0x411 + 0x80];
            let units: Vec<u16> = raw
                .chunks(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            let name = String::from_utf16_lossy(&units).trim().to_string();
            let media = u32::from_be_bytes([data[0x354], data[0x355], data[0x356], data[0x357]]);
            return (
                (!name.is_empty()).then_some(name),
                (media != 0).then(|| format!("{media:08X}")),
            );
        }
    }
    (None, None)
}

/// List `.iso` files in a folder (non-recursive, case-insensitive).
pub fn scan_iso_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_iso(p))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn is_iso(p: &Path) -> bool {
    p.extension().map(|e| e.eq_ignore_ascii_case("iso")).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_ids() {
        assert!(is_title_id("454108CF"));
        assert!(!is_title_id("454108CG"));
        assert!(!is_title_id("god"));
    }
    #[test]
    fn embedded_icon_matches_library() {
        use iso2god::executable::TitleExecutionInfo;
        let exe = TitleExecutionInfo {
            media_id: 1,
            version: 0,
            base_version: 0,
            title_id: 0x454108CF,
            platform: 0,
            executable_type: 0,
            disc_number: 1,
            disc_count: 1,
        };
        let png = [0x89u8, b'P', b'N', b'G', 1, 2, 3, 4, 5];
        let base = || {
            god::ConHeaderBuilder::new()
                .with_execution_info(&exe)
                .with_game_title("X")
        };
        let expected = base().with_game_icon(Some(&png)).finalize();
        let mut ours = base().finalize();
        embed_icon(&mut ours, &png);
        assert!(ours == expected);
    }

    #[test]
    fn big_icons_are_shrunk() {
        let img = image::RgbaImage::from_fn(256, 256, |x, y| {
            image::Rgba([(x * 7 % 256) as u8, (y * 13 % 256) as u8, ((x ^ y) % 256) as u8, 255])
        });
        let mut big = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut big, image::ImageFormat::Png)
            .unwrap();
        let big = big.into_inner();
        assert!(big.len() > MAX_ICON);
        let small = fit_icon(&big).unwrap();
        assert!(small.len() <= MAX_ICON);
        assert_eq!(image::load_from_memory(&small).unwrap().width(), 64);
    }

    #[test]
    fn known_title_name() {
        assert_eq!(title_name(0x454108CF).as_deref(), Some("Dante's Inferno"));
    }
}

/// `XBOX_TEST_ISO=/path/test.iso XBOX_TEST_OUT=/path/out cargo test --release -- --ignored convert_`
#[cfg(test)]
mod live_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    #[ignore]
    fn convert_matches_cli() {
        let (Ok(iso), Ok(out)) = (std::env::var("XBOX_TEST_ISO"), std::env::var("XBOX_TEST_OUT")) else {
            return;
        };
        let progress = Progress::default();
        let control = Control::default();
        let opts = ConvertOptions {
            threads: 4,
            icon_png: None,
        };
        let dir = convert(Path::new(&iso), Path::new(&out), &opts, &progress, &control).unwrap();
        assert!(dir.ends_with("454108CF"));
        let done = progress.done.load(Ordering::Relaxed);
        assert_eq!(done, progress.total.load(Ordering::Relaxed));
        let games = scan_god_dir(Path::new(&out));
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].name.as_deref(), Some("Dante's Inferno"));
    }

    #[test]
    #[ignore]
    fn convert_cancel_cleans_up() {
        let (Ok(iso), Ok(out)) = (std::env::var("XBOX_TEST_ISO"), std::env::var("XBOX_TEST_OUT")) else {
            return;
        };
        let out = Path::new(&out).join("cancel");
        let progress = Progress::default();
        let control = Control::default();
        let opts = ConvertOptions {
            threads: 1,
            icon_png: None,
        };
        std::thread::scope(|s| {
            let h = s.spawn(|| convert(Path::new(&iso), &out, &opts, &progress, &control));
            while progress.done.load(Ordering::Relaxed) < 20_000_000 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            control.pause.store(true, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(500));
            let a = progress.done.load(Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(500));
            assert_eq!(a, progress.done.load(Ordering::Relaxed), "paused conversion kept going");
            control.cancel.store(true, Ordering::Relaxed);
            assert!(h.join().unwrap().is_err());
        });
        assert!(
            scan_god_dir(&out).iter().all(|g| g.size == 0),
            "partial output left behind"
        );
    }
}
