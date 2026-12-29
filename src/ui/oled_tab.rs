//! OLED content, GIF player, preview and burn-in protection.

use std::time::Duration;

use gpui::{Context, div, prelude::*, px};

use super::components::{
    ButtonStyle, button, field, hint, labelled_slider, panel, segmented, slider, toggle,
};
use super::preview::{oled_preview, wear_preview};
use super::root::RootView;
use super::theme;
use crate::hid::HidCommand;
use crate::oled::convert::{ConvertOptions, MonoMode, ScaleMode};
use crate::oled::engine::{OledCommand, OledSource};
use crate::oled::playback::SPEED_RANGE;

fn format_hours(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    format!("{} h {:02} min", minutes / 60, minutes % 60)
}

impl RootView {
    pub(super) fn render_oled(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(oled_preview(&self.oled.frame, 5.0))
                    .child(self.render_source(cx)),
            )
            .when(self.oled.source == OledSource::Gif, |this| {
                this.child(
                    div()
                        .flex()
                        .gap_4()
                        .items_start()
                        .child(self.render_player(cx).flex_1())
                        .child(self.render_conversion(cx).flex_1()),
                )
            })
            .child(self.render_protection(cx))
    }

    fn render_protection(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let wear = &self.oled.wear;
        let value = |label, time| field(label, format_hours(time));
        panel("Burn-in protection").child(
            div()
                .flex()
                .gap_4()
                .child(wear_preview(wear, 3.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(toggle(
                            "protection",
                            "Move the picture to less used pixels",
                            self.profiles.settings.oled_protection,
                            true,
                            cx.listener(|this, on: &bool, _, cx| {
                                let on = *on;
                                this.change_settings(|settings| settings.oled_protection = on, cx);
                                this.send_oled(OledCommand::SetProtection(on));
                            }),
                        ))
                        .child(value("Display on", wear.total))
                        .child(value("Most used pixel", wear.max))
                        .child(value("Average pixel", wear.average))
                        .child(hint(
                            "The brighter a pixel in the picture, the longer it was lit compared to the others. Updated once a minute, counted only while OpenApex uses the display.",
                        )),
                ),
        )
    }

    fn render_source(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let oled = &self.oled;
        panel("Content")
            .flex_1()
            .min_w_0()
            .child(segmented(
                "source",
                &[
                    (OledSource::System, "Clock + system"),
                    (OledSource::Clock, "Clock"),
                    (OledSource::Text, "Text"),
                    (OledSource::Gif, "GIF"),
                ],
                oled.source,
                cx.listener(|this, source: &OledSource, _, cx| {
                    this.oled.source = *source;
                    this.send_oled(OledCommand::SetSource(*source));
                    cx.notify();
                }),
            ))
            .when(oled.source == OledSource::Text, |this| {
                this.child(self.oled_text.clone())
            })
            .when(
                matches!(oled.source, OledSource::System | OledSource::Clock),
                |this| {
                    this.child(toggle(
                        "clock-seconds",
                        "Show seconds",
                        oled.clock_seconds,
                        true,
                        cx.listener(|this, on: &bool, _, cx| {
                            this.oled.clock_seconds = *on;
                            this.send_oled(OledCommand::SetClockSeconds(*on));
                            cx.notify();
                        }),
                    ))
                },
            )
            .child(toggle(
                "streaming",
                "Send to keyboard",
                oled.streaming,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    this.oled.streaming = *on;
                    this.send_oled(OledCommand::SetStreaming(*on));
                    if !on {
                        this.send_hid(HidCommand::ReleaseOled);
                    }
                    cx.notify();
                }),
            ))
            .child(hint(
                "Frames are volatile and never stored on the keyboard.",
            ))
    }

    fn render_player(&self, cx: &mut Context<Self>) -> gpui::Div {
        let oled = &self.oled;
        let has_gif = oled.gif.is_some();
        let description = match &oled.gif {
            Some(gif) => format!(
                "{} ({}x{}), frame {}/{}, {:.1} s",
                gif.name,
                gif.size.0,
                gif.size.1,
                oled.position + 1,
                gif.frames,
                gif.duration.as_secs_f32()
            ),
            None => match &oled.gif_path {
                Some(path) if oled.loading.is_none() => {
                    format!("Cannot load {}", path.display())
                }
                _ => "No GIF loaded".to_owned(),
            },
        };
        let speed_span = SPEED_RANGE.1 - SPEED_RANGE.0;
        panel("GIF player")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(button(
                        "open-gif",
                        if oled.loading.is_some() {
                            "Loading..."
                        } else {
                            "Open GIF..."
                        },
                        ButtonStyle::Primary,
                        oled.loading.is_none(),
                        cx.listener(|_, _, _, cx| Self::pick_gif(cx)),
                    ))
                    .child(button(
                        "play",
                        if oled.playing { "Pause" } else { "Play" },
                        ButtonStyle::Normal,
                        has_gif,
                        cx.listener(|this, _, _, cx| {
                            this.oled.playing = !this.oled.playing;
                            this.send_oled(OledCommand::SetPlaying(this.oled.playing));
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        "restart",
                        "Restart",
                        ButtonStyle::Normal,
                        has_gif,
                        cx.listener(|this, _, _, _| this.send_oled(OledCommand::Restart)),
                    ))
                    .child(toggle(
                        "loop",
                        "Loop",
                        oled.looping,
                        true,
                        cx.listener(|this, on: &bool, _, cx| {
                            this.oled.looping = *on;
                            this.send_oled(OledCommand::SetLooping(*on));
                            cx.notify();
                        }),
                    )),
            )
            .child(div().text_color(theme::muted()).child(description))
            .child(labelled_slider(
                "Speed",
                format!("{:.2}x", oled.speed),
                slider(
                    "speed",
                    (oled.speed - SPEED_RANGE.0) / speed_span,
                    cx.listener(move |this, value: &f32, _, cx| {
                        // Snap to 0.05 steps so that 1.00x is easy to hit.
                        let speed = SPEED_RANGE.0 + value * speed_span;
                        this.oled.speed = (speed * 20.0).round() / 20.0;
                        this.send_oled(OledCommand::SetSpeed(this.oled.speed));
                        cx.notify();
                    }),
                ),
            ))
            .child(field(
                "Frame-rate cap",
                segmented(
                    "fps",
                    &[
                        (Some(15), "15"),
                        (Some(20), "20"),
                        (Some(25), "25"),
                        (Some(30), "30"),
                        (None, "Off"),
                    ],
                    oled.fps_cap,
                    cx.listener(|this, cap: &Option<u32>, _, cx| {
                        this.oled.fps_cap = *cap;
                        this.send_oled(OledCommand::SetFpsCap(*cap));
                        cx.notify();
                    }),
                ),
            ))
    }

    fn render_conversion(&self, cx: &mut Context<Self>) -> gpui::Div {
        let options = self.oled.convert;
        panel("Conversion to 128x40, 1 bit")
            .child(field(
                "Scaling",
                segmented(
                    "scale",
                    &[
                        (ScaleMode::Fit, "Fit"),
                        (ScaleMode::Crop, "Crop"),
                        (ScaleMode::Stretch, "Stretch"),
                    ],
                    options.scale,
                    cx.listener(|this, scale: &ScaleMode, _, cx| {
                        let scale = *scale;
                        this.set_convert(|options| options.scale = scale, cx);
                    }),
                ),
            ))
            .child(field(
                "Mode",
                segmented(
                    "mono",
                    &[
                        (MonoMode::Threshold, "Threshold"),
                        (MonoMode::FloydSteinberg, "Floyd-Steinberg"),
                    ],
                    options.mono,
                    cx.listener(|this, mono: &MonoMode, _, cx| {
                        let mono = *mono;
                        this.set_convert(|options| options.mono = mono, cx);
                    }),
                ),
            ))
            .child(labelled_slider(
                "Threshold",
                options.threshold.to_string(),
                slider(
                    "threshold",
                    f32::from(options.threshold) / 255.0,
                    cx.listener(|this, value: &f32, _, cx| {
                        let threshold = (value * 255.0).round() as u8;
                        this.set_convert(|options| options.threshold = threshold, cx);
                    }),
                ),
            ))
            .child(toggle(
                "invert",
                "Invert",
                options.invert,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    let invert = *on;
                    this.set_convert(|options| options.invert = invert, cx);
                }),
            ))
            .min_w(px(0.0))
    }

    fn set_convert(&mut self, change: impl FnOnce(&mut ConvertOptions), cx: &mut Context<Self>) {
        change(&mut self.oled.convert);
        self.send_oled(OledCommand::SetConvert(self.oled.convert));
        cx.notify();
    }

    fn pick_gif(cx: &mut Context<Self>) {
        Self::pick_file(
            "Open GIF",
            |this, path, _| {
                this.oled.loading = Some(path.clone());
                this.send_oled(OledCommand::LoadGif { path, show: true });
            },
            cx,
        );
    }
}
