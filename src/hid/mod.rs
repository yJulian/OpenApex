//! Device discovery and I/O.
//!
//! All device access happens on one background thread, see [`worker`]. The rest of the
//! application talks to it through [`HidCommand`] and [`HidEvent`] channels and never blocks on
//! USB traffic. [`Transport`] hides whether a real keyboard or the [`mock`] is on the other end.

pub mod mock;
pub mod real;
pub mod scan;
pub mod worker;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, Local};

use crate::analog::AnalogSink;
use crate::analog::calibration::Spans;
use crate::audio::Levels;
use crate::effects::{BrokenLeds, Indicator, LightingConfig};
use crate::key_events::KeyEvent;
use crate::oled::framebuffer::FrameBuffer;
use crate::protocol::actuation::ActuationConfig;
use crate::protocol::lighting::Color;
use crate::protocol::{
    COMMAND_USAGE, COMMAND_USAGE_PAGE, Capabilities, HidReport, ReportKind, model_name, profile_for,
};
use crate::remote::KeyColors;

/// Report lengths in bytes, including the report ID. `0` means the collection has no such report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReportSizes {
    pub input: u16,
    pub output: u16,
    pub feature: u16,
}

/// One HID collection as enumerated by the OS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterfaceInfo {
    pub path: CString,
    pub vid: u16,
    pub pid: u16,
    pub product: String,
    pub interface_number: i32,
    pub usage_page: u16,
    pub usage: u16,
    /// `None` if the OS refused to report the capabilities.
    pub sizes: Option<ReportSizes>,
    pub is_mock: bool,
}

impl InterfaceInfo {
    /// Model name, falling back to the USB product string.
    pub fn display_name(&self) -> String {
        model_name(self.pid)
            .map(str::to_owned)
            .unwrap_or_else(|| self.product.clone())
    }

    /// Whether this is the vendor-defined command collection (`0xFFC0`/`0x0001`).
    pub fn is_command_collection(&self) -> bool {
        self.usage_page == COMMAND_USAGE_PAGE && self.usage == COMMAND_USAGE
    }

    /// Whether the built-in protocol implementation may talk to this collection.
    pub fn is_supported(&self) -> bool {
        profile_for(self.pid).is_some_and(|profile| {
            profile.command_interface == self.interface_number && self.usage_page >= 0xFF00
        })
    }

    /// Vendor-defined collections can be opened; keyboards and mice are owned by Windows.
    pub fn is_openable(&self) -> bool {
        self.usage_page >= 0xFF00
    }
}

/// An open device.
pub trait Transport: Send {
    /// Sends an output or feature report. `bytes[0]` is the report ID.
    fn send(&mut self, report: &HidReport) -> Result<()>;

    /// Waits for an input report. Returns 0 on timeout. The ID is stripped for un-numbered
    /// reports.
    fn read_input(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<usize>;

    /// Reads a feature report. The result includes the report ID.
    fn get_feature(&mut self, report_id: u8) -> Result<Vec<u8>>;
}

/// Who caused a packet. Lets the console hide high-rate traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketOrigin {
    /// Sent from the raw console.
    User,
    /// Firmware query, actuation and similar one-off commands.
    Control,
    /// OLED frames.
    Oled,
    /// Sensor polling.
    Analog,
    /// Frames of an animated effect.
    Effects,
    /// Input reports nobody asked for.
    Unsolicited,
}

/// A recorded report.
#[derive(Clone, Debug)]
pub struct Packet {
    pub time: DateTime<Local>,
    /// `true` for host to device.
    pub outgoing: bool,
    pub kind: ReportKind,
    pub origin: PacketOrigin,
    pub bytes: Vec<u8>,
}

/// Which streams are recorded in addition to user, control and unsolicited packets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureFilter {
    pub oled: bool,
    pub analog: bool,
    pub effects: bool,
}

/// Requests to the HID thread.
pub enum HidCommand {
    Rescan,
    /// Opens a specific collection.
    Connect(InterfaceInfo),
    /// Opens the simulated keyboard.
    ConnectMock,
    /// Leaves the mock and returns to automatic connection to real hardware.
    ConnectAuto,
    /// Shows a frame. If several are pending only the newest is sent.
    ShowFrame(Box<FrameBuffer>),
    /// Gives the display back to the firmware, if the family has a command for that.
    ReleaseOled,
    SetAnalogPolling(bool),
    /// Measures the rest position of all keys again.
    Recalibrate,
    /// Calibrated key ranges per PID. Replaces all earlier ones.
    SetCalibrations(BTreeMap<u16, Spans>),
    /// Starts to record the range of every key the user presses.
    StartCalibration,
    /// Uses the recorded ranges and reports them with [`HidEvent::Calibrated`].
    FinishCalibration,
    CancelCalibration,
    AddSink(Box<dyn AnalogSink>),
    ApplyActuation {
        config: ActuationConfig,
        /// Required for models whose actuation command is only [`Support::Experimental`].
        ///
        /// [`Support::Experimental`]: crate::protocol::Support::Experimental
        allow_experimental: bool,
    },
    /// Shows these colors, also after a reconnect. If several are pending only the newest is sent.
    SetLighting(Box<LightingConfig>),
    /// Indicators that are currently on.
    SetIndicators(BTreeSet<Indicator>),
    /// Loudness for the music effect.
    SetLevels(Levels),
    /// Colors set by other programs, shown even without own lighting.
    SetRemoteColors(KeyColors),
    /// LEDs of the connected keyboard that the effects should avoid.
    SetBrokenLeds(BrokenLeds),
    /// Lights every key in this color, on top of everything else; `None` ends the test.
    TestLeds(Option<Color>),
    /// Returns to the lighting stored on the keyboard.
    ReleaseLighting,
    /// Turns the display and our lighting dark, or back on.
    SetDark(bool),
    /// Sends user-provided bytes unchanged.
    SendRaw(HidReport),
    /// Issues `GET_REPORT(feature)` for a report ID.
    GetFeature(u8),
    SetCapture(CaptureFilter),
    Shutdown,
}

/// The open connection.
#[derive(Clone, Debug)]
pub struct Connection {
    pub interface: InterfaceInfo,
    /// Name of the firmware family, or `None` if only raw access is available.
    pub protocol: Option<&'static str>,
    pub capabilities: Option<Capabilities>,
    pub firmware: Option<String>,
}

/// Notifications from the HID thread.
#[derive(Clone, Debug)]
pub enum HidEvent {
    Interfaces(Vec<InterfaceInfo>),
    Connected(Connection),
    Disconnected {
        reason: String,
    },
    Packet(Packet),
    /// A key went down or up. Only sent while a lighting effect uses it.
    Key(KeyEvent),
    /// Keys measured so far in a guided calibration.
    CalibrationProgress(Vec<u8>),
    Calibrated {
        pid: u16,
        is_mock: bool,
        spans: Spans,
    },
    Info(String),
    Error(String),
}
