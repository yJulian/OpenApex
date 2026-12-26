//! SteelSeries USB-HID wire protocol.
//!
//! Everything in this module is pure: it turns typed requests into [`HidReport`]s and decodes
//! replies, but never touches a device. Each firmware family implements [`KeyboardProtocol`];
//! [`profile_for`] maps a USB product ID to the family that speaks to it. To support a new
//! firmware revision, add an implementation and point the relevant [`DeviceProfile`] at it.

pub mod actuation;
pub mod analog;
pub mod families;
pub mod keys;
pub mod lighting;
pub mod oled;

use std::fmt;
use std::sync::Arc;

use crate::oled::framebuffer::FrameBuffer;
use actuation::{ActuationConfig, ActuationTable};
use analog::SensorSample;
use lighting::LightingCommands;

/// USB vendor ID of SteelSeries.
pub const STEELSERIES_VID: u16 = 0x1038;
/// Usage page of the vendor-defined command collection.
pub const COMMAND_USAGE_PAGE: u16 = 0xFFC0;
/// Usage of the vendor-defined command collection.
pub const COMMAND_USAGE: u16 = 0x0001;

/// The HID report type used to carry a payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportKind {
    /// Input report (device to host).
    Input,
    /// Output report (host to device, `SET_REPORT` with `wValue = 0x02xx`).
    Output,
    /// Feature report (`SET_REPORT`/`GET_REPORT` with `wValue = 0x03xx`).
    Feature,
}

impl fmt::Display for ReportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Feature => "feature",
        })
    }
}

/// A report ready to be sent. `bytes[0]` is always the HID report ID.
///
/// Every known Apex Pro command collection is un-numbered, so the ID is `0x00` and the actual
/// command byte follows at `bytes[1]`. The transport pads the report to the descriptor's length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HidReport {
    pub kind: ReportKind,
    pub bytes: Vec<u8>,
}

impl HidReport {
    fn with_id_zero(kind: ReportKind, payload: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(payload.len() + 1);
        bytes.push(0);
        bytes.extend_from_slice(payload);
        Self { kind, bytes }
    }

    /// Feature report with report ID 0.
    pub fn feature(payload: &[u8]) -> Self {
        Self::with_id_zero(ReportKind::Feature, payload)
    }

    /// Output report with report ID 0.
    pub fn output(payload: &[u8]) -> Self {
        Self::with_id_zero(ReportKind::Output, payload)
    }
}

/// How well a feature is understood on a specific device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    /// Known to work on this exact model.
    Verified,
    /// Documented for a sibling model; needs explicit user consent before writing settings.
    Experimental,
    /// No known command.
    Unsupported,
}

