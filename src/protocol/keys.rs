//! Analog key identifiers, firmware sensor order and the on-screen keyboard geometry.
//!
//! Keys are identified by their USB HID keyboard usage code throughout the crate, because that
//! is what the firmware uses in its own per-key tables.

/// Sensors returned by one group read.
pub const SENSORS_PER_GROUP: usize = 14;
/// Number of group reads that cover the whole board.
pub const SENSOR_GROUPS: usize = 5;
/// Total sensor slots.
pub const SENSOR_COUNT: usize = SENSORS_PER_GROUP * SENSOR_GROUPS;

/// Firmware sensor order as HID usage codes. `0` marks a slot without a key.
///
/// Slots of keys that do not exist on a given layout (ISO/JIS keys) are still sampled but read
/// far lower than real keys.
pub const SENSOR_KEYS: [u8; SENSOR_COUNT] = [
    0x35, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x89, //
    0x2B, 0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x31, //
    0x39, 0x04, 0x16, 0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x32, 0x28, //
    0xE1, 0x64, 0x1D, 0x1B, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0x87, 0xE5, //
    0xE0, 0xE3, 0xE2, 0x8B, 0x2C, 0x8A, 0x88, 0xE6, 0xE7, 0xF0, 0xE4, 0x2A, 0x00, 0x00, //
];

/// The 68 keys of the firmware's actuation tables, in ascending wire order.
pub fn actuation_keys() -> impl Iterator<Item = u8> {
    (0x04..=0x28)
        .chain(0x2A..=0x39)
        .chain([0x64])
        .chain(0x87..=0x8B)
        .chain(0xE0..=0xE7)
        .chain([0xF0])
}

/// Keys that only exist on ISO or JIS layouts.
pub fn is_layout_specific(hid: u8) -> bool {
    matches!(hid, 0x32 | 0x64 | 0x87..=0x8B)
}

/// One key cap of the on-screen keyboard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyCap {
    /// HID usage code; `0` is an empty spacer.
    pub hid: u8,
    /// Width in key units (1.0 = a letter key).
    pub width: f32,
}

const fn k(hid: u8, width: f32) -> KeyCap {
    KeyCap { hid, width }
}

/// Rows of the analog key block. Every row is 15 units wide.
pub fn layout_rows(iso: bool) -> [Vec<KeyCap>; 5] {
    let run = |hids: &[u8]| hids.iter().map(|&h| k(h, 1.0)).collect::<Vec<_>>();

    let mut digits = run(&SENSOR_KEYS[0..13]);
    digits.push(k(0x2A, 2.0));

    let mut upper = vec![k(0x2B, 1.5)];
    upper.extend(run(&SENSOR_KEYS[15..27]));
    // The ISO Enter key spans two rows; it is drawn in the upper one.
    upper.push(k(if iso { 0x28 } else { 0x31 }, 1.5));

    let mut home = vec![k(0x39, 1.75)];
    home.extend(run(&SENSOR_KEYS[29..40]));
    if iso {
        home.extend([k(0x32, 1.0), k(0, 1.25)]);
    } else {
        home.push(k(0x28, 2.25));
    }

    let mut lower = if iso {
        vec![k(0xE1, 1.25), k(0x64, 1.0)]
    } else {
        vec![k(0xE1, 2.25)]
    };
    lower.extend(run(&SENSOR_KEYS[44..54]));
    lower.push(k(0xE5, 2.75));

    let bottom = vec![
        k(0xE0, 1.25),
        k(0xE3, 1.25),
        k(0xE2, 1.25),
        k(0x2C, 6.25),
        k(0xE6, 1.25),
        k(0xE7, 1.25),
        k(0xF0, 1.25),
        k(0xE4, 1.25),
    ];
    [digits, upper, home, lower, bottom]
}

/// Rows of the whole board: function row, main block, navigation keys and optionally the numpad.
pub fn full_rows(iso: bool, numpad: bool) -> [Vec<KeyCap>; 6] {
    let run = |hids: &[u8]| hids.iter().map(|&h| k(h, 1.0)).collect::<Vec<_>>();
    let gap = |width| k(0, width);

    let mut function = vec![k(0x29, 1.0), gap(1.0)];
    for (i, group) in [0x3A, 0x3E, 0x42].into_iter().enumerate() {
        if i > 0 {
            function.push(gap(0.5));
        }
        function.extend((group..group + 4).map(|hid| k(hid, 1.0)));
    }
    let [digits, upper, home, lower, bottom] = layout_rows(iso);

    // The display takes the place of Print, Scroll and Pause on boards without numpad.
    let print = if numpad {
        run(&[0x46, 0x47, 0x48])
    } else {
        vec![gap(3.0)]
    };
    let navigation = [
        print,
        run(&[0x49, 0x4A, 0x4B]),
        run(&[0x4C, 0x4D, 0x4E]),
        vec![gap(3.0)],
        vec![gap(1.0), k(0x52, 1.0), gap(1.0)],
        run(&[0x50, 0x51, 0x4F]),
    ];
    // '+' and Enter span two rows; they are drawn in the upper one.
    let pad = [
        vec![gap(4.0)],
        run(&[0x53, 0x54, 0x55, 0x56]),
        run(&[0x5F, 0x60, 0x61, 0x57]),
        vec![k(0x5C, 1.0), k(0x5D, 1.0), k(0x5E, 1.0), gap(1.0)],
        run(&[0x59, 0x5A, 0x5B, 0x58]),
        vec![k(0x62, 2.0), k(0x63, 1.0), gap(1.0)],
    ];

    let mut rows = [function, digits, upper, home, lower, bottom];
    for ((row, navigation), pad) in rows.iter_mut().zip(navigation).zip(pad) {
        row.push(gap(0.25));
        row.extend(navigation);
        if numpad {
            row.push(gap(0.25));
            row.extend(pad);
        }
    }
    rows
}

