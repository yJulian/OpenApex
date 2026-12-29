//! Application state, event pump, header and navigation.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use gpui::{
    Context, Entity, SharedString, Subscription, UniformListScrollHandle, Window, WindowAppearance,
    div, prelude::*, px,
};

use super::actuation_tab::TypingState;
use super::components::tooltip;
use super::controller_tab::ControllerState;
use super::keyboard::KeyLabels;
use super::lighting_tab::LightingState;
use super::profiles_tab::ProfileState;
use super::text_field::{TextField, TextFieldEvent};
use super::titlebar::ICON_FONT;
use super::{LaunchOptions, theme};
use crate::analog::{AnalogFrame, ChannelSink};
use crate::audio::{self, AudioCapture};
use crate::effects::{BrokenLeds, Effect, EffectRenderer, Indicator, LightingConfig, Live};
use crate::gamepad::{ControllerConfig, Gamepad};
use crate::hid::mock::MockInput;
use crate::hid::worker::HidWorker;
use crate::hid::{CaptureFilter, Connection, HidCommand, HidEvent, InterfaceInfo, Packet};
use crate::hotkeys::{Hotkey, Hotkeys};
use crate::oled::convert::ConvertOptions;
use crate::oled::engine::{GifInfo, OledCommand, OledEngine, OledEvent, OledSource};
use crate::oled::framebuffer::FrameBuffer;
use crate::oled::wear::{Panel, WearSummary};
use crate::profile::ThemeMode;
use crate::protocol::ReportKind;
use crate::protocol::actuation::ActuationConfig;
use crate::protocol::keys::Layout;
use crate::remote::{self, RemoteServer};
use crate::system::{self, InstalledLayout};
use crate::update::{self, Update};

/// Packets kept in the console.
const MAX_PACKETS: usize = 2000;
/// Frame time of the lighting preview.
const PREVIEW_INTERVAL: Duration = Duration::from_millis(33);
/// How often slowly changing things of the system are checked.
const SYSTEM_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Lighting,
    Actuation,
    Analog,
    Controller,
    Oled,
    Profiles,
    Settings,
    Devices,
    Console,
}

impl Tab {
    /// Label and glyph of the Windows icon font. The last [`Self::DEVELOPER`] entries are hidden
    /// by default.
    pub(super) const ALL: [(Self, &'static str, &'static str); 9] = [
        (Self::Lighting, "Lighting", "\u{EA80}"),
        (Self::Actuation, "Actuation", "\u{E9E9}"),
        (Self::Analog, "Analog", "\u{E9D9}"),
        (Self::Controller, "Controller", "\u{E7FC}"),
        (Self::Oled, "Display", "\u{E7F4}"),
        (Self::Profiles, "Profiles", "\u{E8F1}"),
        (Self::Settings, "Settings", "\u{E713}"),
        (Self::Devices, "Devices", "\u{E772}"),
        (Self::Console, "HID console", "\u{E756}"),
    ];
    const DEVELOPER: usize = 2;
}

/// How often the microphone is checked while its indicator is used.
const MICROPHONE_INTERVAL: Duration = Duration::from_millis(500);

/// Progress of the search for a new version.
#[derive(Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    Done(Result<Update, String>),
}

const OWN_PROGRAM: &str = "openapex.exe";

/// Most likely layout for the language of a Windows keyboard layout.
fn guess_layout(labels: u32) -> Layout {
    match labels >> 16 {
        // US, Chinese, Korean, Thai
        0x0409 | 0x0404 | 0x0804 | 0x0412 | 0x041E => Layout::Ansi,
        0x0411 => Layout::Jis,
        _ => Layout::Iso,
    }
}

/// Severity of the status line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Info,
    Error,
}

/// UI-side copy of the OLED settings. The engine is told about every change.
pub struct OledState {
    pub source: OledSource,
    pub clock_seconds: bool,
    pub convert: ConvertOptions,
    pub playing: bool,
    pub looping: bool,
    pub speed: f32,
    pub fps_cap: Option<u32>,
    pub streaming: bool,
    /// GIF that is being decoded.
    pub loading: Option<PathBuf>,
    pub gif: Option<GifInfo>,
    /// Kept if a profile's GIF is missing, so that saving does not lose the reference.
    pub gif_path: Option<PathBuf>,
    pub position: usize,
    pub frame: FrameBuffer,
    pub wear: Arc<WearSummary>,
}

