//! Lighting settings and animated effects.
//!
//! Two layers are combined: a background [`Effect`] and a [`PressEffect`] that reacts to the
//! keys. [`EffectRenderer`] is pure apart from its clock, which the caller advances. The
//! HID thread uses one instance for the keyboard and the UI another one for its preview.

use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::TAU;
use std::sync::LazyLock;

use serde::de::IntoDeserializer;
use serde::de::value::{self, StrDeserializer};
use serde::{Deserialize, Deserializer, Serialize};

use crate::analog::KeyDepth;
use crate::audio::{BANDS, Levels};
use crate::key_events::KeyEvent;
use crate::protocol::keys::{Layout, full_keys};
use crate::protocol::lighting::Color;
use crate::remote::KeyColors;

/// Size of the full board in key units.
const BOARD: (f32, f32) = (22.5, 6.0);
/// Depth at which a key counts as pressed, and the one below which it is released again.
const PRESS_DEPTH: f32 = 0.25;
const RELEASE_DEPTH: f32 = 0.12;
/// Most colors in a palette.
pub const MAX_PALETTE: usize = 8;
/// Ripples running at the same time.
const MAX_RIPPLES: usize = 24;

/// Animated background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// The configured colors, unchanged.
    #[default]
    Static,
    Breathing,
    ColorCycle,
    RainbowWave,
    RainbowSwirl,
    Aurora,
    Fire,
    Rain,
    Starlight,
    /// Bars that follow the music the computer plays.
    Music,
}

impl Effect {
    pub const ALL: [(Self, &'static str); 10] = [
        (Self::Static, "Static"),
        (Self::Breathing, "Breathing"),
        (Self::ColorCycle, "Color cycle"),
        (Self::RainbowWave, "Rainbow wave"),
        (Self::RainbowSwirl, "Rainbow swirl"),
        (Self::Aurora, "Aurora"),
        (Self::Fire, "Fire"),
        (Self::Rain, "Rain"),
        (Self::Starlight, "Starlight"),
        (Self::Music, "Music"),
    ];

    /// Whether the configured key colors influence the picture.
    pub fn uses_key_colors(self) -> bool {
        matches!(
            self,
            Self::Static | Self::Breathing | Self::Rain | Self::Starlight
        )
    }

    /// Whether [`LightingConfig::palette`] replaces the built-in colors.
    pub fn uses_palette(self) -> bool {
        matches!(
            self,
            Self::ColorCycle | Self::RainbowWave | Self::RainbowSwirl | Self::Aurora | Self::Music
        )
    }
}

/// Reaction to key presses, drawn on top of the background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PressEffect {
    #[default]
    None,
    /// Pressed keys light up and fade out.
    Fade,
    /// A ring runs outwards from each pressed key.
    Ripple,
    /// Brightness follows how deep the key is pressed.
    Depth,
    /// Frequently used keys get warmer.
    Heatmap,
}

