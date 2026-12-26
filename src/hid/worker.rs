//! The HID thread: owns the device, serializes all traffic and polls the sensors.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use chrono::Local;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, bounded, unbounded};
use hidapi::HidApi;

use super::mock::{MockInput, MockTransport, mock_interface};
use super::real::RealTransport;
use super::scan::{auto_connect_candidate, list_interfaces};
use super::{
    CaptureFilter, Connection, HidCommand, HidEvent, InterfaceInfo, Packet, PacketOrigin, Transport,
};
use crate::analog::calibration::{Calibrator, Spans};
use crate::analog::{AnalogFrame, AnalogHub};
use crate::effects::{EffectRenderer, LightingConfig, PressDetector};
use crate::key_events::{KeyEvent, KeyListener};
use crate::oled::framebuffer::FrameBuffer;
use crate::protocol::actuation::ActuationConfig;
use crate::protocol::analog::parse_firmware;
use crate::protocol::keys::Layout;
use crate::protocol::lighting::Color;
use crate::protocol::{DeviceProfile, HidReport, ReportKind, Support, profile_for};

/// Shortest period of a full sensor sweep. A real Gen 1 board needs about 20 ms for its five
/// request/reply round trips, which limits it to 50 Hz.
const POLL_INTERVAL: Duration = Duration::from_millis(8);
/// How often the idle loop looks for unsolicited input reports.
const IDLE_INTERVAL: Duration = Duration::from_millis(10);
/// Shortest time between color updates, the rate of the vendor software.
const LIGHTING_INTERVAL: Duration = Duration::from_millis(33);
/// Longest wait for a reply. Replies normally arrive within 2 ms.
const REPLY_TIMEOUT: Duration = Duration::from_millis(150);
/// Pause between attempts to find a keyboard.
const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);
/// Consecutive bad sweeps after which polling is given up.
const MAX_POLL_FAILURES: u32 = 10;

/// Handle of the running worker. Dropping it stops the thread.
pub struct HidWorker {
    commands: Sender<HidCommand>,
    events: Receiver<HidEvent>,
    thread: Option<JoinHandle<()>>,
}

impl HidWorker {
    /// Starts the thread. With `start_mocked` it opens the simulated keyboard right away,
    /// otherwise it connects to the first supported device.
    pub fn spawn(mock_input: MockInput, start_mocked: bool) -> Self {
        let (commands, command_rx) = unbounded();
        // Events beyond this backlog are dropped; losing log lines beats growing without bound.
        let (event_tx, events) = bounded(4096);
        let thread = std::thread::Builder::new()
            .name("hid-worker".into())
            .spawn(move || Worker::new(event_tx, mock_input, start_mocked).run(&command_rx))
            .expect("failed to spawn the HID thread");
        Self {
            commands,
            events,
            thread: Some(thread),
        }
    }

    pub fn send(&self, command: HidCommand) {
        let _ = self.commands.send(command);
    }

    /// A sender for other producers, such as the OLED engine.
    pub fn sender(&self) -> Sender<HidCommand> {
        self.commands.clone()
    }

    pub fn events(&self) -> &Receiver<HidEvent> {
        &self.events
    }
}

