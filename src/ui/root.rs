//! Application state, event pump, header and navigation.

use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;

use crossbeam_channel::Receiver;
use gpui::{
    Context, Entity, SharedString, Subscription, UniformListScrollHandle, Window, div, prelude::*,
    px,
};

use super::components::{ButtonStyle, button, toggle};
use super::keyboard::KeyLabels;
use super::lighting_tab::LightingState;
use super::profiles_tab::ProfileState;
use super::text_field::{TextField, TextFieldEvent};
use super::{LaunchOptions, theme};
use crate::analog::{AnalogFrame, ChannelSink};
use crate::hid::mock::MockInput;
use crate::hid::worker::HidWorker;
use crate::hid::{CaptureFilter, Connection, HidCommand, HidEvent, InterfaceInfo, Packet};
use crate::oled::convert::ConvertOptions;
use crate::oled::engine::{GifInfo, OledCommand, OledEngine, OledEvent, OledSource};
use crate::oled::framebuffer::FrameBuffer;
use crate::protocol::ReportKind;
use crate::protocol::actuation::ActuationConfig;
use crate::protocol::lighting::LightingConfig;

/// Packets kept in the console.
const MAX_PACKETS: usize = 2000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Devices,
    Oled,
    Analog,
    Actuation,
    Lighting,
    Profiles,
    Console,
}

impl Tab {
    const ALL: [(Self, &'static str); 7] = [
        (Self::Devices, "Devices"),
        (Self::Oled, "OLED"),
        (Self::Analog, "Analog Monitor"),
        (Self::Actuation, "Actuation"),
        (Self::Lighting, "Lighting"),
        (Self::Profiles, "Profiles"),
        (Self::Console, "HID Console"),
    ];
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
    pub(super) analog: Option<AnalogFrame>,
    polling: bool,
    pub(super) mock_key: u8,

    pub(super) oled: OledState,
    pub(super) oled_text: Entity<TextField>,

    pub(super) actuation: ActuationConfig,
    pub(super) selected_keys: BTreeSet<u8>,
    /// Settings that were sent, or that a profile wants to be sent. Repeated on every connect.
    pub(super) applied_actuation: Option<ActuationConfig>,

    pub(super) lighting: LightingState,
    pub(super) profiles: ProfileState,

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
            labels: KeyLabels::load(),
            analog: None,
            polling: false,
            mock_key: 0x1A,
            oled: OledState {
                source: OledSource::default(),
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
            },
            oled_text,
            actuation: ActuationConfig::default(),
            selected_keys: BTreeSet::new(),
            applied_actuation: None,
            lighting: LightingState {
                hsv: lighting.base.to_hsv(),
                config: lighting,
                active: false,
                selected: BTreeSet::new(),
                hex,
            },
            profiles: ProfileState::new(options),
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
        if let Some(path) = options.gif.clone() {
            this.oled.loading = Some(path.clone());
            this.send_oled(OledCommand::LoadGif { path, show: true });
        }
        this
    }

