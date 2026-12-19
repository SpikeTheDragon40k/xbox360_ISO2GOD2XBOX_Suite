//! Aurora game art: covers, backgrounds, icons and banners in Aurora's own
//! `.asset` format, read from and written to the console over FTP.
//!
//! Built on the crates of Aurora Asset Editor 2 (public domain): its
//! `.asset` codec is tested against the original AuroraAsset.dll.

use std::collections::HashMap;
use std::fmt;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use aurora_asset::{AssetFile, AssetKind, AssetSlot, Compression, RgbaImage};
use aurora_console::{
    AssetPresence, BulkOptions, BulkOutcome, ConsoleClient, CoverProvider, FtpSettings, Game, HexId, Timeouts,
    run_bulk_covers,
};
use aurora_image::{ImageTarget, decode_image, fit_to_target};
use aurora_online::{CoverQuery, CoverResult, CoverSource, Endpoints, OnlineClient, TitleId};
use eframe::egui;

use crate::config::Config;

/// The art kinds this page edits, with the slot that holds each picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Art {
    Cover,
    Background,
    Icon,
    Banner,
}

impl Art {
    pub const ALL: [Art; 4] = [Art::Cover, Art::Background, Art::Icon, Art::Banner];

    pub fn label(self) -> &'static str {
        match self {
            Art::Cover => "Cover",
            Art::Background => "Background",
            Art::Icon => "Icon",
            Art::Banner => "Banner",
        }
    }
    pub fn kind(self) -> AssetKind {
        match self {
            Art::Cover => AssetKind::Cover,
            Art::Background => AssetKind::Background,
            Art::Icon | Art::Banner => AssetKind::IconBanner,
        }
    }
    pub fn slot(self) -> AssetSlot {
        match self {
            Art::Cover => AssetSlot::Cover,
            Art::Background => AssetSlot::Background,
            Art::Icon => AssetSlot::Icon,
            Art::Banner => AssetSlot::Banner,
        }
    }
    pub fn target(self) -> ImageTarget {
        match self {
            Art::Cover => ImageTarget::Cover,
            Art::Background => ImageTarget::Background,
            Art::Icon => ImageTarget::Icon,
            Art::Banner => ImageTarget::Banner,
        }
    }
}

#[derive(Clone)]
pub struct ArtGame {
    pub game: Game,
    pub presence: Option<AssetPresence>,
}

impl ArtGame {
    pub fn title_id(&self) -> String {
        self.game.ids.title_id.as_str().to_uppercase()
    }
    pub fn key(&self) -> String {
        self.game.ids.folder_name()
    }
}

/// One online cover offered for the selected game.
pub struct Candidate {
    pub label: String,
    pub image_url: String,
    pub thumb: Option<RgbaImage>,
}

#[derive(Default, Clone)]
pub struct BulkState {
    pub position: usize,
    pub total: usize,
    pub current: String,
    pub uploaded: usize,
    pub already: usize,
    pub not_found: usize,
    pub failed: Vec<String>,
    pub done: bool,
}

#[derive(Default)]
pub struct AuroraState {
    pub revision: Option<String>,
    pub games: Vec<ArtGame>,
    pub loaded: bool,
    /// What the background thread is doing, shown with a spinner.
    pub busy: Option<String>,
    pub status: Option<Result<String, String>>,
    /// Decoded art of the selected game, by game key and art kind.
    pub previews: HashMap<(String, Art), Option<RgbaImage>>,
    pub candidates: Vec<Candidate>,
    pub candidates_for: Option<String>,
    pub bulk: Option<BulkState>,
    /// Bumped whenever previews change, so the UI rebuilds its textures.
    pub generation: u64,
}

#[derive(Clone, Default)]
pub struct Aurora {
    pub state: Arc<Mutex<AuroraState>>,
    pub bulk_cancel: Arc<AtomicBool>,
}