/// US-layout name of a key.
pub fn key_name(hid: u8) -> &'static str {
    const LETTERS: [&str; 26] = [
        "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R",
        "S", "T", "U", "V", "W", "X", "Y", "Z",
    ];
    const DIGITS: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
    const FUNCTION: [&str; 12] = [
        "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
    ];
    match hid {
        0x04..=0x1D => LETTERS[(hid - 0x04) as usize],
        0x1E..=0x27 => DIGITS[(hid - 0x1E) as usize],
        0x28 | 0x58 => "Enter",
        0x29 => "Esc",
        0x2A => "Backspace",
        0x2B => "Tab",
        0x2C => "Space",
        0x2D => "-",
        0x2E => "=",
        0x2F => "[",
        0x30 => "]",
        0x31 => "\\",
        0x32 => "ISO #",
        0x33 => ";",
        0x34 => "'",
        0x35 => "`",
        0x36 => ",",
        0x37 => ".",
        0x38 => "/",
        0x39 => "Caps",
        0x3A..=0x45 => FUNCTION[(hid - 0x3A) as usize],
        0x46 => "Print",
        0x47 => "Scroll",
        0x48 => "Pause",
        0x49 => "Ins",
        0x4A => "Home",
        0x4B => "PgUp",
        0x4C => "Del",
        0x4D => "End",
        0x4E => "PgDn",
        0x4F => "→",
        0x50 => "←",
        0x51 => "↓",
        0x52 => "↑",
        0x53 => "Num",
        0x54 => "/",
        0x55 => "*",
        0x56 => "-",
        0x57 => "+",
        0x59..=0x62 => DIGITS[(hid - 0x59) as usize],
        0x63 => ".",
        0x64 => "ISO \\",
        0x87..=0x8B => "Intl",
        0xE0 => "Ctrl",
        0xE1 => "Shift",
        0xE2 => "Alt",
        0xE3 => "Win",
        0xE4 => "R Ctrl",
        0xE5 => "R Shift",
        0xE6 => "R Alt",
        0xE7 => "Menu",
        0xF0 => "Fn",
        _ => "?",
    }
}

/// Set-1 scan code of the character keys, used to ask the OS for localized key caps.
pub fn character_scan_code(hid: u8) -> Option<u16> {
    let slot = SENSOR_KEYS.iter().position(|&key| key == hid)?;
    Some(match slot {
        0 => 0x29,
        1..=12 => slot as u16 + 0x01,  // digits, - and =
        15..=26 => slot as u16 + 0x01, // Q..]
        27 => 0x2B,                    // ANSI backslash
        29..=39 => slot as u16 + 0x01, // A..'
        40 => 0x2B,                    // ISO # (same scan code as the ANSI backslash)
        43 => 0x56,                    // ISO <
        44..=53 => slot as u16,        // Z../
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_fifteen_units_and_use_analog_keys() {
        for iso in [false, true] {
            for row in layout_rows(iso) {
                let width: f32 = row.iter().map(|cap| cap.width).sum();
                assert_eq!(width, 15.0);
                for cap in row.iter().filter(|cap| cap.hid != 0) {
                    assert!(SENSOR_KEYS.contains(&cap.hid), "{:#x}", cap.hid);
                    assert_ne!(key_name(cap.hid), "?");
                }
            }
        }
    }

    #[test]
    fn full_board_rows_align_and_have_names() {
        for (numpad, expected) in [(false, 18.25), (true, 22.5)] {
            for row in full_rows(true, numpad) {
                assert_eq!(row.iter().map(|cap| cap.width).sum::<f32>(), expected);
                for cap in row.iter().filter(|cap| cap.hid != 0) {
                    assert_ne!(key_name(cap.hid), "?", "{:#x}", cap.hid);
                }
            }
        }
    }

    #[test]
    fn actuation_table_and_sensor_map_cover_the_same_keys() {
        let mut from_sensors: Vec<u8> = SENSOR_KEYS.iter().copied().filter(|&h| h != 0).collect();
        from_sensors.sort_unstable();
        assert_eq!(from_sensors, actuation_keys().collect::<Vec<_>>());
        assert_eq!(from_sensors.len(), 68);
    }

    #[test]
    fn scan_codes_match_well_known_keys() {
        for (hid, scan) in [
            (0x1E, 0x02), // 1
            (0x2E, 0x0D), // =
            (0x14, 0x10), // Q
            (0x1A, 0x11), // W
            (0x04, 0x1E), // A
            (0x34, 0x28), // '
            (0x1D, 0x2C), // Z
            (0x38, 0x35), // /
        ] {
            assert_eq!(character_scan_code(hid), Some(scan), "{hid:#x}");
        }
        assert_eq!(character_scan_code(0x2C), None);
    }
}
