//! Actuation point and rapid trigger.

use gpui::{Context, div, prelude::*};

use super::components::{
    ButtonStyle, button, field, hint, labelled_slider, panel, segmented, slider, toggle,
};
use super::keyboard::{ANALOG_UNIT, KeyTile, keyboard};
use super::root::RootView;
use super::theme;
use crate::analog::typing::{MIN_KEY_PRESSES, MIN_PRESSES, Purpose, TypingRecorder};
use crate::hid::HidCommand;
use crate::protocol::actuation::{ActuationConfig, KeyActuation, MAX_MM, MIN_MM};
use crate::protocol::keys::analog_keys;
use crate::protocol::{Support, profile_for};

/// Measurement of how deep the user presses the keys.
#[derive(Default)]
pub struct TypingState {
    pub running: bool,
    pub recorder: TypingRecorder,
    pub purpose: Purpose,
}

impl TypingState {
    pub fn start(&mut self) {
        self.recorder = TypingRecorder::default();
        self.running = true;
    }

    /// Ends the measurement and keeps the result.
    pub fn stop(&mut self) {
        self.running = false;
        self.recorder.interrupt();
    }
}

/// Rounds a slider position to 0.1 mm.
fn to_mm(value: f32) -> f32 {
    ((MIN_MM + value * (MAX_MM - MIN_MM)) * 10.0).round() / 10.0
}

fn to_slider(mm: f32) -> f32 {
    (mm - MIN_MM) / (MAX_MM - MIN_MM)
}

impl RootView {
    /// Settings shown by the controls: the first selected key, or the global values.
    fn edited_actuation(&self) -> KeyActuation {
        self.selected_keys
            .first()
            .map_or(self.actuation.global, |&hid| self.actuation.key(hid))
    }

    /// Changes the selected keys, or the global values if nothing is selected.
    fn edit_actuation(&mut self, change: impl Fn(&mut KeyActuation), cx: &mut Context<Self>) {
        if self.selected_keys.is_empty() {
            change(&mut self.actuation.global);
        }
        for &hid in &self.selected_keys {
            let mut key = self.actuation.key(hid);
            change(&mut key);
            self.actuation.per_key.insert(hid, key);
        }
        cx.notify();
    }

