//! Background thread that renders OLED content and paces playback.
//!
//! Finished frames go to two places: the HID worker (when streaming is enabled) and the UI
//! preview. Because the thread is independent of the window, the display stays alive while the
//! application only lives in the tray.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use serde::{Deserialize, Serialize};

use super::convert::ConvertOptions;
use super::framebuffer::FrameBuffer;
use super::gif::{ConvertedClip, GifClip};
use super::playback::Playback;
use super::wear::{Panel, Placement, Protection, WearSummary};
use super::widgets::{self, StatsSampler, SystemStats};
use crate::hid::HidCommand;

/// How often clock and system widgets are redrawn.
const WIDGET_INTERVAL: Duration = Duration::from_secs(1);
/// Unchanged frames are repeated this often so that the keyboard does not fall back to its own
/// image and a reconnected keyboard is refreshed.
const KEEP_ALIVE: Duration = Duration::from_secs(1);
/// Absolute ceiling, even with the frame-rate cap turned off.
const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long a message stays.
const NOTICE_TIME: Duration = Duration::from_secs(2);

/// What the display shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OledSource {
    /// Clock, CPU and memory.
    #[default]
    System,
    Clock,
    Text,
    Gif,
}

/// Requests to the engine.
pub enum OledCommand {
    SetSource(OledSource),
    SetText(String),
    /// Whether the clock shows seconds.
    SetClockSeconds(bool),
    LoadGif {
        path: PathBuf,
        /// Switch to the GIF once it is loaded.
        show: bool,
    },
    /// Forgets the loaded GIF and any load in progress.
    ClearGif,
    SetConvert(ConvertOptions),
    SetPlaying(bool),
    Restart,
    SetLooping(bool),
    SetSpeed(f32),
    /// Frames per second, or `None` for no cap.
    SetFpsCap(Option<u32>),
    /// Whether frames are sent to the keyboard. The preview is always updated.
    SetStreaming(bool),
    /// Shows a short message on top of everything else.
    Notify(String),
    /// Picture of another program, or `None` to return to the own content.
    SetRemote(Option<Box<FrameBuffer>>),
    /// The display that is connected. Its wear is recorded.
    SetPanel(Option<Panel>),
    /// The keyboard keeps the display dark, whatever it is sent.
    SetDark(bool),
    /// Whether the picture moves against burn-in.
    SetProtection(bool),
    #[doc(hidden)]
    GifDecoded(u64, Result<GifClip>),
    Shutdown,
}

/// Description of a loaded GIF.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GifInfo {
    pub name: String,
    pub size: (u32, u32),
    pub frames: usize,
    pub duration: Duration,
}

/// Notifications from the engine.
#[derive(Clone, Debug)]
pub enum OledEvent {
    Frame(Box<FrameBuffer>),
    GifLoaded {
        info: GifInfo,
        /// The display switched to the GIF.
        shown: bool,
    },
    GifFailed(String),
    /// How worn the display is; about once a minute.
    Wear(Arc<WearSummary>),
    /// Playback position; sent whenever the visible frame or the play state changes.
    Position {
        index: usize,
        playing: bool,
    },
}

/// Handle of the running engine. Dropping it stops the thread.
pub struct OledEngine {
    commands: Sender<OledCommand>,
    events: Receiver<OledEvent>,
    thread: Option<JoinHandle<()>>,
}

impl OledEngine {
    /// Starts the thread. Frames for the keyboard are sent to `hid`.
    pub fn spawn(hid: Sender<HidCommand>) -> Self {
        let (commands, command_rx) = unbounded();
        // The UI may stop draining for a moment; frames are dropped rather than queued.
        let (event_tx, events) = bounded(256);
        let own_commands = commands.clone();
        let thread = std::thread::Builder::new()
            .name("oled-engine".into())
            .spawn(move || Engine::new(hid, event_tx, own_commands).run(&command_rx))
            .expect("failed to spawn the OLED thread");
        Self {
            commands,
            events,
            thread: Some(thread),
        }
    }

    pub fn send(&self, command: OledCommand) {
        let _ = self.commands.send(command);
    }

