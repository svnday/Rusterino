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
/// `Image::maxBytesRam`: images whose frames take more memory than this
/// are not shown. GPUI decodes all frames at once.
const MAX_BYTES_RAM: u64 = 20 * 1024 * 1024;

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
                    match loaded {
                        Ok(loaded) => Some(loaded),
                        Err(why) => {
                            tracing::warn!(%url, "{why}");
                            None
                        }
                    }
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
/// rest when it first draws the image. Or says why it can't be shown.
pub(crate) fn load(bytes: Vec<u8>) -> Result<Loaded, &'static str> {
    const UNKNOWN: &str = "image is in a format the GPUI renderer can't show";
    let reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|_| UNKNOWN)?;
    let format = match reader.format() {
        Some(image::ImageFormat::Png) => gpui::ImageFormat::Png,
        Some(image::ImageFormat::Jpeg) => gpui::ImageFormat::Jpeg,
        Some(image::ImageFormat::WebP) => gpui::ImageFormat::Webp,
        Some(image::ImageFormat::Gif) => gpui::ImageFormat::Gif,
        _ => return Err(UNKNOWN),
    };
    let (width, height) = reader.into_dimensions().map_err(|_| UNKNOWN)?;
    let frame = u64::from(width) * u64::from(height) * 4;
    if frame == 0 {
        return Err("image is empty");
    }
    let most = MAX_BYTES_RAM / frame;
    if frame_count(&bytes, format, most + 1) > most {
        return Err("image takes too much memory");
    }
    Ok(Loaded {
        image: Arc::new(gpui::Image::from_bytes(format, bytes)),
        size: [width as f32, height as f32],
    })
}

/// How many frames an image has, without decoding them. Stops counting at
/// `enough`.
fn frame_count(bytes: &[u8], format: gpui::ImageFormat, enough: u64) -> u64 {
    let frames = match format {
        gpui::ImageFormat::Gif => {
            let mut options = gif::DecodeOptions::new();
            options.skip_frame_decoding(true);
            options.read_info(Cursor::new(bytes)).map_or(1, |mut gif| {
                let mut frames = 0;
                while frames < enough && matches!(gif.next_frame_info(), Ok(Some(_))) {
                    frames += 1;
                }
                frames
            })
        }
        gpui::ImageFormat::Webp => image_webp::WebPDecoder::new(Cursor::new(bytes))
            .map_or(1, |webp| u64::from(webp.num_frames())),
        _ => 1,
    };
    frames.max(1)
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
        assert!(load(b"not an image".to_vec()).is_err());
    }

    /// A GIF of `frames` frames that say their size is `side` x `side` and
    /// hold a single pixel, so the file is small.
    fn gif(side: u16, frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut gif = gif::Encoder::new(&mut bytes, side, side, &[0, 0, 0, 255, 255, 255]).unwrap();
        for _ in 0..frames {
            let pixel = gif::Frame::from_indexed_pixels(1, 1, vec![1], None);
            gif.write_frame(&pixel).unwrap();
        }
        drop(gif);
        bytes
    }

    /// An animated WebP of `frames` frames that say their size is `side` x
    /// `side`.
    fn webp(side: u32, frames: usize) -> Vec<u8> {
        let chunk = |name: &[u8; 4], data: &[u8]| {
            let mut out = name.to_vec();
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(data);
            out.resize(out.len().next_multiple_of(2), 0);
            out
        };
        let u24 = |n: u32| n.to_le_bytes()[..3].to_vec();
        let mut pixel = Vec::new();
        image_webp::WebPEncoder::new(&mut pixel)
            .encode(&[0; 4], 1, 1, image_webp::ColorType::Rgba8)
            .unwrap();
        // Behind `RIFF`, the size and `WEBP`: the one `VP8L` chunk.
        let pixel = &pixel[12..];
        let mut data = b"WEBP".to_vec();
        let flags = vec![0b10, 0, 0, 0];
        data.extend(chunk(
            b"VP8X",
            &[flags, u24(side - 1), u24(side - 1)].concat(),
        ));
        data.extend(chunk(b"ANIM", &[0; 6]));
        let head = [u24(0), u24(0), u24(0), u24(0), u24(100), vec![0]].concat();
        for _ in 0..frames {
            data.extend(chunk(b"ANMF", &[&head, pixel].concat()));
        }
        chunk(b"RIFF", &data)
    }

    #[test]
    fn refuses_animations_that_take_too_much_memory() {
        let files: [fn(u16, usize) -> Vec<u8>; 2] = [gif, |side, n| webp(side.into(), n)];
        for file in files {
            // 6 GB in 700 frames.
            let bytes = file(1500, 700);
            assert!(bytes.len() < 100_000, "{}", bytes.len());
            assert!(load(bytes).is_err());
            // 100 x 100 x 4 bytes: 524 frames fit in 20 MB.
            assert_eq!(load(file(100, 524)).unwrap().size, [100.0, 100.0]);
            assert!(load(file(100, 525)).is_err());
            // One frame can be too much, too.
            assert!(load(file(2289, 1)).is_ok());
            assert!(load(file(2290, 1)).is_err());
        }
    }
}
