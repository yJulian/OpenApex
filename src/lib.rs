//! OpenApex: a lightweight native replacement for SteelSeries GG.
//!
//! Threads and data flow:
//!
//! ```text
//!  UI thread (gpui) --HidCommand--> hid::worker --USB--> keyboard
//!        |   ^                          ^   |
//!        |   +--HidEvent / AnalogFrame--|---+
//!        +--OledCommand--> oled::engine-+ (ShowFrame)
//! ```

pub mod analog;
pub mod effects;
pub mod gamepad;
pub mod hid;
pub mod key_events;
pub mod oled;
pub mod profile;
pub mod protocol;
pub mod system;
pub mod tray;
pub mod ui;
