//! On-screen keyboard shared by several pages.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, PathBuilder, Pixels, Point, Rgba, SharedString, Window, canvas, div,
    point, prelude::*, px, relative, size,
};

use super::theme;
use crate::protocol::keys::{ENTER_NOTCH, PlacedKey, SENSOR_KEYS, character_scan_code, key_name};

/// Pixels per key unit of the analog block.
pub const ANALOG_UNIT: f32 = 60.0;
const GAP: f32 = 4.0;
const RADIUS: f32 = 6.0;

/// Key cap texts for a Windows keyboard layout.
pub struct KeyLabels {
    layout: u32,
    texts: BTreeMap<u8, SharedString>,
}

impl KeyLabels {
    /// Asks Windows for the characters of a layout (the low half of an `HKL`).
    pub fn load(layout: u32) -> Self {
        let texts = SENSOR_KEYS
            .iter()
            .filter(|&&hid| hid != 0)
            .map(|&hid| {
                let label = localized_character(hid, layout)
                    .map_or_else(|| key_name(hid).to_owned(), String::from);
                (hid, label.into())
            })
            .collect();
        Self { layout, texts }
    }

    pub fn layout(&self) -> u32 {
        self.layout
    }

    pub fn get(&self, hid: u8) -> SharedString {
        self.texts
            .get(&hid)
            .cloned()
            .unwrap_or_else(|| key_name(hid).into())
    }
}

#[cfg(windows)]
fn localized_character(hid: u8, layout: u32) -> Option<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MAPVK_VK_TO_CHAR, MAPVK_VSC_TO_VK, MapVirtualKeyExW,
    };
    let scan_code = u32::from(character_scan_code(hid)?);
    // Layout handles are sign-extended 32-bit values.
    let layout = layout as i32 as isize as *mut core::ffi::c_void;
    // SAFETY: MapVirtualKeyExW returns 0 for unknown keys and layouts.
    let character = unsafe {
        let key = MapVirtualKeyExW(scan_code, MAPVK_VSC_TO_VK, layout);
        MapVirtualKeyExW(key, MAPVK_VK_TO_CHAR, layout)
    };
    // The top bit marks dead keys such as '^'.
    let character = char::from_u32(character & 0x7FFF).filter(|c| !c.is_control())?;
    // Windows only capitalizes A to Z. Keep characters like 'ß' that have no single capital.
    let mut upper = character.to_uppercase();
    Some(match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => character,
    })
}

#[cfg(not(windows))]
fn localized_character(hid: u8, _: u32) -> Option<char> {
    let _ = character_scan_code(hid)?;
    None
}

/// Content of one key cap.
#[derive(Default)]
pub struct KeyTile {
    /// Share of the cap that is filled from the bottom, `0.0..=1.0`.
    pub fill: f32,
    /// Height of a thin line across the cap, on the same scale as `fill`.
    pub mark: Option<f32>,
    /// Small texts below the label.
    pub lines: Vec<SharedString>,
    /// Cap and text color; the theme's if `None`.
    pub color: Option<(Rgba, Rgba)>,
    pub selected: bool,
    pub dimmed: bool,
}