/// State of the raw console.
pub struct ConsoleState {
    pub packets: VecDeque<Packet>,
    pub scroll: UniformListScrollHandle,
    pub capture: CaptureFilter,
    pub paused: bool,
    pub kind: ReportKind,
    pub armed: bool,
}

/// Root view and owner of the background threads.
pub struct RootView {
    // Declared before `hid` so that the engine stops first.
    pub(super) engine: Option<OledEngine>,
    pub(super) hid: Option<HidWorker>,
    pub(super) mock_input: MockInput,
    analog_frames: Receiver<AnalogFrame>,

    pub(super) tab: Tab,
    pub(super) interfaces: Vec<InterfaceInfo>,
    pub(super) connection: Option<Connection>,
    pub(super) labels: KeyLabels,
    pub(super) installed_layouts: Vec<InstalledLayout>,
    pub(super) autostart: bool,
    pub(super) show_all_interfaces: bool,
    next_system_check: Instant,
    /// Lighting and display were turned dark because the user is away.
    dark: bool,
    pub(super) analog: Option<AnalogFrame>,
    /// Keys measured so far while a guided calibration runs.
    pub(super) calibrated_keys: Option<BTreeSet<u8>>,
    polling: bool,
    pub(super) mock_key: u8,

    pub(super) oled: OledState,
    pub(super) oled_text: Entity<TextField>,

    pub(super) actuation: ActuationConfig,
    pub(super) selected_keys: BTreeSet<u8>,
    /// Settings that were sent, or that a profile wants to be sent. Repeated on every connect.
    pub(super) applied_actuation: Option<ActuationConfig>,
    pub(super) typing: TypingState,

    pub(super) lighting: LightingState,
    pub(super) controller: ControllerState,
    pub(super) profiles: ProfileState,
    /// Runs while the music effect is shown.
    audio: Option<AudioCapture>,
    remote: Option<RemoteServer>,
    hotkeys: Option<Hotkeys>,
    /// Indicators that are on, as the HID thread knows them.
    indicators: BTreeSet<Indicator>,
    microphone_muted: bool,
    next_microphone_check: Instant,
    /// Result of the last search for a new version.
    pub(super) update: UpdateState,

    pub(super) console: ConsoleState,
    pub(super) console_input: Entity<TextField>,

    status: Option<(Level, SharedString)>,
    _subscriptions: [Subscription; 4],
}

