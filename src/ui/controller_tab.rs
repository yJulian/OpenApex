//! Mapping of analog keys to a virtual controller.

use std::collections::BTreeSet;

use gpui::{Context, div, prelude::*, px, relative};

use super::components::{
    ButtonStyle, button, field, hint, labelled_slider, panel, segmented, slider, toggle,
};
use super::keyboard::{ANALOG_UNIT, KeyTile, keyboard};
use super::root::RootView;
use super::theme;
use crate::gamepad::{ControllerConfig, Gamepad, PadState, PadStatus, PadTarget};
use crate::protocol::keys::analog_keys;

const DRIVER_URL: &str = "https://github.com/nefarius/ViGEmBus/releases";

/// State of the page.
pub struct ControllerState {
    pub gamepad: Option<Gamepad>,
    pub config: ControllerConfig,
    pub selected: BTreeSet<u8>,
    /// Whether the buttons assign the second function of a fully pressed key.
    pub editing_deep: bool,
}

impl RootView {
    /// Passes the mapping on after a change.
    pub(super) fn controller_changed(&mut self, cx: &mut Context<Self>) {
        self.controller.config.sanitize();
        if let Some(gamepad) = &self.controller.gamepad {
            gamepad.configure(&self.controller.config);
        }
        cx.notify();
    }

    fn edit_controller(
        &mut self,
        change: impl FnOnce(&mut ControllerConfig),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.controller.config);
        self.controller_changed(cx);
    }

    fn bind_selected(&mut self, target: Option<PadTarget>, cx: &mut Context<Self>) {
        let keys = std::mem::take(&mut self.controller.selected);
        let deep = self.controller.editing_deep;
        self.edit_controller(
            |config| {
                let bindings = if deep {
                    &mut config.deep_bindings
                } else {
                    &mut config.bindings
                };
                for hid in keys {
                    match target {
                        Some(target) => bindings.insert(hid, target),
                        None => bindings.remove(&hid),
                    };
                }
            },
            cx,
        );
    }

    pub(super) fn render_controller(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let controller = &self.controller;
        let config = &controller.config;
        let analog = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .is_some_and(|capabilities| capabilities.analog.is_available());
        let snapshot = controller
            .gamepad
            .as_ref()
            .map(Gamepad::snapshot)
            .unwrap_or_default();
        let (status, color) = match &snapshot.status {
            PadStatus::Off => ("Controller is off".to_owned(), theme::muted()),
            PadStatus::Connected if !analog => (
                "Connected, but this keyboard has no analog read-out".to_owned(),
                theme::warning(),
            ),
            PadStatus::Connected => ("Xbox 360 controller connected".to_owned(), theme::accent()),
            PadStatus::DriverMissing => (
                "The ViGEmBus driver is not installed".to_owned(),
                theme::danger(),
            ),
            PadStatus::Failed(error) => (format!("Controller failed: {error}"), theme::danger()),
        };
        let missing = snapshot.status == PadStatus::DriverMissing;

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                panel("Virtual controller")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(toggle(
                                "pad-enabled",
                                "Enabled",
                                config.enabled,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    let on = *on;
                                    this.edit_controller(|config| config.enabled = on, cx);
                                }),
                            ))
                            .child(div().text_color(color).child(status))
                            .when(missing, |this| {
                                this.child(button(
                                    "pad-driver",
                                    "Get the driver...",
                                    ButtonStyle::Primary,
                                    true,
                                    |_, _, cx| cx.open_url(DRIVER_URL),
                                ))
                            }),
                    )
                    .child(keyboard(
                        &self.labels,
                        analog_keys(self.layout()),
                        ANALOG_UNIT,
                        |hid| KeyTile {
                            fill: self
                                .analog
                                .as_ref()
                                .and_then(|frame| frame.key(hid))
                                .map_or(0.0, |key| key.depth),
                            lines: config
                                .bindings
                                .get(&hid)
                                .map(|target| target.label().into())
                                .into_iter()
                                .chain(
                                    config
                                        .deep_bindings
                                        .get(&hid)
                                        .map(|target| format!("+ {}", target.label()).into()),
                                )
                                .collect(),
                            selected: controller.selected.contains(&hid),
                            dimmed: !config.bindings.contains_key(&hid)
                                && !config.deep_bindings.contains_key(&hid)
                                && !controller.selected.contains(&hid),
                            ..Default::default()
                        },
                        cx.listener(|this, hid: &u8, _, cx| {
                            if !this.controller.selected.remove(hid) {
                                this.controller.selected.insert(*hid);
                            }
                            cx.notify();
                        }),
                    ))
                    .child(self.render_targets(cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .items_start()
                    .child(self.render_response(cx).flex_1().min_w_0())
                    .child(render_pad(&snapshot.state)),
            )
            .child(hint(
                "Keys keep typing while the controller is active; unbind them in the game if that disturbs. Games that use the keyboard and a controller at the same time work best.",
            ))
    }

    /// Buttons that assign a controller input to the selected keys.
    fn render_targets(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = &self.controller.selected;
        let deep = self.controller.editing_deep;
        let bindings = if deep {
            &self.controller.config.deep_bindings
        } else {
            &self.controller.config.bindings
        };
        let current = selected.first().and_then(|hid| bindings.get(hid)).copied();
        let any_bound = selected.iter().any(|hid| bindings.contains_key(hid));
        let preset =
            |id: &'static str,
             label: &'static str,
             keys: fn() -> std::collections::BTreeMap<u8, PadTarget>| {
                button(
                    id,
                    label,
                    ButtonStyle::Normal,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.edit_controller(
                            |config| {
                                config.bindings = keys();
                                config.deep_bindings.clear();
                            },
                            cx,
                        );
                    }),
                )
            };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(hint(if selected.is_empty() {
                "Click one or more keys, then choose what they control. Or start with a preset:"
            } else {
                "Selected keys control:"
            }))
            .when(!selected.is_empty(), |this| {
                this.child(segmented(
                    "pad-stage",
                    &[
                        (false, "When pressed"),
                        (true, "In addition, when fully pressed"),
                    ],
                    deep,
                    cx.listener(|this, deep: &bool, _, cx| {
                        this.controller.editing_deep = *deep;
                        cx.notify();
                    }),
                ))
            })
            .child(if selected.is_empty() {
                div()
                    .flex()
                    .gap_2()
                    .child(preset("pad-wasd", "WASD movement", ControllerConfig::wasd))
                    .child(preset("pad-racing", "Racing", ControllerConfig::racing))
                    .child(preset("pad-clear", "Remove all", Default::default))
            } else {
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(PadTarget::ALL.into_iter().map(|(target, label)| {
                        button(
                            ("pad-target", target as usize),
                            label,
                            if current == Some(target) {
                                ButtonStyle::Active
                            } else {
                                ButtonStyle::Normal
                            },
                            true,
                            cx.listener(move |this, _, _, cx| this.bind_selected(Some(target), cx)),
                        )
                    }))
                    .child(button(
                        "pad-unbind",
                        "Nothing",
                        ButtonStyle::Normal,
                        any_bound,
                        cx.listener(|this, _, _, cx| this.bind_selected(None, cx)),
                    ))
            })
    }

    fn render_response(&self, cx: &mut Context<Self>) -> gpui::Div {
        let config = &self.controller.config;
        let percent = |value: f32| format!("{:.0} %", value * 100.0);
        let depth = |id: &'static str, value: f32, set: fn(&mut ControllerConfig, f32)| {
            slider(
                id,
                value,
                cx.listener(move |this, value: &f32, _, cx| {
                    let value = *value;
                    this.edit_controller(|config| set(config, value), cx);
                }),
            )
        };
        let (low, high) = ControllerConfig::CURVE_RANGE;
        panel("Response")
            .child(labelled_slider(
                "Starts at",
                percent(config.start),
                depth("pad-start", config.start, |config, value| {
                    config.start = value.min(config.end - 0.05);
                }),
            ))
            .child(labelled_slider(
                "Full at",
                percent(config.end),
                depth("pad-end", config.end, |config, value| {
                    config.end = value.max(config.start + 0.05);
                }),
            ))
            .child(labelled_slider(
                "Curve",
                format!("{:.1}", config.curve),
                depth(
                    "pad-curve",
                    (config.curve - low) / (high - low),
                    |config, value| {
                        let (low, high) = ControllerConfig::CURVE_RANGE;
                        config.curve = ((low + value * (high - low)) * 10.0).round() / 10.0;
                    },
                ),
            ))
            .child(labelled_slider(
                "Buttons press at",
                percent(config.button_point),
                depth("pad-button", config.button_point, |config, value| {
                    config.button_point = value;
                }),
            ))
            .when(!config.deep_bindings.is_empty(), |this| {
                this.child(labelled_slider(
                    "Fully pressed at",
                    percent(config.deep_point),
                    depth("pad-deep", config.deep_point, |config, value| {
                        config.deep_point = value;
                    }),
                ))
            })
            .child(hint(
                "Percentages are key travel. A curve above 1.0 gives finer control near the center. If full deflection is out of reach, calibrate the keys on the Analog page.",
            ))
    }
}

