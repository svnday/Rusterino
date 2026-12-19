//! Downloads, decodes and caches emote and badge images.
//!
//! Plays the role of Chatterino's `messages/Image.cpp`: an image is fetched
//! the first time something asks for it, decoded off the UI thread
//! (including every frame of animated GIF and WebP images), and kept as
//! textures. Animated images pick their frame from the clock, so every copy
//! of an emote animates in step, as in Chatterino.
//!
//! Downloads go through the disk cache (`NetworkRequest::cache()`), so an
//! image is fetched from the network once and read from disk afterwards.
//! Decoding runs on a pool the size of the CPU count, like the
//! `QtConcurrent` pool Chatterino decodes on, so images finish one after
//! another instead of all at once at the end. Images not drawn for ten
//! minutes give back their memory (`ImageExpirationPool`).

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_providers::cache::{DiskCache, Source};

use eframe::egui::{self, ColorImage, Rect, TextureHandle, TextureId, TextureOptions, pos2};
use image::{AnimationDecoder, ImageFormat};
use tokio::runtime::Handle;
use tokio::sync::Semaphore;

/// `Image::maxBytesRam`: images whose frames take more memory than this
/// are not shown.
const MAX_BYTES_RAM: usize = 20 * 1024 * 1024;
/// How often images that aren't needed are freed
/// (`IMAGE_POOL_CLEANUP_INTERVAL` is a minute).
const CLEANUP_INTERVAL: Duration = Duration::from_secs(15);
/// How long an image that isn't drawn stays loaded
/// (`IMAGE_POOL_IMAGE_LIFETIME` is ten minutes; ours come back from the
/// disk cache in milliseconds, so they needn't wait that long).
const IMAGE_LIFETIME: Duration = Duration::from_secs(2 * 60);
/// How many bytes of pixels stay loaded. Over this, the images drawn
/// longest ago go first, whatever their age...
const TEXTURE_BUDGET: usize = 32 * 1024 * 1024;
/// ...except those drawn this recently, which are on screen or about to
/// be again: freeing them would only load them straight back.
const BUDGET_GRACE: Duration = Duration::from_secs(10);

/// `readFrames`: like Chrome and Firefox, frames of 10 ms or less are shown
/// for 100 ms, and no frame is shorter than 20 ms.
fn frame_delay(delay: image::Delay) -> Duration {
    let delay = Duration::from(delay);
    if delay <= Duration::from_millis(10) {
        Duration::from_millis(100)
    } else {
        delay.max(Duration::from_millis(20))
    }
}

/// A decoded image, uploaded to the GPU.
pub struct LoadedImage {
    /// Size in pixels.
    pub size: [u32; 2],
    /// A few colors of the first frame, or of every frame of an image
    /// loaded with [`ImageStore::get_sampled`] (7TV image paints).
    samples: Vec<Samples>,
    /// The textures the frames are on: one for a still, and for an
    /// animation one sheet with every frame (more if they don't fit).
    pages: Vec<TextureHandle>,
    frames: Vec<FrameAt>,
    total: Duration,
    /// The pages' pixels, at four bytes each.
    bytes: usize,
}

/// Where one frame of an image is, and how long it shows.
struct FrameAt {
    page: usize,
    uv: Rect,
    delay: Duration,
}

/// What to draw for an image right now: a texture and the part of it
/// that holds the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub texture: TextureId,
    pub uv: Rect,
}

impl Frame {
    /// An `egui::Image` of this frame at `size`.
    pub fn image(self, size: egui::Vec2) -> egui::Image<'static> {
        egui::Image::new((self.texture, size)).uv(self.uv)
    }
}

/// What the store holds and has downloaded, for the performance log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageStats {
    pub ready: usize,
    pub loading: usize,
    pub failed: usize,
    /// Ready images with more than one frame.
    pub animated: usize,
    /// One texture per frame.
    pub textures: usize,
    /// The textures' pixels, at four bytes each.
    pub texture_bytes: usize,
    /// Images fetched from the network instead of the disk cache.
    pub downloads: usize,
    pub downloaded_bytes: usize,
}

impl LoadedImage {
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1 && !self.total.is_zero()
    }

    /// The frame to show `time` after the animation clock started.
    fn frame_at(&self, time: Duration) -> Frame {
        let index = if self.is_animated() {
            frame_position(self.frames.iter().map(|f| f.delay), self.total, time).0
        } else {
            0
        };
        let frame = &self.frames[index];
        Frame {
            texture: self.pages[frame.page].id(),
            uv: frame.uv,
        }
    }

    /// A few colors of the frame `animation` shows, for a 7TV image
    /// paint (`UrlPaint` draws the current frame, so animated paints move).
    pub fn samples(&self, animation: &mut Animation) -> Option<&Samples> {
        if self.is_animated() && self.samples.len() == self.frames.len() {
            animation.note(self);
            let delays = self.frames.iter().map(|f| f.delay);
            let index = frame_position(delays, self.total, animation.time).0;
            return self.samples.get(index);
        }
        self.samples.first()
    }

    /// How long the frame shown at `time` stays up; `None` for a still.
    fn until_next_frame(&self, time: Duration) -> Option<Duration> {
        self.is_animated()
            .then(|| frame_position(self.frames.iter().map(|f| f.delay), self.total, time).1)
    }
}

