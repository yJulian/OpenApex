//! Text and system-information widgets.

use chrono::{DateTime, Local};
use embedded_graphics::mono_font::ascii::{FONT_5X8, FONT_9X15_BOLD, FONT_10X20};
use embedded_graphics::mono_font::iso_8859_1::{FONT_6X10, FONT_10X20 as TEXT_LARGE};
use embedded_graphics::mono_font::{MonoFont, MonoTextStyle};
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use embedded_graphics::text::{Alignment, Baseline, Text, TextStyleBuilder};
use sysinfo::{MemoryRefreshKind, System};

use super::framebuffer::{FrameBuffer, HEIGHT, WIDTH};

/// CPU and memory usage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemStats {
    /// 0 to 100.
    pub cpu_percent: f32,
    pub used_gib: f32,
    pub total_gib: f32,
}

impl SystemStats {
    fn memory_share(&self) -> f32 {
        if self.total_gib > 0.0 {
            self.used_gib / self.total_gib
        } else {
            0.0
        }
    }
}

/// Samples [`SystemStats`] without enumerating processes.
pub struct StatsSampler {
    /// `None` if the platform refuses to report anything; the widgets then show zeros.
    system: Option<System>,
}

impl Default for StatsSampler {
    fn default() -> Self {
        let mut system = System::new()
            .inspect_err(|error| log::warn!("system statistics unavailable: {error}"))
            .ok();
        // CPU usage is a delta; the first refresh only sets the baseline.
        if let Some(system) = &mut system {
            system.refresh_cpu_usage();
        }
        Self { system }
    }
}

impl StatsSampler {
    pub fn sample(&mut self) -> SystemStats {
        const GIB: f32 = 1024.0 * 1024.0 * 1024.0;
        let Some(system) = &mut self.system else {
            return SystemStats::default();
        };
        system.refresh_cpu_usage();
        system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        SystemStats {
            cpu_percent: system.global_cpu_usage().clamp(0.0, 100.0),
            used_gib: system.used_memory() as f32 / GIB,
            total_gib: system.total_memory() as f32 / GIB,
        }
    }
}

fn draw_text(
    frame: &mut FrameBuffer,
    text: &str,
    position: (i32, i32),
    font: &MonoFont<'_>,
    alignment: Alignment,
) {
    let style = TextStyleBuilder::new()
        .alignment(alignment)
        .baseline(Baseline::Top)
        .build();
    // Drawing into a framebuffer is infallible.
    let _ = Text::with_text_style(
        text,
        Point::new(position.0, position.1),
        MonoTextStyle::new(font, BinaryColor::On),
        style,
    )
    .draw(frame);
}

fn draw_bar(frame: &mut FrameBuffer, x: i32, y: i32, width: u32, share: f32) {
    let outline = Rectangle::new(Point::new(x, y), Size::new(width, 7));
    let _ = outline
        .into_styled(PrimitiveStyle::with_stroke(BinaryColor::On, 1))
        .draw(frame);
    let fill = ((width - 4) as f32 * share.clamp(0.0, 1.0)).round() as u32;
    let _ = Rectangle::new(Point::new(x + 2, y + 2), Size::new(fill, 3))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::On))
        .draw(frame);
}

fn format_time(now: &DateTime<Local>, seconds: bool) -> String {
    now.format(if seconds { "%H:%M:%S" } else { "%H:%M" })
        .to_string()
}

/// Clock on top, CPU and RAM bars below. `compact` leaves a margin, so that the picture can be
/// moved against burn-in.
pub fn render_system(
    now: &DateTime<Local>,
    seconds: bool,
    stats: &SystemStats,
    compact: bool,
) -> FrameBuffer {
    let (left, right, top, row_tops) = if compact {
        (8, 119, 3, [19, 29])
    } else {
        (0, 127, 0, [18, 30])
    };
    let mut frame = FrameBuffer::new();
    let time = format_time(now, seconds);
    let date = now.format("%d %b").to_string();
    draw_text(
        &mut frame,
        &time,
        (left, top),
        &FONT_9X15_BOLD,
        Alignment::Left,
    );
    draw_text(
        &mut frame,
        &date,
        (right, top + 4),
        &FONT_5X8,
        Alignment::Right,
    );

    let rows = [
        (
            row_tops[0],
            "CPU",
            stats.cpu_percent / 100.0,
            format!("{:.0}%", stats.cpu_percent),
        ),
        (
            row_tops[1],
            "RAM",
            stats.memory_share(),
            format!("{:.1}G", stats.used_gib),
        ),
    ];
    for (y, label, share, value) in rows {
        draw_text(&mut frame, label, (left, y), &FONT_5X8, Alignment::Left);
        draw_bar(&mut frame, left + 19, y, (right - left - 49) as u32, share);
        draw_text(&mut frame, &value, (right, y), &FONT_5X8, Alignment::Right);
    }
    frame
}