    /// Whether the user allowed experimental writes to the connected model.
    fn allows_experimental(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| {
            self.profiles
                .settings
                .experimental_models
                .contains(&connection.interface.pid)
        })
    }

    /// Whether sending settings to the connected keyboard is experimental.
    fn needs_consent(&self, rapid_trigger: bool) -> bool {
        let caps = self.connection.as_ref().and_then(|c| c.capabilities);
        !self.is_mocked()
            && caps.is_some_and(|caps| {
                caps.actuation == Support::Experimental
                    || rapid_trigger && caps.rapid_trigger == Support::Experimental
            })
    }

    fn send_actuation(&self, mut config: ActuationConfig) {
        // A flag left over from another keyboard must not block this one.
        let has_rapid_trigger = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .is_some_and(|caps| caps.rapid_trigger.is_available());
        if !has_rapid_trigger {
            config.global.rapid_trigger = false;
            for key in config.per_key.values_mut() {
                key.rapid_trigger = false;
            }
        }
        self.send_hid(HidCommand::ApplyActuation {
            config,
            allow_experimental: self.allows_experimental(),
        });
    }

    /// Sends the settings that were applied before or come from a profile, if there are any.
    pub(super) fn send_applied_actuation(&mut self) {
        let Some(config) = self.applied_actuation.clone() else {
            return;
        };
        let supported = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .is_some_and(|caps| caps.actuation.is_available());
        if !supported {
            return;
        }
        if self.needs_consent(config.uses_rapid_trigger()) && !self.allows_experimental() {
            self.show_info(
                "The actuation settings were not sent: experimental writes are not allowed for this keyboard.",
            );
        } else {
            self.send_actuation(config);
        }
    }

    /// Takes over the measured suggestion, with values for single keys if `per_key` is set.
    /// Nothing is sent to the keyboard yet.
    pub(super) fn use_suggestion(&mut self, per_key: bool, cx: &mut Context<Self>) {
        let TypingState {
            recorder, purpose, ..
        } = &self.typing;
        let Some(mm) = recorder.suggestion(*purpose) else {
            return;
        };
        self.actuation.global.actuation_mm = mm;
        // Existing overrides may also hold Rapid Trigger settings, which have to stay.
        for key in self.actuation.per_key.values_mut() {
            key.actuation_mm = mm;
        }
        if per_key {
            for (hid, mm) in recorder.key_suggestions(*purpose) {
                let mut key = self.actuation.key(hid);
                key.actuation_mm = mm;
                self.actuation.per_key.insert(hid, key);
            }
        }
        self.show_info("Suggestion taken over. Press \"Apply to keyboard\" to use it.");
        cx.notify();
    }

    fn render_typing(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let TypingState {
            running,
            recorder,
            purpose,
        } = &self.typing;
        let running = *running;
        let presses = recorder.presses();
        let suggestion = recorder.suggestion(*purpose);
        let ready = self.analog.is_some() && self.calibrated_keys.is_none();
        let status = match recorder.typical_mm() {
            Some(mm) => format!("{presses} presses, usually {mm:.1} mm deep"),
            None if running => "Waiting for key presses...".to_owned(),
            None => "Nothing measured yet.".to_owned(),
        };

        panel("Find the right depth")
            .child(hint(
                "Measures how deep you press the keys and suggests a matching actuation point. Start, then type as usual for a minute or two, in any program. Only depths per key are counted, never the text, and nothing is stored.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(if running {
                        button(
                            "typing-stop",
                            "Stop",
                            ButtonStyle::Primary,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.typing.stop();
                                cx.notify();
                            }),
                        )
                    } else {
                        button(
                            "typing-start",
                            "Start measuring",
                            ButtonStyle::Normal,
                            ready,
                            cx.listener(|this, _, _, cx| {
                                this.typing.start();
                                cx.notify();
                            }),
                        )
                    })
                    .child(div().text_color(theme::muted()).child(status)),
            )
            .child(field(
                "Suggest for",
                segmented(
                    "typing-purpose",
                    &[(Purpose::Typing, "Typing"), (Purpose::Gaming, "Gaming")],
                    *purpose,
                    cx.listener(|this, purpose: &Purpose, _, cx| {
                        this.typing.purpose = *purpose;
                        cx.notify();
                    }),
                ),
            ))
            .when(!self.is_mocked() && !self.is_calibrated(), |this| {
                this.child(hint(
                    "This keyboard is not calibrated. Calibrate the keys on the Analog page first for better results.",
                ))
            })
            .when(presses > 0 && suggestion.is_none(), |this| {
                this.child(hint(format!(
                    "A suggestion needs at least {MIN_PRESSES} presses."
                )))
            })
            .when_some(suggestion, |this, mm| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .text_color(theme::accent())
                                .child(format!("Suggested: {mm:.1} mm")),
                        )
                        .child(button(
                            "suggestion-all",
                            "Use for all keys",
                            ButtonStyle::Normal,
                            true,
                            cx.listener(|this, _, _, cx| this.use_suggestion(false, cx)),
                        ))
                        .child(button(
                            "suggestion-keys",
                            "Use per key",
                            ButtonStyle::Normal,
                            !recorder.key_suggestions(*purpose).is_empty(),
                            cx.listener(|this, _, _, cx| this.use_suggestion(true, cx)),
                        )),
                )
                .child(hint(format!(
                    "Keys with at least {MIN_KEY_PRESSES} presses get their own value, shown with an arrow above; the others use the common one."
                )))
            })
    }

    pub(super) fn render_actuation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let profile = self
            .connection
            .as_ref()
            .filter(|connection| connection.capabilities.is_some())
            .and_then(|connection| profile_for(connection.interface.pid));
        let (actuation, rapid) =
            profile
                .as_ref()
                .map_or((Support::Unsupported, Support::Unsupported), |profile| {
                    (
                        profile.capabilities.actuation,
                        profile.capabilities.rapid_trigger,
                    )
                });
        let edited = self.edited_actuation();
        let applied = profile
            .as_ref()
            .map(|profile| profile.protocol.actuation_table().snap(edited.actuation_mm));
        let needs_consent = self.needs_consent(self.actuation.uses_rapid_trigger());
        let allowed = self.allows_experimental();
        let can_apply = actuation.is_available() && (!needs_consent || allowed);
        let suggestions = self.typing.recorder.key_suggestions(self.typing.purpose);
        let target = match self.selected_keys.len() {
            0 => "Editing all keys. Click keys to override them individually.".to_owned(),
            1 => "Editing 1 key".to_owned(),
            count => format!("Editing {count} keys"),
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                panel("Actuation")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(button(
                                "clear-selection",
                                "Clear selection",
                                ButtonStyle::Normal,
                                !self.selected_keys.is_empty(),
                                cx.listener(|this, _, _, cx| {
                                    this.selected_keys.clear();
                                    cx.notify();
                                }),
                            ))
                            .child(button(
                                "clear-overrides",
                                "Remove overrides",
                                ButtonStyle::Normal,
                                !self.actuation.per_key.is_empty(),
                                cx.listener(|this, _, _, cx| {
                                    this.actuation.per_key.clear();
                                    this.selected_keys.clear();
                                    cx.notify();
                                }),
                            ))
                            .child(div().text_color(theme::muted()).child(target)),
                    )
                    .child(keyboard(
                        &self.labels,
                        analog_keys(self.layout()),
                        ANALOG_UNIT,
                        |hid| {
                            let key = self.actuation.key(hid);
                            let mut lines = vec![format!("{:.1} mm", key.actuation_mm).into()];
                            if let Some(mm) = suggestions.get(&hid) {
                                lines.push(format!("\u{2192} {mm:.1}").into());
                            } else if key.rapid_trigger {
                                lines.push(format!("RT {:.1}", key.sensitivity_mm).into());
                            }
                            KeyTile {
                                fill: self
                                    .analog
                                    .as_ref()
                                    .and_then(|frame| frame.key(hid))
                                    .map_or(0.0, |key| key.depth),
                                mark: Some(key.actuation_mm / MAX_MM),
                                lines,
                                selected: self.selected_keys.contains(&hid),
                                ..Default::default()
                            }
                        },
                        cx.listener(|this, hid: &u8, _, cx| {
                            if !this.selected_keys.remove(hid) {
                                this.selected_keys.insert(*hid);
                            }
                            cx.notify();
                        }),
                    )),
            )
            .child(
                panel("Settings")
                    .child(labelled_slider(
                        "Actuation point",
                        format!("{:.1} mm", edited.actuation_mm),
                        slider(
                            "actuation-mm",
                            to_slider(edited.actuation_mm),
                            cx.listener(|this, value: &f32, _, cx| {
                                let mm = to_mm(*value);
                                this.edit_actuation(|key| key.actuation_mm = mm, cx);
                            }),
                        ),
                    ))
                    .when_some(
                        applied.filter(|mm| (mm - edited.actuation_mm).abs() > 0.01),
                        |this, mm| {
                            this.child(hint(format!(
                                "No safe value is known for {:.1} mm on this keyboard; {mm:.1} mm will be used.",
                                edited.actuation_mm
                            )))
                        },
                    )
                    .child(toggle(
                        "rapid-trigger",
                        "Rapid Trigger",
                        edited.rapid_trigger && rapid.is_available(),
                        rapid.is_available(),
                        cx.listener(|this, on: &bool, _, cx| {
                            let on = *on;
                            this.edit_actuation(|key| key.rapid_trigger = on, cx);
                        }),
                    ))
                    .when(!rapid.is_available() && profile.is_some(), |this| {
                        this.child(hint(
                            "No rapid-trigger command is publicly known for this firmware. The setting is available on 2023 and Gen 3 wired boards.",
                        ))
                    })
                    .when(edited.rapid_trigger && rapid.is_available(), |this| {
                        this.child(labelled_slider(
                            "Sensitivity",
                            format!("{:.1} mm", edited.sensitivity_mm),
                            slider(
                                "sensitivity-mm",
                                to_slider(edited.sensitivity_mm),
                                cx.listener(|this, value: &f32, _, cx| {
                                    let mm = to_mm(*value);
                                    this.edit_actuation(|key| key.sensitivity_mm = mm, cx);
                                }),
                            ),
                        ))
                    })
                    .when(needs_consent, |this| {
                        this.child(toggle(
                            "experimental",
                            "Allow experimental writes",
                            allowed,
                            true,
                            cx.listener(|this, on: &bool, _, cx| {
                                let (on, connection) = (*on, this.connection.as_ref());
                                let Some(pid) = connection.map(|c| c.interface.pid) else {
                                    return;
                                };
                                this.change_settings(
                                    |settings| {
                                        if on {
                                            settings.experimental_models.insert(pid);
                                        } else {
                                            settings.experimental_models.remove(&pid);
                                        }
                                    },
                                    cx,
                                );
                            }),
                        ))
                        .child(
                            div().text_xs().text_color(theme::warning()).child(
                                "This command was captured on a sibling model and has not been verified on yours. The choice is remembered for this model, and applied settings are sent again at every start. To undo them, turn this off and reconnect the keyboard, or re-apply your profile in SteelSeries GG.",
                            ),
                        )
                    })
                    .child(div().flex().child(button(
                        "apply-actuation",
                        "Apply to keyboard",
                        ButtonStyle::Primary,
                        can_apply,
                        cx.listener(|this, _, _, _| {
                            this.send_actuation(this.actuation.clone());
                            // Trying things out on the simulation must not affect a real keyboard.
                            if !this.is_mocked() {
                                this.applied_actuation = Some(this.actuation.clone());
                            }
                        }),
                    )))
                    .child(hint(
                        "OpenApex cannot read the current settings back; the values shown are what it would send. Once applied, they are sent again after a reconnect or restart.",
                    )),
            )
            .child(self.render_typing(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_covers_the_full_range_in_tenths() {
        assert_eq!(to_mm(0.0), 0.1);
        assert_eq!(to_mm(1.0), 4.0);
        for step in 1..=40 {
            let mm = step as f32 / 10.0;
            assert!((to_mm(to_slider(mm)) - mm).abs() < 1e-4);
        }
    }
}
