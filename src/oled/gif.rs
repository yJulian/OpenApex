//! GIF decoding and the per-frame conversion cache.

use std::fs::File;
use std::io::{BufRead, BufReader, Seek};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, GrayImage, ImageDecoder, Luma, RgbaImage, imageops};

use super::convert::{ConvertOptions, convert};
use super::framebuffer::FrameBuffer;

/// Upper bound for a decoded animation, to keep memory use predictable.
const MAX_FRAMES: usize = 3000;
/// Largest accepted canvas side.
const MAX_SIDE: u32 = 4096;
/// Frames are kept at no more than this size; the display is only 128x40.
const KEEP_SIDE: u32 = 384;
/// Delays below this are almost always "unset"; browsers substitute 100 ms as well.
const MIN_DELAY: Duration = Duration::from_millis(20);
const FALLBACK_DELAY: Duration = Duration::from_millis(100);

/// One decoded frame.
pub struct GifFrame {
    pub image: GrayImage,
    pub delay: Duration,
}

/// A decoded animation.
pub struct GifClip {
    pub name: String,
    /// Original canvas size.
    pub size: (u32, u32),
    pub frames: Vec<GifFrame>,
}

impl GifClip {
    /// Decodes a file. Slow for large files: call it off the UI thread.
    pub fn load(path: &Path) -> Result<Self> {
        let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::decode(BufReader::new(file), name)
    }

    /// Decodes from any reader.
    pub fn decode(reader: impl BufRead + Seek, name: String) -> Result<Self> {
        let decoder = GifDecoder::new(reader).context("not a readable GIF")?;
        let size = decoder.dimensions();
        ensure!(
            size.0 <= MAX_SIDE && size.1 <= MAX_SIDE,
            "GIF is too large ({}x{}, limit {MAX_SIDE}x{MAX_SIDE})",
            size.0,
            size.1
        );
        let mut frames = Vec::new();
        for frame in decoder.into_frames() {
            let frame = frame.context("damaged GIF frame")?;
            ensure!(
                frames.len() < MAX_FRAMES,
                "GIF has more than {MAX_FRAMES} frames"
            );
            let delay = Duration::from(frame.delay());
            frames.push(GifFrame {
                image: shrink(luma_over_black(&frame.into_buffer())),
                delay: if delay < MIN_DELAY {
                    FALLBACK_DELAY
                } else {
                    delay
                },
            });
        }
        ensure!(!frames.is_empty(), "GIF contains no frames");
        Ok(Self { name, size, frames })
    }

    /// Frame delays in playback order.
    pub fn delays(&self) -> Vec<Duration> {
        self.frames.iter().map(|frame| frame.delay).collect()
    }
}

/// Converts to grey, compositing transparency over black (an unlit display).
fn luma_over_black(image: &RgbaImage) -> GrayImage {
    GrayImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0.map(u32::from);
        let luma = (r * 2126 + g * 7152 + b * 722) / 10_000;
        Luma([(luma * a / 255) as u8])
    })
}

fn shrink(image: GrayImage) -> GrayImage {
    let longest = image.width().max(image.height());
    if longest <= KEEP_SIDE {
        return image;
    }
    let side = |length: u32| (length * KEEP_SIDE / longest).max(1);
    imageops::thumbnail(&image, side(image.width()), side(image.height()))
}

/// A clip together with lazily converted display frames.
pub struct ConvertedClip {
    clip: GifClip,
    options: ConvertOptions,
    cache: Vec<Option<FrameBuffer>>,
}

impl ConvertedClip {
    pub fn new(clip: GifClip, options: ConvertOptions) -> Self {
        let cache = vec![None; clip.frames.len()];
        Self {
            clip,
            options,
            cache,
        }
    }

    /// Changes the conversion settings and drops stale frames.
    pub fn set_options(&mut self, options: ConvertOptions) {
        if options != self.options {
            self.options = options;
            self.cache.fill(None);
        }
    }

    /// The display image of a frame.
    pub fn frame(&mut self, index: usize) -> &FrameBuffer {
        let index = index.min(self.cache.len() - 1);
        self.cache[index]
            .get_or_insert_with(|| convert(&self.clip.frames[index].image, &self.options))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba};
    use std::io::Cursor;

    fn sample_gif() -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            for (color, ms) in [([255, 255, 255, 255], 50), ([0, 0, 0, 255], 0)] {
                let image = RgbaImage::from_pixel(64, 20, Rgba(color));
                let delay = Delay::from_numer_denom_ms(ms, 1);
                encoder
                    .encode_frame(Frame::from_parts(image, 0, 0, delay))
                    .unwrap();
            }
        }
        bytes
    }

    #[test]
    fn decodes_frames_and_delays() {
        let clip = GifClip::decode(Cursor::new(sample_gif()), "a.gif".into()).unwrap();
        assert_eq!(clip.size, (64, 20));
        assert_eq!(clip.delays(), [Duration::from_millis(50), FALLBACK_DELAY]);

        let mut converted = ConvertedClip::new(clip, ConvertOptions::default());
        assert_eq!(converted.frame(0).lit_pixels(), 5120);
        assert_eq!(converted.frame(1).lit_pixels(), 0);
        converted.set_options(ConvertOptions {
            invert: true,
            ..Default::default()
        });
        assert_eq!(converted.frame(0).lit_pixels(), 0);
    }

    #[test]
    fn rejects_garbage() {
        assert!(GifClip::decode(Cursor::new(b"nope".to_vec()), String::new()).is_err());
        assert!(GifClip::load(Path::new("does-not-exist.gif")).is_err());
    }

    #[test]
    fn transparency_is_dark() {
        let image = RgbaImage::from_pixel(1, 1, Rgba([255, 255, 255, 0]));
        assert_eq!(luma_over_black(&image).get_pixel(0, 0).0, [0]);
    }
}
