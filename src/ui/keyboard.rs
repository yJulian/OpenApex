//! On-screen keyboard shared by the analog monitor and the actuation tab.

use std::collections::BTreeMap;

use gpui::{App, Rgba, SharedString, Window, div, prelude::*, px, relative};

use super::theme;
use crate::protocol::keys::{KeyCap, SENSOR_KEYS, character_scan_code, key_name};

/// Pixels per key unit of the analog block.
pub const ANALOG_UNIT: f32 = 60.0;
const GAP: f32 = 4.0;

/// Key cap texts in the user's keyboard layout.
pub struct KeyLabels(BTreeMap<u8, SharedString>);

impl KeyLabels {
    /// Queries the active Windows layout once.
    pub fn load() -> Self {
        Self(
            SENSOR_KEYS
                .iter()
                .filter(|&&hid| hid != 0)
                .map(|&hid| {
                    let label = localized_character(hid)
                        .map_or_else(|| key_name(hid).to_owned(), String::from);
                    (hid, label.into())
                })
                .collect(),
        )
    }

    pub fn get(&self, hid: u8) -> SharedString {
        self.0
            .get(&hid)
            .cloned()
            .unwrap_or_else(|| key_name(hid).into())
    }
}

#[cfg(windows)]
fn localized_character(hid: u8) -> Option<char> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MAPVK_VK_TO_CHAR, MAPVK_VSC_TO_VK, MapVirtualKeyW,
    };
    let scan_code = u32::from(character_scan_code(hid)?);
    // SAFETY: MapVirtualKeyW has no preconditions and returns 0 for unknown input.
    let character = unsafe {
        let key = MapVirtualKeyW(scan_code, MAPVK_VSC_TO_VK);
        MapVirtualKeyW(key, MAPVK_VK_TO_CHAR)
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
fn localized_character(hid: u8) -> Option<char> {
    let _ = character_scan_code(hid)?;
    None
}

/// Content of one key cap.
#[derive(Default)]
pub struct KeyTile {
    /// Share of the cap that is filled from the bottom, `0.0..=1.0`.
    pub fill: f32,
    /// Small texts below the label.
    pub lines: Vec<SharedString>,
    /// Cap and text color; the theme's if `None`.
    pub color: Option<(Rgba, Rgba)>,
    pub selected: bool,
    pub dimmed: bool,
}

/// Draws rows of keys, `unit` pixels per key unit. `tile` provides the content of each key.
pub fn keyboard(
    labels: &KeyLabels,
    rows: impl IntoIterator<Item = Vec<KeyCap>>,
    unit: f32,
    tile: impl Fn(u8) -> KeyTile,
    on_click: impl Fn(&u8, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_click = std::rc::Rc::new(on_click);
    let height = px(unit - 2.0);
    div()
        .flex()
        .flex_col()
        .gap(px(GAP))
        .children(rows.into_iter().map(|row| {
            div()
                .flex()
                .gap(px(GAP))
                .children(row.into_iter().map(|cap| {
                    let width = px(cap.width * unit - GAP);
                    if cap.hid == 0 {
                        return div().flex_none().w(width).h(height).into_any_element();
                    }
                    let hid = cap.hid;
                    let tile = tile(hid);
                    let on_click = std::rc::Rc::clone(&on_click);
                    let (cap_color, text_color) =
                        tile.color.unwrap_or((theme::raised(), theme::text()));
                    div()
                        .id(("key", usize::from(hid)))
                        .relative()
                        .flex_none()
                        .w(width)
                        .h(height)
                        .overflow_hidden()
                        .rounded_md()
                        .border_1()
                        // The accent color could vanish on a colored cap.
                        .when(tile.selected && tile.color.is_some(), |this| {
                            this.border_3()
                        })
                        .border_color(if tile.selected && tile.color.is_some() {
                            text_color
                        } else if tile.selected {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .bg(cap_color)
                        .text_color(text_color)
                        .when(tile.dimmed, |this| this.opacity(0.45))
                        .cursor_pointer()
                        .on_click(move |_, window, cx| on_click(&hid, window, cx))
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .w_full()
                                .h(relative(tile.fill.clamp(0.0, 1.0)))
                                .bg(theme::key_fill()),
                        )
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(px(if unit < ANALOG_UNIT { 10.0 } else { 12.0 }))
                                        .child(labels.get(hid)),
                                )
                                .children(tile.lines.into_iter().map(|line| {
                                    div().text_size(px(10.0)).line_height(px(13.0)).child(line)
                                })),
                        )
                        .into_any_element()
                }))
        }))
}