impl PressEffect {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::None, "Off"),
        (Self::Fade, "Fade"),
        (Self::Ripple, "Ripple"),
        (Self::Depth, "Key depth"),
        (Self::Heatmap, "Heatmap"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EffectConfig {
    pub kind: Effect,
    /// `0.0..=1.0`
    pub speed: f32,
    pub reverse: bool,
}

impl Default for EffectConfig {
    fn default() -> Self {
        Self {
            kind: Effect::default(),
            speed: 0.5,
            reverse: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PressConfig {
    pub kind: PressEffect,
    pub color: Color,
    /// Use changing colors instead of `color`.
    pub rainbow: bool,
    /// `0.0..=1.0`
    pub speed: f32,
}

impl Default for PressConfig {
    fn default() -> Self {
        Self {
            kind: PressEffect::default(),
            color: Color::new(255, 255, 255),
            rainbow: false,
            speed: 0.5,
        }
    }
}

/// Something a key can signal. The keyboard shows its lock keys on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Indicator {
    /// The default microphone is muted.
    MicMuted,
}

impl Indicator {
    /// Label and default key.
    pub const ALL: [(Self, &'static str, u8); 1] = [(Self::MicMuted, "Microphone muted", 0x48)];
}

/// Reads the indicators of a profile. Skips unknown ones: version 0.1.0 also had the lock keys.
fn known_indicators<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<Indicator, IndicatorKey>, D::Error> {
    let all = BTreeMap::<String, IndicatorKey>::deserialize(deserializer)?;
    Ok(all
        .into_iter()
        .filter_map(|(name, key)| {
            let name: StrDeserializer<'_, value::Error> = name.as_str().into_deserializer();
            Some((Indicator::deserialize(name).ok()?, key))
        })
        .collect())
}

/// Where and how an [`Indicator`] is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndicatorKey {
    #[serde(with = "crate::profile::hid_key")]
    pub key: u8,
    pub color: Color,
}

/// One of the three LEDs below a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Red, "Red"),
        (Self::Green, "Green"),
        (Self::Blue, "Blue"),
    ];

    /// The color that lights only this LED.
    pub fn color(self) -> Color {
        match self {
            Self::Red => Color::new(255, 0, 0),
            Self::Green => Color::new(0, 255, 0),
            Self::Blue => Color::new(0, 0, 255),
        }
    }
}

/// Which LEDs of a key do not work any more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrokenLed {
    pub red: bool,
    pub green: bool,
    pub blue: bool,
}

impl BrokenLed {
    pub fn channel(&mut self, channel: Channel) -> &mut bool {
        match channel {
            Channel::Red => &mut self.red,
            Channel::Green => &mut self.green,
            Channel::Blue => &mut self.blue,
        }
    }

    /// Whether a color still looks right. Small shares of a broken LED are not missed.
    fn can_show(self, color: Color) -> bool {
        let max = u16::from(color.r.max(color.g).max(color.b));
        [
            (self.red, color.r),
            (self.green, color.g),
            (self.blue, color.b),
        ]
        .into_iter()
        .all(|(broken, level)| !broken || u16::from(level) * 8 < max || level == 0)
    }
}

/// Broken LEDs by HID usage code. Belongs to a keyboard, not to a profile.
pub type BrokenLeds = BTreeMap<u8, BrokenLed>;

/// Everything that determines the colors of the board.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingConfig {
    /// Color of every key without an own entry.
    pub base: Color,
    #[serde(rename = "keys", with = "crate::profile::hid_keys")]
    pub per_key: BTreeMap<u8, Color>,
    pub effect: EffectConfig,
    /// Colors for the effects that have their own; empty for the built-in ones.
    pub palette: Vec<Color>,
    pub press: PressConfig,
    #[serde(deserialize_with = "known_indicators")]
    pub indicators: BTreeMap<Indicator, IndicatorKey>,
    /// `0.0..=1.0`, applied to everything.
    pub brightness: f32,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self {
            base: Color::new(255, 255, 255),
            per_key: BTreeMap::new(),
            effect: EffectConfig::default(),
            palette: Vec::new(),
            press: PressConfig::default(),
            indicators: BTreeMap::new(),
            brightness: 1.0,
        }
    }
}

impl LightingConfig {
    pub fn key(&self, hid: u8) -> Color {
        self.per_key.get(&hid).copied().unwrap_or(self.base)
    }

    /// Whether the picture changes over time.
    pub fn is_animated(&self) -> bool {
        self.effect.kind != Effect::Static || self.needs_presses()
    }

    /// Whether anything reacts to the keys.
    pub fn needs_presses(&self) -> bool {
        self.press.kind != PressEffect::None
    }

    /// Whether the travel of the analog keys has to be read, which costs USB bandwidth.
    pub fn needs_depths(&self) -> bool {
        self.press.kind == PressEffect::Depth
    }