fn client(cfg: &Config, state: &Arc<Mutex<AuroraState>>, ctx: &egui::Context) -> ConsoleClient {
    let settings = FtpSettings {
        host: cfg.xbox_host.trim().to_string(),
        port: cfg.ftp_port.to_string(),
        username: cfg.ftp_user.clone(),
        password: cfg.ftp_pass.clone(),
    };
    let st = state.clone();
    let ctx = ctx.clone();
    ConsoleClient::new(settings, Timeouts::default(), move |s| {
        st.lock().unwrap().busy = Some(s.to_string());
        ctx.request_repaint();
    })
}

fn online() -> OnlineClient {
    OnlineClient::new(Endpoints::live(), Duration::from_secs(30))
}

/// Keep the whole chain of causes, so "could not list" also says why.
fn ce<E: std::error::Error + Send + Sync + 'static>(e: E) -> anyhow::Error {
    anyhow::Error::new(e)
}

/// Make a picture the size Aurora expects and wrap it as a texture.
fn encode_art(image: RgbaImage, art: Art) -> Result<aurora_asset::EncodedTexture> {
    let fitted = fit_to_target(image, art.target(), true);
    aurora_asset::encode(&fitted, Compression::Dxt).map_err(|e| anyhow!("cannot encode the image: {e}"))
}

