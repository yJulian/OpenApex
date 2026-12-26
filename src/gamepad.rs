//! Virtual Xbox 360 controller driven by the analog keys.
//!
//! [`Mapper`] turns key depths into a [`PadState`] and is free of I/O. [`Gamepad`] owns a thread
//! that receives the analog stream through an [`AnalogSink`] and updates the controller. The
//! controller itself comes from the ViGEmBus driver, which has to be installed separately;
//! OpenApex neither contains nor installs it.
//!
//! The keyboard keeps typing while a mapping is active: suppressing keys would need a global
//! input hook, which anti-cheat software may object to.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use serde::{Deserialize, Serialize};

use crate::analog::{AnalogFrame, AnalogSink};

/// Without new samples for this long everything is released.
const WATCHDOG: Duration = Duration::from_millis(300);
/// Pause between attempts to create the controller.
const RETRY: Duration = Duration::from_secs(5);
/// How much less than the press point releases a button again.
const HYSTERESIS: f32 = 0.08;

/// Something a key can control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PadTarget {
    LeftUp,
    LeftDown,
    LeftLeft,
    LeftRight,
    RightUp,
    RightDown,
    RightLeft,
    RightRight,
    LeftTrigger,
    RightTrigger,
    A,
    B,
    X,
    Y,
    LeftBumper,
    RightBumper,
    Back,
    Start,
    LeftStick,
    RightStick,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
    Guide,
}

impl PadTarget {
    pub const ALL: [(Self, &'static str); 25] = [
        (Self::LeftUp, "L stick ↑"),
        (Self::LeftDown, "L stick ↓"),
        (Self::LeftLeft, "L stick ←"),
        (Self::LeftRight, "L stick →"),
        (Self::RightUp, "R stick ↑"),
        (Self::RightDown, "R stick ↓"),
        (Self::RightLeft, "R stick ←"),
        (Self::RightRight, "R stick →"),
        (Self::LeftTrigger, "LT"),
        (Self::RightTrigger, "RT"),
        (Self::A, "A"),
        (Self::B, "B"),
        (Self::X, "X"),
        (Self::Y, "Y"),
        (Self::LeftBumper, "LB"),
        (Self::RightBumper, "RB"),
        (Self::Back, "Back"),
        (Self::Start, "Start"),
        (Self::LeftStick, "L3"),
        (Self::RightStick, "R3"),
        (Self::DpadUp, "D-pad ↑"),
        (Self::DpadDown, "D-pad ↓"),
        (Self::DpadLeft, "D-pad ←"),
        (Self::DpadRight, "D-pad →"),
        (Self::Guide, "Guide"),
    ];

    pub fn label(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    /// Whether this is a button that is set in `buttons`.
    pub fn is_pressed(self, buttons: u16) -> bool {
        self.button().is_some_and(|button| buttons & button != 0)
    }

    /// XInput button bit; `None` for sticks and triggers.
    fn button(self) -> Option<u16> {
        Some(match self {
            Self::DpadUp => 0x0001,
            Self::DpadDown => 0x0002,
            Self::DpadLeft => 0x0004,
            Self::DpadRight => 0x0008,
            Self::Start => 0x0010,
            Self::Back => 0x0020,
            Self::LeftStick => 0x0040,
            Self::RightStick => 0x0080,
            Self::LeftBumper => 0x0100,
            Self::RightBumper => 0x0200,
            Self::Guide => 0x0400,
            Self::A => 0x1000,
            Self::B => 0x2000,
            Self::X => 0x4000,
            Self::Y => 0x8000,
            _ => return None,
        })
    }
}

/// Mapping and response of the controller. Depths are `0.0..=1.0`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerConfig {
    pub enabled: bool,
    #[serde(rename = "keys", with = "crate::profile::hid_keys")]
    pub bindings: BTreeMap<u8, PadTarget>,
    /// What a key controls in addition when it is pressed all the way.
    #[serde(rename = "deep_keys", with = "crate::profile::hid_keys")]
    pub deep_bindings: BTreeMap<u8, PadTarget>,
    /// Depth that counts as all the way.
    pub deep_point: f32,
    /// Depth at which sticks and triggers start to move.
    pub start: f32,
    /// Depth at which they reach the end.
    pub end: f32,
    /// Exponent of the response: 1 is linear, more is finer around the center.
    pub curve: f32,
    /// Depth that presses a button.
    pub button_point: f32,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bindings: Self::wasd(),
            deep_bindings: BTreeMap::new(),
            deep_point: 0.85,
            start: 0.08,
            end: 0.9,
            curve: 1.0,
            button_point: 0.4,
        }
    }
}