/// Which frame of a looping animation shows at `time`, and how long until
/// the next one replaces it. `total` is the sum of `delays` and isn't zero.
fn frame_position(
    delays: impl Iterator<Item = Duration>,
    total: Duration,
    time: Duration,
) -> (usize, Duration) {
    let nanos = time.as_nanos() % total.as_nanos().max(1);
    let mut t = Duration::from_nanos(nanos as u64);
    for (index, delay) in delays.enumerate() {
        if t < delay {
            return (index, delay - t);
        }
        t -= delay;
    }
    (0, Duration::ZERO)
}

/// The animation clock for one pass of drawing, and when the earliest
/// frame of the animated images drawn with it changes
/// (`GIFTimer` + `WindowManager::repaintGifEmotes`, but waking only when a
/// frame that's on screen is due).
#[derive(Clone, Copy, Debug)]
pub struct Animation {
    time: Duration,
    playing: bool,
    wait: Option<Duration>,
}

impl Animation {
    /// The texture to draw `image` with, noting when its next frame is due.
    pub fn frame(&mut self, image: &LoadedImage) -> Frame {
        self.note(image);
        image.frame_at(self.time)
    }

    /// [`Self::frame`] for an image that's drawn but can't be seen
    /// (scrolled out of the clip rectangle): it wakes nothing.
    pub fn frame_unseen(&self, image: &LoadedImage) -> Frame {
        image.frame_at(self.time)
    }

    fn note(&mut self, image: &LoadedImage) {
        if self.playing
            && let Some(wait) = image.until_next_frame(self.time)
        {
            self.wait = Some(self.wait.map_or(wait, |w| w.min(wait)));
        }
    }

    /// Asks for a repaint when the next frame is due, and for none if no
    /// animated image was drawn.
    pub fn schedule(&self, ctx: &egui::Context) {
        if let Some(wait) = self.wait {
            // No more often than `GIFTimer` ticks, however many
            // animations with frames out of step are on screen.
            ctx.request_repaint_after(wait.max(MIN_WAKE));
        }
    }
}

/// The shortest wait before repainting for an animation: 30 frames a
/// second. Each animated image asks for its own next frame, so without a
/// floor a screen of emotes whose frames end at different times would
/// repaint as fast as the display allows. `GIFTimer` ticks every 20 ms,
/// but a repaint here redraws the whole window on the GPU, and 50 a
/// second for emotes alone showed up as constant CPU and GPU use. Emotes
/// keep their speed; ones with frames shorter than this skip some.
pub(crate) const MIN_WAKE: Duration = Duration::from_millis(33);

/// The first frame shrunk to a small grid of average colors, to color
/// text with an image (egui can't clip an image to glyphs).
pub use chatterino_providers::paints::Samples;

fn samples_of(image: &ColorImage) -> Samples {
    let [w, h] = image.resolution();
    Samples::from_pixels(w, h, |i| image.pixels()[i].to_srgba_unmultiplied())
}

enum Entry {
    Loading,
    /// The image and when it was last drawn.
    Ready(LoadedImage, Instant),
    Failed,
}

/// A message from a loading task: the image at a URL, or `None` if it
/// failed, and whether this is the whole image or only its first frame.
type Done = (String, Option<Sheets>, bool);

/// Pixels and frame delays, from the decoder.
struct Decoded {
    size: [u32; 2],
    frames: Vec<(ColorImage, Duration)>,
}

/// A decoded image laid out for the GPU: the frames of an animation side
/// by side on as few textures as they fit on, instead of a texture each.
/// (An emote with 150 frames was 150 textures, and a few chats of 7TV
/// emotes several thousand; each costs far more than its pixels.)
struct Sheets {
    size: [u32; 2],
    samples: Vec<Samples>,
    pages: Vec<ColorImage>,
    /// Each frame's page, its top left corner on it in pixels, and delay.
    frames: Vec<(usize, [usize; 2], Duration)>,
}

/// The longest side of a sheet. Every GPU egui runs on takes textures
/// this big.
const MAX_SHEET_SIDE: usize = 2048;