    /// Whether it is enough to know which keys are pressed.
    pub fn needs_key_events(&self) -> bool {
        self.needs_presses() && !self.needs_depths()
    }

    /// Color at a position of the palette, which repeats after 1.
    fn tint(&self, position: f32) -> Color {
        let count = self.palette.len();
        if count == 0 {
            return hue(position);
        }
        let place = position.rem_euclid(1.0) * count as f32;
        let index = place as usize;
        mix(
            self.palette[index % count],
            self.palette[(index + 1) % count],
            place.fract(),
        )
    }

    /// Brings values from files into range.
    pub fn sanitize(&mut self) {
        self.palette.truncate(MAX_PALETTE);
        for value in [
            &mut self.brightness,
            &mut self.effect.speed,
            &mut self.press.speed,
        ] {
            *value = value.clamp(0.0, 1.0);
        }
    }
}

/// Centers of all keys in key units. Keys without a known place are in the middle.
static POSITIONS: LazyLock<[(f32, f32); 256]> = LazyLock::new(|| {
    let mut positions = [(BOARD.0 / 2.0, BOARD.1 / 2.0); 256];
    // The later layouts only add their special keys or move shared ones slightly.
    for layout in [Layout::Jis, Layout::Ansi, Layout::Iso] {
        for key in full_keys(layout, true) {
            positions[usize::from(key.hid)] = (key.x + key.width / 2.0, key.y + key.height / 2.0);
        }
    }
    positions
});

/// Steps per second for a speed setting; 0.5 is about 1.
fn rate(speed: f32) -> f32 {
    0.2 * 25f32.powf(speed)
}

fn hue(hue: f32) -> Color {
    Color::from_hsv([hue.rem_euclid(1.0), 1.0, 1.0])
}

fn mix(from: Color, to: Color, amount: f32) -> Color {
    let amount = amount.clamp(0.0, 1.0);
    let channel =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color::new(
        channel(from.r, to.r),
        channel(from.g, to.g),
        channel(from.b, to.b),
    )
}

fn dim(color: Color, amount: f32) -> Color {
    mix(Color::new(0, 0, 0), color, amount)
}

/// Deterministic pseudo-random value in `0.0..1.0`.
fn hash(a: i32, b: i32) -> f32 {
    let mut x = (a.wrapping_mul(374_761_393)).wrapping_add(b.wrapping_mul(668_265_263)) as u32;
    x = (x ^ (x >> 13)).wrapping_mul(1_274_126_177);
    ((x ^ (x >> 16)) & 0xFFFF) as f32 / 65536.0
}

/// Eases a value in `0.0..=1.0` in and out.
fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// [`hash`] interpolated over time. Every seed has its own offset and pace; otherwise all keys
/// would change direction at the same moment.
fn noise(seed: i32, time: f32) -> f32 {
    let time = time * (0.75 + 0.5 * hash(seed, -1_000_001)) + 100.0 * hash(seed, -1_000_002);
    let step = time.floor();
    let t = smooth(time - step);
    let (a, b) = (hash(seed, step as i32), hash(seed, step as i32 + 1));
    a + (b - a) * t
}

