//! Normalized key depth and the extension point for consumers of it.
//!
//! The HID worker turns raw sensor samples into an [`AnalogFrame`] and hands it to an
//! [`AnalogHub`], which fans it out to every registered [`AnalogSink`]. The UI is just one such
//! sink. A future controller mapper (for example on top of ViGEmBus) implements the same trait
//! and is registered with [`HidCommand::AddSink`](crate::hid::HidCommand::AddSink); nothing in
//! the HID or protocol layers has to change. No virtual controller is included today.

pub mod calibration;

use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

use crate::protocol::actuation::MAX_MM;

/// State of one analog key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyDepth {
    /// USB HID usage code of the key.
    pub hid: u8,
    /// Raw 12-bit sensor count.
    pub raw: u16,
    /// Estimated travel, `0.0` (released) to `1.0` (bottomed out).
    pub depth: f32,
}

impl KeyDepth {
    /// Estimated travel in millimetres, `0.0` to `4.0`.
    pub fn millimetres(&self) -> f32 {
        self.depth * MAX_MM
    }
}

/// One complete, normalized sample of all analog keys.
#[derive(Clone, Debug)]
pub struct AnalogFrame {
    /// Increases by one per frame within a connection.
    pub sequence: u64,
    /// When the last sensor group of this frame was read.
    pub timestamp: Instant,
    /// Keys that physically exist on the connected board.
    pub keys: Arc<[KeyDepth]>,
}

impl AnalogFrame {
    /// Depth of a key, or `None` if the board has no such analog key.
    pub fn key(&self, hid: u8) -> Option<&KeyDepth> {
        self.keys.iter().find(|key| key.hid == hid)
    }
}

/// Consumer of the normalized analog stream.
///
/// Callbacks run on the HID thread between two sensor polls. They must return quickly and must
/// not block; hand heavy work to another thread, as [`ChannelSink`] does.
pub trait AnalogSink: Send {
    /// Name used in log messages.
    fn name(&self) -> &str;

    /// Called for every frame. Return `false` to be unregistered.
    fn on_frame(&mut self, frame: &AnalogFrame) -> bool;

    /// Called when the stream stops (polling disabled, device lost, shutdown). A controller
    /// mapper must release all of its outputs here.
    fn on_stream_end(&mut self) {}
}

/// Fans frames out to all registered sinks.
#[derive(Default)]
pub struct AnalogHub {
    sinks: Vec<Box<dyn AnalogSink>>,
}

impl AnalogHub {
    pub fn add(&mut self, sink: Box<dyn AnalogSink>) {
        log::info!("analog sink registered: {}", sink.name());
        self.sinks.push(sink);
    }

    pub fn publish(&mut self, frame: &AnalogFrame) {
        self.sinks.retain_mut(|sink| {
            let keep = sink.on_frame(frame);
            if !keep {
                log::info!("analog sink removed: {}", sink.name());
            }
            keep
        });
    }

    pub fn end_stream(&mut self) {
        for sink in &mut self.sinks {
            sink.on_stream_end();
        }
    }
}

/// Sink that forwards frames over a bounded channel and drops them when the receiver lags.
pub struct ChannelSink {
    name: String,
    sender: Sender<AnalogFrame>,
}

impl ChannelSink {
    pub fn new(name: impl Into<String>, capacity: usize) -> (Self, Receiver<AnalogFrame>) {
        let (sender, receiver) = bounded(capacity);
        let name = name.into();
        (Self { name, sender }, receiver)
    }
}

impl AnalogSink for ChannelSink {
    fn name(&self) -> &str {
        &self.name
    }

    fn on_frame(&mut self, frame: &AnalogFrame) -> bool {
        !matches!(
            self.sender.try_send(frame.clone()),
            Err(TrySendError::Disconnected(_))
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(sequence: u64) -> AnalogFrame {
        AnalogFrame {
            sequence,
            timestamp: Instant::now(),
            keys: Arc::new([KeyDepth {
                hid: 0x1A,
                raw: 2000,
                depth: 0.5,
            }]),
        }
    }

    #[test]
    fn slow_receivers_drop_frames_and_dead_ones_unregister() {
        let mut hub = AnalogHub::default();
        let (sink, receiver) = ChannelSink::new("test", 1);
        hub.add(Box::new(sink));
        hub.publish(&frame(1));
        hub.publish(&frame(2));
        assert_eq!(
            receiver.try_iter().map(|f| f.sequence).collect::<Vec<_>>(),
            [1]
        );
        drop(receiver);
        hub.publish(&frame(3));
        assert!(hub.sinks.is_empty());
    }

    #[test]
    fn lookup_and_units() {
        let frame = frame(1);
        assert_eq!(frame.key(0x1A).unwrap().millimetres(), 2.0);
        assert!(frame.key(0x04).is_none());
    }
}
