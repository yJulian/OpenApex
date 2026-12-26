//! Live key depth.

use gpui::{Context, div, prelude::*};

use super::components::{
    ButtonStyle, button, field, hint, labelled_slider, panel, segmented, slider,
};
use super::keyboard::{ANALOG_UNIT, KeyTile, keyboard};
use super::root::RootView;
use super::theme;
use crate::hid::HidCommand;
use crate::hid::mock::MockMode;
use crate::protocol::actuation::MAX_MM;
use crate::protocol::keys::analog_keys;

/// Keys with a permanent slider in manual mock mode: W, A, S, D, Space.
const MOCK_SLIDERS: [u8; 5] = [0x1A, 0x04, 0x16, 0x07, 0x2C];

impl RootView {
    /// PID of the connected keyboard, unless it is simulated.
    pub(super) fn real_pid(&self) -> Option<u16> {
        let interface = &self.connection.as_ref()?.interface;
        (!interface.is_mock).then_some(interface.pid)
    }

    pub(super) fn is_calibrated(&self) -> bool {
        self.real_pid()
            .and_then(|pid| self.profiles.settings.keyboards.get(&pid))
            .is_some_and(|keyboard| !keyboard.calibration.is_empty())
    }

    /// Sends the stored calibrations to the HID thread.
    pub(super) fn send_calibrations(&self) {
        let keyboards = &self.profiles.settings.keyboards;
        self.send_hid(HidCommand::SetCalibrations(
            keyboards
                .iter()
                .map(|(&pid, keyboard)| (pid, keyboard.calibration.clone()))
                .collect(),
        ));
    }

    pub(super) fn render_analog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mocked = self.is_mocked();
        let manual = mocked && self.mock_input.mode() == MockMode::Manual;
        let frame = self.analog.as_ref();
        let supported = self
            .connection
            .as_ref()
            .and_then(|connection| connection.capabilities)
            .is_some_and(|capabilities| capabilities.analog.is_available());

        let status = match (&self.connection, frame) {
            (None, _) => "No keyboard connected.".to_owned(),
            (Some(_), _) if !supported => "No analog read-out is known for this device.".to_owned(),
            (Some(_), None) => "Measuring rest position, do not press any key...".to_owned(),
            (Some(_), Some(frame)) => {
                // Below 1 % is sensor noise.
                let pressed = frame.keys.iter().filter(|key| key.depth >= 0.01).count();
                format!("{} analog keys, {pressed} pressed", frame.keys.len())
            }
        };

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                panel("Analog Monitor")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(button(
                                "recalibrate",
                                "Measure rest position",
                                ButtonStyle::Normal,
                                supported && self.calibrated_keys.is_none(),
                                cx.listener(|this, _, _, cx| {
                                    this.analog = None;
                                    this.send_hid(HidCommand::Recalibrate);
                                    cx.notify();
                                }),
                            ))
                            .child(div().text_color(theme::muted()).child(status)),
                    )
                    .child(self.render_calibration(supported && frame.is_some(), cx))
                    .child(keyboard(
                        &self.labels,
                        analog_keys(self.layout()),
                        ANALOG_UNIT,
                        |hid| match frame.and_then(|frame| frame.key(hid)) {
                            Some(key) => KeyTile {
                                fill: key.depth,
                                lines: vec![
                                    format!("{:.0} %", key.depth * 100.0).into(),
                                    format!("{:.1} mm", key.millimetres()).into(),
                                ],
                                selected: match &self.calibrated_keys {
                                    Some(done) => done.contains(&hid),
                                    None => manual && self.mock_key == hid,
                                },
                                ..Default::default()
                            },
                            None => KeyTile {
                                dimmed: true,
                                ..Default::default()
                            },
                        },
                        cx.listener(|this, hid: &u8, _, cx| {
                            this.mock_key = *hid;
                            cx.notify();
                        }),
                    ))
                    .child(hint(
                        "Travel in mm is an estimate based on the vendor's threshold table.",
                    )),
            )
            .when(mocked, |this| {
                this.child(self.render_mock_controls(manual, cx))
            })
    }

    fn render_calibration(&self, ready: bool, cx: &mut Context<Self>) -> gpui::Div {
        let row = div().flex().items_center().gap_3();
        let Some(done) = &self.calibrated_keys else {
            let calibrated = self.is_calibrated();
            return row
                .child(button(
                    "calibrate",
                    "Calibrate keys...",
                    if calibrated {
                        ButtonStyle::Normal
                    } else {
                        ButtonStyle::Primary
                    },
                    ready,
                    cx.listener(|this, _, _, _| this.send_hid(HidCommand::StartCalibration)),
                ))
                .when(calibrated, |this| {
                    this.child(button(
                        "calibration-reset",
                        "Remove calibration",
                        ButtonStyle::Normal,
                        true,
                        cx.listener(|this, _, _, cx| {
                            if let Some(pid) = this.real_pid() {
                                this.change_settings(
                                    |settings| {
                                        if let Some(keyboard) = settings.keyboards.get_mut(&pid) {
                                            keyboard.calibration.clear();
                                        }
                                    },
                                    cx,
                                );
                                this.send_calibrations();
                            }
                        }),
                    ))
                })
                .child(hint(if calibrated {
                    "This keyboard is calibrated."
                } else {
                    "Not calibrated: keys with a short sensor range may not reach 100 %."
                }));
        };
        row.child(button(
            "calibration-finish",
            "Finish",
            ButtonStyle::Primary,
            !done.is_empty(),
            cx.listener(|this, _, _, _| this.send_hid(HidCommand::FinishCalibration)),
        ))
        .child(button(
            "calibration-cancel",
            "Cancel",
            ButtonStyle::Normal,
            true,
            cx.listener(|this, _, _, cx| {
                this.calibrated_keys = None;
                this.send_hid(HidCommand::CancelCalibration);
                cx.notify();
            }),
        ))
        .child(div().text_color(theme::accent()).child(format!(
            "Press every key firmly all the way down once. {} measured. Keys you skip are estimated from the others.",
            done.len()
        )))
    }

    fn render_mock_controls(&self, manual: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let mut keys = MOCK_SLIDERS.to_vec();
        if !keys.contains(&self.mock_key) {
            keys.push(self.mock_key);
        }
        panel("Simulated input")
            .child(field(
                "Source",
                segmented(
                    "mock-mode",
                    &[
                        (MockMode::Demo, "Demo animation"),
                        (MockMode::Manual, "Sliders"),
                    ],
                    self.mock_input.mode(),
                    cx.listener(|this, mode: &MockMode, _, cx| {
                        this.mock_input.set_mode(*mode);
                        this.mock_input.release_all();
                        cx.notify();
                    }),
                ),
            ))
            .when(manual, |this| {
                this.children(keys.into_iter().map(|hid| {
                    let depth = self.mock_input.depth(hid);
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().flex_none().w_16().child(self.labels.get(hid)))
                        .child(
                            labelled_slider(
                                "Depth",
                                format!("{:.1} mm", depth * MAX_MM),
                                slider(
                                    ("mock-key", usize::from(hid)),
                                    depth,
                                    cx.listener(move |this, value: &f32, _, cx| {
                                        this.mock_input.set_depth(hid, *value);
                                        cx.notify();
                                    }),
                                ),
                            )
                            .flex_1(),
                        )
                }))
                .child(hint("Click a key above to get a slider for it."))
            })
    }
}