impl Drop for HidWorker {
    fn drop(&mut self) {
        self.send(HidCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Link {
    transport: Box<dyn Transport>,
    connection: Connection,
    profile: Option<DeviceProfile>,
    calibrator: Option<Calibrator>,
    poll_failures: u32,
    sequence: u64,
    /// Last colors the device received, to skip repeated frames of slow effects.
    shown_lighting: Option<HidReport>,
    /// Keys reported by the last [`HidEvent::CalibrationProgress`].
    measured: usize,
}

struct Worker {
    events: Sender<HidEvent>,
    mock_input: MockInput,
    api: Option<HidApi>,
    interfaces: Vec<InterfaceInfo>,
    link: Option<Link>,
    /// Reconnect to real hardware whenever nothing is connected.
    auto_connect: bool,
    next_scan: Instant,
    last_open_error: Option<String>,
    polling: bool,
    next_poll: Instant,
    hub: AnalogHub,
    capture: CaptureFilter,
    pending_frame: Option<Box<FrameBuffer>>,
    /// Colors the user wants; `None` leaves the keyboard's own lighting alone.
    lighting: Option<Box<LightingConfig>>,
    /// `lighting` has not reached the current device yet.
    lighting_dirty: bool,
    next_lighting: Instant,
    /// Color of all keys while the user looks for broken LEDs.
    led_test: Option<Color>,
    effects: EffectRenderer,
    effects_time: Instant,
    /// Key events from Windows, while an effect on a real keyboard needs them.
    keys: Option<KeyListener>,
    /// The listener could not be started; the sensors are used instead.
    keys_failed: bool,
    detector: PressDetector,
    calibrations: BTreeMap<u16, Spans>,
    /// Display and lighting are dark because nobody is at the computer.
    dark: bool,
    /// Whether the display currently shows our frames.
    oled_active: bool,
}

impl Worker {
    fn new(events: Sender<HidEvent>, mock_input: MockInput, start_mocked: bool) -> Self {
        let mut worker = Self {
            events,
            mock_input,
            api: None,
            interfaces: Vec::new(),
            link: None,
            auto_connect: !start_mocked,
            next_scan: Instant::now(),
            last_open_error: None,
            polling: false,
            next_poll: Instant::now(),
            hub: AnalogHub::default(),
            capture: CaptureFilter::default(),
            pending_frame: None,
            lighting: None,
            lighting_dirty: false,
            next_lighting: Instant::now(),
            led_test: None,
            effects: EffectRenderer::default(),
            effects_time: Instant::now(),
            keys: None,
            keys_failed: false,
            detector: PressDetector::default(),
            calibrations: BTreeMap::new(),
            dark: false,
            oled_active: false,
        };
        if start_mocked {
            worker.scan();
            worker.connect_mock();
        }
        worker
    }

    fn run(mut self, commands: &Receiver<HidCommand>) {
        loop {
            let now = Instant::now();
            let wait = if self.link.is_none() {
                self.next_scan.saturating_duration_since(now)
            } else if self.is_polling() {
                self.next_poll.saturating_duration_since(now)
            } else {
                IDLE_INTERVAL
            };
            let received = if self.is_polling() {
                // `recv_timeout` rounds up to the 15.6 ms system tick on Windows, whereas
                // `sleep` uses a high-resolution timer.
                std::thread::sleep(wait);
                commands.try_recv().map_err(|error| match error {
                    TryRecvError::Empty => RecvTimeoutError::Timeout,
                    TryRecvError::Disconnected => RecvTimeoutError::Disconnected,
                })
            } else {
                commands.recv_timeout(wait)
            };
            match received {
                Ok(HidCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let mut shutdown = false;
            while let Ok(command) = commands.try_recv() {
                if matches!(command, HidCommand::Shutdown) {
                    shutdown = true;
                    break;
                }
                self.handle(command);
            }
            if shutdown {
                break;
            }
            self.step();
        }
        self.release_oled();
        if self.led_test.take().is_some() {
            self.refresh_lighting();
        }
        // Static colors may stay, but an animation would freeze.
        let animated = self.lighting.as_ref().is_some_and(|c| c.is_animated());
        if animated || !self.effects.live.remote.is_empty() {
            self.release_lighting();
        } else if self.lighting_dirty {
            self.show_lighting(true);
        }
        self.hub.end_stream();
    }

    fn step(&mut self) {
        if self.link.is_none() {
            // Nothing to show frames on; keep only fresh ones for the next connection.
            self.pending_frame = None;
            if Instant::now() >= self.next_scan {
                self.next_scan = Instant::now() + RECONNECT_INTERVAL;
                self.scan();
                if self.auto_connect {
                    self.connect_first_supported();
                }
            }
            return;
        }
        if let Some(frame) = self.pending_frame.take() {
            self.show_frame(&frame);
        }
        self.follow_keys();
        let animated = !self.dark && self.lighting.as_ref().is_some_and(|c| c.is_animated());
        if (self.lighting_dirty || animated) && Instant::now() >= self.next_lighting {
            self.next_lighting = Instant::now() + LIGHTING_INTERVAL;
            let requested = std::mem::take(&mut self.lighting_dirty);
            self.show_lighting(requested);
        }
        if self.is_polling() {
            if Instant::now() >= self.next_poll {
                self.next_poll = Instant::now() + POLL_INTERVAL;
                self.poll_sensors();
            }
        } else {
            self.drain_input();
        }
    }

    fn is_polling(&self) -> bool {
        (self.polling || self.effects_need_sensors())
            && self
                .link
                .as_ref()
                .is_some_and(|link| link.calibrator.is_some())
    }

    fn effects_need_key_events(&self) -> bool {
        !self.dark && self.lighting.as_ref().is_some_and(|c| c.needs_key_events())
    }

    /// Sensors are read for effects only if there is no cheaper way.
    fn effects_need_sensors(&self) -> bool {
        !self.dark && self.lighting.as_ref().is_some_and(|c| c.needs_depths())
            || self.effects_need_key_events() && self.keys.is_none()
    }

    /// Starts or stops the key listener and passes its events on.
    fn follow_keys(&mut self) {
        // The simulated keyboard is not known to Windows.
        let is_real = self
            .link
            .as_ref()
            .is_some_and(|link| !link.connection.interface.is_mock);
        if !is_real || !self.effects_need_key_events() {
            if self.keys.take().is_some() {
                self.release_keys();
            }
            return;
        }
        if self.keys.is_none() && !self.keys_failed {
            match KeyListener::spawn() {
                Ok(keys) => {
                    self.keys = Some(keys);
                    // Reveals the layout, which decides about one ambiguous key.
                    if let Err(error) = self.ensure_calibrated() {
                        log::debug!("layout unknown: {error:#}");
                    }
                }
                Err(error) => {
                    log::warn!("{error:#}; using the sensors instead");
                    self.keys_failed = true;
                }
            }
        }
        let events: Vec<_> = self
            .keys
            .iter()
            .flat_map(|keys| keys.events().try_iter())
            .collect();
        if events.is_empty() {
            return;
        }
        let is_ansi = self
            .link
            .as_ref()
            .and_then(|link| link.calibrator.as_ref())
            .is_some_and(|c| c.is_ready() && Layout::detect(|hid| c.has_key(hid)) == Layout::Ansi);
        for mut event in events {
            if is_ansi && event.hid == 0x32 {
                event.hid = 0x31;
            }
            self.key_event(event);
        }
    }

    fn key_event(&mut self, event: KeyEvent) {
        self.effects.key_event(event);
        self.emit(HidEvent::Key(event));
    }

    fn release_keys(&mut self) {
        self.effects.release_keys();
        self.detector = PressDetector::default();
    }

    fn calibrator(&mut self) -> Option<&mut Calibrator> {
        self.link.as_mut()?.calibrator.as_mut()
    }

    /// Hands the stored ranges to the connected keyboard.
    fn apply_calibration(&mut self) {
        let Some(link) = &mut self.link else { return };
        // The simulation shares its PID with a real board but not its sensors.
        if let Some(calibrator) = &mut link.calibrator
            && !link.connection.interface.is_mock
        {
            let spans = self.calibrations.get(&link.connection.interface.pid);
            calibrator.set_spans(spans.cloned().unwrap_or_default());
        }
    }

    fn handle(&mut self, command: HidCommand) {
        match command {
            HidCommand::Rescan => {
                self.scan();
                if self.link.is_none() && self.auto_connect {
                    self.connect_first_supported();
                }
            }
            HidCommand::Connect(interface) => {
                self.auto_connect = false;
                self.disconnect("switching device");
                self.connect_real(&interface);
            }
            HidCommand::ConnectMock => {
                self.auto_connect = false;
                self.disconnect("switching to the simulated keyboard");
                self.connect_mock();
            }
            HidCommand::ConnectAuto => {
                self.disconnect("searching for hardware");
                self.auto_connect = true;
                self.last_open_error = None;
                self.next_scan = Instant::now();
            }
            HidCommand::ShowFrame(_) if self.dark => {}
            HidCommand::ShowFrame(frame) => self.pending_frame = Some(frame),
            HidCommand::SetDark(dark) if dark == self.dark => {}
            HidCommand::SetDark(dark) => {
                self.dark = dark;
                self.lighting_dirty = self.shows_colors();
                if dark {
                    self.release_keys();
                    self.pending_frame = self.oled_active.then(Box::default);
                }
            }
            HidCommand::ReleaseOled => {
                self.pending_frame = None;
                self.release_oled();
            }
            HidCommand::SetAnalogPolling(enabled) => {
                if self.polling && !enabled {
                    self.hub.end_stream();
                }
                self.polling = enabled;
                if let Some(link) = &mut self.link {
                    link.poll_failures = 0;
                }
            }
            HidCommand::Recalibrate => {
                if let Some(calibrator) = self.calibrator() {
                    calibrator.reset();
                }
            }
            HidCommand::SetCalibrations(calibrations) => {
                self.calibrations = calibrations;
                self.apply_calibration();
            }
            HidCommand::StartCalibration => {
                if let Some(link) = &mut self.link
                    && let Some(calibrator) = &mut link.calibrator
                {
                    link.measured = 0;
                    calibrator.start_calibration();
                    self.emit(HidEvent::CalibrationProgress(Vec::new()));
                }
            }
            HidCommand::CancelCalibration => {
                if let Some(calibrator) = self.calibrator() {
                    calibrator.cancel_calibration();
                }
            }
            HidCommand::FinishCalibration => {
                if let Some(link) = &mut self.link
                    && let Some(calibrator) = &mut link.calibrator
                {
                    let spans = calibrator.finish_calibration();
                    let interface = &link.connection.interface;
                    let (pid, is_mock) = (interface.pid, interface.is_mock);
                    if !is_mock {
                        self.calibrations.insert(pid, spans.clone());
                    }
                    self.emit(HidEvent::Calibrated {
                        pid,
                        is_mock,
                        spans,
                    });
                }
            }
            HidCommand::AddSink(sink) => self.hub.add(sink),
            HidCommand::ApplyActuation {
                config,
                allow_experimental,
            } => match self.apply_actuation(&config, allow_experimental) {
                Ok(()) => self.info("Actuation settings sent"),
                Err(error) => self.error(&error),
            },
            HidCommand::SetLighting(config) => {
                if !config.needs_presses() {
                    self.release_keys();
                }
                self.lighting = Some(config);
                self.lighting_dirty = true;
            }
            HidCommand::SetIndicators(indicators) => {
                self.effects.live.indicators = indicators;
                self.lighting_dirty |= self.lighting.is_some();
            }
            HidCommand::SetLevels(levels) => self.effects.live.levels = levels,
            HidCommand::SetRemoteColors(colors) if colors == self.effects.live.remote => {}
            HidCommand::SetRemoteColors(colors) => {
                self.effects.live.remote = colors;
                self.refresh_lighting();
            }
            HidCommand::SetBrokenLeds(broken) => {
                self.effects.live.broken = broken;
                self.lighting_dirty |= self.lighting.is_some();
            }
            HidCommand::TestLeds(color) if color == self.led_test => {}
            HidCommand::TestLeds(color) => {
                self.led_test = color;
                self.refresh_lighting();
            }
            HidCommand::ReleaseLighting => {
                self.lighting = None;
                self.release_keys();
                self.refresh_lighting();
            }
            HidCommand::SendRaw(report) => {
                if let Err(error) = self.transmit(&report, PacketOrigin::User) {
                    self.error(&error);
                }
            }
            HidCommand::GetFeature(report_id) => {
                let result = match &mut self.link {
                    Some(link) => link.transport.get_feature(report_id),
                    None => Err(anyhow!("no device connected")),
                };
                match result {
                    Ok(bytes) => {
                        self.record(false, ReportKind::Feature, PacketOrigin::User, &bytes);
                    }
                    Err(error) => self.error(&error),
                }
            }
            HidCommand::SetCapture(filter) => self.capture = filter,
            HidCommand::Shutdown => {}
        }
    }

    // --- connection management -------------------------------------------------------------

    fn scan(&mut self) {
        let result = match &mut self.api {
            Some(api) => api.refresh_devices(),
            None => HidApi::new().map(|api| self.api = Some(api)),
        };
        if let Err(error) = result {
            self.error(&anyhow!(error).context("device enumeration failed"));
            return;
        }
        let interfaces = self.api.as_ref().map(list_interfaces).unwrap_or_default();
        self.interfaces.clone_from(&interfaces);
        self.emit(HidEvent::Interfaces(interfaces));
    }

    fn connect_first_supported(&mut self) {
        if let Some(interface) = auto_connect_candidate(&self.interfaces).cloned() {
            self.connect_real(&interface);
        }
    }

    fn connect_real(&mut self, interface: &InterfaceInfo) {
        let result = self
            .api
            .as_ref()
            .context("HID subsystem is not available")
            .and_then(|api| RealTransport::open(api, interface));
        match result {
            Ok(transport) => {
                self.last_open_error = None;
                self.establish(Box::new(transport), interface.clone());
            }
            Err(error) => {
                // Automatic retries would otherwise repeat the same message every 2 s.
                let message = format!("{error:#}");
                if self.last_open_error.as_ref() != Some(&message) {
                    self.emit(HidEvent::Error(message.clone()));
                    self.last_open_error = Some(message);
                }
            }
        }
    }

    fn connect_mock(&mut self) {
        let transport = MockTransport::new(self.mock_input.clone());
        self.establish(Box::new(transport), mock_interface());
    }

    fn establish(&mut self, transport: Box<dyn Transport>, interface: InterfaceInfo) {
        let profile = profile_for(interface.pid).filter(|_| interface.is_supported());
        let calibrator = profile
            .as_ref()
            .filter(|profile| profile.capabilities.analog.is_available())
            .map(|profile| {
                Calibrator::new(
                    profile.protocol.actuation_table(),
                    profile.protocol.default_sensor_span(),
                    profile.protocol.absent_key_ceiling(),
                )
            });
        self.link = Some(Link {
            transport,
            connection: Connection {
                interface,
                protocol: profile.as_ref().map(|profile| profile.protocol.name()),
                capabilities: profile.as_ref().map(|profile| profile.capabilities),
                firmware: None,
            },
            profile,
            calibrator,
            poll_failures: 0,
            sequence: 0,
            shown_lighting: None,
            measured: 0,
        });
        self.oled_active = false;
        self.release_keys();
        self.apply_calibration();

        if let Some(query) = self.profile().map(|p| p.protocol.firmware_query()) {
            let firmware = self
                .exchange(&query, PacketOrigin::Control)
                .map(|reply| parse_firmware(&reply));
            match firmware {
                Ok(version) => {
                    if let Some(link) = &mut self.link {
                        link.connection.firmware = version;
                    }
                }
                Err(error) => log::warn!("firmware query failed: {error:#}"),
            }
        }
        // The query may have revealed that the device is gone.
        if let Some(link) = &self.link {
            self.emit(HidEvent::Connected(link.connection.clone()));
        }
        self.lighting_dirty = self.shows_colors();
    }

    fn disconnect(&mut self, reason: &str) {
        self.release_oled();
        if self.link.take().is_some() {
            self.hub.end_stream();
            self.emit(HidEvent::Disconnected {
                reason: reason.to_owned(),
            });
        }
    }

    // --- features ----------------------------------------------------------------------------

    fn profile(&self) -> Option<&DeviceProfile> {
        self.link.as_ref()?.profile.as_ref()
    }

    fn show_frame(&mut self, frame: &FrameBuffer) {
        let Some(profile) = self
            .profile()
            .filter(|p| p.capabilities.oled.is_available())
        else {
            return;
        };
        for report in profile.protocol.encode_oled(frame) {
            if let Err(error) = self.transmit(&report, PacketOrigin::Oled) {
                self.lost(&error);
                return;
            }
        }
        self.oled_active = true;
    }

    /// Whether the keyboard shows our colors instead of its own lighting.
    fn shows_colors(&self) -> bool {
        self.lighting.is_some() || !self.effects.live.remote.is_empty() || self.led_test.is_some()
    }

    /// Shows our colors again, or the keyboard's own lighting if there are none any more.
    fn refresh_lighting(&mut self) {
        if self.shows_colors() {
            self.lighting_dirty = true;
        } else {
            self.release_lighting();
        }
    }

    /// Returns to the keyboard's own lighting.
    fn release_lighting(&mut self) {
        self.lighting_dirty = false;
        if let Some(link) = &mut self.link {
            link.shown_lighting = None;
        }
        if let Some(commands) = self.profile().and_then(|p| p.protocol.lighting())
            && let Err(error) = self.transmit(&commands.encode_release(), PacketOrigin::Control)
        {
            self.lost(&error);
        }
    }

    /// Sends the current colors. Animation frames are skipped while the picture stays the same.
    fn show_lighting(&mut self, requested: bool) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.effects_time).as_secs_f32();
        self.effects_time = now;
        let Some(commands) = self.profile().and_then(|p| p.protocol.lighting()) else {
            return;
        };
        // Without own lighting, the keys no program has set are dark.
        let dark_board = LightingConfig {
            base: Color::default(),
            ..Default::default()
        };
        let config = self.lighting.as_deref().unwrap_or(&dark_board);
        self.effects.advance(config, elapsed);
        let report = if self.dark {
            commands.encode(|_| Color::default())
        } else if let Some(color) = self.led_test {
            commands.encode(|_| color)
        } else {
            commands.encode(|hid| self.effects.color(config, hid))
        };
        let shown = self.link.as_ref().and_then(|l| l.shown_lighting.as_ref());
        if !requested && shown == Some(&report) {
            return;
        }
        let origin = if requested {
            PacketOrigin::Control
        } else {
            PacketOrigin::Effects
        };
        match self.transmit(&report, origin) {
            Ok(()) => {
                if let Some(link) = &mut self.link {
                    link.shown_lighting = Some(report);
                }
            }
            Err(error) => self.lost(&error),
        }
    }

    fn release_oled(&mut self) {
        self.oled_active = false;
        if let Some(report) = self.profile().and_then(|p| p.protocol.release_oled())
            && let Err(error) = self.transmit(&report, PacketOrigin::Oled)
        {
            log::warn!("releasing the display failed: {error:#}");
        }
    }

    fn apply_actuation(
        &mut self,
        config: &ActuationConfig,
        allow_experimental: bool,
    ) -> Result<()> {
        let profile = self
            .profile()
            .context("the connected device has no known actuation command")?;
        let experimental = profile.capabilities.actuation == Support::Experimental
            || (config.global.rapid_trigger || config.per_key.values().any(|k| k.rapid_trigger))
                && profile.capabilities.rapid_trigger == Support::Experimental;
        // The simulated keyboard has nothing to damage.
        let is_mock = self
            .link
            .as_ref()
            .is_some_and(|link| link.connection.interface.is_mock);
        anyhow::ensure!(
            !experimental || allow_experimental || is_mock,
            "this command is unverified on {}; allow experimental writes first",
            profile.name
        );
        let (protocol, reads_sensors) = (
            Arc::clone(&profile.protocol),
            profile.capabilities.analog.is_available(),
        );
        if reads_sensors {
            // The sensors reveal which layout-specific keys exist.
            self.ensure_calibrated()?;
        }
        let calibrator = self.link.as_ref().and_then(|link| link.calibrator.as_ref());
        let reports =
            protocol.encode_actuation(config, &|hid| calibrator.is_some_and(|c| c.has_key(hid)))?;
        for report in reports {
            self.transmit(&report, PacketOrigin::Control)?;
            // The vendor software spaces consecutive feature reports by about 15 ms.
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    }

    /// Samples the sensors until the rest position is known, even while polling is off.
    fn ensure_calibrated(&mut self) -> Result<()> {
        loop {
            let link = self.link.as_ref().context("no device connected")?;
            let calibrator = link
                .calibrator
                .as_ref()
                .context("cannot detect the keyboard layout: sensors do not answer")?;
            if calibrator.is_ready() {
                return Ok(());
            }
            // Repeated failures remove the calibrator, which ends the loop.
            self.poll_sensors();
        }
    }

    fn poll_sensors(&mut self) {
        let Some(protocol) = self.profile().map(|profile| Arc::clone(&profile.protocol)) else {
            return;
        };
        let mut samples = Vec::with_capacity(70);
        for (group, request) in protocol.sensor_requests().iter().enumerate() {
            let reply = match self.exchange(request, PacketOrigin::Analog) {
                Ok(reply) => reply,
                Err(error) => {
                    self.poll_failed(&error);
                    return;
                }
            };
            match protocol.decode_sensors(group, &reply) {
                Ok(group_samples) => samples.extend(group_samples),
                Err(error) => {
                    self.poll_failed(&error.into());
                    return;
                }
            }
        }
        let Some(link) = &mut self.link else { return };
        link.poll_failures = 0;
        if let Some(keys) = link.calibrator.as_mut().and_then(|c| c.update(&samples)) {
            link.sequence += 1;
            let sequence = link.sequence;
            self.effects.set_depths(&keys);
            if self.effects_need_key_events() && self.keys.is_none() {
                for event in self.detector.update(&keys) {
                    self.key_event(event);
                }
            }
            if self.polling {
                self.hub.publish(&AnalogFrame {
                    sequence,
                    timestamp: Instant::now(),
                    keys,
                });
            }
        }
        let measured = self
            .link
            .as_ref()
            .and_then(|link| link.calibrator.as_ref())
            .filter(|calibrator| calibrator.is_calibrating())
            .map(Calibrator::measured);
        if let Some(measured) = measured
            && let Some(link) = &mut self.link
            && measured.len() != link.measured
        {
            link.measured = measured.len();
            self.emit(HidEvent::CalibrationProgress(
                measured.into_keys().collect(),
            ));
        }
    }

    fn poll_failed(&mut self, error: &anyhow::Error) {
        let Some(link) = &mut self.link else { return };
        link.poll_failures += 1;
        log::debug!("sensor poll failed: {error:#}");
        if link.poll_failures >= MAX_POLL_FAILURES {
            // Dropping the calibrator stops polling until the next connection.
            link.calibrator = None;
            self.hub.end_stream();
            self.emit(HidEvent::Error(format!(
                "Analog read-out stopped: {error:#}. Use the raw console to inspect the replies."
            )));
        }
    }

    // --- raw I/O -----------------------------------------------------------------------------

    /// Sends a report and records it.
    fn transmit(&mut self, report: &HidReport, origin: PacketOrigin) -> Result<()> {
        let link = self.link.as_mut().context("no device connected")?;
        link.transport.send(report)?;
        self.record(true, report.kind, origin, &report.bytes);
        Ok(())
    }

    /// Sends a request and waits for the next input report.
    ///
    /// Gen 1 replies carry no command echo, so stale reports are discarded first.
    fn exchange(&mut self, request: &HidReport, origin: PacketOrigin) -> Result<Vec<u8>> {
        self.drain_input();
        if let Err(error) = self.transmit(request, origin) {
            self.lost(&error);
            return Err(error);
        }
        let link = self.link.as_mut().context("no device connected")?;
        let mut buffer = [0u8; 1024];
        let length = link.transport.read_input(&mut buffer, REPLY_TIMEOUT)?;
        anyhow::ensure!(length > 0, "the device did not answer");
        let reply = buffer[..length].to_vec();
        self.record(false, ReportKind::Input, origin, &reply);
        Ok(reply)
    }

    /// Records all input reports that are already waiting.
    fn drain_input(&mut self) {
        let mut buffer = [0u8; 1024];
        // Bounded, so that a chatty collection cannot starve the command queue.
        for _ in 0..64 {
            let Some(link) = &mut self.link else { return };
            match link.transport.read_input(&mut buffer, Duration::ZERO) {
                Ok(0) => return,
                Ok(length) => self.record(
                    false,
                    ReportKind::Input,
                    PacketOrigin::Unsolicited,
                    &buffer[..length],
                ),
                Err(error) => {
                    self.lost(&error);
                    return;
                }
            }
        }
    }

    /// Handles an I/O error that means the device is gone.
    fn lost(&mut self, error: &anyhow::Error) {
        if self.link.take().is_some() {
            self.hub.end_stream();
            self.auto_connect = true;
            self.next_scan = Instant::now() + RECONNECT_INTERVAL;
            self.emit(HidEvent::Disconnected {
                reason: format!("{error:#}"),
            });
        }
    }

    fn record(&self, outgoing: bool, kind: ReportKind, origin: PacketOrigin, bytes: &[u8]) {
        let wanted = match origin {
            PacketOrigin::Oled => self.capture.oled,
            PacketOrigin::Analog => self.capture.analog,
            PacketOrigin::Effects => self.capture.effects,
            PacketOrigin::User | PacketOrigin::Control | PacketOrigin::Unsolicited => true,
        };
        if wanted {
            self.emit(HidEvent::Packet(Packet {
                time: Local::now(),
                outgoing,
                kind,
                origin,
                bytes: bytes.to_vec(),
            }));
        }
    }

    fn info(&self, message: &str) {
        self.emit(HidEvent::Info(message.to_owned()));
    }

    fn error(&self, error: &anyhow::Error) {
        self.emit(HidEvent::Error(format!("{error:#}")));
    }

    fn emit(&self, event: HidEvent) {
        let _ = self.events.try_send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analog::ChannelSink;
    use crate::hid::mock::MockMode;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn wait_for<T>(worker: &HidWorker, mut pick: impl FnMut(HidEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let event = worker
                .events()
                .recv_deadline(deadline)
                .expect("event did not arrive");
            if let Some(value) = pick(event) {
                return value;
            }
        }
    }

    fn mocked() -> (HidWorker, MockInput) {
        let input = MockInput::default();
        input.set_mode(MockMode::Manual);
        (HidWorker::spawn(input.clone(), true), input)
    }

    #[test]
    fn mock_reports_its_firmware() {
        let (worker, _input) = mocked();
        let connection = wait_for(&worker, |event| match event {
            HidEvent::Connected(connection) => Some(connection),
            _ => None,
        });
        assert_eq!(connection.firmware.as_deref(), Some("4.9.1"));
        assert!(connection.interface.is_mock);
    }

    #[test]
    fn key_depth_travels_from_mock_to_sink() {
        let (worker, input) = mocked();
        let (sink, frames) = ChannelSink::new("test", 1024);
        worker.send(HidCommand::AddSink(Box::new(sink)));
        worker.send(HidCommand::SetAnalogPolling(true));

        let at_rest = frames.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(at_rest.keys.len(), 61);
        assert!(at_rest.keys.iter().all(|key| key.depth == 0.0));

        input.set_depth(0x1A, 0.5);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let frame = frames.recv_deadline(deadline).expect("press not seen");
            let depth = frame.key(0x1A).unwrap().depth;
            if depth > 0.0 {
                assert!((depth - 0.5).abs() < 0.05, "{depth}");
                assert_eq!(frame.key(0x04).unwrap().depth, 0.0);
                break;
            }
        }
    }

    #[test]
    fn oled_frames_are_captured_only_on_request() {
        let (worker, _input) = mocked();
        let mut frame = FrameBuffer::new();
        frame.set(0, 0, true);
        worker.send(HidCommand::SetCapture(CaptureFilter {
            oled: true,
            ..Default::default()
        }));
        worker.send(HidCommand::ShowFrame(Box::new(frame)));
        let packet = wait_for(&worker, |event| match event {
            HidEvent::Packet(packet) if packet.origin == PacketOrigin::Oled => Some(packet),
            _ => None,
        });
        assert_eq!(packet.bytes[..3], [0x00, 0x61, 0x80]);
    }

    #[test]
    fn raw_console_round_trip() {
        let (worker, _input) = mocked();
        worker.send(HidCommand::SendRaw(HidReport::output(&[0x90])));
        let reply = wait_for(&worker, |event| match event {
            HidEvent::Packet(packet) if packet.origin == PacketOrigin::Unsolicited => {
                Some(packet.bytes)
            }
            _ => None,
        });
        assert!(reply.starts_with(b"4.9.1"));
    }

    #[test]
    fn lighting_is_sent_released_and_restored_after_reconnect() {
        let (worker, _input) = mocked();
        let next_control = |command: u8| {
            wait_for(&worker, |event| match event {
                HidEvent::Packet(packet) if packet.outgoing && packet.bytes[1] != 0x90 => {
                    assert_eq!(packet.bytes[1], command);
                    Some(())
                }
                _ => None,
            });
        };
        worker.send(HidCommand::SetLighting(Box::default()));
        next_control(0x3A);
        worker.send(HidCommand::ConnectMock);
        next_control(0x3A);
        worker.send(HidCommand::ReleaseLighting);
        next_control(0x3B);
        // Released colors must not come back.
        worker.send(HidCommand::ConnectMock);
        worker.send(HidCommand::SetLighting(Box::default()));
        next_control(0x3A);
        assert!(
            worker
                .events()
                .try_iter()
                .all(|event| { !matches!(event, HidEvent::Packet(packet) if packet.outgoing) })
        );
    }

    #[test]
    fn effects_animate_and_react_to_keys() {
        use crate::effects::{Effect, PressEffect};

        let (worker, input) = mocked();
        worker.send(HidCommand::SetCapture(CaptureFilter {
            effects: true,
            ..Default::default()
        }));
        let next_frame = || {
            wait_for(&worker, |event| match event {
                HidEvent::Packet(packet) if packet.origin == PacketOrigin::Effects => {
                    Some(packet.bytes)
                }
                _ => None,
            })
        };
        let mut config = LightingConfig::default();
        config.effect.kind = Effect::RainbowWave;
        worker.send(HidCommand::SetLighting(Box::new(config.clone())));
        assert_ne!(next_frame(), next_frame());

        // A static picture only changes when a key is pressed, without anybody polling.
        config.effect.kind = Effect::Static;
        config.base = Color::new(1, 1, 1);
        config.press.kind = PressEffect::Depth;
        worker.send(HidCommand::SetLighting(Box::new(config)));
        std::thread::sleep(Duration::from_millis(500));
        worker.events().try_iter().for_each(drop);
        std::thread::sleep(Duration::from_millis(200));
        assert!(worker.events().is_empty());
        input.set_depth(0x1A, 1.0);
        let frame = next_frame();
        let position = 3 + 4 * (0x1A - 0x04);
        assert_eq!(frame[position], 0x1A);
        assert!(frame[position + 1] > 1);
    }

    #[test]
    fn simulated_presses_become_key_events() {
        use crate::effects::PressEffect;

        let (worker, input) = mocked();
        let mut config = LightingConfig::default();
        config.press.kind = PressEffect::Ripple;
        worker.send(HidCommand::SetLighting(Box::new(config)));
        // The first frame means that the rest position is known.
        let (sink, frames) = ChannelSink::new("test", 1024);
        worker.send(HidCommand::AddSink(Box::new(sink)));
        worker.send(HidCommand::SetAnalogPolling(true));
        frames.recv_timeout(TIMEOUT).unwrap();
        let next_key = || {
            wait_for(&worker, |event| match event {
                HidEvent::Key(event) => Some(event),
                _ => None,
            })
        };
        for (depth, pressed) in [(1.0, true), (0.0, false)] {
            input.set_depth(0x1A, depth);
            assert_eq!(next_key(), KeyEvent { hid: 0x1A, pressed });
        }
    }

    #[test]
    fn other_programs_can_color_keys_without_own_lighting() {
        let (worker, _input) = mocked();
        let next = || {
            wait_for(&worker, |event| match event {
                HidEvent::Packet(packet) if packet.outgoing && packet.bytes[1] != 0x90 => {
                    Some(packet.bytes)
                }
                _ => None,
            })
        };
        // The first key of the frame is A.
        let red = [(0x04, Color::new(255, 0, 0))].into();
        worker.send(HidCommand::SetRemoteColors(red));
        let frame = next();
        assert_eq!(frame[1], 0x3A);
        assert_eq!(frame[3..11], [0x04, 255, 0, 0, 0x05, 0, 0, 0]);
        worker.send(HidCommand::SetRemoteColors(Default::default()));
        assert_eq!(next()[1], 0x3B);
    }

    #[test]
    fn led_test_covers_the_lighting_and_ends() {
        let (worker, _input) = mocked();
        let next = || {
            wait_for(&worker, |event| match event {
                HidEvent::Packet(packet) if packet.outgoing && packet.bytes[1] != 0x90 => {
                    Some(packet.bytes)
                }
                _ => None,
            })
        };
        let green = Color::new(0, 255, 0);
        worker.send(HidCommand::TestLeds(Some(green)));
        assert_eq!(next()[3..7], [0x04, 0, 255, 0]);
        // Without own lighting, that of the keyboard comes back.
        worker.send(HidCommand::TestLeds(None));
        assert_eq!(next()[1], 0x3B);

        worker.send(HidCommand::SetLighting(Box::default()));
        assert_eq!(next()[4..7], [255, 255, 255]);
        worker.send(HidCommand::TestLeds(Some(green)));
        assert_eq!(next()[4..7], [0, 255, 0]);
        worker.send(HidCommand::TestLeds(None));
        assert_eq!(next()[4..7], [255, 255, 255]);
    }

    #[test]
    fn dark_mode_blanks_lighting_and_restores_it() {
        let (worker, _input) = mocked();
        let next_color = || {
            wait_for(&worker, |event| match event {
                HidEvent::Packet(packet) if packet.bytes[1] == 0x3A => Some(packet.bytes[4]),
                _ => None,
            })
        };
        worker.send(HidCommand::SetLighting(Box::default()));
        assert_eq!(next_color(), 255);
        worker.send(HidCommand::SetDark(true));
        assert_eq!(next_color(), 0);
        worker.send(HidCommand::SetDark(false));
        assert_eq!(next_color(), 255);
    }

    #[test]
    fn guided_calibration_reports_progress_and_result() {
        let (worker, input) = mocked();
        let (sink, frames) = ChannelSink::new("test", 1024);
        worker.send(HidCommand::AddSink(Box::new(sink)));
        worker.send(HidCommand::SetAnalogPolling(true));
        frames.recv_timeout(TIMEOUT).unwrap();
        worker.send(HidCommand::StartCalibration);
        input.set_depth(0x1A, 1.0);
        wait_for(&worker, |event| match event {
            HidEvent::CalibrationProgress(keys) => (keys == [0x1A]).then_some(()),
            _ => None,
        });
        worker.send(HidCommand::FinishCalibration);
        let spans = wait_for(&worker, |event| match event {
            HidEvent::Calibrated { spans, is_mock, .. } => {
                assert!(is_mock);
                Some(spans)
            }
            _ => None,
        });
        assert!((2850..2950).contains(&spans[&0x1A]), "{spans:?}");
    }

    #[test]
    fn rapid_trigger_on_gen1_is_reported_as_error() {
        let (worker, _input) = mocked();
        let mut config = ActuationConfig::default();
        config.global.rapid_trigger = true;
        worker.send(HidCommand::ApplyActuation {
            config,
            allow_experimental: true,
        });
        let message = wait_for(&worker, |event| match event {
            HidEvent::Error(message) => Some(message),
            _ => None,
        });
        assert!(message.contains("rapid-trigger"), "{message}");
    }
}
