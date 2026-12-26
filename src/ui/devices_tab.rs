//! Device discovery.

use gpui::{AnyElement, Context, div, prelude::*, px};

use super::components::{ButtonStyle, button, hint, panel, toggle};
use super::root::RootView;
use super::theme;
use crate::hid::{HidCommand, InterfaceInfo};
use crate::protocol::Support;

impl RootView {
    pub(super) fn render_devices(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_connection())
            .child(
                panel("HID interfaces")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(button(
                                "rescan",
                                "Rescan",
                                ButtonStyle::Primary,
                                true,
                                cx.listener(|this, _, _, _| this.send_hid(HidCommand::Rescan)),
                            ))
                            .child(toggle(
                                "all-interfaces",
                                "Show interfaces used by Windows",
                                self.show_all_interfaces,
                                true,
                                cx.listener(|this, on: &bool, _, cx| {
                                    this.show_all_interfaces = *on;
                                    cx.notify();
                                }),
                            ))
                            .child(toggle(
                                "mock",
                                "Simulated keyboard",
                                self.is_mocked(),
                                true,
                                cx.listener(|this, on: &bool, _, _| {
                                    this.send_hid(if *on {
                                        HidCommand::ConnectMock
                                    } else {
                                        HidCommand::ConnectAuto
                                    });
                                }),
                            )),
                    )
                    .when(self.interfaces.is_empty(), |this| {
                        this.child(
                            div().text_color(theme::muted()).child(
                                "No SteelSeries device found. Turn on the simulated keyboard to try the app without hardware.",
                            ),
                        )
                    })
                    .children(
                        self.interfaces
                            .iter()
                            .enumerate()
                            .filter(|(_, interface)| {
                                self.show_all_interfaces || interface.is_openable()
                            })
                            .map(|(i, interface)| self.render_interface(i, interface, cx)),
                    ),
            )
    }

    fn render_connection(&self) -> impl IntoElement {
        let card = panel("Connection");
        let Some(connection) = &self.connection else {
            return card.child(hint(
                "Searching every 2 seconds. Quit SteelSeries GG if the keyboard cannot be opened.",
            ));
        };
        let feature = |label: &'static str, support: Support| {
            div()
                .flex()
                .gap_2()
                .child(div().text_color(theme::muted()).child(label))
                .child(
                    div()
                        .text_color(match support {
                            Support::Verified => theme::accent(),
                            Support::Experimental => theme::warning(),
                            Support::Unsupported => theme::muted(),
                        })
                        .child(support.label()),
                )
        };
        card.child(format!(
            "{} (PID 0x{:04X}), {}, firmware {}",
            connection.interface.display_name(),
            connection.interface.pid,
            connection.protocol.unwrap_or("raw access only"),
            connection.firmware.as_deref().unwrap_or("unknown"),
        ))
        .when_some(connection.capabilities, |this, caps| {
            this.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_5()
                    .child(feature("OLED", caps.oled))
                    .child(feature("Analog read-out", caps.analog))
                    .child(feature("Actuation", caps.actuation))
                    .child(feature("Rapid trigger", caps.rapid_trigger))
                    .child(feature("Lighting", caps.lighting)),
            )
        })
        .when(connection.capabilities.is_none(), |this| {
            this.child(hint(
                "This collection has no protocol support. Use the HID console to explore it.",
            ))
        })
    }

    fn render_interface(
        &self,
        index: usize,
        interface: &InterfaceInfo,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let connected = self
            .connection
            .as_ref()
            .is_some_and(|connection| connection.interface.path == interface.path);
        let sizes = interface.sizes.map_or_else(
            || "report sizes unavailable".to_owned(),
            |sizes| {
                format!(
                    "input {} / output {} / feature {} bytes",
                    sizes.input, sizes.output, sizes.feature
                )
            },
        );
        let target = interface.clone();
        div()
            .flex()
            .items_center()
            .gap_4()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(if interface.is_command_collection() {
                theme::accent()
            } else {
                theme::border()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(interface.display_name())
                            .child(format!("PID 0x{:04X}", interface.pid))
                            .child(format!("Interface {}", interface.interface_number))
                            .child(format!(
                                "Usage 0x{:04X}:0x{:04X}",
                                interface.usage_page, interface.usage
                            ))
                            .child(div().text_color(theme::muted()).child(sizes)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_family("Consolas")
                            .text_color(theme::muted())
                            .child(interface.path.to_string_lossy().into_owned()),
                    ),
            )
            .child(if connected {
                div()
                    .text_color(theme::accent())
                    .child("Connected")
                    .into_any_element()
            } else if interface.is_openable() {
                button(
                    ("connect", index),
                    "Connect",
                    ButtonStyle::Normal,
                    true,
                    cx.listener(move |this, _, _, _| {
                        this.send_hid(HidCommand::Connect(target.clone()));
                    }),
                )
                .into_any_element()
            } else {
                hint("used by Windows")
            })
            .into_any_element()
    }
}
