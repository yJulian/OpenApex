//! The 128x40 one-bit framebuffer.

use std::convert::Infallible;

use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;

/// Display width in pixels.
pub const WIDTH: usize = 128;
/// Display height in pixels.
pub const HEIGHT: usize = 40;
/// Bytes per pixel row.
pub const STRIDE: usize = WIDTH / 8;
/// Size of a packed frame.
pub const FRAME_BYTES: usize = STRIDE * HEIGHT;

/// Monochrome image, row-major with the most significant bit leftmost.
#[derive(Clone, PartialEq, Eq)]
pub struct FrameBuffer {
    data: [u8; FRAME_BYTES],
}

impl Default for FrameBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FrameBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FrameBuffer({} lit)", self.lit_pixels())
    }
}

impl FrameBuffer {
    /// All pixels off.
    pub fn new() -> Self {
        Self {
            data: [0; FRAME_BYTES],
        }
    }

    /// Uses an already packed image.
    pub fn from_bytes(data: [u8; FRAME_BYTES]) -> Self {
        Self { data }
    }

    /// Reads a pixel. Out-of-range coordinates are dark.
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < WIDTH && y < HEIGHT && self.data[y * STRIDE + x / 8] & (0x80 >> (x % 8)) != 0
    }

    /// Writes a pixel. Out-of-range coordinates are ignored.
    pub fn set(&mut self, x: usize, y: usize, on: bool) {
        if x >= WIDTH || y >= HEIGHT {
            return;
        }
        let mask = 0x80 >> (x % 8);
        let byte = &mut self.data[y * STRIDE + x / 8];
        if on {
            *byte |= mask;
        } else {
            *byte &= !mask;
        }
    }

    /// The packed image.
    pub fn as_bytes(&self) -> &[u8; FRAME_BYTES] {
        &self.data
    }

    /// Number of lit pixels.
    pub fn lit_pixels(&self) -> u32 {
        self.data.iter().map(|byte| byte.count_ones()).sum()
    }

    /// Horizontal runs of lit pixels as `(x, y, length)`. Lets a renderer draw far fewer quads
    /// than one per pixel.
    pub fn runs(&self) -> Vec<(usize, usize, usize)> {
        let mut runs = Vec::new();
        for y in 0..HEIGHT {
            let mut x = 0;
            while x < WIDTH {
                let start = x;
                while self.get(x, y) {
                    x += 1;
                }
                if x > start {
                    runs.push((start, y, x - start));
                }
                x += 1;
            }
        }
        runs
    }
}

impl OriginDimensions for FrameBuffer {
    fn size(&self) -> Size {
        Size::new(WIDTH as u32, HEIGHT as u32)
    }
}

impl DrawTarget for FrameBuffer {
    type Color = BinaryColor;
    type Error = Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            if let (Ok(x), Ok(y)) = (usize::try_from(point.x), usize::try_from(point.y)) {
                self.set(x, y, color.is_on());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_is_msb_first() {
        let mut frame = FrameBuffer::new();
        frame.set(0, 0, true);
        frame.set(127, 39, true);
        frame.set(128, 0, true); // ignored
        assert_eq!(frame.as_bytes()[0], 0x80);
        assert_eq!(frame.as_bytes()[FRAME_BYTES - 1], 0x01);
        assert_eq!(frame.lit_pixels(), 2);
        frame.set(0, 0, false);
        assert!(!frame.get(0, 0));
    }

    #[test]
    fn runs_reproduce_the_image() {
        let mut frame = FrameBuffer::new();
        for (x, y) in [(0, 0), (1, 0), (3, 0), (126, 5), (127, 5), (0, 6)] {
            frame.set(x, y, true);
        }
        assert_eq!(frame.runs(), [(0, 0, 2), (3, 0, 1), (126, 5, 2), (0, 6, 1)]);
    }
}