/// Soft patches a few keys wide that slowly change, in `0.0..1.0`.
fn noise_map(x: f32, y: f32, time: f32) -> f32 {
    const PATCH: f32 = 3.5;
    let (x, y) = (x / PATCH, y / PATCH);
    let (column, row) = (x.floor(), y.floor());
    let (across, down) = (smooth(x - column), smooth(y - row));
    // Far away from the seeds of the keys.
    let corner = |dx: i32, dy: i32| {
        let seed = 10_000 + (column as i32 + dx) * 100 + row as i32 + dy;
        noise(seed, time)
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let top = lerp(corner(0, 0), corner(1, 0), across);
    let bottom = lerp(corner(0, 1), corner(1, 1), across);
    lerp(top, bottom, down)
}

/// Derives key events from sensor data.
pub struct PressDetector([bool; 256]);

impl Default for PressDetector {
    fn default() -> Self {
        Self([false; 256])
    }
}

impl PressDetector {
    /// Returns the keys that went down or up.
    pub fn update(&mut self, keys: &[KeyDepth]) -> Vec<KeyEvent> {
        let mut events = Vec::new();
        for key in keys {
            let held = &mut self.0[usize::from(key.hid)];
            // Two thresholds, so that a key in between does not flicker.
            let pressed = key.depth >= if *held { RELEASE_DEPTH } else { PRESS_DEPTH };
            if pressed != *held {
                *held = pressed;
                events.push(KeyEvent {
                    hid: key.hid,
                    pressed,
                });
            }
        }
        events
    }
}

struct Ripple {
    origin: (f32, f32),
    age: f32,
    hue: f32,
}

/// What the picture depends on apart from settings, time and keys.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    /// Indicators that are currently on.
    pub indicators: BTreeSet<Indicator>,
    /// Loudness for [`Effect::Music`].
    pub levels: Levels,
    /// Colors set by other programs.
    pub remote: KeyColors,
    /// Keys stay dark in effects that light only some keys if their color cannot be mixed.
    pub broken: BrokenLeds,
}

/// State of the running animation.
pub struct EffectRenderer {
    pub live: Live,
    /// Background time. Accumulated, so that changing the speed does not cause jumps.
    time: f32,
    press_time: f32,
    depth: [f32; 256],
    held: [bool; 256],
    glow: [f32; 256],
    heat: [f32; 256],
    ripples: Vec<Ripple>,
}

impl Default for EffectRenderer {
    fn default() -> Self {
        Self {
            live: Live::default(),
            time: 0.0,
            press_time: 0.0,
            depth: [0.0; 256],
            held: [false; 256],
            glow: [0.0; 256],
            heat: [0.0; 256],
            ripples: Vec::new(),
        }
    }
}

impl EffectRenderer {
    /// Feeds the current depth of the analog keys. Only [`PressEffect::Depth`] uses it.
    pub fn set_depths(&mut self, keys: &[KeyDepth]) {
        for key in keys {
            self.depth[usize::from(key.hid)] = key.depth;
        }
    }

    /// Feeds a key that went down or up, for all other press effects.
    pub fn key_event(&mut self, event: KeyEvent) {
        let i = usize::from(event.hid);
        let was_held = std::mem::replace(&mut self.held[i], event.pressed);
        if !event.pressed || was_held {
            return;
        }
        self.glow[i] = 1.0;
        self.heat[i] = (self.heat[i] + 0.12).min(1.0);
        if self.ripples.len() == MAX_RIPPLES {
            self.ripples.remove(0);
        }
        self.ripples.push(Ripple {
            origin: POSITIONS[i],
            age: 0.0,
            hue: self.press_time * 0.37,
        });
    }

    /// All keys are up; called when no more depths will arrive.
    pub fn release_keys(&mut self) {
        self.depth = [0.0; 256];
        self.held = [false; 256];
    }

    /// Whether the picture stays the same until the next key event.
    pub fn is_still(&self, config: &LightingConfig) -> bool {
        let active = |values: &[f32; 256]| values.iter().any(|&value| value > 0.0);
        config.effect.kind == Effect::Static
            && match config.press.kind {
                PressEffect::None => true,
                PressEffect::Fade => !active(&self.glow),
                PressEffect::Ripple => self.ripples.is_empty(),
                PressEffect::Heatmap => !active(&self.heat),
                // New depths are drawn when they arrive.
                PressEffect::Depth => !active(&self.depth),
            }
    }

