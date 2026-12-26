//! Application settings.

use gpui::{Context, div, prelude::*, px};

use super::components::{ButtonStyle, button, field, hint, panel, segmented, toggle};
use super::root::RootView;
use super::theme;
use crate::profile::ThemeMode;
use crate::protocol::keys::Layout;
use crate::system;

fn layout_name(layout: Layout) -> &'static str {
    match layout {
        Layout::Ansi => "ANSI (US)",
        Layout::Iso => "ISO (Europe)",
        Layout::Jis => "JIS (Japan)",
    }
}

impl RootView {
    pub(super) fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_appearance(cx))
            .child(self.render_keyboard_settings(cx))
            .child(self.render_behavior(cx))
            .child(self.render_about(cx))
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.profiles.settings;
        panel("Appearance")
            .child(field(
                "Theme",
                segmented(
                    "theme",
                    &[
                        (ThemeMode::System, "Windows setting"),
                        (ThemeMode::Dark, "Dark"),
                        (ThemeMode::Light, "Light"),
                    ],
                    settings.theme,
                    cx.listener(|this, mode: &ThemeMode, _, cx| {
                        let mode = *mode;
                        this.change_settings(|settings| settings.theme = mode, cx);
                    }),
                ),
            ))
            .child(field(
                "Accent color",
                div()
                    .flex()
                    .gap_2()
                    .children((0..theme::ACCENTS.len()).map(|i| {
                        let selected = settings.accent == i;
                        div()
                            .id(("accent", i))
                            .size(px(26.0))
                            .rounded_full()
                            .border_2()
                            .border_color(if selected {
                                theme::text()
                            } else {
                                theme::panel()
                            })
                            .bg(theme::accent_color(i))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change_settings(|settings| settings.accent = i, cx);
                            }))
                    })),
            ))
    }

    fn render_keyboard_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.profiles.settings;
        let labels = settings.labels;
        let choice = |id: usize, name: String, value: Option<u32>| {
            button(
                ("labels", id),
                name,
                if labels == value {
                    ButtonStyle::Active
                } else {
                    ButtonStyle::Normal
                },
                true,
                cx.listener(move |this, _, _, cx| {
                    this.change_settings(|settings| settings.labels = value, cx);
                    this.refresh_labels();
                }),
            )
        };
        panel("Keyboard picture")
            .child(field(
                "Key layout",
                segmented(
                    "layout",
                    &[
                        (None, "Detect"),
                        (Some(Layout::Ansi), layout_name(Layout::Ansi)),
                        (Some(Layout::Iso), layout_name(Layout::Iso)),
                        (Some(Layout::Jis), layout_name(Layout::Jis)),
                    ],
                    settings.layout,
                    cx.listener(|this, layout: &Option<Layout>, _, cx| {
                        let layout = *layout;
                        this.change_settings(|settings| settings.layout = layout, cx);
                    }),
                ),
            ))
            .child(hint(format!(
                "Detected: {}. The analog sensors reveal which keys exist.",
                layout_name(self.detected_layout())
            )))
            .child(field(
                "Key labels",
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .child(choice(0, "Active Windows layout".into(), None))
                    .children(
                        self.installed_layouts
                            .iter()
                            .enumerate()
                            .map(|(i, layout)| choice(i + 1, layout.name.clone(), Some(layout.id))),
                    ),
            ))
            .child(hint(
                "A keyboard does not report what is printed on its keys, so the labels come from the layouts installed in Windows.",
            ))
    }

    fn render_behavior(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.profiles.settings;
        panel("Behavior")
            .child(toggle(
                "autostart",
                "Start with Windows (in the tray)",
                self.autostart,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    if let Err(error) = system::set_autostart(*on) {
                        this.show_error(format!("{error:#}"));
                    }
                    this.autostart = system::autostart();
                    cx.notify();
                }),
            ))
            .child(toggle(
                "close-to-tray",
                "Keep running in the tray when the window is closed",
                settings.close_to_tray,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change_settings(|settings| settings.close_to_tray = on, cx);
                }),
            ))
            .child(field(
                "When idle",
                segmented(
                    "idle",
                    &[
                        (None, "Stay on"),
                        (Some(5), "Off after 5 min"),
                        (Some(15), "15 min"),
                        (Some(30), "30 min"),
                    ],
                    settings.idle_minutes,
                    cx.listener(|this, minutes: &Option<u32>, _, cx| {
                        let minutes = *minutes;
                        this.change_settings(|settings| settings.idle_minutes = minutes, cx);
                    }),
                ),
            ))
            .child(hint(
                "Turns the display and the lighting dark while nobody uses the computer. This also protects the OLED from burn-in. The keyboard's own lighting is not affected.",
            ))
            .child(toggle(
                "developer",
                "Show developer pages (device details, HID console)",
                settings.developer,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change_settings(|settings| settings.developer = on, cx);
                }),
            ))
    }

    fn render_about(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dir = self.profiles.dir().to_path_buf();
        panel("About")
            .child(format!("OpenApex {}", env!("CARGO_PKG_VERSION")))
            .child(hint(
                "Open source under MIT or Apache-2.0. Not affiliated with or endorsed by SteelSeries.",
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "open-data",
                        "Open settings folder",
                        ButtonStyle::Normal,
                        true,
                        cx.listener(move |_, _, _, cx| cx.open_with_system(&dir)),
                    ))
                    .child(button(
                        "open-repo",
                        "Project page",
                        ButtonStyle::Normal,
                        true,
                        |_, _, cx| cx.open_url(env!("CARGO_PKG_REPOSITORY")),
                    )),
            )
    }
}