/// Live view of the controller output.
fn render_pad(state: &PadState) -> impl IntoElement {
    let stick = |(x, y): (i16, i16)| {
        const SIZE: f32 = 84.0;
        const DOT: f32 = 14.0;
        let place = |value: f32| px((value / 32767.0 + 1.0) / 2.0 * (SIZE - DOT));
        div()
            .relative()
            .size(px(SIZE))
            .rounded_full()
            .bg(theme::raised())
            .child(
                div()
                    .absolute()
                    .left(place(f32::from(x)))
                    .top(place(-f32::from(y)))
                    .size(px(DOT))
                    .rounded_full()
                    .bg(theme::accent()),
            )
    };
    let trigger = |label: &'static str, value: u8| {
        field(
            label,
            div()
                .w(px(90.0))
                .h(px(8.0))
                .rounded_full()
                .bg(theme::hover())
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(value) / 255.0))
                        .rounded_full()
                        .bg(theme::accent()),
                ),
        )
    };
    let pressed: Vec<&str> = PadTarget::ALL
        .into_iter()
        .filter(|(target, _)| target.is_pressed(state.buttons))
        .map(|(_, label)| label)
        .collect();
    panel("Output")
        .flex_none()
        .w(px(260.0))
        .child(
            div()
                .flex()
                .justify_between()
                .child(stick(state.left))
                .child(stick(state.right)),
        )
        .child(trigger("Left trigger", state.left_trigger))
        .child(trigger("Right trigger", state.right_trigger))
        .child(hint(if pressed.is_empty() {
            "No buttons pressed".to_owned()
        } else {
            pressed.join(", ")
        }))
}