impl Aurora {
    /// Run `f` on a background thread with a fresh console connection.
    fn run(
        &self,
        cfg: &Config,
        ctx: &egui::Context,
        what: &str,
        quiet: bool,
        f: impl FnOnce(&mut ConsoleClient, &Arc<Mutex<AuroraState>>) -> Result<Option<String>> + Send + 'static,
    ) {
        {
            let mut s = self.state.lock().unwrap();
            if s.busy.is_some() {
                return;
            }
            s.busy = Some(what.to_string());
            if !quiet {
                s.status = None;
            }
        }
        let state = self.state.clone();
        let mut client = client(cfg, &state, ctx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut client, &state)))
                .unwrap_or_else(|_| Err(anyhow!("internal error")));
            let mut s = state.lock().unwrap();
            s.busy = None;
            match r {
                Ok(Some(msg)) => s.status = Some(Ok(msg)),
                Ok(None) => {}
                Err(e) => s.status = Some(Err(format!("{e:#}"))),
            }
            ctx.request_repaint();
        });
    }

    /// Read Aurora's game list (its Content.db) and which art each game has.
    pub fn refresh(&self, cfg: &Config, ctx: &egui::Context) {
        let c2 = ctx.clone();
        self.run(cfg, ctx, "Connecting…", false, move |client, state| {
            let revision = client.test_connection().map_err(ce)?;
            state.lock().unwrap().revision = Some(revision.as_str().to_string());
            let listing = client
                .list_games()
                .map_err(ce)
                .context("cannot read Aurora's game list")?;
            let mut games: Vec<ArtGame> = listing
                .games
                .into_iter()
                .map(|game| ArtGame { game, presence: None })
                .collect();
            games.sort_by_key(|g| g.game.title_name.to_lowercase());
            let n = games.len();
            {
                let mut s = state.lock().unwrap();
                s.games = games.clone();
                s.loaded = true;
            }
            for (i, game) in games.iter().enumerate() {
                state.lock().unwrap().busy = Some(format!("Checking art {}/{n}…", i + 1));
                c2.request_repaint();
                let p = client.asset_presence(&game.game.ids).ok();
                let mut s = state.lock().unwrap();
                if let Some(g) = s.games.get_mut(i) {
                    g.presence = p;
                }
            }
            Ok(Some(format!("{n} games in Aurora")))
        });
    }

    /// Download and decode the selected game's art for the preview.
    pub fn load_previews(&self, cfg: &Config, ctx: &egui::Context, game: ArtGame) {
        self.run(cfg, ctx, "Loading art…", true, move |client, state| {
            let key = game.key();
            for kind in [AssetKind::Cover, AssetKind::Background, AssetKind::IconBanner] {
                let file = client.download_asset(&game.game.ids, kind).map_err(ce)?;
                let mut s = state.lock().unwrap();
                for art in Art::ALL.into_iter().filter(|a| a.kind() == kind) {
                    let img = file
                        .as_ref()
                        .and_then(|f| f.get(art.slot()))
                        .and_then(|t| aurora_asset::decode(t).ok());
                    s.previews.insert((key.clone(), art), img);
                }
                s.generation += 1;
            }
            Ok(None)
        });
    }

    /// Look up covers for a game on XboxUnity, falling back to the Internet Archive's copy.
    pub fn search_covers(&self, cfg: &Config, ctx: &egui::Context, title_id: String) {
        let c2 = ctx.clone();
        self.run(cfg, ctx, "Searching covers…", false, move |_client, state| {
            let id = u32::from_str_radix(&title_id, 16).context("bad Title ID")?;
            let online = online();
            let query = CoverQuery::TitleId(TitleId::new(id));
            let mut results: Vec<CoverResult> = Vec::new();
            let mut errors = Vec::new();
            for source in [CoverSource::XboxUnity, CoverSource::InternetArchive] {
                match online.find_covers(source, &query) {
                    Ok(r) => results.extend(r),
                    Err(e) => errors.push(e.to_string()),
                }
            }
            {
                let mut s = state.lock().unwrap();
                s.candidates = results
                    .iter()
                    .map(|r| Candidate {
                        label: r.one_line_label(),
                        image_url: r.image_url.clone(),
                        thumb: None,
                    })
                    .collect();
                s.candidates_for = Some(title_id.clone());
            }
            if results.is_empty() {
                return if errors.is_empty() {
                    Ok(Some("No covers found for this game.".into()))
                } else {
                    Err(anyhow!("cover search failed: {}", errors.join("; ")))
                };
            }
            // Thumbnails load in the background; the page stays usable meanwhile.
            let st = state.clone();
            let ctx = c2.clone();
            let urls: Vec<String> = results
                .iter()
                .map(|r| r.thumbnail_url.clone().unwrap_or_else(|| r.image_url.clone()))
                .collect();
            std::thread::spawn(move || {
                use rayon::prelude::*;
                let client = self::online();
                urls.par_iter().enumerate().for_each(|(i, url)| {
                    let thumb = client
                        .download_image(url)
                        .ok()
                        .and_then(|b| decode_image(&b, None).ok());
                    let mut s = st.lock().unwrap();
                    if s.candidates_for.as_deref() == Some(title_id.as_str()) {
                        if let Some(c) = s.candidates.get_mut(i) {
                            c.thumb = thumb;
                        }
                        s.generation += 1;
                    }
                    drop(s);
                    ctx.request_repaint();
                });
            });
            Ok(Some(format!("{} cover(s) found", results.len())))
        });
    }

    /// Put an image into one art slot of a game and upload the asset file,
    /// keeping whatever else that file holds (e.g. the banner next to an icon).
    pub fn apply(&self, cfg: &Config, ctx: &egui::Context, game: ArtGame, art: Art, source: ImageSource) {
        let what = format!("Setting {}…", art.label().to_lowercase());
        self.run(cfg, ctx, &what, false, move |client, state| {
            let image = match source {
                ImageSource::Url(url) => {
                    let bytes = online().download_image(&url).map_err(ce)?;
                    decode_image(&bytes, None).map_err(|e| anyhow!("cannot read the image: {e}"))?
                }
                ImageSource::File(path) => {
                    let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string());
                    decode_image(&bytes, name.as_deref()).map_err(|e| anyhow!("cannot read the image: {e}"))?
                }
                ImageSource::XboxUnityIcon => {
                    let png = crate::covers::icon_png(&game.title_id())
                        .ok_or_else(|| anyhow!("XboxUnity has no icon for this game"))?;
                    decode_image(&png, Some("icon.png")).map_err(|e| anyhow!("cannot read the icon: {e}"))?
                }
            };
            let texture = encode_art(image, art)?;
            let mut file = client
                .download_asset(&game.game.ids, art.kind())
                .map_err(ce)?
                .unwrap_or_else(AssetFile::new);
            file.set(art.slot(), Some(texture));
            client
                .upload_asset(&game.game.ids, art.kind(), &file.to_bytes())
                .map_err(ce)
                .context("upload failed")?;
            after_change(client, state, &game);
            Ok(Some(format!("{} set for {}", art.label(), game.game.title_name)))
        });
    }

    pub fn remove(&self, cfg: &Config, ctx: &egui::Context, game: ArtGame, art: Art) {
        self.run(cfg, ctx, "Removing…", false, move |client, state| {
            let mut file = client
                .download_asset(&game.game.ids, art.kind())
                .map_err(ce)?
                .unwrap_or_else(AssetFile::new);
            file.set(art.slot(), None);
            client
                .upload_asset(&game.game.ids, art.kind(), &file.to_bytes())
                .map_err(ce)?;
            after_change(client, state, &game);
            Ok(Some(format!("{} removed from {}", art.label(), game.game.title_name)))
        });
    }

    /// Fetch a cover (and, if asked, an icon) for every game that lacks one.
    pub fn bulk(&self, cfg: &Config, ctx: &egui::Context, replace: bool, icons: bool) {
        let games: Vec<Game> = self
            .state
            .lock()
            .unwrap()
            .games
            .iter()
            .map(|g| g.game.clone())
            .collect();
        let cancel = self.bulk_cancel.clone();
        cancel.store(false, Ordering::Relaxed);
        self.state.lock().unwrap().bulk = Some(BulkState {
            total: games.len(),
            ..Default::default()
        });
        let c2 = ctx.clone();
        self.run(cfg, ctx, "Fetching covers…", false, move |client, state| {
            let mut provider = Provider { online: online() };
            let opts = BulkOptions {
                replace_existing: replace,
                compression: Compression::Dxt,
            };
            let report = run_bulk_covers(client, &games, &mut provider, opts, |p| {
                {
                    let mut s = state.lock().unwrap();
                    s.busy = Some(format!("Covers {}/{}: {}", p.position, p.total, p.game.title_name));
                    if let Some(b) = s.bulk.as_mut() {
                        b.position = p.position;
                        b.current = p.game.title_name.clone();
                    }
                }
                c2.request_repaint();
                if cancel.load(Ordering::Relaxed) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            })
            .map_err(ce)?;
            {
                let mut s = state.lock().unwrap();
                let b = s.bulk.get_or_insert_with(BulkState::default);
                for e in &report.entries {
                    match &e.outcome {
                        BulkOutcome::Uploaded => b.uploaded += 1,
                        BulkOutcome::AlreadyHasCover => b.already += 1,
                        BulkOutcome::NoCoverFound => b.not_found += 1,
                        other => b.failed.push(format!("{}: {}", e.game.title_name, outcome_text(other))),
                    }
                }
            }
            let mut icons_set = 0;
            if icons && !cancel.load(Ordering::Relaxed) {
                let list: Vec<ArtGame> = state.lock().unwrap().games.clone();
                for (i, g) in list.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if !replace && g.presence.map(|p| p.icon_banner).unwrap_or(false) {
                        continue;
                    }
                    state.lock().unwrap().busy = Some(format!("Icons {}/{}: {}", i + 1, list.len(), g.game.title_name));
                    c2.request_repaint();
                    if set_unity_icon(client, g).is_ok() {
                        icons_set += 1;
                    }
                }
            }
            // Re-read which art every game has now.
            let n = state.lock().unwrap().games.len();
            for i in 0..n {
                let ids = state.lock().unwrap().games[i].game.ids.clone();
                let p = client.asset_presence(&ids).ok();
                state.lock().unwrap().games[i].presence = p;
            }
            let mut s = state.lock().unwrap();
            let b = s.bulk.get_or_insert_with(BulkState::default);
            b.done = true;
            let msg = format!(
                "{} cover(s) added, {} already had one, {} not found, {} failed{}{}",
                b.uploaded,
                b.already,
                b.not_found,
                b.failed.len(),
                if icons {
                    format!(", {icons_set} icon(s) added")
                } else {
                    String::new()
                },
                if report.stopped.is_some() {
                    " (stopped early)"
                } else {
                    ""
                }
            );
            s.previews.clear();
            s.generation += 1;
            Ok(Some(msg))
        });
    }
}

