//! Raw HID packet console.

use std::ops::Range;

use gpui::{ClipboardItem, Context, Window, div, prelude::*, px, uniform_list};

use super::components::{ButtonStyle, button, hint, panel, segmented, toggle};
use super::root::RootView;
use super::theme;
use crate::hid::{HidCommand, Packet};
use crate::protocol::{HidReport, ReportKind, format_hex, parse_hex};

/// Bytes shown per row; the clipboard export contains everything.
const VISIBLE_BYTES: usize = 72;

/// Read-only requests to start from.
const TEMPLATES: [(&str, &str); 3] = [
    ("Firmware", "00 90"),
    ("Gen 1 sensors, group 2", "00 D7 02"),
    ("1.x sensor of key A", "00 F3 50 01 04 00 00"),
];

fn describe(packet: &Packet, limit: usize) -> String {
    let shown = &packet.bytes[..packet.bytes.len().min(limit)];
    let rest = packet.bytes.len() - shown.len();
    format!(
        "{} {} {:<7} {}{}",
        packet.time.format("%H:%M:%S%.3f"),
        if packet.outgoing { "TX" } else { "RX" },
        packet.kind.to_string(),
        format_hex(shown),
        if rest > 0 {
            format!(" ... {rest} more")
        } else {
            String::new()
        }
    )
}

impl RootView {
    /// Sends the content of the input field.
    pub(super) fn send_console_input(&mut self, cx: &mut Context<Self>) {
        if !self.console.armed {
            self.show_error("Turn on \"Allow sending\" first");
        } else {
            match parse_hex(self.console_input.read(cx).text()) {
                Ok(bytes) => self.send_hid(HidCommand::SendRaw(HidReport {
                    kind: self.console.kind,
                    bytes,
                })),
                Err(message) => self.show_error(message),
            }
        }
        cx.notify();
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        self.console
            .packets
            .range(range)
            .map(|packet| {
                div()
                    .h(px(20.0))
                    .whitespace_nowrap()
                    .text_color(if packet.outgoing {
                        theme::accent()
                    } else {
                        theme::incoming()
                    })
                    .child(describe(packet, VISIBLE_BYTES))
            })
            .collect()
    }

    pub(super) fn render_console(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let console = &self.console;
        let has_packets = !console.packets.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                panel("Send raw report")
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(segmented(
                                "report-kind",
                                &[
                                    (ReportKind::Output, "Output"),
                                    (ReportKind::Feature, "Feature"),
                                ],
                                console.kind,
                                cx.listener(|this, kind: &ReportKind, _, cx| {
                                    this.console.kind = *kind;
                                    cx.notify();
                                }),
                            ))
                            .child(div().flex_1().min_w_0().child(self.console_input.clone()))
                            .child(button(
                                "send",
                                "Send",
                                ButtonStyle::Primary,
                                console.armed && self.connection.is_some(),
                                cx.listener(|this, _, _, cx| this.send_console_input(cx)),
                            ))
                            .child(button(
                                "get-feature",
                                "Get feature",
                                ButtonStyle::Normal,
                                console.armed && self.connection.is_some(),
                                cx.listener(|this, _, _, cx| {
                                    // The first byte of the input selects the report ID.
                                    let id = parse_hex(this.console_input.read(cx).text())
                                        .map_or(0, |bytes| bytes[0]);
                                    this.send_hid(HidCommand::GetFeature(id));
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(toggle(
                                "arm",
                                "Allow sending",
                                console.armed,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.console.armed = *on;
                                    cx.notify();
                                }),
                            ))
                            .child(div().w_4())
                            .children(TEMPLATES.iter().enumerate().map(
                                |(i, &(label, bytes))| {
                                    button(
                                        ("template", i),
                                        label,
                                        ButtonStyle::Normal,
                                        true,
                                        cx.listener(move |this, _, _, cx| {
                                            this.console.kind = ReportKind::Output;
                                            this.console_input
                                                .update(cx, |field, cx| field.set_text(bytes, cx));
                                            cx.notify();
                                        }),
                                    )
                                },
                            )),
                    )
                    .child(hint(
                        "The first byte is the report ID (00 on all known boards); padding is added automatically. Unknown commands can erase profiles or firmware, see the README.",
                    )),
            )
            .child(
                panel("Traffic")
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(toggle(
                                "capture-oled",
                                "OLED frames",
                                console.capture.oled,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.console.capture.oled = *on;
                                    this.send_hid(HidCommand::SetCapture(this.console.capture));
                                    cx.notify();
                                }),
                            ))
                            .child(toggle(
                                "capture-effects",
                                "Lighting effects",
                                console.capture.effects,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.console.capture.effects = *on;
                                    this.send_hid(HidCommand::SetCapture(this.console.capture));
                                    cx.notify();
                                }),
                            ))
                            .child(toggle(
                                "capture-analog",
                                "Sensor polling",
                                console.capture.analog,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.console.capture.analog = *on;
                                    this.send_hid(HidCommand::SetCapture(this.console.capture));
                                    cx.notify();
                                }),
                            ))
                            .child(toggle(
                                "pause",
                                "Pause",
                                console.paused,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.console.paused = *on;
                                    cx.notify();
                                }),
                            ))
                            .child(div().flex_1())
                            .child(button(
                                "copy-log",
                                "Copy all",
                                ButtonStyle::Normal,
                                has_packets,
                                cx.listener(|this, _, _, cx| {
                                    let log: Vec<_> = this
                                        .console
                                        .packets
                                        .iter()
                                        .map(|packet| describe(packet, usize::MAX))
                                        .collect();
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        log.join("\n"),
                                    ));
                                    this.show_info(format!("Copied {} packets", log.len()));
                                    cx.notify();
                                }),
                            ))
                            .child(button(
                                "clear-log",
                                "Clear",
                                ButtonStyle::Normal,
                                has_packets,
                                cx.listener(|this, _, _, cx| {
                                    this.console.packets.clear();
                                    cx.notify();
                                }),
                            )),
                    )
                    .child(
                        uniform_list(
                            "packets",
                            console.packets.len(),
                            cx.processor(Self::render_rows),
                        )
                        .track_scroll(&console.scroll)
                        .flex_1()
                        .min_h_0()
                        .font_family("Consolas")
                        .text_size(px(12.0)),
                    ),
            )
    }
}