    /// Saves the settings and stops the background threads. Called before the application quits.
    pub fn shutdown(&mut self, cx: &mut Context<Self>) {
        self.save_session(cx);
        self.engine = None;
        self.hid = None;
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
    pub fn pump(&mut self, window_open: bool, cx: &mut Context<Self>) {
        // Sensor polling costs USB bandwidth; only do it while somebody is looking.
        let polling = window_open
            && match self.tab {
                Tab::Analog | Tab::Actuation => true,
                // One frame is enough to tell ISO from ANSI.
                Tab::Lighting => self.analog.is_none(),
                _ => false,
            };
        if polling != self.polling {
            self.polling = polling;
            self.send_hid(HidCommand::SetAnalogPolling(polling));
        }

        self.autosave(cx);

        let mut changed = false;
        let hid_events: Vec<_> = self
            .hid
            .iter()
            .flat_map(|hid| hid.events().try_iter())
            .collect();
        for event in hid_events {
            changed = true;
            self.handle_hid_event(event);
        }
        let oled_events: Vec<_> = self
            .engine
            .iter()
            .flat_map(|engine| engine.events().try_iter())
            .collect();
        for event in oled_events {
            // The preview is only visible on one tab.
            changed |= self.tab == Tab::Oled || !matches!(event, OledEvent::Frame(_));
            self.handle_oled_event(event);
        }
        if let Some(frame) = self.analog_frames.try_iter().last()
            && self.connection.is_some()
        {
            changed = true;
            self.analog = Some(frame);
        }
        if changed && window_open {
            cx.notify();
        }
    }

    fn handle_hid_event(&mut self, event: HidEvent) {
        match event {
            HidEvent::Interfaces(interfaces) => self.interfaces = interfaces,
            HidEvent::Connected(connection) => {
                self.show_info(format!(
                    "Connected to {}",
                    connection.interface.display_name()
                ));
                self.connection = Some(connection);
                self.analog = None;
                self.send_applied_actuation();
                // Do not let the message above hide this.
                if let Some(error) = self.profiles.startup_error.clone() {
                    self.show_error(error);
                }
            }
            HidEvent::Disconnected { reason } => {
                self.show_info(format!("Disconnected: {reason}"));
                self.connection = None;
                self.analog = None;
            }
            HidEvent::Packet(packet) => {
                if !self.console.paused {
                    if self.console.packets.len() == MAX_PACKETS {
                        self.console.packets.pop_front();
                    }
                    self.console.packets.push_back(packet);
                    self.console.scroll.scroll_to_bottom();
                }
            }
            HidEvent::Info(message) => self.show_info(message),
            HidEvent::Error(message) => self.show_error(message),
        }
    }

    fn handle_oled_event(&mut self, event: OledEvent) {
        match event {
            OledEvent::Frame(frame) => self.oled.frame = *frame,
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

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (color, text) = match &self.connection {
            Some(connection) => (
                if connection.interface.is_mock {
                    theme::warning()
                } else {
                    theme::accent()
                },
                format!(
                    "{}{}{}",
                    connection.interface.display_name(),
                    connection
                        .firmware
                        .as_ref()
                        .map(|version| format!(", firmware {version}"))
                        .unwrap_or_default(),
                    if connection.interface.is_mock {
                        " (simulated)"
                    } else {
                        ""
                    }
                ),
            ),
            None => (theme::danger(), "No keyboard connected".to_owned()),
        };
        let mocked = self.is_mocked();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .px_5()
            .py_3()
            .border_b_1()
            .border_color(theme::border())
            .child(div().text_lg().child("OpenApex"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(8.0)).rounded_full().bg(color))
                    .child(text),
            )
            .child(div().flex_1())
            .child(toggle(
                "mock",
                "Simulated keyboard",
                mocked,
                true,
                cx.listener(|this, on: &bool, _, _| {
                    this.send_hid(if *on {
                        HidCommand::ConnectMock
                    } else {
                        HidCommand::ConnectAuto
                    });
                }),
            ))
    }

    fn render_navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .gap_1()
            .px_5()
            .py_2()
            .border_b_1()
            .border_color(theme::border())
            .children(Tab::ALL.into_iter().enumerate().map(|(i, (tab, label))| {
                let style = if self.tab == tab {
                    ButtonStyle::Active
                } else {
                    ButtonStyle::Normal
                };
                button(
                    ("tab", i),
                    label,
                    style,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        this.tab = tab;
                        cx.notify();
                    }),
                )
            }))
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
            .border_t_1()
            .border_color(theme::border())
            .child(div().flex_1().min_w_0().text_color(color).child(text))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::muted())
                    .child("Closing the window keeps OpenApex running in the tray"),
            )
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.tab {
            Tab::Devices => self.render_devices(cx).into_any_element(),
            Tab::Oled => self.render_oled(cx).into_any_element(),
            Tab::Analog => self.render_analog(cx).into_any_element(),
            Tab::Actuation => self.render_actuation(cx).into_any_element(),
            Tab::Lighting => self.render_lighting(cx).into_any_element(),
            Tab::Profiles => self.render_profiles(cx).into_any_element(),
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
            .child(self.render_header(cx))
            .child(self.render_navigation(cx))
            .child(
                div()
                    .id(("content", self.tab as usize))
                    .flex_1()
                    .min_h_0()
                    .p_5()
                    .flex()
                    .flex_col()
                    // The console scrolls its own list.
                    .when(self.tab != Tab::Console, |this| this.overflow_y_scroll())
                    .child(content),
            )
            .child(self.render_status())
    }
}