pub enum ImageSource {
    Url(String),
    File(std::path::PathBuf),
    XboxUnityIcon,
}

fn set_unity_icon(client: &mut ConsoleClient, g: &ArtGame) -> Result<()> {
    let png = crate::covers::icon_png(&g.title_id()).ok_or_else(|| anyhow!("no icon"))?;
    let image = decode_image(&png, Some("icon.png")).map_err(ce)?;
    let texture = encode_art(image, Art::Icon)?;
    let mut file = client
        .download_asset(&g.game.ids, AssetKind::IconBanner)
        .map_err(ce)?
        .unwrap_or_else(AssetFile::new);
    file.set(AssetSlot::Icon, Some(texture));
    client
        .upload_asset(&g.game.ids, AssetKind::IconBanner, &file.to_bytes())
        .map_err(ce)
}

/// After a change: refresh the game's presence flags and drop its cached previews.
fn after_change(client: &mut ConsoleClient, state: &Arc<Mutex<AuroraState>>, game: &ArtGame) {
    let p = client.asset_presence(&game.game.ids).ok();
    let mut s = state.lock().unwrap();
    let key = game.key();
    if let Some(g) = s.games.iter_mut().find(|g| g.key() == key) {
        g.presence = p;
    }
    s.previews.retain(|(k, _), _| *k != key);
    s.generation += 1;
}

