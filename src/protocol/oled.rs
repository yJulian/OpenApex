//! OLED payload encodings.
//!
//! The in-memory [`FrameBuffer`] is always row-major, MSB-first. Newer controllers expect the
//! SSD1306 "page-major" layout instead: 5 pages of 128 bytes, each byte holding 8 vertically
//! stacked pixels with bit 0 on top.

use super::HidReport;
use crate::oled::framebuffer::{FRAME_BYTES, FrameBuffer, HEIGHT, WIDTH};

/// Opcode of the Gen 1 single-report frame.
const CMD_LEGACY_FRAME: u8 = 0x61;
/// Opcode pair of the volatile direct write on wired 1.x firmware.
const CMD_DIRECT_WRITE: [u8; 2] = [0x1F, 0x81];
/// Opcode pair that ends direct mode on wired 1.x firmware.
const CMD_DIRECT_RELEASE: [u8; 2] = [0x1F, 0x82];

/// Converts a frame to SSD1306 page-major order.
pub fn to_page_major(frame: &FrameBuffer) -> [u8; FRAME_BYTES] {
    let mut out = [0u8; FRAME_BYTES];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            if frame.get(x, y) {
                out[(y / 8) * WIDTH + x] |= 1 << (y % 8);
            }
        }
    }
    out
}

fn prefixed(header: &[u8], pixels: &[u8]) -> HidReport {
    let mut payload = Vec::with_capacity(header.len() + pixels.len() + 1);
    payload.extend_from_slice(header);
    payload.extend_from_slice(pixels);
    HidReport::feature(&payload)
}

/// `61 <640 bytes, row-major>`: Gen 1.
pub fn legacy_row_major(frame: &FrameBuffer) -> HidReport {
    prefixed(&[CMD_LEGACY_FRAME], frame.as_bytes())
}

/// `61 <640 bytes, page-major>`: full-size Gen 3.
pub fn legacy_page_major(frame: &FrameBuffer) -> HidReport {
    prefixed(&[CMD_LEGACY_FRAME], &to_page_major(frame))
}

/// `1F 81 <640 bytes, row-major>`: wired 2023 TKL.
pub fn direct_row_major(frame: &FrameBuffer) -> HidReport {
    prefixed(&CMD_DIRECT_WRITE, frame.as_bytes())
}

/// `1F 81 <640 bytes, page-major>`: wired Gen 3 TKL.
pub fn direct_page_major(frame: &FrameBuffer) -> HidReport {
    prefixed(&CMD_DIRECT_WRITE, &to_page_major(frame))
}

/// `1F 82`: return to the image stored in the active profile.
pub fn direct_release() -> HidReport {
    HidReport::output(&CMD_DIRECT_RELEASE)
}

/// Eight `<cmd> 01 <offset:u16le> 50 00 <80 bytes, page-major>` chunks: wireless Gen 3.
pub fn chunked(command: u8, frame: &FrameBuffer) -> Vec<HidReport> {
    const CHUNK: usize = 80;
    to_page_major(frame)
        .chunks(CHUNK)
        .enumerate()
        .map(|(i, chunk)| {
            let [lo, hi] = ((i * CHUNK) as u16).to_le_bytes();
            prefixed(&[command, 0x01, lo, hi, CHUNK as u8, 0], chunk)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ReportKind;

    #[test]
    fn legacy_frame_is_row_major_msb_first() {
        let mut frame = FrameBuffer::new();
        frame.set(0, 0, true);
        frame.set(9, 1, true);
        let report = legacy_row_major(&frame);
        assert_eq!(report.kind, ReportKind::Feature);
        assert_eq!(report.bytes.len(), 1 + 1 + FRAME_BYTES);
        assert_eq!(report.bytes[..3], [0x00, 0x61, 0x80]);
        assert_eq!(report.bytes[2 + 16 + 1], 0x40);
    }

    #[test]
    fn page_major_stacks_rows_from_bit_zero() {
        let mut frame = FrameBuffer::new();
        frame.set(3, 0, true);
        frame.set(3, 7, true);
        frame.set(127, 39, true);
        let pages = to_page_major(&frame);
        assert_eq!(pages[3], 0b1000_0001);
        assert_eq!(pages[4 * WIDTH + 127], 0x80);
        assert_eq!(pages.iter().map(|b| b.count_ones()).sum::<u32>(), 3);
    }

    #[test]
    fn chunks_cover_the_whole_frame() {
        let mut frame = FrameBuffer::new();
        frame.set(127, 39, true);
        let chunks = chunked(0x0C, &frame);
        assert_eq!(chunks.len(), 8);
        assert_eq!(
            chunks[7].bytes[..7],
            [0x00, 0x0C, 0x01, 0x30, 0x02, 0x50, 0x00]
        );
        assert_eq!(*chunks[7].bytes.last().unwrap(), 0x80);
    }
}
