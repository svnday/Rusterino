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
    /// The image, and the tick it was last drawn in.
    Ready(Loaded, u64),
    Failed(Instant),
}

/// How long a failed image waits before it is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// More images than this, and the ones not drawn for longest go.
const MAX_IMAGES: usize = 1500;
/// How many are kept then.
const KEPT_IMAGES: usize = 1000;

pub struct Images {
    runtime: Handle,
    client: reqwest::Client,
    cache: Arc<DiskCache>,
    repaint: Repaint,
    entries: HashMap<String, Entry>,
    /// A few colors of every frame of image paints, read once.
    samples: HashMap<String, Option<Arc<PaintSamples>>>,
    /// Counts calls to `poll`.
    tick: u64,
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
            tick: 0,
            done_tx,
            done_rx,
        }
    }

    /// How many images are ready, loading and failed, and the encoded
    /// bytes of the ready ones (GPUI decodes them itself), for the
    /// performance log.
    pub fn stats(&self) -> [usize; 4] {
        let mut out = [0; 4];
        for entry in self.entries.values() {
            match entry {
                Entry::Ready(loaded, _) => {
                    out[0] += 1;
                    out[3] += loaded.image.bytes.len();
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
                *used = self.tick;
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
    /// been drawn for a long time. `true` when any image changed.
    pub fn poll(&mut self, cx: &mut gpui::App) -> bool {
        self.tick += 1;
        let mut changed = false;
        while let Ok((url, loaded)) = self.done_rx.try_recv() {
            let entry = match loaded {
                Some(loaded) => Entry::Ready(loaded, self.tick),
                None => Entry::Failed(Instant::now()),
            };
            self.entries.insert(url, entry);
            changed = true;
        }
        if self.entries.len() > MAX_IMAGES {
            for image in evict(&mut self.entries, self.tick, KEPT_IMAGES) {
                // GPUI keeps the decoded frames until told otherwise.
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

/// Removes the images drawn longest ago until `keep` entries are left,
/// sparing what was drawn in the last few ticks. An image that is asked
/// for again loads again, from the disk cache.
fn evict(entries: &mut HashMap<String, Entry>, tick: u64, keep: usize) -> Vec<Arc<gpui::Image>> {
    let mut old: Vec<(u64, String)> = entries
        .iter()
        .filter_map(|(url, entry)| match entry {
            Entry::Ready(_, used) if used + 2 < tick => Some((*used, url.clone())),
            _ => None,
        })
        .collect();
    old.sort_unstable();
    let excess = entries.len().saturating_sub(keep);
    old.into_iter()
        .take(excess)
        .filter_map(|(_, url)| match entries.remove(&url) {
            Some(Entry::Ready(loaded, _)) => Some(loaded.image),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_the_images_drawn_longest_ago() {
        let image = || Loaded {
            image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, Vec::new())),
            size: [1.0, 1.0],
        };
        let mut entries = HashMap::new();
        for used in 1..=6_u64 {
            entries.insert(format!("ready{used}"), Entry::Ready(image(), used));
        }
        entries.insert("loading".to_owned(), Entry::Loading);
        // At tick 7, the images of ticks 5 and 6 were just drawn.
        let removed = evict(&mut entries, 7, 4);
        assert_eq!(removed.len(), 3);
        let mut left: Vec<&str> = entries.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["loading", "ready4", "ready5", "ready6"]);
        // Nothing old enough: everything stays.
        assert!(evict(&mut entries, 7, 0).len() == 1);
        assert_eq!(entries.len(), 3);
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
