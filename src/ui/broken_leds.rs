//! Search for broken LEDs. The effects leave out keys that cannot show their color any more.

use gpui::{Context, div, prelude::*};

use super::components::{ButtonStyle, button, hint, panel, segmented};
use super::keyboard::{KeyTile, keyboard};
use super::lighting_tab::{FULL_UNIT, contrast, rgba};
use super::root::RootView;
use super::theme;
use crate::effects::{BrokenLed, BrokenLeds, Channel};
use crate::hid::HidCommand;
use crate::protocol::keys::full_keys;
use crate::protocol::lighting::Color;

impl RootView {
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

    pub(super) fn render_broken_leds(&self, cx: &mut Context<Self>) -> gpui::Div {
        let supported = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .is_some_and(|capabilities| capabilities.lighting.is_available());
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
                "Marked keys stay dark in Starlight, Rain, Music and key press effects when they cannot mix the color. Effects that light all keys are not changed. The marks are kept in the settings folder for this keyboard model and apply to every profile.",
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
    }
}