/// Packs the frames of `decoded` into sheets. A still stays as it is.
/// Frames of an animation get a border one pixel wide that repeats their
/// edge, so that smooth scaling never blends in the frame next door.
/// `every_frame` samples the colors of every frame, not just the first.
fn pack(decoded: Decoded, every_frame: bool) -> Sheets {
    let sampled = if every_frame { decoded.frames.len() } else { 1 };
    let samples = decoded
        .frames
        .iter()
        .take(sampled)
        .map(|(f, _)| samples_of(f))
        .collect();
    let size = decoded.size;
    let [w, h] = decoded
        .frames
        .first()
        .map_or([0, 0], |(f, _)| f.resolution());
    let same_size = decoded.frames.iter().all(|(f, _)| f.resolution() == [w, h]);
    let (cell_w, cell_h) = (w + 2, h + 2);
    let packable = decoded.frames.len() >= 2
        && same_size
        && w > 0
        && h > 0
        && cell_w <= MAX_SHEET_SIDE
        && cell_h <= MAX_SHEET_SIDE;
    if !packable {
        // One texture per frame, used whole.
        let (pages, frames) = decoded
            .frames
            .into_iter()
            .enumerate()
            .map(|(i, (image, delay))| (image, (i, [0, 0], delay)))
            .unzip();
        return Sheets {
            size,
            samples,
            pages,
            frames,
        };
    }
    let count = decoded.frames.len();
    // As square as it gets, so no side grows long.
    let wanted = ((count * cell_h) as f64 / cell_w as f64).sqrt().ceil() as usize;
    let columns = wanted.clamp(1, MAX_SHEET_SIDE / cell_w).min(count);
    let per_page = columns * (MAX_SHEET_SIDE / cell_h);
    let mut pages = Vec::new();
    let mut frames = Vec::with_capacity(count);
    for chunk in decoded.frames.chunks(per_page) {
        let rows = chunk.len().div_ceil(columns);
        let page_w = columns.min(chunk.len()) * cell_w;
        let mut pixels = vec![egui::Color32::TRANSPARENT; page_w * rows * cell_h];
        for (i, (image, delay)) in chunk.iter().enumerate() {
            let (x0, y0) = ((i % columns) * cell_w, (i / columns) * cell_h);
            let source = image.pixels();
            for row in 0..cell_h {
                let from = row.saturating_sub(1).min(h - 1) * w;
                let line = &source[from..from + w];
                let to = (y0 + row) * page_w + x0;
                pixels[to] = line[0];
                pixels[to + 1..to + 1 + w].copy_from_slice(line);
                pixels[to + 1 + w] = line[w - 1];
            }
            frames.push((pages.len(), [x0 + 1, y0 + 1], *delay));
        }
        pages.push(ColorImage::new([page_w, rows * cell_h], pixels));
    }
    Sheets {
        size,
        samples,
        pages,
        frames,
    }
}

/// Images that ship with the app, by `resource:` URL (Qt's `:/` paths).
pub const PLATFORM_TWITCH_18: &str = "resource:badges/platform-twitch-18.webp";
pub const PLATFORM_TWITCH_36: &str = "resource:badges/platform-twitch-36.webp";
/// Technorino's client detection icons.
pub const CLIENT_WEBCHAT: &str = "resource:chat/twitch.png";
pub const CLIENT_ANDROID: &str = "resource:chat/android.png";
pub const CLIENT_IOS: &str = "resource:chat/ios.png";
pub const CLIENT_MOBILE: &str = "resource:chat/mobile.png";

/// The ban and trash can moderation buttons (`Resources::buttons`).
pub const BUTTON_BAN: &str = "resource:buttons/ban.png";
pub const BUTTON_TRASH_CAN: &str = "resource:buttons/trashCan.png";
const SHARED_CHAT: &str = chatterino_core::shared_chat::BADGE_IMAGE;

fn builtin(url: &str) -> Option<&'static [u8]> {
    match url {
        BUTTON_BAN => Some(include_bytes!("../../../resources/buttons/ban.png")),
        BUTTON_TRASH_CAN => Some(include_bytes!("../../../resources/buttons/trashCan.png")),
        SHARED_CHAT => Some(include_bytes!("../../../resources/twitch/sharedChat.png")),
        PLATFORM_TWITCH_18 => Some(include_bytes!(
            "../../../resources/badges/platform-twitch-18.webp"
        )),
        PLATFORM_TWITCH_36 => Some(include_bytes!(
            "../../../resources/badges/platform-twitch-36.webp"
        )),
        CLIENT_WEBCHAT => Some(include_bytes!("../../../resources/chat/twitch.png")),
        CLIENT_ANDROID => Some(include_bytes!("../../../resources/chat/android.png")),
        CLIENT_IOS => Some(include_bytes!("../../../resources/chat/ios.png")),
        CLIENT_MOBILE => Some(include_bytes!("../../../resources/chat/mobile.png")),
        _ => None,
    }
}

pub struct ImageStore {
    runtime: Handle,
    client: reqwest::Client,
    cache: Arc<DiskCache>,
    /// Limits how many images decode at once.
    decoders: Arc<Semaphore>,
    last_cleanup: Instant,
    ctx: egui::Context,
    entries: HashMap<String, Entry>,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    /// Goes up whenever an image finishes loading, since that can change
    /// the size of what's drawn.
    pub generation: u64,
    /// `GIFTimer::position`: how long animations have played. It stands
    /// still while they're off (`animateEmotes`) or the app isn't focused
    /// (`animationsWhenFocused`), so they freeze on their current frame.
    position: Duration,
    playing: bool,
    last_tick: Instant,
    started: Instant,
    /// How many images came from the network, and their size in bytes.
    downloaded: Arc<(AtomicUsize, AtomicUsize)>,
}

