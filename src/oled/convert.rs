//! Scaling and one-bit conversion.

use image::GrayImage;
use image::imageops::{self, FilterType};
use serde::{Deserialize, Serialize};

use super::framebuffer::{FrameBuffer, HEIGHT, WIDTH};

/// How a source image is mapped to the 128x40 display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// Fill the display, cutting off what does not fit.
    Crop,
    /// Show the whole image with black bars.
    #[default]
    Fit,
    /// Ignore the aspect ratio.
    Stretch,
}

/// How grey values become on/off pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonoMode {
    /// Pixels at or above the threshold are lit.
    Threshold,
    /// Floyd-Steinberg error diffusion around the threshold.
    #[default]
    FloydSteinberg,
}

/// All settings that influence conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConvertOptions {
    pub scale: ScaleMode,
    pub mono: MonoMode,
    pub threshold: u8,
    pub invert: bool,
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            scale: ScaleMode::default(),
            mono: MonoMode::default(),
            threshold: 128,
            invert: false,
        }
    }
}

/// Converts a grey image of any size to a display frame.
pub fn convert(source: &GrayImage, options: &ConvertOptions) -> FrameBuffer {
    let mut scaled = scale(source, options.scale);
    if options.invert {
        imageops::invert(&mut scaled);
    }
    match options.mono {
        MonoMode::Threshold => threshold(&scaled, options.threshold),
        MonoMode::FloydSteinberg => floyd_steinberg(&scaled, options.threshold),
    }
}

/// Scales to exactly 128x40.
pub fn scale(source: &GrayImage, mode: ScaleMode) -> GrayImage {
    let (display_w, display_h) = (WIDTH as u32, HEIGHT as u32);
    let (source_w, source_h) = source.dimensions();
    if source_w == 0 || source_h == 0 {
        return GrayImage::new(display_w, display_h);
    }
    let ratio_w = f64::from(display_w) / f64::from(source_w);
    let ratio_h = f64::from(display_h) / f64::from(source_h);
    let (w, h) = match mode {
        ScaleMode::Stretch => (display_w, display_h),
        ScaleMode::Fit | ScaleMode::Crop => {
            let ratio = if mode == ScaleMode::Fit {
                ratio_w.min(ratio_h)
            } else {
                ratio_w.max(ratio_h)
            };
            let side = |length: u32| ((f64::from(length) * ratio).round() as u32).max(1);
            (side(source_w), side(source_h))
        }
    };
    // Keep pixel art crisp when enlarging, avoid aliasing when shrinking.
    let filter = if w >= source_w && h >= source_h {
        FilterType::Nearest
    } else {
        FilterType::Triangle
    };
    let resized = imageops::resize(source, w, h, filter);
    if (w, h) == (display_w, display_h) {
        return resized;
    }
    let mut canvas = GrayImage::new(display_w, display_h);
    let x = (i64::from(display_w) - i64::from(w)) / 2;
    let y = (i64::from(display_h) - i64::from(h)) / 2;
    imageops::replace(&mut canvas, &resized, x, y);
    canvas
}

fn threshold(image: &GrayImage, threshold: u8) -> FrameBuffer {
    let mut frame = FrameBuffer::new();
    for (x, y, pixel) in image.enumerate_pixels() {
        frame.set(x as usize, y as usize, pixel.0[0] >= threshold.max(1));
    }
    frame
}

fn floyd_steinberg(image: &GrayImage, threshold: u8) -> FrameBuffer {
    let threshold = i32::from(threshold.max(1));
    let mut frame = FrameBuffer::new();
    // Errors in 1/16 units, with one guard column on each side.
    let mut current = [0i32; WIDTH + 2];
    let mut next = [0i32; WIDTH + 2];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let grey = i32::from(image.get_pixel(x as u32, y as u32).0[0]);
            let value = grey + current[x + 1] / 16;
            let on = value >= threshold;
            frame.set(x, y, on);
            let error = value - if on { 255 } else { 0 };
            current[x + 2] += error * 7;
            next[x] += error * 3;
            next[x + 1] += error * 5;
            next[x + 2] += error;
        }
        current = next;
        next = [0; WIDTH + 2];
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    fn flat(w: u32, h: u32, grey: u8) -> GrayImage {
        GrayImage::from_pixel(w, h, Luma([grey]))
    }

    fn lit(source: &GrayImage, scale: ScaleMode, mono: MonoMode) -> u32 {
        let options = ConvertOptions {
            scale,
            mono,
            ..Default::default()
        };
        convert(source, &options).lit_pixels()
    }

    #[test]
    fn scale_modes_cover_the_expected_area() {
        let square = flat(80, 80, 255);
        assert_eq!(lit(&square, ScaleMode::Fit, MonoMode::Threshold), 40 * 40);
        assert_eq!(lit(&square, ScaleMode::Crop, MonoMode::Threshold), 128 * 40);
        assert_eq!(
            lit(&square, ScaleMode::Stretch, MonoMode::Threshold),
            128 * 40
        );
    }

    #[test]
    fn extreme_sizes_do_not_panic() {
        for (w, h) in [(1, 1), (1, 2000), (2000, 1), (128, 40)] {
            for mode in [ScaleMode::Crop, ScaleMode::Fit, ScaleMode::Stretch] {
                assert!(lit(&flat(w, h, 255), mode, MonoMode::FloydSteinberg) > 0);
            }
        }
    }

    #[test]
    fn dithering_preserves_average_brightness() {
        let total = (WIDTH * HEIGHT) as f32;
        for grey in [0u8, 64, 128, 192, 255] {
            let share = lit(
                &flat(128, 40, grey),
                ScaleMode::Stretch,
                MonoMode::FloydSteinberg,
            ) as f32
                / total;
            assert!((share - f32::from(grey) / 255.0).abs() < 0.03, "{grey}");
        }
    }

    #[test]
    fn threshold_and_invert() {
        let source = flat(128, 40, 100);
        let mut options = ConvertOptions {
            mono: MonoMode::Threshold,
            threshold: 100,
            ..Default::default()
        };
        assert_eq!(convert(&source, &options).lit_pixels(), 5120);
        options.threshold = 101;
        assert_eq!(convert(&source, &options).lit_pixels(), 0);
        options.invert = true;
        assert_eq!(convert(&source, &options).lit_pixels(), 5120);
        // Black never lights up, even with the slider at zero.
        options = ConvertOptions {
            threshold: 0,
            ..options
        };
        options.invert = false;
        assert_eq!(convert(&flat(128, 40, 0), &options).lit_pixels(), 0);
    }
}
