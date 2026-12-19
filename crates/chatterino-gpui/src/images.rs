//! Emote and badge images: downloaded through the shared disk cache on
//! the Tokio runtime, then handed to GPUI, which decodes and animates
//! them.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use chatterino_providers::cache::DiskCache;
use chatterino_providers::paints::Samples;
use chatterino_session::Repaint;
use tokio::runtime::Handle;

/// An image GPUI can draw, and its size in pixels.
#[derive(Clone)]
pub struct Loaded {
    pub image: Arc<gpui::Image>,
    pub size: [f32; 2],
}

/// What [`Images::get`] knows about an image.
pub enum Lookup {
    Ready(Loaded),
    Loading,
    /// It could not be downloaded or shown; tried again later.
    Failed,
}

enum Entry {
    Loading,
    /// The image, and when it was last drawn.
    Ready(Loaded, Instant),
    Failed(Instant),
}

/// How long a failed image waits before it is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// The egui renderer's image budget (its images.rs), the same here:
/// how often images that aren't needed are freed...
const CLEANUP_INTERVAL: Duration = Duration::from_secs(15);
/// ...how long an image that isn't drawn stays loaded...
const IMAGE_LIFETIME: Duration = Duration::from_secs(2 * 60);
/// ...how many bytes of decoded pixels stay loaded; over this, the
/// images drawn longest ago go first, whatever their age...
const PIXEL_BUDGET: usize = 32 * 1024 * 1024;
/// ...except those drawn this recently, which are on screen or about to
/// be again: freeing them would only load them straight back.
const BUDGET_GRACE: Duration = Duration::from_secs(10);