impl ImageStore {
    pub fn new(
        runtime: Handle,
        client: reqwest::Client,
        ctx: egui::Context,
        cache: DiskCache,
    ) -> Self {
        let (done_tx, done_rx) = channel();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        Self {
            runtime,
            client,
            cache: Arc::new(cache),
            decoders: Arc::new(Semaphore::new(threads)),
            last_cleanup: Instant::now(),
            ctx,
            entries: HashMap::new(),
            done_tx,
            done_rx,
            generation: 0,
            position: Duration::ZERO,
            playing: true,
            last_tick: Instant::now(),
            started: Instant::now(),
            downloaded: Arc::default(),
        }
    }

    /// Whether animated images play (`GIFTimer`: `animateEmotes`, and with
    /// `animationsWhenFocused` only while a window of ours is active).
    pub fn set_playing(&mut self, playing: bool) {
        self.tick(Instant::now());
        self.playing = playing;
    }

    /// Moves the animation clock on by the time that passed, if playing.
    fn tick(&mut self, now: Instant) {
        if self.playing {
            self.position += now.saturating_duration_since(self.last_tick);
        }
        self.last_tick = now;
    }

    /// The clock emotes and badges animate by this frame. Every copy of an
    /// image drawn with it shows the same frame.
    pub fn animation(&self) -> Animation {
        Animation {
            time: self.position,
            playing: self.playing,
            wait: None,
        }
    }

    /// A clock that always runs, for images that play like a `QMovie`
    /// whatever the emote animation settings say.
    pub fn movie(&self) -> Animation {
        Animation {
            time: self.started.elapsed(),
            playing: true,
            wait: None,
        }
    }

    /// The image at `url`, starting a download the first time it's asked
    /// for. `None` while loading or if it failed.
    pub fn get(&mut self, url: &str) -> Option<&LoadedImage> {
        if !self.entries.contains_key(url) {
            self.entries.insert(url.to_owned(), Entry::Loading);
            self.start(url.to_owned(), false);
        }
        match self.entries.get_mut(url) {
            Some(Entry::Ready(image, used)) => {
                *used = Instant::now();
                Some(image)
            }
            _ => None,
        }
    }

    /// Whether the image at `url` could not be loaded (a failed download,
    /// a file that can't be decoded, or one too large to keep in memory).
    pub fn failed(&self, url: &str) -> bool {
        matches!(self.entries.get(url), Some(Entry::Failed))
    }

    /// [`Self::get`] for a 7TV image paint: keeps a few colors of every
    /// frame ([`LoadedImage::samples`]), not just of the first.
    pub fn get_sampled(&mut self, url: &str) -> Option<&LoadedImage> {
        if !self.entries.contains_key(url) {
            self.entries.insert(url.to_owned(), Entry::Loading);
            self.start(url.to_owned(), true);
        }
        self.get(url)
    }

    pub fn stats(&self) -> ImageStats {
        let mut stats = ImageStats {
            downloads: self.downloaded.0.load(Ordering::Relaxed),
            downloaded_bytes: self.downloaded.1.load(Ordering::Relaxed),
            ..ImageStats::default()
        };
        for entry in self.entries.values() {
            match entry {
                Entry::Loading => stats.loading += 1,
                Entry::Failed => stats.failed += 1,
                Entry::Ready(image, _) => {
                    stats.ready += 1;
                    stats.animated += usize::from(image.is_animated());
                    stats.textures += image.pages.len();
                    stats.texture_bytes += image.bytes;
                }
            }
        }
        stats
    }

    /// `ImageExpirationPool::freeOld`: forgets images that haven't been
    /// drawn for [`IMAGE_LIFETIME`], and, while more than
    /// [`TEXTURE_BUDGET`] is loaded, the ones drawn longest ago. They load
    /// again (from disk) when something draws them.
    fn free_old(&mut self, now: Instant) {
        let before = self.entries.len();
        self.entries.retain(|_, entry| match entry {
            Entry::Ready(_, used) => now.duration_since(*used) <= IMAGE_LIFETIME,
            _ => true,
        });
        let mut loaded: usize = self
            .entries
            .values()
            .map(|entry| match entry {
                Entry::Ready(image, _) => image.bytes,
                _ => 0,
            })
            .sum();
        if loaded > TEXTURE_BUDGET {
            let mut idle: Vec<(Instant, String, usize)> = self
                .entries
                .iter()
                .filter_map(|(url, entry)| match entry {
                    Entry::Ready(image, used) if now.duration_since(*used) > BUDGET_GRACE => {
                        Some((*used, url.clone(), image.bytes))
                    }
                    _ => None,
                })
                .collect();
            idle.sort();
            for (_, url, bytes) in idle {
                if loaded <= TEXTURE_BUDGET {
                    break;
                }
                self.entries.remove(&url);
                loaded -= bytes;
            }
        }
        let freed = before - self.entries.len();
        if freed > 0 {
            tracing::debug!(freed, loaded, "freed images that are not drawn");
        }
    }

    /// Uploads images that finished decoding. Call once per frame.
    pub fn poll(&mut self) {
        let now = Instant::now();
        self.tick(now);
        if now.duration_since(self.last_cleanup) >= CLEANUP_INTERVAL {
            self.last_cleanup = now;
            self.free_old(now);
        }
        while let Ok((url, decoded, complete)) = self.done_rx.try_recv() {
            // A first-frame preview never replaces a finished image.
            if !complete && !matches!(self.entries.get(&url), Some(Entry::Loading)) {
                continue;
            }
            let entry = match decoded {
                Some(decoded) => self.upload(&url, decoded),
                None => Entry::Failed,
            };
            self.entries.insert(url, entry);
            self.generation += 1;
        }
    }