fn outcome_text(o: &BulkOutcome) -> String {
    match o {
        BulkOutcome::Failed(f) => format!("{f}"),
        BulkOutcome::ExistingCoverUnreadable(e) => format!("existing cover unreadable: {e}"),
        _ => String::new(),
    }
}

/// Covers for bulk runs: XboxUnity first, the Internet Archive's copy of it second.
/// Takes the first result that downloads, which is XboxUnity's best rated.
struct Provider {
    online: OnlineClient,
}

#[derive(Debug)]
struct ProviderError(String);
impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ProviderError {}

impl CoverProvider for Provider {
    type Error = ProviderError;
    fn random_cover(&mut self, title_id: &HexId) -> Result<Option<RgbaImage>, ProviderError> {
        let id = u32::from_str_radix(title_id.as_str(), 16).map_err(|e| ProviderError(e.to_string()))?;
        let query = CoverQuery::TitleId(TitleId::new(id));
        let mut last_err = None;
        for source in [CoverSource::XboxUnity, CoverSource::InternetArchive] {
            match self.online.find_covers(source, &query) {
                Ok(results) => {
                    for r in results {
                        match self.online.download_image(&r.image_url) {
                            Ok(bytes) => match decode_image(&bytes, None) {
                                Ok(img) => return Ok(Some(fit_to_target(img, ImageTarget::Cover, true))),
                                Err(e) => last_err = Some(e.to_string()),
                            },
                            Err(e) => last_err = Some(e.to_string()),
                        }
                    }
                }
                Err(e) => last_err = Some(e.to_string()),
            }
        }
        match last_err {
            Some(e) => Err(ProviderError(e)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fit_aurora_sizes_and_survive_an_asset_file() {
        // An odd-sized photo, like a scan someone drops in.
        let img = RgbaImage::from_pixel(1234, 777, image::Rgba([200, 30, 30, 255]));
        let mut file = AssetFile::new();
        for (art, size) in [
            (Art::Cover, (900, 600)),
            (Art::Icon, (64, 64)),
            (Art::Banner, (420, 95)),
        ] {
            let tex = encode_art(img.clone(), art).unwrap();
            let back = aurora_asset::decode(&tex).unwrap();
            assert_eq!(back.dimensions(), size, "{art:?}");
            file.set(art.slot(), Some(tex));
        }
        let parsed = AssetFile::parse(&file.to_bytes()).unwrap();
        let icon = aurora_asset::decode(parsed.get(AssetSlot::Icon).unwrap()).unwrap();
        let px = icon.get_pixel(32, 32);
        assert!(px[0] > 150 && px[1] < 80, "colour kept through DXT: {px:?}");
        assert!(parsed.get(AssetSlot::Background).is_none());
    }
}