    /// A sender for other producers.
    pub fn sender(&self) -> Sender<OledCommand> {
        self.commands.clone()
    }

    pub fn events(&self) -> &Receiver<OledEvent> {
        &self.events
    }
}

impl Drop for OledEngine {
    fn drop(&mut self) {
        self.send(OledCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Engine {
    hid: Sender<HidCommand>,
    events: Sender<OledEvent>,
    own_commands: Sender<OledCommand>,
    source: OledSource,
    text: String,
    clock_seconds: bool,
    convert: ConvertOptions,
    clip: Option<(ConvertedClip, Playback)>,
    /// Identifies the most recent load so that a slow, superseded decode is discarded.
    load_id: u64,
    show_when_loaded: bool,
    looping: bool,
    playing: bool,
    speed: f32,
    frame_interval: Duration,
    streaming: bool,
    notice: Option<(FrameBuffer, Instant)>,
    remote: Option<Box<FrameBuffer>>,
    protection: Protection,
    sampler: StatsSampler,
    stats: SystemStats,
    shown: Option<FrameBuffer>,
    last_sent: Option<Instant>,
    last_widget: Option<Instant>,
    last_position: Option<(usize, bool)>,
}

impl Engine {
    fn new(
        hid: Sender<HidCommand>,
        events: Sender<OledEvent>,
        own_commands: Sender<OledCommand>,
    ) -> Self {
        Self {
            hid,
            events,
            own_commands,
            source: OledSource::default(),
            text: "OpenApex".into(),
            clock_seconds: true,
            convert: ConvertOptions::default(),
            clip: None,
            load_id: 0,
            show_when_loaded: true,
            looping: true,
            playing: true,
            speed: 1.0,
            frame_interval: Duration::from_secs(1) / 30,
            streaming: true,
            notice: None,
            remote: None,
            protection: Protection::default(),
            sampler: StatsSampler::default(),
            stats: SystemStats::default(),
            shown: None,
            last_sent: None,
            last_widget: None,
            last_position: None,
        }
    }

    fn run(mut self, commands: &Receiver<OledCommand>) {
        let mut last_tick = Instant::now();
        let mut wait = Duration::ZERO;
        loop {
            match commands.recv_timeout(wait) {
                Ok(OledCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => {}
            }
            // Handle bursts (slider drags) before rendering again.
            while let Ok(command) = commands.try_recv() {
                if matches!(command, OledCommand::Shutdown) {
                    self.protection.save();
                    return;
                }
                self.handle(command);
            }
            let now = Instant::now();
            wait = self.tick(now, now - last_tick);
            last_tick = now;
        }
        self.protection.save();
    }

    fn handle(&mut self, command: OledCommand) {
        // Force a redraw; almost every command changes the picture.
        self.last_widget = None;
        let other_content = match &command {
            OledCommand::SetSource(_)
            | OledCommand::SetText(_)
            | OledCommand::SetClockSeconds(_)
            | OledCommand::SetProtection(_)
            | OledCommand::SetConvert(_)
            | OledCommand::ClearGif => true,
            OledCommand::GifDecoded(id, _) => *id == self.load_id,
            OledCommand::SetRemote(frame) => frame.is_some() != self.remote.is_some(),
            _ => false,
        };
        if other_content {
            self.protection.content_changed();
        }
        match command {
            OledCommand::SetSource(source) => self.source = source,
            OledCommand::SetText(text) => self.text = text,
            OledCommand::SetClockSeconds(seconds) => self.clock_seconds = seconds,
            OledCommand::ClearGif => {
                self.load_id += 1;
                self.clip = None;
            }
            OledCommand::LoadGif { path, show } => {
                self.load_id += 1;
                self.show_when_loaded = show;
                let (id, reply) = (self.load_id, self.own_commands.clone());
                // Decoding can take seconds; keep the current content running meanwhile.
                std::thread::spawn(move || {
                    let _ = reply.send(OledCommand::GifDecoded(id, GifClip::load(&path)));
                });
            }
            OledCommand::GifDecoded(id, _) if id != self.load_id => {}
            OledCommand::GifDecoded(_, Ok(clip)) => {
                let delays = clip.delays();
                self.emit(OledEvent::GifLoaded {
                    info: GifInfo {
                        name: clip.name.clone(),
                        size: clip.size,
                        frames: delays.len(),
                        duration: delays.iter().sum(),
                    },
                    shown: self.show_when_loaded,
                });
                let mut playback = Playback::new(delays);
                playback.looping = self.looping;
                playback.set_speed(self.speed);
                self.playing = true;
                self.last_position = None;
                self.clip = Some((ConvertedClip::new(clip, self.convert), playback));
                if self.show_when_loaded {
                    self.source = OledSource::Gif;
                }
            }
            OledCommand::GifDecoded(_, Err(error)) => {
                self.emit(OledEvent::GifFailed(format!("{error:#}")));
            }
            OledCommand::SetConvert(options) => {
                self.convert = options;
                if let Some((clip, _)) = &mut self.clip {
                    clip.set_options(options);
                }
            }
            OledCommand::SetPlaying(playing) => {
                self.playing = playing;
                if let Some((_, playback)) = &mut self.clip {
                    if playing {
                        playback.play();
                    } else {
                        playback.playing = false;
                    }
                }
            }
            OledCommand::Restart => {
                if let Some((_, playback)) = &mut self.clip {
                    playback.restart();
                }
            }
            OledCommand::SetLooping(looping) => {
                self.looping = looping;
                if let Some((_, playback)) = &mut self.clip {
                    playback.looping = looping;
                }
            }
            OledCommand::SetSpeed(speed) => {
                self.speed = speed;
                if let Some((_, playback)) = &mut self.clip {
                    playback.set_speed(speed);
                }
            }
            OledCommand::SetFpsCap(cap) => {
                self.frame_interval = cap
                    .filter(|&fps| fps > 0)
                    .map_or(MIN_FRAME_INTERVAL, |fps| Duration::from_secs(1) / fps)
                    .max(MIN_FRAME_INTERVAL);
            }
            OledCommand::SetStreaming(streaming) => {
                self.streaming = streaming;
                if !streaming {
                    self.protection.hide();
                }
                self.last_sent = None;
            }
            OledCommand::Notify(text) => {
                self.notice = Some((widgets::render_text(&text), Instant::now() + NOTICE_TIME));
            }
            OledCommand::SetRemote(frame) => self.remote = frame,
            OledCommand::SetPanel(panel) => {
                self.protection.set_panel(panel);
                self.emit(OledEvent::Wear(self.protection.summary()));
            }
            OledCommand::SetDark(dark) => self.protection.set_dark(dark),
            OledCommand::SetProtection(enabled) => self.protection.set_enabled(enabled),
            OledCommand::Shutdown => {}
        }
    }

    /// Renders whatever is due and returns how long to sleep.
    fn tick(&mut self, now: Instant, delta: Duration) -> Duration {
        if let Some(summary) = self.protection.advance(delta) {
            self.emit(OledEvent::Wear(summary));
        }
        if let Some((frame, end)) = &self.notice {
            if now < *end {
                let (frame, left) = (frame.clone(), *end - now);
                self.present(frame, Placement::Fixed, now);
                return left.min(KEEP_ALIVE);
            }
            self.notice = None;
            self.last_widget = None;
        }
        if let Some(frame) = &self.remote {
            let frame = (**frame).clone();
            self.present(frame, Placement::Inside, now);
            return KEEP_ALIVE;
        }
        let since_sent = self.last_sent.map(|at| now.duration_since(at));
        if self.source == OledSource::Gif {
            let Some((clip, playback)) = &mut self.clip else {
                self.present(
                    widgets::render_text("No GIF loaded"),
                    Placement::Inside,
                    now,
                );
                return KEEP_ALIVE;
            };
            playback.advance(delta);
            self.playing = playback.playing;
            let position = (playback.index(), playback.playing);
            let until_next = playback.until_next();
            // Honour the frame-rate cap: the clock keeps running, late frames are skipped.
            if let Some(since) = since_sent
                && since < self.frame_interval
            {
                return self.frame_interval - since;
            }
            let frame = clip.frame(position.0).clone();
            self.present(frame, Placement::Overscan, now);
            if self.last_position != Some(position) {
                self.last_position = Some(position);
                self.emit(OledEvent::Position {
                    index: position.0,
                    playing: position.1,
                });
            }
            return until_next
                .unwrap_or(KEEP_ALIVE)
                .clamp(Duration::from_millis(1), KEEP_ALIVE);
        }

        let due = self
            .last_widget
            .is_none_or(|at| now.duration_since(at) >= WIDGET_INTERVAL);
        if due {
            self.last_widget = Some(now);
            let clock = chrono::Local::now();
            let frame = match self.source {
                OledSource::System => {
                    self.stats = self.sampler.sample();
                    widgets::render_system(
                        &clock,
                        self.clock_seconds,
                        &self.stats,
                        self.protection.is_enabled(),
                    )
                }
                OledSource::Clock => widgets::render_clock(&clock, self.clock_seconds),
                OledSource::Text | OledSource::Gif => widgets::render_text(&self.text),
            };
            self.present(frame, Placement::Inside, now);
            // Wake up right after the next full second so that the clock ticks evenly.
            let into_second = Duration::from_millis(u64::from(clock.timestamp_subsec_millis()));
            self.last_widget = Some(now.checked_sub(into_second).unwrap_or(now));
            return WIDGET_INTERVAL.saturating_sub(into_second) + Duration::from_millis(2);
        }
        self.last_widget
            .map_or(Duration::ZERO, |at| {
                WIDGET_INTERVAL.saturating_sub(now.duration_since(at))
            })
            .max(Duration::from_millis(1))
    }

    /// Publishes a frame if it changed or the keep-alive is due.
    fn present(&mut self, source: FrameBuffer, placement: Placement, now: Instant) {
        let frame = self.protection.place(&source, placement);
        let changed = self.shown.as_ref() != Some(&frame);
        let stale = self
            .last_sent
            .is_none_or(|at| now.duration_since(at) >= KEEP_ALIVE);
        if !changed && !stale {
            return;
        }
        self.last_sent = Some(now);
        if self.streaming {
            let content = (placement != Placement::Fixed).then_some(&source);
            self.protection.show(&frame, content);
            let _ = self
                .hid
                .send(HidCommand::ShowFrame(Box::new(frame.clone())));
        }
        if changed {
            self.emit(OledEvent::Frame(Box::new(frame.clone())));
            self.shown = Some(frame);
        }
    }

    fn emit(&self, event: OledEvent) {
        let _ = self.events.try_send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> (Engine, Receiver<HidCommand>, Receiver<OledEvent>) {
        let (hid, hid_rx) = unbounded();
        let (events, event_rx) = unbounded();
        let (own, _) = unbounded();
        (Engine::new(hid, events, own), hid_rx, event_rx)
    }

    fn clip(frames: u8, delay_ms: u64) -> GifClip {
        GifClip {
            name: "test".into(),
            size: (128, 40),
            frames: (0..frames)
                .map(|i| super::super::gif::GifFrame {
                    image: image::GrayImage::from_fn(128, 40, |x, _| {
                        image::Luma([if x == u32::from(i) { 255 } else { 0 }])
                    }),
                    delay: Duration::from_millis(delay_ms),
                })
                .collect(),
        }
    }

    /// Runs the engine against a virtual clock and returns how many frames reached the device.
    fn simulate(engine: &mut Engine, hid: &Receiver<HidCommand>, time: Duration) -> usize {
        let start = Instant::now();
        let (mut now, mut delta) = (start, Duration::ZERO);
        while now - start < time {
            let wait = engine.tick(now, delta);
            assert!(!wait.is_zero(), "engine would spin");
            delta = wait;
            now += wait;
        }
        hid.try_iter().count()
    }

    #[test]
    fn frame_rate_cap_limits_output() {
        let (mut engine, hid, _events) = engine();
        engine.handle(OledCommand::GifDecoded(0, Ok(clip(20, 20)))); // 50 fps source
        engine.handle(OledCommand::SetFpsCap(Some(15)));
        let sent = simulate(&mut engine, &hid, Duration::from_secs(2));
        assert!((20..=31).contains(&sent), "{sent}");
    }

    #[test]
    fn frame_delays_are_respected_without_cap() {
        let (mut engine, hid, _events) = engine();
        engine.handle(OledCommand::GifDecoded(0, Ok(clip(10, 100))));
        engine.handle(OledCommand::SetFpsCap(None));
        let sent = simulate(&mut engine, &hid, Duration::from_secs(2));
        assert!((19..=21).contains(&sent), "{sent}");
    }

    #[test]
    fn paused_clip_is_kept_alive() {
        let (mut engine, hid, _events) = engine();
        engine.handle(OledCommand::GifDecoded(0, Ok(clip(5, 50))));
        engine.handle(OledCommand::SetPlaying(false));
        let sent = simulate(&mut engine, &hid, Duration::from_secs(5));
        assert!((4..=6).contains(&sent), "{sent}");
    }

    /// Shows the clock for three hours and returns the total time and that of the most used pixel.
    fn clock_wear(protection: bool) -> (Duration, Duration) {
        let (mut engine, _hid, events) = engine();
        engine.handle(OledCommand::SetPanel(Some(Panel { storage: None })));
        engine.handle(OledCommand::SetProtection(protection));
        engine.handle(OledCommand::SetSource(OledSource::Clock));
        let mut now = Instant::now();
        for _ in 0..3 * 3600 {
            engine.last_widget = None;
            engine.tick(now, Duration::from_secs(1));
            now += Duration::from_secs(1);
        }
        let summaries = events.try_iter().filter_map(|event| match event {
            OledEvent::Wear(summary) => Some(summary),
            _ => None,
        });
        let last = summaries.last().unwrap();
        (last.total, last.max)
    }

    #[test]
    fn moving_the_clock_reduces_the_wear() {
        let (total, fixed) = clock_wear(false);
        assert!(fixed > total * 9 / 10, "{fixed:?} of {total:?}");
        let (total, moving) = clock_wear(true);
        assert!(moving < total * 4 / 10, "{moving:?} of {total:?}");
    }

    #[test]
    fn display_wears_only_while_frames_are_sent() {
        let (mut engine, hid, _events) = engine();
        engine.handle(OledCommand::SetPanel(Some(Panel { storage: None })));
        engine.handle(OledCommand::SetSource(OledSource::Text));
        let mut total = |command| {
            engine.handle(command);
            // The virtual clock starts again.
            engine.last_sent = None;
            simulate(&mut engine, &hid, Duration::from_secs(10));
            engine.protection.save();
            engine.protection.summary().total.as_secs_f32().round()
        };
        assert_eq!(total(OledCommand::SetStreaming(false)), 0.0);
        let on = total(OledCommand::SetStreaming(true));
        assert!((8.0..=10.0).contains(&on), "{on}");
        assert_eq!(total(OledCommand::SetDark(true)), on);
        assert!(total(OledCommand::SetDark(false)) > on);
    }

    #[test]
    fn streaming_switch_keeps_the_preview() {
        let (mut engine, hid, events) = engine();
        engine.handle(OledCommand::SetStreaming(false));
        engine.handle(OledCommand::SetSource(OledSource::Text));
        engine.tick(Instant::now(), Duration::ZERO);
        assert!(hid.is_empty());
        assert!(matches!(events.try_recv(), Ok(OledEvent::Frame(_))));
    }

    #[test]
    fn restored_gif_does_not_change_the_source() {
        let (mut engine, _hid, _events) = engine();
        engine.show_when_loaded = false;
        engine.handle(OledCommand::GifDecoded(0, Ok(clip(1, 50))));
        assert!(engine.clip.is_some());
        assert_eq!(engine.source, OledSource::System);
        engine.handle(OledCommand::ClearGif);
        engine.handle(OledCommand::GifDecoded(0, Ok(clip(1, 50))));
        assert!(engine.clip.is_none());
    }

    #[test]
    fn superseded_gif_loads_are_ignored() {
        let (mut engine, _hid, _events) = engine();
        engine.load_id = 2;
        engine.handle(OledCommand::GifDecoded(1, Ok(clip(1, 50))));
        assert!(engine.clip.is_none());
    }
}