    /// Uploads a decoded image's sheets as textures.
    fn upload(&self, url: &str, sheets: Sheets) -> Entry {
        let sizes: Vec<[usize; 2]> = sheets.pages.iter().map(ColorImage::resolution).collect();
        let pages: Vec<TextureHandle> = sheets
            .pages
            .into_iter()
            .enumerate()
            .map(|(i, pixels)| {
                self.ctx
                    .load_texture(format!("{url}#{i}"), pixels, TextureOptions::LINEAR)
            })
            .collect();
        let [w, h] = sheets.size.map(|side| side as f32);
        let frames: Vec<FrameAt> = sheets
            .frames
            .into_iter()
            .map(|(page, [x, y], delay)| {
                let [page_w, page_h] = sizes[page].map(|side| side.max(1) as f32);
                let (x, y) = (x as f32, y as f32);
                FrameAt {
                    page,
                    uv: Rect::from_min_max(
                        pos2(x / page_w, y / page_h),
                        pos2((x + w) / page_w, (y + h) / page_h),
                    ),
                    delay,
                }
            })
            .collect();
        let total = frames.iter().map(|f| f.delay).sum();
        Entry::Ready(
            LoadedImage {
                size: sheets.size,
                samples: sheets.samples,
                pages,
                frames,
                total,
                bytes: sizes.iter().map(|[w, h]| w * h * 4).sum(),
            },
            Instant::now(),
        )
    }

    /// Test support: an image at `url` with one 28x28 frame per delay,
    /// without a download.
    #[cfg(test)]
    pub fn insert_for_test(&mut self, url: &str, delays: &[Duration]) {
        let frames = delays
            .iter()
            .map(|d| (ColorImage::filled([28, 28], egui::Color32::WHITE), *d))
            .collect();
        let entry = self.upload(
            url,
            pack(
                Decoded {
                    size: [28, 28],
                    frames,
                },
                false,
            ),
        );
        self.entries.insert(url.to_owned(), entry);
        self.generation += 1;
    }

    /// Test support: a still image of `side` by `side` pixels at `url`,
    /// last drawn `ago`.
    #[cfg(test)]
    fn insert_drawn_ago(&mut self, url: &str, side: usize, ago: Duration) {
        let frame = (
            ColorImage::filled([side, side], egui::Color32::WHITE),
            Duration::ZERO,
        );
        let mut entry = self.upload(
            url,
            pack(
                Decoded {
                    size: [side as u32, side as u32],
                    frames: vec![frame],
                },
                false,
            ),
        );
        if let Entry::Ready(_, used) = &mut entry {
            *used = Instant::now().checked_sub(ago).unwrap();
        }
        self.entries.insert(url.to_owned(), entry);
    }

    /// Test support: moves the animation clock on as if `by` had passed.
    #[cfg(test)]
    pub fn advance_for_test(&mut self, by: Duration) {
        if self.playing {
            self.position += by;
        }
    }