thread_local! {
    /// The decoded size (all frames) of each image GPUI has decoded, by
    /// its id. GPUI decodes when it first draws an image, so this is
    /// filled in by [`note_decoded`] as images are drawn.
    static DECODED: std::cell::RefCell<HashMap<u64, usize>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Records the decoded size of `image` the first time it is drawn.
pub(crate) fn note_decoded(image: &gpui::Image, decoded: &gpui::RenderImage) {
    DECODED.with(|sizes| {
        sizes.borrow_mut().entry(image.id()).or_insert_with(|| {
            (0..decoded.frame_count())
                .map(|frame| decoded.as_bytes(frame).map_or(0, <[u8]>::len))
                .sum()
        });
    });
}

fn decoded_bytes(image: &gpui::Image) -> usize {
    DECODED.with(|sizes| sizes.borrow().get(&image.id()).copied().unwrap_or(0))
}

pub struct Images {
    runtime: Handle,
    client: reqwest::Client,
    cache: Arc<DiskCache>,
    repaint: Repaint,
    entries: HashMap<String, Entry>,
    /// A few colors of every frame of image paints, read once.
    samples: HashMap<String, Option<Arc<PaintSamples>>>,
    last_cleanup: Instant,
    done_tx: Sender<(String, Option<Loaded>)>,
    done_rx: Receiver<(String, Option<Loaded>)>,
}

impl Images {
    pub fn new(
        runtime: Handle,
        client: reqwest::Client,
        cache: DiskCache,
        repaint: Repaint,
    ) -> Self {
        let (done_tx, done_rx) = channel();
        Self {
            runtime,
            client,
            cache: Arc::new(cache),
            repaint,
            entries: HashMap::new(),
            samples: HashMap::new(),
            last_cleanup: Instant::now(),
            done_tx,
            done_rx,
        }
    }

    /// How many images are ready, loading and failed, and the decoded
    /// bytes of the ready ones, for the performance log.
    pub fn stats(&self) -> [usize; 4] {
        let mut out = [0; 4];
        for entry in self.entries.values() {
            match entry {
                Entry::Ready(loaded, _) => {
                    out[0] += 1;
                    out[3] += decoded_bytes(&loaded.image);
                }
                Entry::Loading => out[1] += 1,
                Entry::Failed(_) => out[2] += 1,
            }
        }
        out
    }

    /// Whether the image at `url` failed to load recently.
    pub fn failed(&self, url: &str) -> bool {
        matches!(self.entries.get(url), Some(Entry::Failed(at)) if at.elapsed() < RETRY_AFTER)
    }

    /// The image at `url`; asking starts the download.
    pub fn get(&mut self, url: &str) -> Lookup {
        match self.entries.get_mut(url) {
            Some(Entry::Ready(loaded, used)) => {
                *used = Instant::now();
                Lookup::Ready(loaded.clone())
            }
            Some(Entry::Loading) => Lookup::Loading,
            Some(Entry::Failed(at)) if at.elapsed() < RETRY_AFTER => Lookup::Failed,
            Some(Entry::Failed(_)) | None => {
                self.entries.insert(url.to_owned(), Entry::Loading);
                self.start(url.to_owned());
                Lookup::Loading
            }
        }
    }

    /// A few colors of each frame of the image at `url`, for a 7TV
    /// image paint (GPUI can't clip an image to the letters of a name).
    /// `None` while it loads or if it can't be read.
    pub fn samples(&mut self, url: &str) -> Option<Arc<PaintSamples>> {
        let Lookup::Ready(loaded) = self.get(url) else {
            return None;
        };
        self.samples
            .entry(url.to_owned())
            .or_insert_with(|| PaintSamples::read(&loaded.image.bytes).map(Arc::new))
            .clone()
    }

    /// Takes in finished downloads and lets go of images that haven't
    /// been drawn for a while ([`free_old`]). `true` when any image
    /// changed.
    pub fn poll(&mut self, cx: &mut gpui::App) -> bool {
        let now = Instant::now();
        let mut changed = false;
        while let Ok((url, loaded)) = self.done_rx.try_recv() {
            let entry = match loaded {
                Some(loaded) => Entry::Ready(loaded, now),
                None => Entry::Failed(now),
            };
            self.entries.insert(url, entry);
            changed = true;
        }
        if now.duration_since(self.last_cleanup) >= CLEANUP_INTERVAL {
            self.last_cleanup = now;
            let freed = free_old(&mut self.entries, now, decoded_bytes);
            if !freed.is_empty() {
                tracing::debug!(freed = freed.len(), "freed images that are not drawn");
            }
            for image in freed {
                DECODED.with(|sizes| sizes.borrow_mut().remove(&image.id()));
                // GPUI keeps the decoded frames until told otherwise;
                // the windows' atlases let go of them once they're gone.
                image.remove_asset(cx);
            }
            let entries = &self.entries;
            self.samples.retain(|url, _| entries.contains_key(url));
        }
        changed
    }

    fn start(&self, url: String) {
        let client = self.client.clone();
        let cache = self.cache.clone();
        let done = self.done_tx.clone();
        let repaint = self.repaint.clone();
        self.runtime.spawn(async move {
            // A moderation button's own icon is a file on disk.
            let fetched = if url.starts_with("file:") {
                chatterino_session::read_local_image(&url).await
            } else {
                cache.get(&client, &url).await.map(|(bytes, _)| bytes)
            };
            let loaded = match fetched {
                Ok(bytes) => {
                    let loaded = load(bytes);
                    if loaded.is_none() {
                        tracing::warn!(%url, "image is in a format the GPUI renderer can't show");
                    }
                    loaded
                }
                Err(err) => {
                    tracing::warn!(%url, %err, "image download failed");
                    None
                }
            };
            let _ = done.send((url, loaded));
            repaint.request_repaint();
        });
    }
}

/// The colors of an image paint, frame by frame (`UrlPaint` draws the
/// image's current frame, so animated paints move).
pub struct PaintSamples {
    frames: Vec<Samples>,
    delays: Vec<Duration>,
}

/// The most frames of a paint that are sampled.
const MAX_PAINT_FRAMES: usize = 1000;

impl PaintSamples {
    fn read(bytes: &[u8]) -> Option<Self> {
        use image::AnimationDecoder;
        let sample = |frame: &image::RgbaImage| {
            let (w, h) = frame.dimensions();
            let raw = frame.as_raw();
            Samples::from_pixels(w as usize, h as usize, |i| {
                [raw[i * 4], raw[i * 4 + 1], raw[i * 4 + 2], raw[i * 4 + 3]]
            })
        };
        let frames = match image::guess_format(bytes).ok()? {
            image::ImageFormat::WebP => {
                let decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
                decoder
                    .has_animation()
                    .then(|| decoder.into_frames().take(MAX_PAINT_FRAMES).collect())
            }
            image::ImageFormat::Gif => {
                let decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
                Some(decoder.into_frames().take(MAX_PAINT_FRAMES).collect())
            }
            _ => None,
        };
        let frames: Option<Vec<image::Frame>> =
            frames.and_then(|f: Vec<image::ImageResult<image::Frame>>| {
                f.into_iter().collect::<image::ImageResult<Vec<_>>>().ok()
            });
        match frames {
            Some(frames) if frames.len() > 1 => Some(Self {
                delays: frames
                    .iter()
                    .map(|f| crate::animation::frame_delay(f.delay()))
                    .collect(),
                frames: frames.iter().map(|f| sample(f.buffer())).collect(),
            }),
            _ => {
                let still = image::load_from_memory(bytes).ok()?.to_rgba8();
                Some(Self {
                    frames: vec![sample(&still)],
                    delays: Vec::new(),
                })
            }
        }
    }

    /// The colors of the frame to draw in `window` now.
    pub fn now(&self, window: &gpui::Window, cx: &mut gpui::App) -> &Samples {
        let index = crate::animation::frame_now(&self.delays, window, cx);
        &self.frames[index.min(self.frames.len() - 1)]
    }
}

/// Reads the format and size from the file's header; GPUI decodes the
/// rest when it first draws the image.
pub(crate) fn load(bytes: Vec<u8>) -> Option<Loaded> {
    let reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let format = match reader.format()? {
        image::ImageFormat::Png => gpui::ImageFormat::Png,
        image::ImageFormat::Jpeg => gpui::ImageFormat::Jpeg,
        image::ImageFormat::WebP => gpui::ImageFormat::Webp,
        image::ImageFormat::Gif => gpui::ImageFormat::Gif,
        _ => return None,
    };
    let (width, height) = reader.into_dimensions().ok()?;
    Some(Loaded {
        image: Arc::new(gpui::Image::from_bytes(format, bytes)),
        size: [width as f32, height as f32],
    })
}

/// `ImageExpirationPool::freeOld`, as egui does it: forgets images that
/// haven't been drawn for [`IMAGE_LIFETIME`], and, while more than
/// [`PIXEL_BUDGET`] of decoded pixels is loaded, the ones drawn longest
/// ago, sparing those drawn in the last [`BUDGET_GRACE`]. An image that
/// is asked for again loads again, from the disk cache. Returns the
/// images let go of.
fn free_old(
    entries: &mut HashMap<String, Entry>,
    now: Instant,
    bytes: impl Fn(&gpui::Image) -> usize,
) -> Vec<Arc<gpui::Image>> {
    let mut freed = Vec::new();
    entries.retain(|_, entry| match entry {
        Entry::Ready(loaded, used) if now.duration_since(*used) > IMAGE_LIFETIME => {
            freed.push(loaded.image.clone());
            false
        }
        _ => true,
    });
    let mut loaded: usize = entries
        .values()
        .map(|entry| match entry {
            Entry::Ready(image, _) => bytes(&image.image),
            _ => 0,
        })
        .sum();
    if loaded > PIXEL_BUDGET {
        let mut idle: Vec<(Instant, String, usize)> = entries
            .iter()
            .filter_map(|(url, entry)| match entry {
                Entry::Ready(image, used) if now.duration_since(*used) > BUDGET_GRACE => {
                    Some((*used, url.clone(), bytes(&image.image)))
                }
                _ => None,
            })
            .collect();
        idle.sort();
        for (_, url, size) in idle {
            if loaded <= PIXEL_BUDGET {
                break;
            }
            if let Some(Entry::Ready(image, _)) = entries.remove(&url) {
                freed.push(image.image);
            }
            loaded -= size;
        }
    }
    freed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frees_old_images_and_the_least_recent_ones_over_the_budget() {
        // Each image's bytes are its "size" here, told apart by content.
        let image = |n: u8| Loaded {
            image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![n])),
            size: [1.0, 1.0],
        };
        let mb = 1024 * 1024;
        let sizes = [
            (1_u8, 16 * mb),
            (2, 16 * mb),
            (3, 8 * mb),
            (4, 8 * mb),
            (5, 8 * mb),
        ];
        let bytes = |image: &gpui::Image| {
            sizes
                .iter()
                .find(|(n, _)| image.bytes() == [*n])
                .map_or(0, |(_, size)| *size)
        };
        let now = Instant::now();
        let ago = |s: u64| now - Duration::from_secs(s);
        let mut entries = HashMap::new();
        entries.insert("expired".to_owned(), Entry::Ready(image(5), ago(121)));
        entries.insert("on screen a".to_owned(), Entry::Ready(image(1), ago(1)));
        entries.insert("on screen b".to_owned(), Entry::Ready(image(2), ago(2)));
        entries.insert("just drawn".to_owned(), Entry::Ready(image(3), ago(5)));
        entries.insert("a while ago".to_owned(), Entry::Ready(image(4), ago(30)));
        entries.insert("loading".to_owned(), Entry::Loading);
        let freed = free_old(&mut entries, now, bytes);
        assert_eq!(freed.len(), 2);
        let mut left: Vec<&str> = entries.keys().map(String::as_str).collect();
        left.sort_unstable();
        // 40 MB is over the 32 MB budget: the one drawn 30 s ago goes,
        // what was drawn in the last 10 s stays.
        assert_eq!(
            left,
            ["just drawn", "loading", "on screen a", "on screen b"]
        );
    }

    #[test]
    fn reads_format_and_size_from_the_header() {
        let mut png = Vec::new();
        image::RgbaImage::new(28, 14)
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let loaded = load(png).unwrap();
        assert_eq!(loaded.size, [28.0, 14.0]);
        assert_eq!(loaded.image.format(), gpui::ImageFormat::Png);
    }

    #[test]
    fn rejects_what_gpui_cannot_decode() {
        assert!(load(b"not an image".to_vec()).is_none());
    }
}