impl RootView {
    pub fn new(options: &LaunchOptions, cx: &mut Context<Self>) -> Self {
        let mock_input = MockInput::default();
        let hid = HidWorker::spawn(mock_input.clone(), options.mock);
        // The UI is just one consumer of the analog stream; see `analog::AnalogSink`.
        let (sink, analog_frames) = ChannelSink::new("ui", 32);
        hid.send(HidCommand::AddSink(Box::new(sink)));
        let gamepad = Gamepad::spawn();
        hid.send(HidCommand::AddSink(gamepad.sink()));
        let engine = OledEngine::spawn(hid.sender());

        let oled_text = cx.new(|cx| TextField::new("OpenApex", "Text to display", false, cx));
        let lighting = LightingConfig::default();
        let hex = cx.new(|cx| TextField::new(&lighting.base.to_hex(), "RRGGBB", true, cx));
        let console_input = cx
            .new(|cx| TextField::new("00 90", "Hex bytes, starting with the report ID", true, cx));
        let subscriptions = [
            // Also covers quitting without the tray menu.
            cx.on_app_quit(|this, cx| {
                this.save_session(cx);
                async {}
            }),
            cx.subscribe(&oled_text, |this, field, event, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    let text = field.read(cx).text().to_owned();
                    this.send_oled(OledCommand::SetText(text));
                }
            }),
            cx.subscribe(&hex, |this, _, event, cx| {
                if matches!(event, TextFieldEvent::Changed) {
                    this.hex_changed(cx);
                }
            }),
            cx.subscribe(&console_input, |this, _, event, cx| {
                if matches!(event, TextFieldEvent::Submitted) {
                    this.send_console_input(cx);
                }
            }),
        ];

        let mut this = Self {
            engine: Some(engine),
            hid: Some(hid),
            mock_input,
            analog_frames,
            tab: Tab::default(),
            interfaces: Vec::new(),
            connection: None,
            labels: KeyLabels::load(system::active_layout()),
            installed_layouts: system::installed_layouts(),
            autostart: system::autostart(),
            show_all_interfaces: false,
            next_system_check: Instant::now(),
            dark: false,
            calibrated_keys: None,
            analog: None,
            polling: false,
            mock_key: 0x1A,
            oled: OledState {
                source: OledSource::default(),
                clock_seconds: true,
                convert: ConvertOptions::default(),
                playing: true,
                looping: true,
                speed: 1.0,
                fps_cap: Some(30),
                streaming: true,
                loading: None,
                gif: None,
                gif_path: None,
                position: 0,
                frame: FrameBuffer::new(),
                wear: Arc::default(),
            },
            oled_text,
            actuation: ActuationConfig::default(),
            selected_keys: BTreeSet::new(),
            applied_actuation: None,
            typing: TypingState::default(),
            lighting: LightingState {
                hsv: lighting.base.to_hsv(),
                config: lighting,
                active: false,
                selected: BTreeSet::new(),
                editing_press: false,
                hex,
                preview: EffectRenderer::default(),
                preview_time: Instant::now(),
                preview_still: false,
                broken: BrokenLeds::new(),
                test: None,
            },
            controller: ControllerState {
                gamepad: Some(gamepad),
                config: ControllerConfig::default(),
                selected: BTreeSet::new(),
                editing_deep: false,
            },
            profiles: ProfileState::new(options),
            audio: None,
            remote: None,
            hotkeys: None,
            indicators: BTreeSet::new(),
            microphone_muted: false,
            next_microphone_check: Instant::now(),
            update: UpdateState::default(),
            console: ConsoleState {
                packets: VecDeque::new(),
                scroll: UniformListScrollHandle::new(),
                capture: CaptureFilter::default(),
                paused: false,
                kind: ReportKind::Output,
                armed: false,
            },
            console_input,
            status: None,
            _subscriptions: subscriptions,
        };
        this.restore_settings(options.profile.clone(), cx);
        this.send_oled(OledCommand::SetProtection(
            this.profiles.settings.oled_protection,
        ));
        this.refresh_labels();
        this.send_calibrations();
        this.sync_services();
        if this.profiles.settings.check_updates {
            this.check_for_updates(cx);
        }
        if let Some(path) = options.gif.clone() {
            this.oled.loading = Some(path.clone());
            this.send_oled(OledCommand::LoadGif { path, show: true });
        }
        this
    }

    pub fn closes_to_tray(&self) -> bool {
        self.profiles.settings.close_to_tray
    }

    /// Saves the settings and stops the background threads. Called before the application quits.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.save_session(cx);
        self.remote = None;
        self.hotkeys = None;
        self.audio = None;
        self.engine = None;
        self.hid = None;
        self.controller.gamepad = None;
    }

    pub(super) fn send_hid(&self, command: HidCommand) {
        if let Some(hid) = &self.hid {
            hid.send(command);
        }
    }

    pub(super) fn send_oled(&self, command: OledCommand) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    pub(super) fn is_mocked(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.interface.is_mock)
    }

    pub(super) fn show_error(&mut self, message: impl Into<SharedString>) {
        self.status = Some((Level::Error, message.into()));
    }

    pub(super) fn show_info(&mut self, message: impl Into<SharedString>) {
        self.status = Some((Level::Info, message.into()));
    }

    /// Moves everything the background threads produced into the view state.
    ///
    /// `window_open` is false for a minimized window, too.
    pub fn pump(&mut self, window_open: bool, cx: &mut Context<Self>) {
        // Sensor polling costs USB bandwidth; only do it while somebody is looking.
        let polling = window_open
            && match self.tab {
                Tab::Analog | Tab::Actuation | Tab::Controller => true,
                Tab::Lighting => self.lighting.active && self.lighting.config.needs_depths(),
                _ => false,
            };
        let polling = polling
            || self.controller.config.enabled
            || self.calibrated_keys.is_some()
            // Goes on while the user types in another program.
            || self.typing.running
            // One frame is enough to recognize the layout.
            || window_open && self.analog.is_none();
        if polling != self.polling {
            self.polling = polling;
            self.send_hid(HidCommand::SetAnalogPolling(polling));
        }

        // The color of the test must not stay on when nobody sees how to end it.
        if self.lighting.test.is_some() && !(window_open && self.tab == Tab::Settings) {
            self.set_led_test(None, cx);
        }

        self.autosave(cx);
        let mut changed = self.check_system(window_open, cx);
        let hid_events: Vec<_> = self
            .hid
            .iter()
            .flat_map(|hid| hid.events().try_iter())
            .collect();
        for event in hid_events {
            changed |= self.tab == Tab::Lighting || !matches!(event, HidEvent::Key(_));
            self.handle_hid_event(event, cx);
        }
        let oled_events: Vec<_> = self
            .engine
            .iter()
            .flat_map(|engine| engine.events().try_iter())
            .collect();
        for event in oled_events {
            // The preview is only visible on one tab.
            changed |=
                self.tab == Tab::Oled || !matches!(event, OledEvent::Frame(_) | OledEvent::Wear(_));
            self.handle_oled_event(event);
        }
        // A connection in between would mix up two keyboards.
        let mut last_frame = None;
        for frame in self.analog_frames.try_iter() {
            if self.typing.running {
                self.typing.recorder.record(&frame);
            }
            last_frame = Some(frame);
        }
        if let Some(frame) = last_frame
            && self.connection.is_some()
        {
            changed |= !matches!(self.tab, Tab::Oled | Tab::Profiles | Tab::Settings);
            self.lighting.preview.set_depths(&frame.keys);
            self.analog = Some(frame);
            self.remember_layout(cx);
        }
        self.follow_live_input();
        for hotkey in self.pressed_hotkeys() {
            self.cycle_profile(hotkey, cx);
        }
        if window_open && self.tab == Tab::Lighting {
            let live = self.live();
            if live != self.lighting.preview.live {
                self.lighting.preview.live = live;
                changed = true;
            }
        }
        changed |= window_open && self.animate_preview();
        if changed && window_open {
            cx.notify();
        }
    }

    /// Starts or stops what the settings ask for.
    pub(super) fn sync_services(&mut self) {
        let settings = &self.profiles.settings;
        let (remote, hotkeys) = (settings.remote_control, settings.hotkeys);
        if !remote {
            self.remote = None;
        } else if self.remote.is_none()
            && let (Some(hid), Some(engine)) = (&self.hid, &self.engine)
        {
            match RemoteServer::spawn(remote::PIPE, hid.sender(), engine.sender()) {
                Ok(server) => self.remote = Some(server),
                Err(error) => self.show_error(format!("{error:#}")),
            }
        }
        if !hotkeys {
            self.hotkeys = None;
        } else if self.hotkeys.is_none() {
            match Hotkeys::spawn() {
                Ok(hotkeys) => self.hotkeys = Some(hotkeys),
                Err(error) => self.show_error(format!("{error:#}")),
            }
        }
    }

    fn pressed_hotkeys(&self) -> Vec<Hotkey> {
        self.hotkeys
            .iter()
            .flat_map(|hotkeys| hotkeys.events().try_iter())
            .collect()
    }

    /// Follows the microphone and the music as far as the lighting shows them.
    fn follow_live_input(&mut self) {
        let config = &self.lighting.config;
        let visible = self.lighting.active && !self.dark;
        if !visible || config.effect.kind != Effect::Music {
            self.audio = None;
        } else if self.audio.is_none()
            && let Some(hid) = &self.hid
        {
            self.audio = Some(AudioCapture::spawn(hid.sender()));
        }

        let mut indicators = BTreeSet::new();
        if visible && !config.indicators.is_empty() {
            let now = Instant::now();
            if config.indicators.contains_key(&Indicator::MicMuted)
                && now >= self.next_microphone_check
            {
                self.next_microphone_check = now + MICROPHONE_INTERVAL;
                self.microphone_muted = audio::microphone_muted().unwrap_or(false);
            }
            if self.microphone_muted && config.indicators.contains_key(&Indicator::MicMuted) {
                indicators.insert(Indicator::MicMuted);
            }
        }
        if indicators != self.indicators {
            self.send_hid(HidCommand::SetIndicators(indicators.clone()));
            self.indicators = indicators;
        }
    }

    /// The same input the HID thread uses, for the preview.
    fn live(&self) -> Live {
        Live {
            indicators: self.indicators.clone(),
            levels: self
                .audio
                .as_ref()
                .map(AudioCapture::levels)
                .unwrap_or_default(),
            remote: self
                .remote
                .as_ref()
                .map(RemoteServer::colors)
                .unwrap_or_default(),
            broken: self.lighting.broken.clone(),
        }
    }

    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.update = UpdateState::Checking;
        let check = cx.background_executor().spawn(async { update::check() });
        cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.update = UpdateState::Done(result.map_err(|error| format!("{error:#}")));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Advances the lighting picture. Returns whether it has to be drawn again.
    fn animate_preview(&mut self) -> bool {
        let lighting = &mut self.lighting;
        let elapsed = lighting.preview_time.elapsed();
        if self.tab != Tab::Lighting
            || !lighting.active
            || !lighting.config.is_animated()
            || elapsed < PREVIEW_INTERVAL
        {
            return false;
        }
        lighting.preview_time = Instant::now();
        lighting
            .preview
            .advance(&lighting.config, elapsed.as_secs_f32());
        // Draw the last step of an effect, too.
        let was_still = std::mem::replace(
            &mut lighting.preview_still,
            lighting.preview.is_still(&lighting.config),
        );
        !was_still || !lighting.preview_still
    }

    /// Follows the state of the system. Returns whether anything visible changed.
    fn check_system(&mut self, window_open: bool, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let due = now >= self.next_system_check;
        // While dark, look more often to light up again without delay.
        if due || self.dark {
            let dark = self
                .profiles
                .settings
                .idle_minutes
                .is_some_and(|m| system::idle_time() >= Duration::from_secs(u64::from(m) * 60));
            if dark != self.dark {
                self.dark = dark;
                self.lighting.preview.release_keys();
                self.send_hid(HidCommand::SetDark(dark));
                self.send_oled(OledCommand::SetDark(dark));
            }
        }
        if !due {
            return false;
        }
        self.next_system_check = now + SYSTEM_INTERVAL;
        if !self.profiles.settings.app_rules.is_empty()
            && let Some(program) = system::foreground_program()
            // Looking at our own window must not switch anything.
            && !program.eq_ignore_ascii_case(OWN_PROGRAM)
        {
            self.follow_program(&program, cx);
        }
        if window_open && self.tab == Tab::Settings {
            self.installed_layouts = system::installed_layouts();
        }
        window_open && self.refresh_labels()
    }

    /// Loads the key labels again if another layout is wanted. Returns whether it was.
    pub(super) fn refresh_labels(&mut self) -> bool {
        let wanted = self.profiles.settings.labels;
        let layout = wanted.unwrap_or_else(system::active_layout);
        if layout == self.labels.layout() {
            return false;
        }
        self.labels = KeyLabels::load(layout);
        true
    }

    /// Physical layout of the keyboard as far as it is known.
    pub(super) fn detected_layout(&self) -> Layout {
        if let Some(frame) = &self.analog {
            return Layout::detect(|hid| frame.key(hid).is_some());
        }
        let keyboards = &self.profiles.settings.keyboards;
        let remembered = match self.real_pid() {
            Some(pid) => keyboards.get(&pid),
            None => keyboards.values().next(),
        };
        remembered
            .and_then(|keyboard| keyboard.layout)
            .unwrap_or_else(|| guess_layout(self.labels.layout()))
    }

    /// Layout to draw.
    pub(super) fn layout(&self) -> Layout {
        self.profiles
            .settings
            .layout
            .unwrap_or_else(|| self.detected_layout())
    }

    /// Stores the recognized layout, so that the next start shows it right away.
    fn remember_layout(&mut self, cx: &mut Context<Self>) {
        let (Some(pid), layout) = (self.real_pid(), self.detected_layout()) else {
            return;
        };
        let known = self.profiles.settings.keyboards.get(&pid);
        if known.and_then(|keyboard| keyboard.layout) != Some(layout) {
            self.change_settings(
                |settings| settings.keyboards.entry(pid).or_default().layout = Some(layout),
                cx,
            );
        }
    }

    fn handle_hid_event(&mut self, event: HidEvent, cx: &mut Context<Self>) {
        match event {
            HidEvent::Interfaces(interfaces) => self.interfaces = interfaces,
            HidEvent::Connected(connection) => {
                self.show_info(format!(
                    "Connected to {}",
                    connection.interface.display_name()
                ));
                let has_display = connection
                    .capabilities
                    .is_some_and(|capabilities| capabilities.oled.is_available());
                self.connection = Some(connection);
                self.send_oled(OledCommand::SetPanel(has_display.then(|| {
                    Panel {
                        storage: self
                            .real_pid()
                            .map(|pid| (self.profiles.store().clone(), pid)),
                    }
                })));
                self.analog = None;
                self.load_broken_leds();
                self.send_applied_actuation();
                // Do not let the message above hide this.
                if let Some(error) = self.profiles.startup_error.clone() {
                    self.show_error(error);
                }
            }
            HidEvent::Disconnected { reason } => {
                self.show_info(format!("Disconnected: {reason}"));
                self.connection = None;
                self.send_oled(OledCommand::SetPanel(None));
                self.analog = None;
                self.calibrated_keys = None;
                self.typing.stop();
                self.set_led_test(None, cx);
                self.lighting.preview.release_keys();
            }
            HidEvent::Key(event) => self.lighting.preview.key_event(event),
            HidEvent::Packet(packet) => {
                if !self.console.paused {
                    if self.console.packets.len() == MAX_PACKETS {
                        self.console.packets.pop_front();
                    }
                    self.console.packets.push_back(packet);
                    self.console.scroll.scroll_to_bottom();
                }
            }
            HidEvent::CalibrationProgress(keys) => {
                self.calibrated_keys = Some(keys.into_iter().collect());
            }
            HidEvent::Calibrated {
                pid,
                is_mock,
                spans,
            } => {
                self.calibrated_keys = None;
                self.show_info(format!("Calibrated {} keys", spans.len()));
                if !is_mock {
                    self.change_settings(
                        |settings| settings.keyboards.entry(pid).or_default().calibration = spans,
                        cx,
                    );
                }
            }
            HidEvent::Info(message) => self.show_info(message),
            HidEvent::Error(message) => self.show_error(message),
        }
    }

    fn handle_oled_event(&mut self, event: OledEvent) {
        match event {
            OledEvent::Frame(frame) => self.oled.frame = *frame,
            OledEvent::Wear(wear) => self.oled.wear = wear,
            OledEvent::GifLoaded { info, shown } => {
                self.oled.gif_path = self.oled.loading.take().or(self.oled.gif_path.take());
                if shown {
                    self.show_info(format!("Loaded {}", info.name));
                    self.oled.source = OledSource::Gif;
                }
                self.oled.gif = Some(info);
                self.oled.playing = true;
                self.oled.position = 0;
            }
            OledEvent::GifFailed(message) => {
                self.oled.loading = None;
                self.show_error(message);
            }
            OledEvent::Position { index, playing } => {
                self.oled.position = index;
                self.oled.playing = playing;
            }
        }
    }

    fn render_navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = if self.profiles.settings.developer {
            0
        } else {
            Tab::DEVELOPER
        };
        let collapsed = self.profiles.settings.sidebar_collapsed;
        let entry = |id: (&'static str, usize), icon: &'static str, label: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_3()
                .h(px(36.0))
                .px_3()
                .rounded_md()
                .cursor_pointer()
                .child(div().font_family(ICON_FONT).text_size(px(15.0)).child(icon))
                .when(!collapsed, |this| this.child(label))
                .when(collapsed, |this| this.tooltip(tooltip(label)))
        };
        let inactive = |this: gpui::Stateful<gpui::Div>| {
            this.text_color(theme::muted())
                .hover(|style| style.bg(theme::hover()).text_color(theme::text()))
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if collapsed { 55.0 } else { 170.0 }))
            .gap_1()
            .p_2()
            .bg(theme::chrome())
            .child(
                entry(
                    ("collapse", 0),
                    "\u{E700}",
                    if collapsed { "Expand" } else { "Collapse" },
                )
                .map(inactive)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.change_settings(
                        |settings| settings.sidebar_collapsed = !settings.sidebar_collapsed,
                        cx,
                    );
                })),
            )
            .children(Tab::ALL[..Tab::ALL.len() - hidden].iter().enumerate().map(
                |(i, &(tab, label, icon))| {
                    let entry = entry(("tab", i), icon, label);
                    if self.tab == tab {
                        entry.bg(theme::raised()).text_color(theme::accent())
                    } else {
                        entry.map(inactive)
                    }
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }))
                },
            ))
    }

    fn render_status(&self) -> impl IntoElement {
        let (color, text) = match &self.status {
            Some((Level::Error, text)) => (theme::danger(), text.clone()),
            Some((Level::Info, text)) => (theme::muted(), text.clone()),
            None => (theme::muted(), SharedString::default()),
        };
        div()
            .flex()
            .flex_none()
            .justify_between()
            .gap_4()
            .px_5()
            .py_2()
            .text_xs()
            .bg(theme::chrome())
            .border_t_1()
            .border_color(theme::border())
            .child(div().flex_1().min_w_0().text_color(color).child(text))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::muted())
                    .when(self.profiles.settings.close_to_tray, |this| {
                        this.child("Closing the window keeps OpenApex running in the tray")
                    }),
            )
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.profiles.settings;
        let light = match settings.theme {
            ThemeMode::Light => true,
            ThemeMode::Dark => false,
            ThemeMode::System => matches!(
                window.appearance(),
                WindowAppearance::Light | WindowAppearance::VibrantLight
            ),
        };
        theme::set(light, settings.accent);
        if !settings.developer && matches!(self.tab, Tab::Devices | Tab::Console) {
            self.tab = Tab::Settings;
        }

        let content = match self.tab {
            Tab::Devices => self.render_devices(cx).into_any_element(),
            Tab::Oled => self.render_oled(cx).into_any_element(),
            Tab::Analog => self.render_analog(cx).into_any_element(),
            Tab::Actuation => self.render_actuation(cx).into_any_element(),
            Tab::Lighting => self.render_lighting(cx).into_any_element(),
            Tab::Controller => self.render_controller(cx).into_any_element(),
            Tab::Profiles => self.render_profiles(cx).into_any_element(),
            Tab::Settings => match self.lighting.test {
                Some(channel) => self.render_led_test(channel, cx).into_any_element(),
                None => self.render_settings(cx).into_any_element(),
            },
            Tab::Console => self.render_console(window, cx).into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::background())
            .text_color(theme::text())
            .text_sm()
            .font_family("Segoe UI")
            .child(self.render_titlebar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.render_navigation(cx))
                    .child(
                        div()
                            .id(("content", self.tab as usize))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .p_5()
                            .flex()
                            .flex_col()
                            // The console scrolls its own list.
                            .when(self.tab != Tab::Console, |this| this.overflow_y_scroll())
                            .child(content),
                    ),
            )
            .child(self.render_status())
    }
}