    fn start(&self, url: String, every_frame: bool) {
        let client = self.client.clone();
        let cache = self.cache.clone();
        let decoders = self.decoders.clone();
        let done = self.done_tx.clone();
        let ctx = self.ctx.clone();
        let downloaded = self.downloaded.clone();
        self.runtime.spawn(async move {
            let started = Instant::now();
            let fetched = match builtin(&url) {
                Some(bytes) => Ok((bytes.to_vec(), Source::Disk)),
                // A moderation button's own icon (`Image::fromUrl` with a
                // `file://` URL): read from disk, not cached.
                None if url.starts_with("file:") => read_local(&url).await,
                None => cache.get(&client, &url).await,
            };
            let decoded = match fetched {
                Ok((bytes, source)) => {
                    let len = bytes.len();
                    let download_ms = started.elapsed().as_millis();
                    let from_disk = source == Source::Disk;
                    if !from_disk {
                        downloaded.0.fetch_add(1, Ordering::Relaxed);
                        downloaded.1.fetch_add(len, Ordering::Relaxed);
                    }
                    let _permit = decoders.acquire_owned().await;
                    let queued_ms = started.elapsed().as_millis() - download_ms;
                    let started = Instant::now();
                    let preview_url = url.clone();
                    let preview_done = done.clone();
                    let preview_ctx = ctx.clone();
                    let decoded = tokio::task::spawn_blocking(move || {
                        // Show the first frame of an animation while the
                        // rest decodes.
                        decode(&bytes, &mut |first| {
                            let first = pack(first, false);
                            let _ = preview_done.send((preview_url.clone(), Some(first), false));
                            preview_ctx.request_repaint();
                        })
                        .map(|decoded| (decoded.frames.len(), pack(decoded, every_frame)))
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    match decoded {
                        Ok((frames, d)) => {
                            let ms = started.elapsed().as_millis();
                            tracing::debug!(
                                %url, bytes = len, from_disk, download_ms, queued_ms,
                                decode_ms = ms, frames, "image loaded"
                            );
                            Some(d)
                        }
                        Err(err) => {
                            tracing::warn!(%url, bytes = len, %err, "image could not be decoded");
                            None
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(%url, %err, "image download failed");
                    None
                }
            };
            let _ = done.send((url, decoded, true));
            ctx.request_repaint();
        });
    }
}

/// The file a `file://` URL names.
async fn read_local(url: &str) -> Result<(Vec<u8>, Source), chatterino_providers::FetchError> {
    chatterino_session::read_local_image(url)
        .await
        .map(|bytes| (bytes, Source::Disk))
}

/// Decodes PNG, JPEG, GIF and WebP, keeping every frame of animations.
///
/// An animation that breaks partway keeps the frames before the break, and
/// one that can't be read as an animation at all falls back to its first
/// frame, so a picky file still shows something.
fn decode(bytes: &[u8], preview: &mut dyn FnMut(Decoded)) -> Result<Decoded, String> {
    if is_avif(bytes) {
        return decode_avif(bytes, preview);
    }
    let format = image::guess_format(bytes).map_err(|e| e.to_string())?;
    let animated = match format {
        ImageFormat::Gif => image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
            .map_err(|e| e.to_string())
            .map(|d| collect_frames(d.into_frames(), preview)),
        ImageFormat::WebP => image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))
            .map_err(|e| e.to_string())
            .and_then(|d| {
                if d.has_animation() {
                    Ok(collect_frames(d.into_frames(), preview))
                } else {
                    Err(String::new())
                }
            }),
        _ => Err(String::new()),
    };
    let frames = match animated {
        Ok((frames, None)) => frames,
        Ok((_, Some(err))) if err == TOO_LARGE => return Err(err),
        Ok((frames, Some(err))) if !frames.is_empty() => {
            tracing::debug!(%err, kept = frames.len(), "animation cut short");
            frames
        }
        result => {
            if let Some(err) = result.err().filter(|e| !e.is_empty()) {
                tracing::debug!(%err, "animation unreadable; using still image");
            }
            let still = image::load_from_memory_with_format(bytes, format)
                .map_err(|e| e.to_string())?
                .into_rgba8();
            if still.as_raw().len() > MAX_BYTES_RAM {
                return Err(TOO_LARGE.into());
            }
            vec![image::Frame::new(still)]
        }
    };
    if frames.is_empty() {
        return Err("no frames".into());
    }
    Ok(to_decoded(frames))
}

/// An ISO BMFF `ftyp` box naming the `avif` or `avis` brand. (`image` only
/// knows the first, and animated 7TV emotes are the second.)
fn is_avif(bytes: &[u8]) -> bool {
    bytes.get(4..8) == Some(b"ftyp")
        && bytes
            .get(8..bytes.len().min(32))
            .is_some_and(|b| b.windows(4).any(|w| w == b"avif" || w == b"avis"))
}

/// AVIF: animated sequences keep every frame (up to a RAM limit); a still,
/// or a sequence the decoder can't follow, becomes one frame.
fn decode_avif(bytes: &[u8], preview: &mut dyn FnMut(Decoded)) -> Result<Decoded, String> {
    use avif_rust::{AvifSequenceDecoder, image_from_bytes};

    let rgba_frame = |image: avif_rust::ImageBuffer, delay: Duration| {
        let buffer =
            image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.rgba)
                .ok_or_else(|| "AVIF buffer has the wrong size".to_owned())?;
        Ok::<_, String>(image::Frame::from_parts(
            buffer,
            0,
            0,
            image::Delay::from_saturating_duration(delay),
        ))
    };
    let mut frames = Vec::new();
    let mut ram = 0;
    if let Ok(mut decoder) = AvifSequenceDecoder::new(bytes) {
        while let Ok(Some(next)) = decoder.next_frame() {
            let Ok(image) = next.frame.to_rgba8() else {
                break;
            };
            ram += image.rgba.len();
            if ram > MAX_BYTES_RAM {
                return Err(TOO_LARGE.into());
            }
            let delay = Duration::from_millis(next.timing.duration_ms);
            let frame = rgba_frame(image, delay)?;
            if frames.is_empty() {
                preview(to_decoded(vec![frame.clone()]));
            }
            frames.push(frame);
        }
    }
    if frames.is_empty() {
        let image = image_from_bytes(bytes).map_err(|e| e.to_string())?;
        if image.rgba.len() > MAX_BYTES_RAM {
            return Err(TOO_LARGE.into());
        }
        frames.push(rgba_frame(image, Duration::ZERO)?);
    }
    Ok(to_decoded(frames))
}

fn to_decoded(frames: Vec<image::Frame>) -> Decoded {
    let size = frames
        .first()
        .map_or([0, 0], |f| [f.buffer().width(), f.buffer().height()]);
    let frames = frames
        .into_iter()
        .map(|frame| {
            let delay = frame_delay(frame.delay());
            let buffer = frame.into_buffer();
            let pixels = ColorImage::from_rgba_unmultiplied(
                [buffer.width() as usize, buffer.height() as usize],
                buffer.as_raw(),
            );
            (pixels, delay)
        })
        .collect();
    Decoded { size, frames }
}

const TOO_LARGE: &str = "image too large in RAM";

/// Every frame up to the first error, and that error. The first frame also
/// goes to `preview` as soon as it's decoded. An animation whose frames
/// add up to more than [`MAX_BYTES_RAM`] is an error with no frames.
fn collect_frames(
    frames: image::Frames<'_>,
    preview: &mut dyn FnMut(Decoded),
) -> (Vec<image::Frame>, Option<String>) {
    let mut out = Vec::new();
    let mut bytes = 0;
    for frame in frames {
        match frame {
            Ok(frame) => {
                bytes += frame.buffer().as_raw().len();
                if bytes > MAX_BYTES_RAM {
                    return (Vec::new(), Some(TOO_LARGE.into()));
                }
                if out.is_empty() {
                    preview(to_decoded(vec![frame.clone()]));
                }
                out.push(frame);
            }
            Err(err) => return (out, Some(err.to_string())),
        }
    }
    (out, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, RgbaImage};

    fn solid(size: [usize; 2], shade: u8) -> (ColorImage, Duration) {
        (
            ColorImage::filled(size, egui::Color32::from_gray(shade)),
            Duration::from_millis(40),
        )
    }

    #[test]
    fn a_still_keeps_its_own_texture() {
        let sheets = pack(
            Decoded {
                size: [4, 3],
                frames: vec![solid([4, 3], 7)],
            },
            false,
        );
        assert_eq!(sheets.pages.len(), 1);
        assert_eq!(sheets.pages[0].resolution(), [4, 3]);
        assert_eq!(sheets.frames[0].0, 0);
        assert_eq!(sheets.frames[0].1, [0, 0]);
    }

    #[test]
    fn an_animation_shares_one_sheet_with_borders_of_its_own_color() {
        let frames: Vec<_> = (0..7).map(|i| solid([4, 3], 10 * (i + 1))).collect();
        let sheets = pack(
            Decoded {
                size: [4, 3],
                frames,
            },
            false,
        );
        assert_eq!(sheets.pages.len(), 1, "seven frames, one texture");
        let page = &sheets.pages[0];
        let [page_w, page_h] = page.resolution();
        assert_eq!(sheets.frames.len(), 7);
        for (i, (index, [x, y], delay)) in sheets.frames.iter().enumerate() {
            assert_eq!(*index, 0);
            assert_eq!(*delay, Duration::from_millis(40));
            let color = egui::Color32::from_gray(10 * (i as u8 + 1));
            // The frame and the one-pixel border around it.
            for py in y - 1..y + 3 + 1 {
                for px in x - 1..x + 4 + 1 {
                    assert!(px < page_w && py < page_h);
                    assert_eq!(page.pixels()[py * page_w + px], color, "frame {i}");
                }
            }
        }
    }

    #[test]
    fn frames_that_do_not_fit_one_sheet_go_on_more() {
        // 202 px cells: ten columns by ten rows fit in 2048.
        let frames: Vec<_> = (0..230).map(|i| solid([200, 200], i as u8)).collect();
        let sheets = pack(
            Decoded {
                size: [200, 200],
                frames,
            },
            false,
        );
        assert_eq!(sheets.pages.len(), 3);
        for page in &sheets.pages {
            let [w, h] = page.resolution();
            assert!(w <= MAX_SHEET_SIDE && h <= MAX_SHEET_SIDE);
        }
        assert_eq!(sheets.frames[229].0, 2);
        let (page, [x, y], _) = sheets.frames[101];
        let [w, _] = sheets.pages[page].resolution();
        assert_eq!(
            sheets.pages[page].pixels()[y * w + x],
            egui::Color32::from_gray(101)
        );
    }

    #[test]
    fn frees_old_images_and_the_least_recent_ones_over_the_budget() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut store = ImageStore::new(
            runtime.handle().clone(),
            chatterino_providers::http_client(),
            egui::Context::default(),
            DiskCache::new(std::env::temp_dir().join("rusterino-budget-test"), None),
        );
        let secs = Duration::from_secs;
        // 2048 x 2048 is 16 MB, 1448 x 1448 is 8 MB: the 32 MB budget
        // holds the two 16 MB ones on screen and one 8 MB one.
        store.insert_drawn_ago("expired", 8, IMAGE_LIFETIME + secs(1));
        store.insert_drawn_ago("on screen", 2048, secs(0));
        store.insert_drawn_ago("just drawn", 1448, secs(5));
        for (name, ago) in [("a", 20), ("b", 30), ("c", 40), ("d", 50), ("e", 60)] {
            store.insert_drawn_ago(name, 1448, secs(ago));
        }
        store.free_old(Instant::now());
        let mut left: Vec<&str> = store.entries.keys().map(String::as_str).collect();
        left.sort_unstable();
        // The oldest go; what was drawn in the last seconds never does.
        assert_eq!(left, ["a", "just drawn", "on screen"]);
        assert_eq!(
            store.stats().texture_bytes,
            2048 * 2048 * 4 + 2 * 1448 * 1448 * 4
        );
    }