    /// Advances the animation.
    pub fn advance(&mut self, config: &LightingConfig, seconds: f32) {
        // After a pause continue where it stopped.
        let seconds = seconds.clamp(0.0, 0.25);
        let direction = if config.effect.reverse { -1.0 } else { 1.0 };
        self.time += seconds * rate(config.effect.speed) * direction;
        self.press_time += seconds;
        let step = seconds * rate(config.press.speed);
        for (glow, held) in self.glow.iter_mut().zip(&self.held) {
            *glow = if *held {
                1.0
            } else {
                (*glow - step * 1.5).max(0.0)
            };
        }
        for heat in &mut self.heat {
            *heat = (*heat - step * 0.02).max(0.0);
        }
        for ripple in &mut self.ripples {
            ripple.age += step;
        }
        self.ripples.retain(|ripple| ripple.age < 1.6);
    }

    /// Color of a key right now.
    pub fn color(&self, config: &LightingConfig, hid: u8) -> Color {
        let indicator = config
            .indicators
            .iter()
            .find(|(kind, on)| on.key == hid && self.live.indicators.contains(kind));
        let color = if let Some((_, indicator)) = indicator {
            indicator.color
        } else if let Some(&color) = self.live.remote.get(&hid) {
            color
        } else {
            let background = self.background(config, hid);
            let (color, amount) = self.press_layer(config, hid);
            mix(background, color, amount)
        };
        dim(color, config.brightness)
    }

    fn can_show(&self, hid: u8, color: Color) -> bool {
        self.live
            .broken
            .get(&hid)
            .is_none_or(|led| led.can_show(color))
    }

    fn background(&self, config: &LightingConfig, hid: u8) -> Color {
        let (x, y) = POSITIONS[usize::from(hid)];
        let (seed, time) = (i32::from(hid), self.time);
        let own = config.key(hid);
        // For effects in which a dark key does not stand out, but one in a wrong color does.
        let or_dark = |color: Color| {
            if self.can_show(hid, color) {
                color
            } else {
                Color::default()
            }
        };
        match config.effect.kind {
            Effect::Static => own,
            Effect::Breathing => dim(own, 0.52 - 0.48 * (time * TAU * 0.25).cos()),
            Effect::ColorCycle => config.tint(time * 0.1),
            Effect::RainbowWave => config.tint((x + y * 0.5) / BOARD.0 - time * 0.25),
            Effect::RainbowSwirl => {
                let (dx, dy) = (x - BOARD.0 / 2.0, (y - BOARD.1 / 2.0) * 2.0);
                config.tint(dy.atan2(dx) / TAU + (dx.hypot(dy)) * 0.02 - time * 0.2)
            }
            Effect::Aurora => {
                let wave = (x * 0.35 + time).sin()
                    + (x * 0.17 - time * 0.7 + y * 0.5).sin()
                    + (y * 0.8 + time * 0.4).sin();
                let glow = 0.55 + 0.45 * (x * 0.28 - time * 0.9 + y * 0.3).sin();
                if config.palette.is_empty() {
                    Color::from_hsv([(0.52 + wave * 0.09).rem_euclid(1.0), 0.95, glow])
                } else {
                    dim(config.tint(0.5 + wave * 0.17), glow)
                }
            }
            Effect::Fire => {
                let flicker = 0.6 * noise(seed, time * 6.0) + 0.4 * noise(seed + 999, time * 11.0);
                let heat = (0.15 + y / BOARD.1 * 0.75 + (flicker - 0.5) * 0.9).clamp(0.0, 1.0);
                // Black, red, orange, yellow.
                Color::from_hsv([heat * heat * 0.14, 1.0, (heat * 1.6).min(1.0)])
            }
            Effect::Rain => {
                let column = x.round() as i32;
                let speed = 2.5 + 3.0 * hash(column, 1);
                let length = BOARD.1 + 6.0;
                let head = (time * speed + hash(column, 2) * length).rem_euclid(length);
                // Distance behind the drop, against its direction.
                let behind = if config.effect.reverse {
                    y - (BOARD.1 - head)
                } else {
                    head - y
                };
                let level = if behind < 0.0 {
                    0.0
                } else {
                    (1.0 - behind / 3.5).max(0.0)
                };
                dim(or_dark(own), 0.04 + 0.96 * level * level)
            }
            Effect::Starlight => {
                // Patches of the sky glow a little and have more stars than others.
                let sky = noise_map(x, y, time * 0.35);
                let threshold = 0.62 + (0.5 - sky) * 0.5;
                let twinkle = noise(seed, time * 0.9);
                let level = ((twinkle - threshold) / (1.0 - threshold)).clamp(0.0, 1.0);
                let glow = 0.02 + 0.1 * sky;
                dim(or_dark(own), glow + (1.0 - glow) * smooth(level))
            }
            Effect::Music => {
                let place = if config.effect.reverse {
                    BOARD.0 - x
                } else {
                    x
                } / BOARD.0;
                let band = (place * BANDS as f32) as usize;
                let height = self.live.levels[band.min(BANDS - 1)] * BOARD.1;
                // The top key of a bar is dimmed to show parts of a row.
                let level = (height - (BOARD.1 - y) + 0.5).clamp(0.0, 1.0);
                dim(or_dark(config.tint(place * 0.85)), level)
            }
        }
    }

