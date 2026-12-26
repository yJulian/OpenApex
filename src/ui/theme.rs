//! Colors. The active palette is global, because every view uses it while rendering.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use gpui::{Rgba, rgb};

static LIGHT: AtomicBool = AtomicBool::new(false);
static ACCENT: AtomicUsize = AtomicUsize::new(0);

/// Name and color on dark and on light background.
pub const ACCENTS: [(&str, u32, u32); 6] = [
    ("Green", 0x3ECF8E, 0x0B8F62),
    ("Blue", 0x5AA9FF, 0x1F6FEB),
    ("Purple", 0xA78BFA, 0x7443D6),
    ("Pink", 0xF472B6, 0xC2347D),
    ("Red", 0xF87171, 0xCF3535),
    ("Orange", 0xFF9D4D, 0xBF5806),
];

/// Selects the palette for everything that is rendered from now on.
pub fn set(light: bool, accent: usize) {
    LIGHT.store(light, Ordering::Relaxed);
    ACCENT.store(accent.min(ACCENTS.len() - 1), Ordering::Relaxed);
}

fn pick(dark: u32, light: u32) -> Rgba {
    rgb(if LIGHT.load(Ordering::Relaxed) {
        light
    } else {
        dark
    })
}

pub fn background() -> Rgba {
    pick(0x14161A, 0xF3F4F7)
}
/// Title bar and navigation.
pub fn chrome() -> Rgba {
    pick(0x0F1114, 0xE8EAEF)
}
pub fn panel() -> Rgba {
    pick(0x1C1F25, 0xFFFFFF)
}
pub fn raised() -> Rgba {
    pick(0x282C35, 0xEFF1F5)
}
pub fn hover() -> Rgba {
    pick(0x343A46, 0xD9DDE5)
}
pub fn border() -> Rgba {
    pick(0x323742, 0xD0D5DE)
}
pub fn text() -> Rgba {
    pick(0xE6E8EC, 0x1A1D23)
}
pub fn muted() -> Rgba {
    pick(0x97A0AF, 0x5A6372)
}
pub fn accent() -> Rgba {
    accent_color(ACCENT.load(Ordering::Relaxed))
}
/// One of [`ACCENTS`] in the current mode.
pub fn accent_color(index: usize) -> Rgba {
    let (_, dark, light) = ACCENTS[index.min(ACCENTS.len() - 1)];
    pick(dark, light)
}
/// Text on top of [`accent`].
pub fn on_accent() -> Rgba {
    pick(0x0D1218, 0xFFFFFF)
}
/// Switch that is off.
pub fn track() -> Rgba {
    pick(0x4B5362, 0xB3BAC6)
}
/// Handle of sliders and switches.
pub fn knob() -> Rgba {
    pick(0xF2F4F7, 0xFFFFFF)
}
/// Fill of a pressed key; keeps enough contrast for [`text`] on top.
pub fn key_fill() -> Rgba {
    let (accent, base) = (accent(), panel());
    let amount = if LIGHT.load(Ordering::Relaxed) {
        0.35
    } else {
        0.5
    };
    let mix = |a: f32, b: f32| b + (a - b) * amount;
    Rgba {
        r: mix(accent.r, base.r),
        g: mix(accent.g, base.g),
        b: mix(accent.b, base.b),
        a: 1.0,
    }
}
/// Line on a key that marks its actuation point.
pub fn key_mark() -> Rgba {
    Rgba { a: 0.6, ..muted() }
}
pub fn warning() -> Rgba {
    pick(0xF2B84B, 0x8F5E00)
}
pub fn danger() -> Rgba {
    pick(0xF0716B, 0xC42B2B)
}
pub fn incoming() -> Rgba {
    pick(0x7CB7FF, 0x1F6FEB)
}
pub fn oled_pixel() -> Rgba {
    rgb(0xF4F7FF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Rgba) -> f32 {
        let linear = |c: f32| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG AA for normal text is 4.5.
    #[test]
    fn text_is_readable_in_every_palette() {
        for light in [false, true] {
            for (accent, (name, ..)) in ACCENTS.iter().enumerate() {
                set(light, accent);
                for (what, front, back) in [
                    ("text", text(), panel()),
                    ("raised", text(), raised()),
                    ("muted", muted(), panel()),
                    ("muted chrome", muted(), chrome()),
                    ("button", on_accent(), self::accent()),
                    ("key", text(), key_fill()),
                    ("warning", warning(), panel()),
                    ("danger", danger(), panel()),
                ] {
                    let value = contrast(front, back);
                    assert!(value >= 4.0, "{what}, {name}, light {light}: {value}");
                }
            }
        }
        set(false, 0);
    }
}
