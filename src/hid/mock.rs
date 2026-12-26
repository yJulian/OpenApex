//! Simulated full-size Gen 1 Apex Pro.
//!
//! The mock answers on the wire level: it parses the same reports as the real firmware and
//! produces byte-identical reply structures, so encoder, decoder, calibration and UI are all
//! exercised without hardware.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use super::{InterfaceInfo, ReportSizes, Transport};
use crate::protocol::actuation::{MAX_MM, TABLE_GEN1};
use crate::protocol::analog::gen1_reply;
use crate::protocol::keys::{
    SENSOR_GROUPS, SENSOR_KEYS, SENSORS_PER_GROUP, is_layout_specific, layout_rows,
};
use crate::protocol::{COMMAND_USAGE, COMMAND_USAGE_PAGE, HidReport, ReportKind, STEELSERIES_VID};

const REST: f32 = 920.0;
const TRAVEL: f32 = 2900.0;
const FIRMWARE: &[u8] = b"4.9.1";

/// Where simulated key presses come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MockMode {
    /// A wave travels across the keyboard.
    #[default]
    Demo,
    /// Depths set through [`MockInput::set_depth`].
    Manual,
}

#[derive(Default)]
struct InputState {
    mode: MockMode,
    /// HID usage code to depth (0..=1).
    depths: BTreeMap<u8, f32>,
}

/// Shared control over the simulated keys. Cheap to clone; the UI holds one end.
#[derive(Clone, Default)]
pub struct MockInput(Arc<Mutex<InputState>>);

impl MockInput {
    fn lock(&self) -> MutexGuard<'_, InputState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn mode(&self) -> MockMode {
        self.lock().mode
    }

    pub fn set_mode(&self, mode: MockMode) {
        self.lock().mode = mode;
    }

    /// Depth of a key in manual mode.
    pub fn depth(&self, hid: u8) -> f32 {
        self.lock().depths.get(&hid).copied().unwrap_or(0.0)
    }

    pub fn set_depth(&self, hid: u8, depth: f32) {
        self.lock().depths.insert(hid, depth.clamp(0.0, 1.0));
    }

    pub fn release_all(&self) {
        self.lock().depths.clear();
    }
}

/// Descriptor of the simulated command collection.
pub fn mock_interface() -> InterfaceInfo {
    InterfaceInfo {
        path: c"mock://apex-pro".to_owned(),
        vid: STEELSERIES_VID,
        pid: 0x1610,
        product: "Simulated Apex Pro".into(),
        interface_number: 1,
        usage_page: COMMAND_USAGE_PAGE,
        usage: COMMAND_USAGE,
        sizes: Some(ReportSizes {
            input: 65,
            output: 65,
            feature: 643,
        }),
        is_mock: true,
    }
}

/// The simulated device.
pub struct MockTransport {
    input: MockInput,
    replies: VecDeque<Vec<u8>>,
    started: Instant,
    /// Horizontal center of each sensor slot in key units, for the demo wave.
    positions: [Option<(f32, f32)>; SENSOR_KEYS.len()],
    noise: u32,
}

impl MockTransport {
    pub fn new(input: MockInput) -> Self {
        let mut positions = [None; SENSOR_KEYS.len()];
        for (y, row) in layout_rows(false).iter().enumerate() {
            let mut x = 0.0;
            for cap in row {
                if let Some(slot) = SENSOR_KEYS.iter().position(|&hid| hid == cap.hid) {
                    positions[slot] = Some((x + cap.width / 2.0, y as f32));
                }
                x += cap.width;
            }
        }
        Self {
            input,
            replies: VecDeque::new(),
            started: Instant::now(),
            positions,
            noise: 0x2F6E_2B1D,
        }
    }

    fn sample(&mut self, slot: usize) -> u16 {
        let hid = SENSOR_KEYS[slot];
        if hid == 0 || is_layout_specific(hid) {
            return 130; // no switch in this position
        }
        // xorshift32, for a few counts of sensor noise
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        let noise = (self.noise % 13) as f32 - 6.0;

        let depth = match self.input.mode() {
            MockMode::Manual => self.input.depth(hid),
            MockMode::Demo => self.demo_depth(slot),
        };
        let signal = if depth > 0.0 {
            TABLE_GEN1.signal_for(depth * MAX_MM)
        } else {
            0.0
        };
        // Compensate the noise band that the calibrator cuts off at the bottom.
        let offset = if signal > 0.0 { 40.0 } else { 0.0 };
        (REST + offset + signal * (TRAVEL - offset) + noise) as u16
    }

    fn demo_depth(&self, slot: usize) -> f32 {
        // Stay at rest while the calibrator measures the zero position.
        let time = self.started.elapsed().as_secs_f32() - 1.0;
        let Some((x, y)) = self.positions[slot].filter(|_| time > 0.0) else {
            return 0.0;
        };
        let center = (time * 5.0) % 21.0 - 3.0;
        let distance = (x + y * 0.6 - center).abs();
        (1.0 - distance / 2.5).max(0.0)
    }
}

impl Transport for MockTransport {
    fn send(&mut self, report: &HidReport) -> Result<()> {
        match (report.kind, report.bytes.get(1).copied()) {
            (ReportKind::Input, _) => bail!("input reports cannot be sent"),
            (ReportKind::Output, Some(0x90)) => {
                let mut reply = FIRMWARE.to_vec();
                reply.resize(64, 0);
                self.replies.push_back(reply);
            }
            (ReportKind::Output, Some(0xD7)) => {
                let group = usize::from(report.bytes.get(2).copied().unwrap_or(0));
                if (1..=SENSOR_GROUPS).contains(&group) {
                    let first = (group - 1) * SENSORS_PER_GROUP;
                    let samples = std::array::from_fn(|i| self.sample(first + i));
                    self.replies.push_back(gen1_reply(&samples).to_vec());
                }
            }
            // OLED frames, actuation tables and unknown commands are accepted silently, like
            // the real keyboard does.
            _ => {}
        }
        Ok(())
    }

    fn read_input(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize> {
        let Some(reply) = self.replies.pop_front() else {
            std::thread::sleep(timeout);
            return Ok(0);
        };
        let length = reply.len().min(buffer.len());
        buffer[..length].copy_from_slice(&reply[..length]);
        Ok(length)
    }

    fn get_feature(&mut self, report_id: u8) -> Result<Vec<u8>> {
        let mut reply = vec![0; 643];
        reply[0] = report_id;
        Ok(reply)
    }
}