impl ControllerConfig {
    pub const CURVE_RANGE: (f32, f32) = (0.4, 3.0);

    /// Movement on the left stick.
    pub fn wasd() -> BTreeMap<u8, PadTarget> {
        [
            (0x1A, PadTarget::LeftUp),
            (0x16, PadTarget::LeftDown),
            (0x04, PadTarget::LeftLeft),
            (0x07, PadTarget::LeftRight),
        ]
        .into()
    }

    /// Steering on the left stick, throttle and brake on the triggers.
    pub fn racing() -> BTreeMap<u8, PadTarget> {
        [
            (0x1A, PadTarget::RightTrigger),
            (0x16, PadTarget::LeftTrigger),
            (0x04, PadTarget::LeftLeft),
            (0x07, PadTarget::LeftRight),
            (0x2C, PadTarget::A),
            (0x14, PadTarget::LeftBumper),
            (0x08, PadTarget::RightBumper),
        ]
        .into()
    }

    /// Brings values from files into range.
    pub fn sanitize(&mut self) {
        self.start = self.start.clamp(0.0, 0.9);
        self.end = self.end.clamp(self.start + 0.05, 1.0);
        self.curve = self.curve.clamp(Self::CURVE_RANGE.0, Self::CURVE_RANGE.1);
        self.button_point = self.button_point.clamp(0.1, 1.0);
        self.deep_point = self.deep_point.clamp(0.3, 1.0);
    }

    fn response(&self, depth: f32) -> f32 {
        let span = (self.end - self.start).max(0.01);
        ((depth - self.start) / span)
            .clamp(0.0, 1.0)
            .powf(self.curve)
    }
}

/// Controller state in XInput units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadState {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    /// Right is positive.
    pub left: (i16, i16),
    /// Up is positive.
    pub right: (i16, i16),
}

/// Limits a stick to its circle and converts it.
fn stick(x: f32, y: f32) -> (i16, i16) {
    let scale = 32767.0 / x.hypot(y).max(1.0);
    ((x * scale).round() as i16, (y * scale).round() as i16)
}

/// Converts analog frames to controller states.
#[derive(Default)]
pub struct Mapper {
    pressed: u16,
    /// Keys that are pressed all the way.
    deep: BTreeSet<u8>,
}

impl Mapper {
    pub fn map(&mut self, config: &ControllerConfig, depth: impl Fn(u8) -> f32) -> PadState {
        // Several keys may share a target; the deepest one counts.
        let mut axes = [0.0f32; 10];
        let mut buttons = 0;
        for (&hid, &target) in &config.bindings {
            let depth = depth(hid);
            if let Some(button) = target.button() {
                let point = if self.pressed & button != 0 {
                    config.button_point - HYSTERESIS
                } else {
                    config.button_point
                };
                if depth >= point {
                    buttons |= button;
                }
            } else {
                let axis = &mut axes[target as usize];
                *axis = axis.max(config.response(depth));
            }
        }
        self.pressed = buttons;
        // Afterwards, so that these do not affect the hysteresis of the normal bindings.
        for (&hid, &target) in &config.deep_bindings {
            let point = if self.deep.contains(&hid) {
                config.deep_point - HYSTERESIS
            } else {
                config.deep_point
            };
            if depth(hid) < point {
                self.deep.remove(&hid);
                continue;
            }
            self.deep.insert(hid);
            match target.button() {
                Some(button) => buttons |= button,
                None => axes[target as usize] = 1.0,
            }
        }
        let axis = |target: PadTarget| axes[target as usize];
        PadState {
            buttons,
            left_trigger: (axis(PadTarget::LeftTrigger) * 255.0).round() as u8,
            right_trigger: (axis(PadTarget::RightTrigger) * 255.0).round() as u8,
            left: stick(
                axis(PadTarget::LeftRight) - axis(PadTarget::LeftLeft),
                axis(PadTarget::LeftUp) - axis(PadTarget::LeftDown),
            ),
            right: stick(
                axis(PadTarget::RightRight) - axis(PadTarget::RightLeft),
                axis(PadTarget::RightUp) - axis(PadTarget::RightDown),
            ),
        }
    }
}

