//! Per-key colors.

use std::collections::BTreeSet;

use gpui::{Context, Entity, Rgba, div, prelude::*, px, rgb};

use super::components::{ButtonStyle, button, field, hint, labelled_slider, panel, slider};
use super::keyboard::{KeyTile, keyboard};
use super::root::RootView;
use super::text_field::TextField;
use super::theme;
use crate::hid::HidCommand;
use crate::protocol::keys::full_rows;
use crate::protocol::lighting::{Color, LightingConfig};
use crate::protocol::{Support, has_numpad};

/// Pixels per key unit; the full-size board is 22.5 units wide.
const UNIT: f32 = 40.0;

const PRESETS: [Color; 10] = [
    Color::new(255, 255, 255),
    Color::new(255, 0, 0),
    Color::new(255, 80, 0),
    Color::new(255, 200, 0),
    Color::new(0, 255, 0),
    Color::new(0, 255, 200),
    Color::new(0, 120, 255),
    Color::new(0, 0, 255),
    Color::new(140, 0, 255),
    Color::new(255, 0, 120),
];

const GROUPS: [(&str, &[u8]); 3] = [
    ("WASD", &[0x1A, 0x04, 0x16, 0x07]),
    (
        "F keys",
        &[
            0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45,
        ],
    ),
    ("Arrows", &[0x4F, 0x50, 0x51, 0x52]),
];

/// State of the tab.
pub struct LightingState {
    pub config: LightingConfig,
    /// Whether the keyboard shows our colors instead of its own lighting.
    pub active: bool,
    pub selected: BTreeSet<u8>,
    /// Slider positions. Kept separately because grays have no hue of their own.
    pub hsv: [f32; 3],
    pub hex: Entity<TextField>,
}

fn rgba(color: Color) -> Rgba {
    rgb(u32::from_be_bytes([0, color.r, color.g, color.b]))
}

/// Black or white, whichever is readable on `color`.
fn contrast(color: Color) -> Rgba {
    let luma = 0.3 * f32::from(color.r) + 0.59 * f32::from(color.g) + 0.11 * f32::from(color.b);
    rgb(if luma > 130.0 { 0x000000 } else { 0xFFFFFF })
}

impl RootView {
    /// Color shown by the controls: that of the first selected key, or the base color.
    fn edited_color(&self) -> Color {
        let lighting = &self.lighting;
        lighting
            .selected
            .first()
            .map_or(lighting.config.base, |&hid| lighting.config.key(hid))
    }

    /// Makes the controls show the color of the current selection.
    pub(super) fn sync_color_controls(&mut self, cx: &mut Context<Self>) {
        let color = self.edited_color();
        self.lighting.hsv = color.to_hsv();
        self.show_hex(color, cx);
        cx.notify();
    }

    fn show_hex(&self, color: Color, cx: &mut Context<Self>) {
        self.lighting
            .hex
            .update(cx, |field, cx| field.set_text(&color.to_hex(), cx));
    }

    /// Colors the selected keys, or the whole keyboard if nothing is selected.
    fn paint_keys(&mut self, color: Color, cx: &mut Context<Self>) {
        let LightingState {
            config, selected, ..
        } = &mut self.lighting;
        if selected.is_empty() {
            config.base = color;
            config.per_key.clear();
        }
        for &hid in selected.iter() {
            config.per_key.insert(hid, color);
        }
        self.lighting.active = true;
        self.send_hid(HidCommand::SetLighting(Box::new(
            self.lighting.config.clone(),
        )));
        cx.notify();
    }

    fn set_hsv(&mut self, channel: usize, value: f32, cx: &mut Context<Self>) {
        self.lighting.hsv[channel] = value;
        let color = Color::from_hsv(self.lighting.hsv);
        self.paint_keys(color, cx);
        self.show_hex(color, cx);
    }

    /// Called whenever the hex field changes, including changes made by [`Self::show_hex`].
    pub(super) fn hex_changed(&mut self, cx: &mut Context<Self>) {
        let Some(color) = Color::from_hex(self.lighting.hex.read(cx).text()) else {
            return;
        };
        if color != self.edited_color() {
            self.lighting.hsv = color.to_hsv();
            self.paint_keys(color, cx);
        }
    }