/// Draws keys, `unit` pixels per key unit. `tile` provides the content of each key.
pub fn keyboard(
    labels: &KeyLabels,
    keys: Vec<PlacedKey>,
    unit: f32,
    tile: impl Fn(u8) -> KeyTile,
    on_click: impl Fn(&u8, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_click = Rc::new(on_click);
    let extent = |edge: fn(&PlacedKey) -> f32| keys.iter().map(edge).fold(0.0, f32::max) * unit;
    div()
        .relative()
        .flex_none()
        .w(px(extent(|key| key.x + key.width)))
        .h(px(extent(|key| key.y + key.height)))
        .children(keys.into_iter().map(|key| {
            let hid = key.hid;
            let on_click = Rc::clone(&on_click);
            render_key(&key, labels.get(hid), tile(hid), unit)
                .on_click(move |_, window, cx| on_click(&hid, window, cx))
        }))
}

fn render_key(
    key: &PlacedKey,
    label: SharedString,
    tile: KeyTile,
    unit: f32,
) -> gpui::Stateful<gpui::Div> {
    let (cap_color, text_color) = tile.color.unwrap_or((theme::raised(), theme::text()));
    // The accent color could vanish on a colored cap.
    let (border_color, border) = match (tile.selected, tile.color.is_some()) {
        (true, true) => (text_color, 3.0),
        (true, false) => (theme::accent(), 2.0),
        (false, _) => (theme::border(), 1.0),
    };
    let fill = tile.fill.clamp(0.0, 1.0);
    let mark = tile.mark.map(|mark| mark.clamp(0.0, 1.0));
    let shape: AnyElement = if key.notched {
        let notch = px(ENTER_NOTCH * unit);
        // Bottom of the upper half, in line with the neighbouring keys.
        let step = px(unit - GAP);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let half = px(border / 2.0);
                let area = Bounds::from_corners(
                    bounds.origin + point(half, half),
                    bounds.bottom_right() - point(half, half),
                );
                let outline = enter_outline(area, notch, step - half, 1.0);
                paint(window, PathBuilder::fill(), &outline, cap_color);
                if fill > 0.0 {
                    let part = enter_outline(area, notch, step - half, fill);
                    paint(window, PathBuilder::fill(), &part, theme::key_fill());
                }
                if let Some(mark) = mark {
                    // The upper corners of a part that ends at the mark.
                    let part = enter_outline(area, notch, step - half, mark);
                    let line = size(part[1].x - part[0].x, px(1.0));
                    window.paint_quad(gpui::fill(Bounds::new(part[0], line), theme::key_mark()));
                }
                paint(
                    window,
                    PathBuilder::stroke(px(border)),
                    &outline,
                    border_color,
                );
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    } else {
        div()
            .absolute()
            .size_full()
            .overflow_hidden()
            .rounded(px(RADIUS))
            .border(px(border))
            .border_color(border_color)
            .bg(cap_color)
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(relative(fill))
                    .bg(theme::key_fill()),
            )
            .when_some(mark, |this, mark| {
                this.child(
                    div()
                        .absolute()
                        .top(relative(1.0 - mark))
                        .left_0()
                        .w_full()
                        .h(px(1.0))
                        .bg(theme::key_mark()),
                )
            })
            .into_any_element()
    };

    div()
        .id(("key", usize::from(key.hid)))
        .absolute()
        .left(px(key.x * unit))
        .top(px(key.y * unit))
        .w(px(key.width * unit - GAP))
        .h(px(key.height * unit - GAP))
        // The notch of the Enter key belongs to its neighbour, which is drawn on top of it.
        .occlude()
        .cursor_pointer()
        .text_color(text_color)
        .when(tile.dimmed, |this| this.opacity(0.45))
        .child(shape)
        .child(
            div()
                .absolute()
                .size_full()
                .when(key.notched, |this| this.pl(px(ENTER_NOTCH * unit)))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(if unit < ANALOG_UNIT { 10.0 } else { 12.0 }))
                        .child(label),
                )
                .children(
                    tile.lines
                        .into_iter()
                        .map(|line| div().text_size(px(10.0)).line_height(px(13.0)).child(line)),
                ),
        )
}

/// Corners of the ISO Enter key, or of its lowest `fill` part.
///
/// `step` is the height of the wide upper half.
fn enter_outline(
    area: Bounds<Pixels>,
    notch: Pixels,
    step: Pixels,
    fill: f32,
) -> Vec<Point<Pixels>> {
    let (left, right, bottom) = (area.left(), area.right(), area.bottom());
    let middle = area.top() + step;
    let top = bottom - area.size.height * fill;
    let inner = left + notch;
    if top >= middle {
        return vec![
            point(inner, top),
            point(right, top),
            point(right, bottom),
            point(inner, bottom),
        ];
    }
    vec![
        point(left, top),
        point(right, top),
        point(right, bottom),
        point(inner, bottom),
        point(inner, middle),
        point(left, middle),
    ]
}

/// Paints a closed polygon with rounded corners.
fn paint(window: &mut Window, mut builder: PathBuilder, corners: &[Point<Pixels>], color: Rgba) {
    let count = corners.len();
    // The point `RADIUS` away from a corner, but never beyond the middle of the edge.
    let towards = |from: Point<Pixels>, to: Point<Pixels>| {
        let (dx, dy) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
        let length = dx.hypot(dy).max(0.01);
        let share = (RADIUS / length).min(0.5);
        point(from.x + px(dx * share), from.y + px(dy * share))
    };
    for (i, &corner) in corners.iter().enumerate() {
        let before = towards(corner, corners[(i + count - 1) % count]);
        let after = towards(corner, corners[(i + 1) % count]);
        if i == 0 {
            builder.move_to(before);
        } else {
            builder.line_to(before);
        }
        builder.curve_to(after, corner);
    }
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_fill_grows_from_the_bottom() {
        let area = Bounds::new(point(px(10.0), px(20.0)), size(px(86.0), px(116.0)));
        let outline = |fill| enter_outline(area, px(15.0), px(56.0), fill);
        // Within the narrow lower half.
        let low = outline(0.25);
        assert_eq!(low.len(), 4);
        assert_eq!(low[0], point(px(25.0), px(107.0)));
        // Reaches the wide upper half.
        let full = outline(1.0);
        assert_eq!(full.len(), 6);
        assert_eq!(full[0], area.origin);
        assert_eq!(full[4], point(px(25.0), px(76.0)));
    }

    #[test]
    #[cfg(windows)]
    fn labels_differ_between_windows_layouts() {
        // Only layouts that Windows has loaded can be asked; unknown ones fall back to US names.
        for layout in crate::system::installed_layouts() {
            let labels = KeyLabels::load(layout.id);
            assert_eq!(labels.layout(), layout.id);
            assert!(!labels.get(0x14).is_empty());
            if layout.id >> 16 == 0x0407 {
                assert_eq!(labels.get(0x1C), "Z");
                assert_eq!(labels.get(0x33), "Ö");
            }
        }
    }
}