/// State of the virtual controller for the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PadStatus {
    #[default]
    Off,
    Connected,
    /// ViGEmBus is not installed.
    DriverMissing,
    Failed(String),
}

/// A connected controller. Dropping it unplugs it.
trait PadDevice: Send {
    fn update(&mut self, state: &PadState) -> Result<()>;
}

type Connector = Box<dyn Fn() -> Result<Box<dyn PadDevice>, PadStatus> + Send>;

enum Message {
    Config(Box<ControllerConfig>),
    Frame(AnalogFrame),
    StreamEnd,
    Shutdown,
}

/// What the UI displays.
#[derive(Clone, Debug, Default)]
pub struct PadSnapshot {
    pub status: PadStatus,
    pub state: PadState,
}

/// Handle of the controller thread. Dropping it unplugs the controller.
pub struct Gamepad {
    messages: Sender<Message>,
    snapshot: Arc<Mutex<PadSnapshot>>,
    thread: Option<JoinHandle<()>>,
}

impl Gamepad {
    pub fn spawn() -> Self {
        Self::with_connector(Box::new(connect))
    }

    fn with_connector(connector: Connector) -> Self {
        let (messages, receiver) = unbounded();
        let snapshot = Arc::new(Mutex::new(PadSnapshot::default()));
        let worker = Worker {
            config: ControllerConfig::default(),
            mapper: Mapper::default(),
            connector,
            device: None,
            next_attempt: Instant::now(),
            sent: PadState::default(),
            snapshot: Arc::clone(&snapshot),
        };
        let thread = std::thread::Builder::new()
            .name("gamepad".into())
            .spawn(move || worker.run(&receiver))
            .expect("failed to spawn the controller thread");
        Self {
            messages,
            snapshot,
            thread: Some(thread),
        }
    }

    pub fn configure(&self, config: &ControllerConfig) {
        let _ = self
            .messages
            .send(Message::Config(Box::new(config.clone())));
    }

    /// The sink to register with the HID thread.
    pub fn sink(&self) -> Box<dyn AnalogSink> {
        Box::new(PadSink(self.messages.clone()))
    }