    pub(super) fn render_lighting(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lighting = &self.lighting;
        let support = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .map_or(Support::Unsupported, |capabilities| capabilities.lighting);
        let numpad = self
            .connection
            .as_ref()
            .is_none_or(|connection| has_numpad(connection.interface.pid));
        let status = if self.connection.is_none() {
            "No keyboard connected.".to_owned()
        } else if !support.is_available() {
            "No lighting command is known for this device.".to_owned()
        } else {
            match lighting.selected.len() {
                0 => "Coloring all keys. Click keys to color them individually.".to_owned(),
                1 => "Coloring 1 key".to_owned(),
                count => format!("Coloring {count} keys"),
            }
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                panel("Lighting")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .children(GROUPS.into_iter().enumerate().map(|(i, (label, keys))| {
                                button(
                                    ("light-group", i),
                                    label,
                                    ButtonStyle::Normal,
                                    true,
                                    cx.listener(move |this, _, _, cx| {
                                        this.lighting.selected = keys.iter().copied().collect();
                                        this.sync_color_controls(cx);
                                    }),
                                )
                            }))
                            .child(button(
                                "light-clear",
                                "Clear selection",
                                ButtonStyle::Normal,
                                !lighting.selected.is_empty(),
                                cx.listener(|this, _, _, cx| {
                                    this.lighting.selected.clear();
                                    this.sync_color_controls(cx);
                                }),
                            ))
                            .child(div().text_color(theme::muted()).child(status)),
                    )
                    .child(keyboard(
                        &self.labels,
                        full_rows(self.is_iso(), numpad),
                        UNIT,
                        |hid| {
                            let color = lighting.config.key(hid);
                            KeyTile {
                                color: Some((rgba(color), contrast(color))),
                                selected: lighting.selected.contains(&hid),
                                dimmed: !lighting.active,
                                ..Default::default()
                            }
                        },
                        cx.listener(|this, hid: &u8, _, cx| {
                            if !this.lighting.selected.remove(hid) {
                                this.lighting.selected.insert(*hid);
                            }
                            this.sync_color_controls(cx);
                        }),
                    )),
            )
            .child(self.render_color_controls(support.is_available(), cx))
    }

    fn render_color_controls(&self, supported: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let lighting = &self.lighting;
        let [hue, saturation, value] = lighting.hsv;
        let channel = |id: &'static str, index: usize, position: f32| {
            slider(
                id,
                position,
                cx.listener(move |this, value: &f32, _, cx| this.set_hsv(index, *value, cx)),
            )
        };
        panel("Color")
            .child(field(
                "Presets",
                div()
                    .flex()
                    .gap_2()
                    .children(PRESETS.into_iter().enumerate().map(|(i, color)| {
                        div()
                            .id(("preset", i))
                            .size(px(26.0))
                            .rounded_md()
                            .border_1()
                            .border_color(theme::border())
                            .bg(rgba(color))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.lighting.hsv = color.to_hsv();
                                this.paint_keys(color, cx);
                                this.show_hex(color, cx);
                            }))
                    })),
            ))
            .child(labelled_slider(
                "Hue",
                format!("{:.0}°", hue * 360.0),
                channel("hue", 0, hue),
            ))
            .child(labelled_slider(
                "Saturation",
                format!("{:.0} %", saturation * 100.0),
                channel("saturation", 1, saturation),
            ))
            .child(labelled_slider(
                "Brightness",
                format!("{:.0} %", value * 100.0),
                channel("brightness", 2, value),
            ))
            .child(field(
                "Hex",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(26.0))
                            .rounded_md()
                            .border_1()
                            .border_color(theme::border())
                            .bg(rgba(self.edited_color())),
                    )
                    .child(div().w(px(110.0)).child(lighting.hex.clone())),
            ))
            .child(
                div().flex().child(button(
                    "light-release",
                    "Restore the keyboard's own lighting",
                    ButtonStyle::Normal,
                    supported && lighting.active,
                    cx.listener(|this, _, _, cx| {
                        this.lighting.active = false;
                        this.send_hid(HidCommand::ReleaseLighting);
                        cx.notify();
                    }),
                )),
            )
            .child(hint(
                "Changes are shown immediately and are not stored on the keyboard. OpenApex remembers them and sends them again after a reconnect or restart.",
            ))
    }
}