impl Support {
    pub fn is_available(self) -> bool {
        self != Self::Unsupported
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Experimental => "experimental",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Per-feature support of one device model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub oled: Support,
    pub analog: Support,
    pub actuation: Support,
    pub rapid_trigger: Support,
    pub lighting: Support,
}

/// Errors raised while encoding requests or decoding replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    /// The firmware family has no known command for this feature.
    Unsupported(&'static str),
    /// A reply did not have the expected structure.
    Malformed(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "{what}"),
            Self::Malformed(what) => write!(f, "malformed reply: {what}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// One firmware family's dialect.
///
/// Replies are passed *without* a leading report ID, the way `hidapi` returns them for
/// un-numbered reports.
pub trait KeyboardProtocol: Send + Sync {
    /// Human-readable family name.
    fn name(&self) -> &'static str;

    /// Read-only request for the firmware version.
    fn firmware_query(&self) -> HidReport {
        HidReport::output(&[analog::CMD_FIRMWARE])
    }

    /// Reports that put `frame` on the OLED (volatile, never written to flash).
    fn encode_oled(&self, frame: &FrameBuffer) -> Vec<HidReport>;

    /// Report that hands the OLED back to the firmware, if one is known.
    fn release_oled(&self) -> Option<HidReport> {
        None
    }

    /// Read-only requests that together sample every analog key. Empty when unsupported.
    fn sensor_requests(&self) -> Vec<HidReport> {
        Vec::new()
    }

    /// Decodes the reply to `sensor_requests()[group]`.
    fn decode_sensors(
        &self,
        _group: usize,
        _reply: &[u8],
    ) -> Result<Vec<SensorSample>, ProtocolError> {
        Err(ProtocolError::Unsupported("no analog read-out known"))
    }

    /// Raw counts a key is assumed to travel until a deeper press has been observed.
    fn default_sensor_span(&self) -> f32 {
        2900.0
    }

    /// Rest reading below which a sensor slot has no key. Empty positions still pick up some
    /// signal, and how much differs between families.
    fn absent_key_ceiling(&self) -> f32 {
        500.0
    }

    /// Commands for per-key colors, if known.
    fn lighting(&self) -> Option<LightingCommands> {
        None
    }

    /// Millimetre to Hall-threshold table of this family.
    fn actuation_table(&self) -> &'static ActuationTable;

    /// Reports that apply actuation settings. `has_key` tells whether a key physically exists.
    fn encode_actuation(
        &self,
        _config: &ActuationConfig,
        _has_key: &dyn Fn(u8) -> bool,
    ) -> Result<Vec<HidReport>, ProtocolError> {
        Err(ProtocolError::Unsupported("no actuation command known"))
    }
}

/// Everything known about one USB product ID.
#[derive(Clone)]
pub struct DeviceProfile {
    pub pid: u16,
    pub name: &'static str,
    pub capabilities: Capabilities,
    /// USB interface number that carries the command collection.
    pub command_interface: i32,
    pub protocol: Arc<dyn KeyboardProtocol>,
}

/// Looks up the profile of a product ID. `None` means: list it, allow raw console access, but
/// never send anything automatically.
pub fn profile_for(pid: u16) -> Option<DeviceProfile> {
    use Support::{Experimental as E, Unsupported as U, Verified as V};
    use families::{Gen1, OledDialect, WiredV1, WirelessGen3};

    let caps = |oled, analog, actuation, rapid_trigger, lighting| Capabilities {
        oled,
        analog,
        actuation,
        rapid_trigger,
        lighting,
    };
    let row = |name, capabilities, command_interface, protocol: Arc<dyn KeyboardProtocol>| {
        Some(DeviceProfile {
            pid,
            name,
            capabilities,
            command_interface,
            protocol,
        })
    };

    match pid {
        // The actuation frame was captured on 0x1614 only; the full-size board shares the
        // firmware family but nobody has published a capture for it.
        0x1610 => row("Apex Pro (Gen 1)", caps(V, V, E, U, V), 1, Arc::new(Gen1)),
        0x1614 => row(
            "Apex Pro TKL (Gen 1)",
            caps(V, V, V, U, V),
            1,
            Arc::new(Gen1),
        ),
        0x1628 => row(
            "Apex Pro TKL (2023)",
            caps(V, V, V, E, V),
            1,
            Arc::new(WiredV1 {
                oled: OledDialect::DirectRowMajor,
                table: &actuation::TABLE_2023,
                lighting: families::LIGHTING_WIRED,
            }),
        ),
        0x1640 => row(
            "Apex Pro (Gen 3)",
            caps(V, E, E, E, V),
            1,
            Arc::new(WiredV1 {
                oled: OledDialect::LegacyPageMajor,
                table: &actuation::TABLE_GEN3,
                lighting: families::LIGHTING_LEGACY,
            }),
        ),
        0x1642 => row(
            "Apex Pro TKL (Gen 3)",
            caps(V, E, V, V, V),
            1,
            Arc::new(WiredV1 {
                oled: OledDialect::DirectPageMajor,
                table: &actuation::TABLE_GEN3,
                lighting: families::LIGHTING_WIRED,
            }),
        ),
        0x1644 => row(
            "Apex Pro TKL Wireless Gen 3 (dongle)",
            caps(E, U, U, U, V),
            3,
            Arc::new(WirelessGen3 {
                oled_command: 0x4C,
                lighting: families::LIGHTING_DONGLE,
            }),
        ),
        0x1646 => row(
            "Apex Pro TKL Wireless Gen 3 (cable)",
            caps(E, U, U, U, V),
            3,
            Arc::new(WirelessGen3 {
                oled_command: 0x0C,
                lighting: families::LIGHTING_CABLE,
            }),
        ),
        _ => None,
    }
}

/// Whether this model is full-size.
pub fn has_numpad(pid: u16) -> bool {
    matches!(pid, 0x1610 | 0x1612 | 0x161C | 0x1640)
}

/// Display name for product IDs, including models without protocol support.
pub fn model_name(pid: u16) -> Option<&'static str> {
    match pid {
        0x1612 => Some("Apex 7"),
        0x1618 => Some("Apex 7 TKL"),
        0x161C => Some("Apex 5"),
        0x161E => Some("Apex Pro Mini"),
        0x1630 | 0x1632 => Some("Apex Pro TKL Wireless (2023)"),
        0x1648 => Some("Apex Pro Mini Gen 3"),
        _ => profile_for(pid).map(|profile| profile.name),
    }
}

/// Parses user-entered hex such as `00 90`, `0x00,0x90` or `0090`.
pub fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-')) {
        let digits = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        if digits.is_empty() {
            continue;
        }
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("'{token}' is not hexadecimal"));
        }
        if digits.len() == 1 {
            bytes.push(u8::from_str_radix(digits, 16).map_err(|e| e.to_string())?);
            continue;
        }
        if digits.len() % 2 != 0 {
            return Err(format!("'{token}' has an odd number of digits"));
        }
        for i in (0..digits.len()).step_by(2) {
            bytes.push(u8::from_str_radix(&digits[i..i + 2], 16).map_err(|e| e.to_string())?);
        }
    }
    if bytes.is_empty() {
        return Err("enter at least one byte".into());
    }
    Ok(bytes)
}

/// Formats bytes as spaced upper-case hex, eliding the zero padding at the end.
pub fn format_hex(bytes: &[u8]) -> String {
    use fmt::Write;
    let used = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let mut out = String::with_capacity(used * 3 + 16);
    for byte in &bytes[..used] {
        let _ = write!(out, "{byte:02X} ");
    }
    let padding = bytes.len() - used;
    if padding > 0 {
        let _ = write!(out, "(+{padding}x00)");
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_accepts_common_notations() {
        assert_eq!(parse_hex("00 90").unwrap(), [0x00, 0x90]);
        assert_eq!(parse_hex("0x00,0xd7, 1").unwrap(), [0x00, 0xD7, 0x01]);
        assert_eq!(parse_hex("00d701").unwrap(), [0x00, 0xD7, 0x01]);
    }

    #[test]
    fn hex_rejects_garbage() {
        for bad in ["", "  ", "xyz", "123", "0é"] {
            assert!(parse_hex(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hex_formatting_elides_padding() {
        assert_eq!(format_hex(&[0, 0x90, 0, 0]), "00 90 (+2x00)");
        assert_eq!(format_hex(&[1, 2]), "01 02");
        assert_eq!(format_hex(&[0, 0]), "(+2x00)");
    }

    #[test]
    fn unknown_pids_have_no_protocol() {
        assert!(profile_for(0x1630).is_none());
        assert!(profile_for(0xFFFF).is_none());
        assert_eq!(profile_for(0x1610).unwrap().command_interface, 1);
    }
}
