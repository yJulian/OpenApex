//! Command-line diagnostics, useful for bug reports about unknown keyboards.
//!
//! ```text
//! cargo run --example probe                 # list interfaces, firmware and key depth
//! cargo run --example probe -- --oled       # additionally show a test image for 3 seconds
//! cargo run --example probe -- --light      # additionally light all keys red for 3 seconds
//! cargo run --example probe -- --mock       # same, against the simulated keyboard
//! ```
//!
//! Only read-only requests are sent, plus volatile OLED frames with `--oled` and colors with
//! `--light`.

use std::time::{Duration, Instant};

use openapex::analog::ChannelSink;
use openapex::effects::LightingConfig;
use openapex::hid::mock::MockInput;
use openapex::hid::worker::HidWorker;
use openapex::hid::{HidCommand, HidEvent};
use openapex::oled::widgets::render_text;
use openapex::protocol::keys::key_name;
use openapex::protocol::lighting::Color;

fn main() {
    env_logger::init();
    let has = |flag: &str| std::env::args().any(|arg| arg == flag);
    let worker = HidWorker::spawn(MockInput::default(), has("--mock"));

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut connected = false;
    while !connected {
        match worker.events().recv_deadline(deadline) {
            Ok(HidEvent::Interfaces(interfaces)) => {
                for i in interfaces {
                    println!(
                        "{:04X}:{:04X} if{} usage {:04X}:{:04X} sizes {:?} supported={}",
                        i.vid,
                        i.pid,
                        i.interface_number,
                        i.usage_page,
                        i.usage,
                        i.sizes,
                        i.is_supported()
                    );
                }
            }
            Ok(HidEvent::Connected(connection)) => {
                println!(
                    "connected: {} | {:?} | firmware {:?}",
                    connection.interface.display_name(),
                    connection.protocol,
                    connection.firmware
                );
                connected = true;
            }
            Ok(event) => println!("{event:?}"),
            Err(_) => {
                println!("no supported keyboard found");
                return;
            }
        }
    }

    if has("--oled") {
        for _ in 0..3 {
            worker.send(HidCommand::ShowFrame(Box::new(render_text("OpenApex"))));
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    if has("--light") {
        worker.send(HidCommand::SetLighting(Box::new(LightingConfig {
            base: Color::new(255, 0, 0),
            ..Default::default()
        })));
        std::thread::sleep(Duration::from_secs(3));
        worker.send(HidCommand::ReleaseLighting);
    }

    let (sink, frames) = ChannelSink::new("probe", 4096);
    worker.send(HidCommand::AddSink(Box::new(sink)));
    worker.send(HidCommand::SetAnalogPolling(true));
    std::thread::sleep(Duration::from_secs(3));
    worker.send(HidCommand::SetAnalogPolling(false));
    let frames: Vec<_> = frames.try_iter().collect();
    if let (Some(first), Some(last)) = (frames.first(), frames.last()) {
        let seconds = last.timestamp.duration_since(first.timestamp).as_secs_f32();
        println!(
            "{} sensor frames, {:.0} Hz, {} analog keys",
            frames.len(),
            (frames.len() - 1) as f32 / seconds.max(0.001),
            last.keys.len()
        );
        for key in last.keys.iter() {
            print!(
                "{}={}({:.1}mm) ",
                key_name(key.hid),
                key.raw,
                key.millimetres()
            );
        }
        println!();
    } else {
        println!("no sensor frames received");
    }
    for event in worker.events().try_iter() {
        if let HidEvent::Error(message) = event {
            println!("error: {message}");
        }
    }
}
