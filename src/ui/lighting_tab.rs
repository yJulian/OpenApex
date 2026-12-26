//! Per-key colors and effects.

use std::collections::BTreeSet;
use std::time::Instant;

use gpui::{Context, Entity, Rgba, div, prelude::*, px, rgb};

use super::components::{
    ButtonStyle, button, field, hint, labelled_slider, panel, segmented, slider, toggle, tooltip,
};
use super::keyboard::{KeyTile, keyboard};
use super::root::RootView;
use super::text_field::TextField;
use super::theme;
use crate::effects::{
    BrokenLed, BrokenLeds, Channel, Effect, EffectRenderer, Indicator, IndicatorKey,
    LightingConfig, MAX_PALETTE, PressEffect,
};
use crate::hid::HidCommand;
use crate::protocol::keys::full_keys;
use crate::protocol::lighting::Color;
use crate::protocol::{Support, has_numpad};

/// Pixels per key unit; the full-size board is 22.5 units wide.
pub const FULL_UNIT: f32 = 40.0;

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

/// Ready-made palettes; the first one stands for the built-in colors.
const PALETTES: [(&str, &[Color]); 5] = [
    ("Rainbow", &[]),
    (
        "Sunset",
        &[
            Color::new(255, 60, 0),
            Color::new(255, 0, 90),
            Color::new(110, 0, 200),
        ],
    ),
    (
        "Ocean",
        &[
            Color::new(0, 40, 255),
            Color::new(0, 200, 255),
            Color::new(0, 255, 150),
        ],
    ),
    ("Neon", &[Color::new(255, 0, 200), Color::new(0, 220, 255)]),
    (
        "Lava",
        &[
            Color::new(255, 0, 0),
            Color::new(255, 120, 0),
            Color::new(60, 0, 0),
        ],
    ),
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

/// State of the page.
pub struct LightingState {
    pub config: LightingConfig,
    /// Whether the keyboard shows our colors instead of its own lighting.
    pub active: bool,
    pub selected: BTreeSet<u8>,
    /// Whether the color controls edit the key press color instead of the keys.
    pub editing_press: bool,
    /// Slider positions. Kept separately because grays have no hue of their own.
    pub hsv: [f32; 3],
    pub hex: Entity<TextField>,
    /// Runs the same effects as the keyboard, for the picture on the screen.
    pub preview: EffectRenderer,
    pub preview_time: Instant,
    pub preview_still: bool,
    /// LEDs of the connected keyboard that the user marked as broken.
    pub broken: BrokenLeds,
    /// Color all keys show while the user looks for broken LEDs.
    pub test: Option<Channel>,
}

fn rgba(color: Color) -> Rgba {
    rgb(u32::from_be_bytes([0, color.r, color.g, color.b]))
}

/// Small clickable color.
fn swatch(id: impl Into<gpui::ElementId>, color: Color) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(26.0))
        .flex_none()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .bg(rgba(color))
        .cursor_pointer()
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
        if lighting.editing_press {
            return lighting.config.press.color;
        }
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

    /// Changes the lighting and sends it.
    fn edit_lighting(&mut self, change: impl FnOnce(&mut LightingConfig), cx: &mut Context<Self>) {
        change(&mut self.lighting.config);
        self.lighting.active = true;
        self.lighting.preview.release_keys();
        self.send_hid(HidCommand::SetLighting(Box::new(
            self.lighting.config.clone(),
        )));
        cx.notify();
    }

    /// Colors the selected keys, or the whole keyboard if nothing is selected.
    fn paint_keys(&mut self, color: Color, cx: &mut Context<Self>) {
        let editing_press = self.lighting.editing_press;
        let selected = self.lighting.selected.clone();
        self.edit_lighting(
            |config| {
                if editing_press {
                    config.press.color = color;
                } else if selected.is_empty() {
                    config.base = color;
                    config.per_key.clear();
                } else {
                    config
                        .per_key
                        .extend(selected.into_iter().map(|hid| (hid, color)));
                }
            },
            cx,
        );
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
                                        this.lighting.editing_press = false;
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
                        full_keys(self.layout(), self.has_numpad()),
                        FULL_UNIT,
                        |hid| {
                            let color = if lighting.active {
                                lighting.preview.color(&lighting.config, hid)
                            } else {
                                lighting.config.key(hid)
                            };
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
                            this.lighting.editing_press = false;
                            this.sync_color_controls(cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .items_start()
                    .child(self.render_effects(cx).flex_1().min_w_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(self.render_color_controls(cx))
                            .child(self.render_indicators(cx))
                            .child(self.render_broken_leds(support.is_available(), cx)),
                    ),
            )
            .child(self.render_lighting_footer(support.is_available(), cx))
    }

    /// Starts, continues or ends the search for broken LEDs.
    pub(super) fn set_led_test(&mut self, test: Option<Channel>, cx: &mut Context<Self>) {
        self.lighting.test = test;
        self.send_hid(HidCommand::TestLeds(test.map(Channel::color)));
        cx.notify();
    }

    /// Uses what is stored for the connected keyboard.
    pub(super) fn load_broken_leds(&mut self) {
        self.lighting.broken = self
            .real_pid()
            .and_then(|pid| self.profiles.settings.keyboards.get(&pid))
            .map(|keyboard| keyboard.broken_leds.clone())
            .unwrap_or_default();
        self.send_broken_leds();
    }

    fn send_broken_leds(&self) {
        self.send_hid(HidCommand::SetBrokenLeds(self.lighting.broken.clone()));
    }

    /// Marks LEDs and stores that, except for the simulated keyboard.
    fn edit_broken_leds(&mut self, change: impl FnOnce(&mut BrokenLeds), cx: &mut Context<Self>) {
        change(&mut self.lighting.broken);
        self.lighting
            .broken
            .retain(|_, led| *led != BrokenLed::default());
        self.send_broken_leds();
        if let Some(pid) = self.real_pid() {
            let broken = self.lighting.broken.clone();
            self.change_settings(
                |settings| settings.keyboards.entry(pid).or_default().broken_leds = broken,
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn toggle_broken_led(&mut self, hid: u8, channel: Channel, cx: &mut Context<Self>) {
        self.edit_broken_leds(
            |broken| {
                let led = broken.entry(hid).or_default().channel(channel);
                *led = !*led;
            },
            cx,
        );
    }

    fn render_broken_leds(&self, supported: bool, cx: &mut Context<Self>) -> gpui::Div {
        let count = self.lighting.broken.len();
        panel("Broken LEDs")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(button(
                        "led-test",
                        "Check LEDs...",
                        ButtonStyle::Normal,
                        supported,
                        cx.listener(|this, _, _, cx| {
                            this.set_led_test(Some(Channel::Red), cx);
                        }),
                    ))
                    .child(div().text_color(theme::muted()).child(match count {
                        0 => "No key marked".to_owned(),
                        1 => "1 key marked".to_owned(),
                        count => format!("{count} keys marked"),
                    })),
            )
            .child(hint(
                "Marked keys stay dark in Starlight, Rain, Music and key press effects when they cannot mix the color. Effects that light all keys are not changed.",
            ))
    }

    /// Replaces the page while all keys show one color.
    pub(super) fn render_led_test(
        &self,
        channel: Channel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let position = Channel::ALL.iter().position(|&(c, _)| c == channel);
        let next = position.and_then(|i| Channel::ALL.get(i + 1));
        let name = position.map_or("", |i| Channel::ALL[i].1).to_lowercase();
        let broken = &self.lighting.broken;
        panel("Check LEDs")
            .child(format!(
                "All keys should be {name} now. Click every key that stays dark or is much too dim."
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(segmented(
                        "led-channel",
                        &Channel::ALL,
                        channel,
                        cx.listener(|this, channel: &Channel, _, cx| {
                            this.set_led_test(Some(*channel), cx);
                        }),
                    ))
                    .when_some(next.copied(), |this, (next, label)| {
                        this.child(button(
                            "led-next",
                            format!("Next: {label}"),
                            ButtonStyle::Primary,
                            true,
                            cx.listener(move |this, _, _, cx| this.set_led_test(Some(next), cx)),
                        ))
                    })
                    .child(button(
                        "led-done",
                        "Done",
                        if next.is_none() {
                            ButtonStyle::Primary
                        } else {
                            ButtonStyle::Normal
                        },
                        true,
                        cx.listener(|this, _, _, cx| this.set_led_test(None, cx)),
                    ))
                    .child(button(
                        "led-reset",
                        "Remove all marks",
                        ButtonStyle::Normal,
                        !broken.is_empty(),
                        cx.listener(|this, _, _, cx| {
                            this.edit_broken_leds(BrokenLeds::clear, cx);
                        }),
                    )),
            )
            .child(keyboard(
                &self.labels,
                full_keys(self.layout(), self.has_numpad()),
                FULL_UNIT,
                |hid| {
                    let is_broken = broken
                        .get(&hid)
                        .is_some_and(|&(mut led)| *led.channel(channel));
                    let color = if is_broken {
                        Color::default()
                    } else {
                        channel.color()
                    };
                    KeyTile {
                        color: Some((rgba(color), contrast(color))),
                        selected: is_broken,
                        ..Default::default()
                    }
                },
                cx.listener(move |this, hid: &u8, _, cx| {
                    this.toggle_broken_led(*hid, channel, cx);
                }),
            ))
            .child(hint(
                "Marks are stored on this computer for this keyboard model, not in profiles.",
            ))
    }

    /// Whether the connected board has a numpad; assumed if none is connected.
    pub(super) fn has_numpad(&self) -> bool {
        self.connection
            .as_ref()
            .is_none_or(|connection| has_numpad(connection.interface.pid))
    }

    fn render_effects(&self, cx: &mut Context<Self>) -> gpui::Div {
        let config = &self.lighting.config;
        let (effect, press) = (config.effect, config.press);
        let percent = |value: f32| format!("{:.0} %", value * 100.0);
        panel("Effects")
            .child(hint("Background"))
            .child(segmented(
                "effect",
                &Effect::ALL,
                effect.kind,
                cx.listener(|this, kind: &Effect, _, cx| {
                    let kind = *kind;
                    this.edit_lighting(|config| config.effect.kind = kind, cx);
                }),
            ))
            .when(effect.kind.uses_palette(), |this| {
                this.child(self.render_palette(cx))
            })
            .when(effect.kind != Effect::Static, |this| {
                this.when(effect.kind != Effect::Music, |this| {
                    this.child(labelled_slider(
                        "Speed",
                        percent(effect.speed),
                        slider(
                            "effect-speed",
                            effect.speed,
                            cx.listener(|this, value: &f32, _, cx| {
                                let value = *value;
                                this.edit_lighting(|config| config.effect.speed = value, cx);
                            }),
                        ),
                    ))
                })
                .child(toggle(
                    "effect-reverse",
                    "Reverse direction",
                    effect.reverse,
                    true,
                    cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.edit_lighting(|config| config.effect.reverse = on, cx);
                    }),
                ))
            })
            .child(hint("When keys are pressed"))
            .child(segmented(
                "press-effect",
                &PressEffect::ALL,
                press.kind,
                cx.listener(|this, kind: &PressEffect, _, cx| {
                    let kind = *kind;
                    if kind == PressEffect::None && this.lighting.editing_press {
                        this.lighting.editing_press = false;
                        this.sync_color_controls(cx);
                    }
                    this.edit_lighting(|config| config.press.kind = kind, cx);
                }),
            ))
            .when(press.kind != PressEffect::None, |this| {
                this.when(press.kind != PressEffect::Depth, |this| {
                    this.child(labelled_slider(
                        "Fade speed",
                        percent(press.speed),
                        slider(
                            "press-speed",
                            press.speed,
                            cx.listener(|this, value: &f32, _, cx| {
                                let value = *value;
                                this.edit_lighting(|config| config.press.speed = value, cx);
                            }),
                        ),
                    ))
                })
                .when(press.kind != PressEffect::Heatmap, |this| {
                    this.child(toggle(
                        "press-rainbow",
                        "Rainbow colors",
                        press.rainbow,
                        true,
                        cx.listener(|this, on: &bool, _, cx| {
                            let on = *on;
                            this.edit_lighting(|config| config.press.rainbow = on, cx);
                        }),
                    ))
                })
                .when(press.kind == PressEffect::Depth, |this| {
                    this.child(hint(
                        "Reads the sensors all the time, and works only for keys with analog switches. The other effects do without.",
                    ))
                })
            })
            .child(labelled_slider(
                "Brightness",
                percent(config.brightness),
                slider(
                    "light-brightness",
                    config.brightness,
                    cx.listener(|this, value: &f32, _, cx| {
                        let value = *value;
                        this.edit_lighting(|config| config.brightness = value, cx);
                    }),
                ),
            ))
    }

    /// Colors of the effects that do not use the key colors.
    fn render_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &self.lighting.config.palette;
        let new_color = self.edited_color();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(PALETTES.iter().enumerate().map(|(i, &(name, colors))| {
                        button(
                            ("palette", i),
                            name,
                            if palette.as_slice() == colors {
                                ButtonStyle::Active
                            } else {
                                ButtonStyle::Normal
                            },
                            true,
                            cx.listener(move |this, _, _, cx| {
                                this.edit_lighting(|config| config.palette = colors.to_vec(), cx);
                            }),
                        )
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(palette.iter().enumerate().map(|(i, &color)| {
                        swatch(("palette-color", i), color)
                            .tooltip(tooltip("Remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.edit_lighting(
                                    |config| {
                                        config.palette.remove(i);
                                    },
                                    cx,
                                );
                            }))
                    }))
                    .child(button(
                        "palette-add",
                        format!("Add #{}", new_color.to_hex()),
                        ButtonStyle::Normal,
                        palette.len() < MAX_PALETTE,
                        cx.listener(move |this, _, _, cx| {
                            this.edit_lighting(|config| config.palette.push(new_color), cx);
                        }),
                    )),
            )
    }

    fn render_indicators(&self, cx: &mut Context<Self>) -> gpui::Div {
        let config = &self.lighting.config;
        let selected = self.lighting.selected.first().copied();
        let new_color = self.edited_color();
        panel("Status keys")
            .children(
                Indicator::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(i, (indicator, label, default_key))| {
                        let current = config.indicators.get(&indicator).copied();
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .h(px(32.0))
                            .child(div().w(px(200.0)).flex_none().child(toggle(
                                ("indicator", i),
                                label,
                                current.is_some(),
                                true,
                                cx.listener(move |this, on: &bool, _, cx| {
                                    let on = *on;
                                    this.edit_lighting(
                                        |config| {
                                            if on {
                                                config.indicators.insert(
                                                    indicator,
                                                    IndicatorKey {
                                                        key: default_key,
                                                        color: Color::new(255, 0, 0),
                                                    },
                                                );
                                            } else {
                                                config.indicators.remove(&indicator);
                                            }
                                        },
                                        cx,
                                    );
                                }),
                            )))
                            .when_some(current, |this, current| {
                                let set = move |this: &mut Self,
                                                value: IndicatorKey,
                                                cx: &mut Context<Self>| {
                                    this.edit_lighting(
                                        |config| {
                                            config.indicators.insert(indicator, value);
                                        },
                                        cx,
                                    );
                                };
                                this.child(
                                    swatch(("indicator-color", i), current.color)
                                        .tooltip(tooltip("Use the color from above"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let color = new_color;
                                            set(this, IndicatorKey { color, ..current }, cx);
                                        })),
                                )
                                .child(
                                    button(
                                        ("indicator-key", i),
                                        format!("Key: {}", self.labels.get(current.key)),
                                        ButtonStyle::Normal,
                                        selected.is_some(),
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(key) = selected {
                                                set(this, IndicatorKey { key, ..current }, cx);
                                            }
                                        }),
                                    )
                                    .tooltip(tooltip("Use the selected key")),
                                )
                            })
                    }),
            )
            .child(hint(
                "A key gets this color while the state is on. Select a key in the picture to use another one.",
            ))
    }

    fn render_color_controls(&self, cx: &mut Context<Self>) -> gpui::Div {
        let lighting = &self.lighting;
        let config = &lighting.config;
        let [hue, saturation, value] = lighting.hsv;
        let channel = |id: &'static str, index: usize, position: f32| {
            slider(
                id,
                position,
                cx.listener(move |this, value: &f32, _, cx| this.set_hsv(index, *value, cx)),
            )
        };
        let has_press_color = config.needs_presses()
            && config.press.kind != PressEffect::Heatmap
            && !config.press.rainbow;
        let ignored = !lighting.editing_press && !config.effect.kind.uses_key_colors();
        panel("Color")
            .when(has_press_color || lighting.editing_press, |this| {
                this.child(field(
                    "Color of",
                    segmented(
                        "color-target",
                        &[(false, "Keys"), (true, "Key presses")],
                        lighting.editing_press,
                        cx.listener(|this, press: &bool, _, cx| {
                            this.lighting.editing_press = *press;
                            this.sync_color_controls(cx);
                        }),
                    ),
                ))
            })
            .child(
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
            )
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
                "Value",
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
            .when(ignored, |this| {
                this.child(hint(
                    "The selected background has its own colors. Key colors are used by Static, Breathing, Rain and Starlight.",
                ))
            })
    }

    fn render_lighting_footer(&self, supported: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.lighting.active;
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(if active {
                button(
                    "light-release",
                    "Restore the keyboard's own lighting",
                    ButtonStyle::Normal,
                    supported,
                    cx.listener(|this, _, _, cx| {
                        this.lighting.active = false;
                        this.send_hid(HidCommand::ReleaseLighting);
                        cx.notify();
                    }),
                )
            } else {
                button(
                    "light-activate",
                    "Use these colors",
                    ButtonStyle::Primary,
                    supported,
                    cx.listener(|this, _, _, cx| this.edit_lighting(|_| {}, cx)),
                )
            })
            .child(hint(
                "Nothing is stored on the keyboard. OpenApex sends the colors again after a reconnect or restart.",
            ))
    }
}