    pub fn snapshot(&self) -> PadSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        let _ = self.messages.send(Message::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct PadSink(Sender<Message>);

impl AnalogSink for PadSink {
    fn name(&self) -> &str {
        "controller"
    }

    fn on_frame(&mut self, frame: &AnalogFrame) -> bool {
        self.0.send(Message::Frame(frame.clone())).is_ok()
    }

    fn on_stream_end(&mut self) {
        let _ = self.0.send(Message::StreamEnd);
    }
}

struct Worker {
    config: ControllerConfig,
    mapper: Mapper,
    connector: Connector,
    device: Option<Box<dyn PadDevice>>,
    next_attempt: Instant,
    sent: PadState,
    snapshot: Arc<Mutex<PadSnapshot>>,
}

impl Worker {
    fn run(mut self, messages: &Receiver<Message>) {
        loop {
            let idle = self.sent == PadState::default();
            let first = if idle {
                messages.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                messages.recv_timeout(WATCHDOG)
            };
            let mut next = match first {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => {
                    self.release();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // Only the newest frame matters if this thread fell behind.
            let mut frame = None;
            while let Some(message) = next {
                match message {
                    Message::Shutdown => {
                        self.release();
                        return;
                    }
                    Message::Config(config) => {
                        self.config = *config;
                        self.next_attempt = Instant::now();
                        self.sync_device();
                    }
                    Message::Frame(new) => frame = Some(new),
                    Message::StreamEnd => {
                        frame = None;
                        self.release();
                    }
                }
                next = messages.try_recv().ok();
            }
            if let Some(frame) = frame
                && self.config.enabled
            {
                self.sync_device();
                let state = self.mapper.map(&self.config, |hid| {
                    frame.key(hid).map_or(0.0, |key| key.depth)
                });
                self.show(state);
            }
        }
    }

    /// Creates or removes the controller according to the configuration.
    fn sync_device(&mut self) {
        if !self.config.enabled {
            self.release();
            self.device = None;
            self.set_status(PadStatus::Off);
        } else if self.device.is_none() && Instant::now() >= self.next_attempt {
            self.next_attempt = Instant::now() + RETRY;
            match (self.connector)() {
                Ok(device) => {
                    // A new controller starts in the neutral position.
                    self.sent = PadState::default();
                    self.device = Some(device);
                    self.set_status(PadStatus::Connected);
                }
                Err(status) => self.set_status(status),
            }
        }
    }

    fn release(&mut self) {
        self.mapper = Mapper::default();
        self.show(PadState::default());
    }

    fn show(&mut self, state: PadState) {
        if state == self.sent {
            return;
        }
        self.sent = state;
        self.lock().state = state;
        if let Some(device) = &mut self.device
            && let Err(error) = device.update(&state)
        {
            self.device = None;
            self.set_status(PadStatus::Failed(format!("{error:#}")));
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PadSnapshot> {
        self.snapshot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_status(&self, status: PadStatus) {
        self.lock().status = status;
    }
}

#[cfg(windows)]
struct Vigem(vigem_client::Xbox360Wired<vigem_client::Client>);

#[cfg(windows)]
impl PadDevice for Vigem {
    fn update(&mut self, state: &PadState) -> Result<()> {
        use vigem_client::Error;
        /// The driver has no USB request to answer yet, mostly right after plugging in.
        const ERROR_NO_MORE_ITEMS: u32 = 259;
        const PATIENCE: Duration = Duration::from_secs(3);

        let report = vigem_client::XGamepad {
            buttons: vigem_client::XButtons(state.buttons),
            left_trigger: state.left_trigger,
            right_trigger: state.right_trigger,
            thumb_lx: state.left.0,
            thumb_ly: state.left.1,
            thumb_rx: state.right.0,
            thumb_ry: state.right.1,
        };
        let deadline = Instant::now() + PATIENCE;
        loop {
            match self.0.update(&report) {
                Err(Error::TargetNotReady | Error::WinError(ERROR_NO_MORE_ITEMS))
                    if Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return Ok(result?),
            }
        }
    }
}

#[cfg(windows)]
fn connect() -> Result<Box<dyn PadDevice>, PadStatus> {
    use vigem_client::{Client, Error, TargetId, Xbox360Wired};

    let fail = |error: Error| match error {
        Error::BusNotFound => PadStatus::DriverMissing,
        error => PadStatus::Failed(error.to_string()),
    };
    let client = Client::connect().map_err(fail)?;
    let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
    target.plugin().map_err(fail)?;
    target.wait_ready().map_err(fail)?;
    let mut device = Vigem(target);
    // Until the first change, the driver reports the drift of the controller it was modelled on.
    let nudge = PadState {
        left: (1, 0),
        ..PadState::default()
    };
    for state in [nudge, PadState::default()] {
        device
            .update(&state)
            .map_err(|error| PadStatus::Failed(format!("{error:#}")))?;
    }
    Ok(Box::new(device))
}

#[cfg(not(windows))]
fn connect() -> Result<Box<dyn PadDevice>, PadStatus> {
    Err(PadStatus::DriverMissing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analog::KeyDepth;

    const W: u8 = 0x1A;
    const D: u8 = 0x07;
    const SPACE: u8 = 0x2C;

    /// Records what a real controller would have received.
    struct Fake(Sender<Option<PadState>>);

    impl PadDevice for Fake {
        fn update(&mut self, state: &PadState) -> Result<()> {
            self.0.send(Some(*state))?;
            Ok(())
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.0.send(None);
        }
    }

    fn fake() -> (Gamepad, Receiver<Option<PadState>>) {
        let (sender, receiver) = unbounded();
        let pad = Gamepad::with_connector(Box::new(move || Ok(Box::new(Fake(sender.clone())))));
        (pad, receiver)
    }

    fn frame(keys: &[(u8, f32)]) -> AnalogFrame {
        AnalogFrame {
            sequence: 0,
            timestamp: Instant::now(),
            keys: keys
                .iter()
                .map(|&(hid, depth)| KeyDepth { hid, raw: 0, depth })
                .collect(),
        }
    }

    fn enabled() -> ControllerConfig {
        ControllerConfig {
            enabled: true,
            ..Default::default()
        }
    }

    fn map(config: &ControllerConfig, keys: &[(u8, f32)]) -> PadState {
        let frame = frame(keys);
        Mapper::default().map(config, |hid| frame.key(hid).map_or(0.0, |key| key.depth))
    }

    #[test]
    fn labels_match_their_targets() {
        for (i, (target, label)) in PadTarget::ALL.into_iter().enumerate() {
            assert_eq!(target as usize, i);
            assert_eq!(target.label(), label);
        }
    }

    #[test]
    fn stick_follows_depth_within_its_range() {
        let config = enabled();
        assert_eq!(map(&config, &[(W, 0.05)]), PadState::default());
        assert_eq!(map(&config, &[(W, 0.95)]).left, (0, 32767));
        let half = map(&config, &[(W, 0.49)]).left.1;
        assert!((15000..18000).contains(&half), "{half}");
    }

    #[test]
    fn opposite_keys_cancel_and_diagonals_stay_on_the_circle() {
        let config = enabled();
        assert_eq!(map(&config, &[(0x04, 1.0), (D, 1.0)]).left, (0, 0));
        let (x, y) = map(&config, &[(W, 1.0), (D, 1.0)]).left;
        assert_eq!(x, y);
        assert!((23000..23300).contains(&x), "{x}");
    }

    #[test]
    fn buttons_have_hysteresis() {
        let config = ControllerConfig {
            bindings: ControllerConfig::racing(),
            ..enabled()
        };
        let mut mapper = Mapper::default();
        let mut pressed = |depth: f32| {
            mapper
                .map(&config, |hid| if hid == SPACE { depth } else { 0.0 })
                .buttons
                == 0x1000
        };
        assert!(!pressed(0.35));
        assert!(pressed(0.41));
        assert!(pressed(0.35));
        assert!(!pressed(0.3));
    }

    #[test]
    fn controller_is_released_and_unplugged() {
        let timeout = Duration::from_secs(5);
        let (pad, states) = fake();
        let mut sink = pad.sink();
        // Nothing must appear while the mapping is off.
        sink.on_frame(&frame(&[(W, 1.0)]));
        pad.configure(&enabled());
        sink.on_frame(&frame(&[(W, 1.0)]));
        let state = states.recv_timeout(timeout).unwrap().unwrap();
        assert_eq!(state.left, (0, 32767));
        assert_eq!(pad.snapshot().status, PadStatus::Connected);

        sink.on_stream_end();
        assert_eq!(
            states.recv_timeout(timeout).unwrap(),
            Some(PadState::default())
        );
        // A stream that just stops is noticed as well.
        sink.on_frame(&frame(&[(D, 1.0)]));
        assert!(states.recv_timeout(timeout).unwrap().is_some());
        assert_eq!(
            states.recv_timeout(timeout).unwrap(),
            Some(PadState::default())
        );

        pad.configure(&ControllerConfig::default());
        assert_eq!(states.recv_timeout(timeout).unwrap(), None);
    }

    #[test]
    fn full_press_adds_a_second_target() {
        let mut config = enabled();
        config.deep_bindings = [(W, PadTarget::LeftStick)].into();
        let mut mapper = Mapper::default();
        let l3 = PadTarget::LeftStick;
        let mut press = |depth: f32| {
            let state = mapper.map(&config, |hid| if hid == W { depth } else { 0.0 });
            (state.left.1 > 0, l3.is_pressed(state.buttons))
        };
        assert_eq!(press(0.5), (true, false));
        assert_eq!(press(0.9), (true, true));
        // Does not flicker at the threshold.
        assert_eq!(press(0.8), (true, true));
        assert_eq!(press(0.7), (true, false));
        assert_eq!(press(0.8), (true, false));
    }
}
