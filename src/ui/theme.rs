//! Colors.

use gpui::{Rgba, rgb};

pub fn background() -> Rgba {
    rgb(0x14161A)
}
pub fn panel() -> Rgba {
    rgb(0x1C1F25)
}
pub fn raised() -> Rgba {
    rgb(0x282C35)
}
pub fn hover() -> Rgba {
    rgb(0x343A46)
}
pub fn border() -> Rgba {
    rgb(0x323742)
}
pub fn text() -> Rgba {
    rgb(0xE6E8EC)
}
pub fn muted() -> Rgba {
    rgb(0x97A0AF)
}
pub fn accent() -> Rgba {
    rgb(0x3ECF8E)
}
/// Text on top of [`accent`].
pub fn on_accent() -> Rgba {
    rgb(0x0C1F16)
}
/// Fill of a pressed key; dark enough for [`text`] on top.
pub fn key_fill() -> Rgba {
    rgb(0x1F7D55)
}
pub fn warning() -> Rgba {
    rgb(0xF2B84B)
}
pub fn danger() -> Rgba {
    rgb(0xF0716B)
}
pub fn incoming() -> Rgba {
    rgb(0x7CB7FF)
}
pub fn oled_pixel() -> Rgba {
    rgb(0xF4F7FF)
}