/// Large centered clock with the date.
pub fn render_clock(now: &DateTime<Local>, seconds: bool) -> FrameBuffer {
    let mut frame = FrameBuffer::new();
    let center = WIDTH as i32 / 2;
    let time = format_time(now, seconds);
    let date = now.format("%a %d %b %Y").to_string();
    draw_text(
        &mut frame,
        &time,
        (center, 4),
        &FONT_10X20,
        Alignment::Center,
    );
    draw_text(
        &mut frame,
        &date,
        (center, 27),
        &FONT_6X10,
        Alignment::Center,
    );
    frame
}

/// Centered static text. Uses the large font when it fits and wraps otherwise.
pub fn render_text(text: &str) -> FrameBuffer {
    let mut frame = FrameBuffer::new();
    let text = text.trim();
    let large_columns = WIDTH / TEXT_LARGE.character_size.width as usize;
    let small_columns = WIDTH / FONT_6X10.character_size.width as usize;
    let (font, columns) = if text.chars().count() <= large_columns {
        (&TEXT_LARGE, large_columns)
    } else {
        (&FONT_6X10, small_columns)
    };
    let line_height = font.character_size.height as usize;
    let mut lines = wrap(text, columns);
    lines.truncate(HEIGHT / line_height);
    let top = (HEIGHT - lines.len() * line_height) / 2;
    for (i, line) in lines.iter().enumerate() {
        let y = (top + i * line_height) as i32;
        draw_text(
            &mut frame,
            line,
            (WIDTH as i32 / 2, y),
            font,
            Alignment::Center,
        );
    }
    frame
}

/// Greedy word wrap that splits words longer than a line.
fn wrap(text: &str, columns: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let letters: Vec<char> = word.chars().collect();
        for (i, piece) in letters.chunks(columns).enumerate() {
            let gap = usize::from(used > 0 && i == 0);
            if used > 0 && used + gap + piece.len() > columns {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            if used > 0 && i == 0 {
                line.push(' ');
                used += 1;
            }
            line.extend(piece);
            used += piece.len();
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn noon() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 1, 2, 12, 34, 56).unwrap()
    }

    #[test]
    fn cpu_bar_follows_usage() {
        let render = |cpu_percent| {
            let stats = SystemStats {
                cpu_percent,
                used_gib: 8.0,
                total_gib: 16.0,
            };
            render_system(&noon(), true, &stats, false)
        };
        let filled = |frame: &FrameBuffer| (21..95).filter(|&x| frame.get(x, 21)).count();
        assert_eq!(filled(&render(0.0)), 0);
        assert_eq!(filled(&render(50.0)), 37);
        assert_eq!(filled(&render(100.0)), 74);
    }

    #[test]
    fn compact_system_picture_leaves_room_to_move() {
        let stats = SystemStats {
            cpu_percent: 100.0,
            used_gib: 128.0,
            total_gib: 128.0,
        };
        let frame = render_system(&noon(), true, &stats, true);
        let (left, top, right, bottom) = frame.bounds().unwrap();
        assert!(left >= 8 && WIDTH - 1 - right >= 8, "{left} {right}");
        assert!(top + (HEIGHT - 1 - bottom) >= 6, "{top} {bottom}");
        // The longest value does not touch the bar.
        assert!((19..27).all(|y| !frame.get(89, y)));
    }

    #[test]
    fn text_is_drawn_for_all_lengths() {
        assert_eq!(render_text("").lit_pixels(), 0);
        assert!(render_text("Hi").lit_pixels() > 0);
        assert!(render_text(&"long words ".repeat(50)).lit_pixels() > 0);
        assert!(render_text("Grüße").lit_pixels() > 0);
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("abcdefg h", 3), ["abc", "def", "g h"]);
        assert!(wrap("   ", 5).is_empty());
    }

    #[test]
    fn clock_is_centered_with_and_without_seconds() {
        // The same digit at both ends, so that the picture is as wide on both sides.
        let time = Local.with_ymd_and_hms(2026, 1, 2, 8, 8, 8).unwrap();
        let margins = |seconds| {
            let frame = render_clock(&time, seconds);
            // Only the rows of the time, not those of the date.
            let lit = |x: &usize| (4..24).any(|y| frame.get(*x, y));
            let left = (0..WIDTH).find(lit).unwrap();
            let right = WIDTH - 1 - (0..WIDTH).rev().find(lit).unwrap();
            assert!(left.abs_diff(right) <= 2, "{left} {right}");
            left
        };
        // Three characters less, half of them on each side.
        assert_eq!(margins(false), margins(true) + 15);
    }
}
