//! Firmware families. Each type wires the encoders of this module into a [`KeyboardProtocol`].

use super::actuation::{self, ActuationConfig, ActuationTable};
use super::analog::{self, SensorSample};
use super::keys::SENSOR_GROUPS;
use super::lighting::LightingCommands;
use super::{HidReport, KeyboardProtocol, ProtocolError, oled};
use crate::oled::framebuffer::FrameBuffer;

/// Gen 1, and also the full-size Gen 3.
pub const LIGHTING_LEGACY: LightingCommands = LightingCommands {
    show: 0x3A,
    release: 0x3B,
};
/// Wired TKL boards since 2023.
pub const LIGHTING_WIRED: LightingCommands = LightingCommands {
    show: 0x40,
    release: 0x41,
};
/// Wireless Gen 3 through the dongle.
pub const LIGHTING_DONGLE: LightingCommands = LightingCommands {
    show: 0x61,
    release: 0x62,
};
/// Wireless Gen 3 over the cable.
pub const LIGHTING_CABLE: LightingCommands = LightingCommands {
    show: 0x21,
    release: 0x22,
};

/// First generation (2019), firmware 4.x.
pub struct Gen1;

impl KeyboardProtocol for Gen1 {
    fn name(&self) -> &'static str {
        "Gen 1 (firmware 4.x)"
    }

    fn encode_oled(&self, frame: &FrameBuffer) -> Vec<HidReport> {
        vec![oled::legacy_row_major(frame)]
    }

    fn sensor_requests(&self) -> Vec<HidReport> {
        (0..SENSOR_GROUPS).map(analog::gen1_request).collect()
    }

    fn decode_sensors(
        &self,
        group: usize,
        reply: &[u8],
    ) -> Result<Vec<SensorSample>, ProtocolError> {
        analog::gen1_decode(group, reply)
    }

    fn lighting(&self) -> Option<LightingCommands> {
        Some(LIGHTING_LEGACY)
    }

    fn actuation_table(&self) -> &'static ActuationTable {
        &actuation::TABLE_GEN1
    }

    fn encode_actuation(
        &self,
        config: &ActuationConfig,
        has_key: &dyn Fn(u8) -> bool,
    ) -> Result<Vec<HidReport>, ProtocolError> {
        actuation::encode_gen1(config, has_key)
    }
}

/// How a wired 1.x model expects OLED frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OledDialect {
    /// `1F 81`, row-major.
    DirectRowMajor,
    /// `1F 81`, SSD1306 page-major.
    DirectPageMajor,
    /// `61`, SSD1306 page-major.
    LegacyPageMajor,
}

/// Wired 2023 and Gen 3 boards, firmware 1.x.
pub struct WiredV1 {
    pub oled: OledDialect,
    pub table: &'static ActuationTable,
    pub lighting: LightingCommands,
}

impl KeyboardProtocol for WiredV1 {
    fn name(&self) -> &'static str {
        "Wired 2023 / Gen 3 (firmware 1.x)"
    }

    fn encode_oled(&self, frame: &FrameBuffer) -> Vec<HidReport> {
        vec![match self.oled {
            OledDialect::DirectRowMajor => oled::direct_row_major(frame),
            OledDialect::DirectPageMajor => oled::direct_page_major(frame),
            OledDialect::LegacyPageMajor => oled::legacy_page_major(frame),
        }]
    }

    fn release_oled(&self) -> Option<HidReport> {
        (self.oled != OledDialect::LegacyPageMajor).then(oled::direct_release)
    }

    fn sensor_requests(&self) -> Vec<HidReport> {
        (0..SENSOR_GROUPS).map(analog::wired_request).collect()
    }

    fn decode_sensors(
        &self,
        group: usize,
        reply: &[u8],
    ) -> Result<Vec<SensorSample>, ProtocolError> {
        analog::wired_decode(group, reply)
    }

    fn default_sensor_span(&self) -> f32 {
        // No full-press capture is public for this family. Start low; the calibrator widens
        // the range as soon as it sees a deeper press.
        1500.0
    }

    fn absent_key_ceiling(&self) -> f32 {
        // From one published capture: empty slots read up to 275, keys at least 292.
        283.0
    }

    fn lighting(&self) -> Option<LightingCommands> {
        Some(self.lighting)
    }

    fn actuation_table(&self) -> &'static ActuationTable {
        self.table
    }

    fn encode_actuation(
        &self,
        config: &ActuationConfig,
        _has_key: &dyn Fn(u8) -> bool,
    ) -> Result<Vec<HidReport>, ProtocolError> {
        Ok(actuation::encode_wired(config, self.table))
    }
}

/// Wireless Gen 3 boards. Only OLED and lighting are implemented.
pub struct WirelessGen3 {
    /// `0x0C` over the cable, `0x4C` through the dongle.
    pub oled_command: u8,
    pub lighting: LightingCommands,
}

impl KeyboardProtocol for WirelessGen3 {
    fn name(&self) -> &'static str {
        "Wireless Gen 3"
    }

    fn encode_oled(&self, frame: &FrameBuffer) -> Vec<HidReport> {
        oled::chunked(self.oled_command, frame)
    }

    fn lighting(&self) -> Option<LightingCommands> {
        Some(self.lighting)
    }

    fn actuation_table(&self) -> &'static ActuationTable {
        &actuation::TABLE_GEN3
    }
}