    #[test]
    fn each_frame_draws_its_own_part_of_the_sheet() {
        let ctx = egui::Context::default();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let mut store = ImageStore::new(
            runtime.handle().clone(),
            chatterino_providers::http_client(),
            ctx,
            DiskCache::new(std::env::temp_dir().join("rusterino-sheet-test"), None),
        );
        let delay = Duration::from_millis(40);
        store.insert_for_test("a", &[delay, delay, delay]);
        let image = store.get("a").unwrap();
        let first = image.frame_at(Duration::ZERO);
        let second = image.frame_at(delay);
        assert_eq!(first.texture, second.texture, "one texture for all frames");
        assert_ne!(first.uv, second.uv);
        for frame in [first, second] {
            assert!(frame.uv.min.x >= 0.0 && frame.uv.max.x <= 1.0);
            assert!(frame.uv.min.y >= 0.0 && frame.uv.max.y <= 1.0);
            assert!(frame.uv.width() > 0.0 && frame.uv.height() > 0.0);
        }
    }

    #[test]
    fn decodes_png() {
        let mut png = Vec::new();
        RgbaImage::new(4, 3)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let decoded = decode(&png, &mut |_| {}).unwrap();
        assert_eq!(decoded.size, [4, 3]);
        assert_eq!(decoded.frames.len(), 1);
    }

