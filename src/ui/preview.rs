//! Live OLED preview.

use gpui::{IntoElement, Styled, canvas, div, fill, point, prelude::*, px, size};

use super::theme;
use crate::oled::framebuffer::{FrameBuffer, HEIGHT, WIDTH};

/// Draws the framebuffer enlarged with hard pixel edges.
///
/// Each pixel covers a whole number of physical screen pixels, so the image stays sharp at
/// fractional display scaling.
pub fn oled_preview(frame: &FrameBuffer, zoom: f32) -> impl IntoElement {
    let runs = frame.runs();
    div()
        .flex_none()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(theme::border())
        .bg(gpui::black())
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let scale = window.scale_factor();
                    let pixel = (zoom * scale).floor().max(1.0) / scale;
                    // Center what rounding down left over.
                    let used = size(px(WIDTH as f32 * pixel), px(HEIGHT as f32 * pixel));
                    let corner = bounds.origin
                        + point(
                            (bounds.size.width - used.width) / 2.0,
                            (bounds.size.height - used.height) / 2.0,
                        );
                    for (x, y, length) in runs {
                        let origin = corner + point(px(x as f32 * pixel), px(y as f32 * pixel));
                        let extent = size(px(length as f32 * pixel), px(pixel));
                        window.paint_quad(fill(
                            gpui::Bounds::new(origin, extent),
                            theme::oled_pixel(),
                        ));
                    }
                },
            )
            .w(px(WIDTH as f32 * zoom))
            .h(px(HEIGHT as f32 * zoom)),
        )
}