    /// Color of the press layer and how much it covers the background.
    fn press_layer(&self, config: &LightingConfig, hid: u8) -> (Color, f32) {
        let press = &config.press;
        let i = usize::from(hid);
        let own = |shift: f32| {
            if press.rainbow {
                hue(self.press_time * 0.15 + shift)
            } else {
                press.color
            }
        };
        let (x, y) = POSITIONS[i];
        let one_color = !press.rainbow && press.kind != PressEffect::Heatmap;
        if one_color && !self.can_show(hid, press.color) {
            return (press.color, 0.0);
        }
        match press.kind {
            PressEffect::None => (press.color, 0.0),
            PressEffect::Fade => (own(x / BOARD.0), self.glow[i]),
            PressEffect::Depth => {
                // Travel is mostly short, so make the first part visible.
                let level = self.depth[i].clamp(0.0, 1.0);
                let color = if press.rainbow {
                    // Green when barely touched, red at the bottom.
                    hue(0.33 * (1.0 - level))
                } else {
                    press.color
                };
                (color, level.sqrt())
            }
            PressEffect::Heatmap => {
                let heat = self.heat[i];
                (
                    hue(0.66 * (1.0 - heat)),
                    if heat > 0.0 { 0.85 } else { 0.0 },
                )
            }
            PressEffect::Ripple => self
                .ripples
                .iter()
                .map(|ripple| {
                    let distance = (x - ripple.origin.0).hypot(y - ripple.origin.1);
                    let ring = 1.0 - (distance - ripple.age * 9.0).abs() / 1.4;
                    let strength = ring.max(0.0) * (1.0 - ripple.age / 1.6);
                    let color = if press.rainbow {
                        hue(ripple.hue + distance * 0.05)
                    } else {
                        press.color
                    };
                    (color, strength)
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap_or((press.color, 0.0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u8 = 0x1A;
    const P: u8 = 0x13;

    fn config(effect: Effect, press: PressEffect) -> LightingConfig {
        LightingConfig {
            base: Color::new(0, 0, 200),
            effect: EffectConfig {
                kind: effect,
                ..Default::default()
            },
            press: PressConfig {
                kind: press,
                color: Color::new(255, 0, 0),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn press(renderer: &mut EffectRenderer, hid: u8, depth: f32) {
        renderer.set_depths(&[KeyDepth { hid, raw: 0, depth }]);
        renderer.key_event(KeyEvent {
            hid,
            pressed: depth > 0.0,
        });
    }

    #[test]
    fn static_shows_key_colors_and_brightness() {
        let mut config = config(Effect::Static, PressEffect::None);
        config.per_key.insert(W, Color::new(100, 50, 0));
        let renderer = EffectRenderer::default();
        assert!(!config.is_animated());
        assert_eq!(renderer.color(&config, P), config.base);
        config.brightness = 0.5;
        assert_eq!(renderer.color(&config, W), Color::new(50, 25, 0));
    }

    #[test]
    fn every_background_moves_and_differs_from_black() {
        for (effect, name) in Effect::ALL.into_iter().skip(1) {
            let config = config(effect, PressEffect::None);
            assert!(config.is_animated());
            let mut renderer = EffectRenderer::default();
            let keys: Vec<u8> = (0x04..=0x31).collect();
            let picture = |renderer: &EffectRenderer| {
                keys.iter()
                    .map(|&hid| renderer.color(&config, hid))
                    .collect::<Vec<_>>()
            };
            let before = picture(&renderer);
            let mut lit = false;
            for _ in 0..60 {
                // Comes from the speakers; the other effects ignore it.
                renderer.live.levels = [0.8; BANDS];
                renderer.advance(&config, 0.033);
                lit |= picture(&renderer)
                    .iter()
                    .any(|color| color.r.max(color.g).max(color.b) > 100);
            }
            assert_ne!(before, picture(&renderer), "{name}");
            assert!(lit, "{name}");
        }
    }

    #[test]
    fn noise_does_not_turn_for_all_keys_at_once() {
        const STEP: f32 = 0.05;
        let keys = 0x04..=0x65;
        let rises = |seed, frame: i32| {
            let time = frame as f32 * STEP;
            noise(seed, time + STEP) > noise(seed, time)
        };
        let mut total = 0;
        for frame in 0..400 {
            let turns = keys
                .clone()
                .filter(|&seed| rises(seed, frame) != rises(seed, frame + 1))
                .count();
            assert!(turns < keys.clone().count() / 5, "{turns} in frame {frame}");
            total += turns;
        }
        assert!(total > 0);
    }

    #[test]
    fn fade_lights_the_key_and_ends() {
        let config = config(Effect::Static, PressEffect::Fade);
        let mut renderer = EffectRenderer::default();
        press(&mut renderer, W, 1.0);
        renderer.advance(&config, 0.03);
        assert_eq!(renderer.color(&config, W), config.press.color);
        assert_eq!(renderer.color(&config, P), config.base);
        press(&mut renderer, W, 0.0);
        for _ in 0..100 {
            renderer.advance(&config, 0.03);
        }
        assert_eq!(renderer.color(&config, W), config.base);
    }

    #[test]
    fn ripple_reaches_other_keys_later_and_ends() {
        let config = config(Effect::Static, PressEffect::Ripple);
        let mut renderer = EffectRenderer::default();
        press(&mut renderer, W, 1.0);
        renderer.advance(&config, 0.01);
        assert_ne!(renderer.color(&config, W), config.base);
        assert_eq!(renderer.color(&config, P), config.base);
        let mut seen = false;
        for _ in 0..100 {
            // Holding the key must not start new ripples.
            press(&mut renderer, W, 1.0);
            renderer.advance(&config, 0.03);
            seen |= renderer.color(&config, P) != config.base;
        }
        assert!(seen);
        assert!(renderer.is_still(&config));
    }

    #[test]
    fn depth_follows_the_key() {
        let config = config(Effect::Static, PressEffect::Depth);
        let mut renderer = EffectRenderer::default();
        press(&mut renderer, W, 0.3);
        let light = renderer.color(&config, W);
        press(&mut renderer, W, 1.0);
        assert_eq!(renderer.color(&config, W), config.press.color);
        assert!(light.r > 0 && light.r < 255);
        renderer.release_keys();
        assert_eq!(renderer.color(&config, W), config.base);
    }

    #[test]
    fn palette_blends_and_repeats() {
        let mut config = config(Effect::RainbowWave, PressEffect::None);
        config.palette = vec![Color::new(200, 0, 0), Color::new(0, 0, 200)];
        assert_eq!(config.tint(0.0), Color::new(200, 0, 0));
        assert_eq!(config.tint(0.25), Color::new(100, 0, 100));
        assert_eq!(config.tint(0.5), Color::new(0, 0, 200));
        assert_eq!(config.tint(-1.0), config.tint(2.0));
        let renderer = EffectRenderer::default();
        assert_eq!(renderer.color(&config, W).g, 0);
    }

    #[test]
    fn indicators_cover_other_programs_and_those_the_effects() {
        let mut config = config(Effect::RainbowWave, PressEffect::None);
        let (white, green) = (Color::new(255, 255, 255), Color::new(0, 255, 0));
        config.indicators.insert(
            Indicator::MicMuted,
            IndicatorKey {
                key: W,
                color: white,
            },
        );
        let mut renderer = EffectRenderer::default();
        renderer.live.remote = [(W, green), (P, green)].into();
        assert_eq!(renderer.color(&config, W), green);
        renderer.live.indicators.insert(Indicator::MicMuted);
        assert_eq!(renderer.color(&config, W), white);
        assert_eq!(renderer.color(&config, P), green);
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains(r##""mic_muted":{"key":"0x1A""##), "{json}");
        assert_eq!(
            serde_json::from_str::<LightingConfig>(&json).unwrap(),
            config
        );
    }

    #[test]
    fn broken_leds_only_rule_out_colors_that_need_them() {
        let no_red = BrokenLed {
            red: true,
            ..Default::default()
        };
        assert!(!no_red.can_show(Color::new(140, 0, 255)));
        assert!(!no_red.can_show(Color::new(255, 0, 0)));
        assert!(!no_red.can_show(Color::new(2, 2, 2)));
        assert!(no_red.can_show(Color::new(0, 120, 255)));
        assert!(no_red.can_show(Color::new(10, 0, 255)));
        assert!(no_red.can_show(Color::default()));
        assert!(BrokenLed::default().can_show(Color::new(255, 255, 255)));
    }

    #[test]
    fn keys_that_cannot_mix_their_color_do_not_flash() {
        let purple = Color::new(140, 0, 255);
        let mut renderer = EffectRenderer::default();
        *renderer
            .live
            .broken
            .entry(W)
            .or_default()
            .channel(Channel::Red) = true;
        for effect in [Effect::Starlight, Effect::Rain] {
            let mut config = config(effect, PressEffect::None);
            config.base = purple;
            let mut others_lit = false;
            for _ in 0..200 {
                renderer.advance(&config, 0.1);
                assert_eq!(renderer.color(&config, W), Color::default());
                others_lit |= renderer.color(&config, P).b > 100;
            }
            assert!(others_lit);
            // A color without red still works.
            config.base = Color::new(0, 0, 255);
            assert_ne!(renderer.color(&config, W), Color::default());
        }

        // Key presses in red leave the background alone; the key next to it is fine.
        let mut config = config(Effect::Static, PressEffect::Fade);
        press(&mut renderer, W, 1.0);
        press(&mut renderer, P, 1.0);
        assert_eq!(renderer.color(&config, W), config.base);
        assert_eq!(renderer.color(&config, P), config.press.color);
        // Effects that always light everything are not changed.
        config.press.kind = PressEffect::None;
        config.base = purple;
        assert_eq!(renderer.color(&config, W), purple);
    }

    #[test]
    fn indicators_of_older_versions_are_skipped() {
        let config: LightingConfig = serde_json::from_str(
            r##"{"indicators":{"caps_lock":{"key":"0x39","color":"#FF0000"},
                               "mic_muted":{"key":"0x48","color":"#FF0000"}}}"##,
        )
        .unwrap();
        assert!(config.indicators.keys().eq([&Indicator::MicMuted]));
    }

    #[test]
    fn old_profiles_without_effects_are_static() {
        let config: LightingConfig = serde_json::from_str(r##"{"base":"#112233"}"##).unwrap();
        assert!(!config.is_animated());
        assert_eq!(config.brightness, 1.0);
    }
}