    fn three_frame_gif() -> Vec<u8> {
        let mut gif = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut gif);
            for _ in 0..3 {
                let frame = Frame::new(RgbaImage::from_pixel(8, 8, image::Rgba([9, 9, 9, 255])));
                encoder.encode_frame(frame).unwrap();
            }
        }
        gif
    }

    #[test]
    fn keeps_frames_before_a_broken_one() {
        let mut gif = three_frame_gif();
        // Cut into the last frame's data.
        gif.truncate(gif.len() - 6);
        let decoded = decode(&gif, &mut |_| {}).unwrap();
        assert!((1..3).contains(&decoded.frames.len()));
    }

    #[test]
    fn decodes_every_gif_frame() {
        let mut gif = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut gif);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for ms in [100, 50] {
                let frame = Frame::from_parts(
                    RgbaImage::new(2, 2),
                    0,
                    0,
                    Delay::from_numer_denom_ms(ms, 1),
                );
                encoder.encode_frame(frame).unwrap();
            }
        }
        let mut previews = Vec::new();
        let decoded = decode(&gif, &mut |p| previews.push(p.frames.len())).unwrap();
        assert_eq!(previews, [1], "the first frame is previewed once");
        assert_eq!(decoded.frames.len(), 2);
        assert_eq!(decoded.frames[0].1, Duration::from_millis(100));
        assert_eq!(decoded.frames[1].1, Duration::from_millis(50));
    }

    #[test]
    fn frame_position_loops_and_reports_the_next_change() {
        let ms = Duration::from_millis;
        let delays = [ms(100), ms(50), ms(20)];
        let at = |t| frame_position(delays.into_iter(), ms(170), ms(t));
        assert_eq!(at(0), (0, ms(100)));
        assert_eq!(at(99), (0, ms(1)));
        assert_eq!(at(100), (1, ms(50)));
        assert_eq!(at(160), (2, ms(10)));
        assert_eq!(at(170), (0, ms(100)));
        assert_eq!(at(170 * 1000 + 120), (1, ms(30)));
    }

    #[test]
    fn frame_delays_follow_browsers() {
        let ms = |n| frame_delay(Delay::from_numer_denom_ms(n, 1));
        assert_eq!(ms(0), Duration::from_millis(100));
        assert_eq!(ms(10), Duration::from_millis(100));
        assert_eq!(ms(15), Duration::from_millis(20));
        assert_eq!(ms(40), Duration::from_millis(40));
    }

    #[test]
    fn rejects_images_too_large_for_ram() {
        // 30 frames of 512x512 RGBA = 30 MiB, over the 20 MiB limit.
        let mut gif = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut gif);
            for _ in 0..30 {
                encoder
                    .encode_frame(Frame::new(RgbaImage::new(512, 512)))
                    .unwrap();
            }
        }
        assert_eq!(decode(&gif, &mut |_| {}).err().as_deref(), Some(TOO_LARGE));
    }

    #[test]
    fn decodes_an_animated_avif() {
        let bytes = include_bytes!("../testdata/animated.avif");
        let mut previews = 0;
        let decoded = decode(bytes, &mut |_| previews += 1).unwrap();
        assert_eq!(decoded.size, [64, 64]);
        assert_eq!(decoded.frames.len(), 60);
        assert_eq!(previews, 1);
        assert!(
            decoded
                .frames
                .iter()
                .all(|(_, d)| *d >= Duration::from_millis(20))
        );
    }

    #[test]
    fn decodes_a_still_avif() {
        let decoded = decode(include_bytes!("../testdata/still.avif"), &mut |_| {}).unwrap();
        assert_eq!(decoded.size, [64, 64]);
        assert_eq!(decoded.frames.len(), 1);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(b"not an image", &mut |_| {}).is_err());
    }
}
