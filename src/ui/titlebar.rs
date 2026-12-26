//! Custom title bar with logo, connection state and window buttons.

use std::sync::{Arc, LazyLock};

use gpui::{Context, Image, ImageFormat, Window, WindowControlArea, div, img, prelude::*, px, rgb};

use super::root::RootView;
use super::theme;

pub const HEIGHT: f32 = 40.0;
/// Icon font that ships with Windows 10 and 11.
pub const ICON_FONT: &str = "Segoe MDL2 Assets";

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../assets/logo-64.png").to_vec(),
    ))
});

impl RootView {
    pub(super) fn render_titlebar(
        &self,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> impl IntoElement {
        let (color, status) = match &self.connection {
            Some(connection) => (
                if connection.interface.is_mock {
                    theme::warning()
                } else {
                    theme::accent()
                },
                format!(
                    "{}{}",
                    connection.interface.display_name(),
                    if connection.interface.is_mock {
                        " (simulated)"
                    } else {
                        ""
                    }
                ),
            ),
            None => (theme::danger(), "No keyboard connected".to_owned()),
        };
        let maximize = if window.is_maximized() {
            "\u{E923}"
        } else {
            "\u{E922}"
        };
        div()
            .flex_none()
            .h(px(HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .bg(theme::chrome())
            .child(
                div()
                    .id("titlebar")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .child(img(Arc::clone(&LOGO)).size(px(22.0)))
                    .child(div().text_base().child("OpenApex"))
                    .child(div().w_4())
                    .child(div().size(px(8.0)).rounded_full().bg(color))
                    .child(div().text_color(theme::muted()).child(status)),
            )
            .child(window_button(
                "minimize",
                "\u{E921}",
                WindowControlArea::Min,
            ))
            .child(window_button("maximize", maximize, WindowControlArea::Max))
            .child(window_button("close", "\u{E8BB}", WindowControlArea::Close))
    }
}

/// Windows handles the clicks itself, based on the control area. This keeps snap layouts working.
fn window_button(
    id: &'static str,
    icon: &'static str,
    area: WindowControlArea,
) -> impl IntoElement {
    let closes = area == WindowControlArea::Close;
    div()
        .id(id)
        .window_control_area(area)
        .occlude()
        .w(px(46.0))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(ICON_FONT)
        .text_size(px(10.0))
        .hover(move |style| {
            if closes {
                style.bg(rgb(0xC42B1C)).text_color(rgb(0xFFFFFF))
            } else {
                style.bg(theme::hover())
            }
        })
        .child(icon)
}
