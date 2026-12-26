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
use crate::protocol::keys::layout_rows;

/// Keys with a permanent slider in manual mock mode: W, A, S, D, Space.
const MOCK_SLIDERS: [u8; 5] = [0x1A, 0x04, 0x16, 0x07, 0x2C];
/// Only on ISO boards.
const ISO_BACKSLASH: u8 = 0x64;

impl RootView {
    pub(super) fn is_iso(&self) -> bool {
        self.analog
            .as_ref()
            .is_some_and(|frame| frame.key(ISO_BACKSLASH).is_some())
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
                                "Recalibrate",
                                ButtonStyle::Normal,
                                supported,
                                cx.listener(|this, _, _, cx| {
                                    this.analog = None;
                                    this.send_hid(HidCommand::Recalibrate);
                                    cx.notify();
                                }),
                            ))
                            .child(div().text_color(theme::muted()).child(status)),
                    )
                    .child(keyboard(
                        &self.labels,
                        layout_rows(self.is_iso()),
                        ANALOG_UNIT,
                        |hid| match frame.and_then(|frame| frame.key(hid)) {
                            Some(key) => KeyTile {
                                fill: key.depth,
                                lines: vec![
                                    format!("{:.0} %", key.depth * 100.0).into(),
                                    format!("{:.1} mm", key.millimetres()).into(),
                                ],
                                selected: manual && self.mock_key == hid,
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
                        "Travel is estimated from the vendor's threshold table. Press each key fully once so that its range is learned.",
                    )),
            )
            .when(mocked, |this| this.child(self.render_mock_controls(manual, cx)))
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
