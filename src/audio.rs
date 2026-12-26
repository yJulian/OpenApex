//! Loudness of what the computer plays, for the music effect, and the state of the microphone.
//!
//! Records the default output device in loopback mode. The samples are only used to compute the
//! levels and are discarded right away.

use std::f32::consts::{PI, TAU};

/// Frequency bands from low to high.
pub const BANDS: usize = 16;
/// Level of each band, `0.0..=1.0`.
pub type Levels = [f32; BANDS];

/// Samples per analysis; 2048 are 43 ms at 48 kHz.
const WINDOW: usize = 2048;
const LOWEST_HZ: f32 = 45.0;
const HIGHEST_HZ: f32 = 12_000.0;
/// Range between dark and full, in decibels below the loudest recent band.
const RANGE_DB: f32 = 42.0;
/// Quieter signals are not amplified to full height.
const QUIETEST_PEAK_DB: f32 = -50.0;

/// Turns samples into levels.
pub struct Spectrum {
    rate: f32,
    samples: Vec<f32>,
    levels: Levels,
    peak_db: f32,
}

impl Spectrum {
    pub fn new(rate: f32) -> Self {
        Self {
            rate,
            samples: vec![0.0; WINDOW],
            levels: Levels::default(),
            peak_db: QUIETEST_PEAK_DB,
        }
    }

    /// Adds mono samples. Only the newest ones count.
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        self.samples.extend(samples);
        let surplus = self.samples.len() - WINDOW;
        self.samples.drain(..surplus);
    }

    /// Analyzes the newest samples. `seconds` is the time since the last call.
    pub fn update(&mut self, seconds: f32) -> Levels {
        let mut real: Vec<f32> = self
            .samples
            .iter()
            .enumerate()
            .map(|(i, sample)| {
                // Hann window
                sample * (0.5 - 0.5 * (TAU * i as f32 / WINDOW as f32).cos())
            })
            .collect();
        let mut imaginary = vec![0.0; WINDOW];
        fft(&mut real, &mut imaginary);

        let edge = |band: usize| {
            let hz = LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(band as f32 / BANDS as f32);
            ((hz / self.rate * WINDOW as f32) as usize).min(WINDOW / 2 - 1)
        };
        let decibels: [f32; BANDS] = std::array::from_fn(|band| {
            let first = edge(band).max(1);
            let last = edge(band + 1).max(first + 1);
            let power = (first..last)
                .map(|i| real[i] * real[i] + imaginary[i] * imaginary[i])
                .fold(0.0, f32::max);
            // A full-scale sine gives 0 dB. High notes are quieter in most music.
            let tilt = band as f32 * 1.2;
            10.0 * (power / (WINDOW as f32 / 4.0).powi(2)).max(1e-12).log10() + tilt
        });

        // Follow the volume: up at once, down slowly.
        let loudest = decibels.iter().copied().fold(QUIETEST_PEAK_DB, f32::max);
        self.peak_db = loudest.max(self.peak_db - seconds * 4.0);
        for (level, db) in self.levels.iter_mut().zip(decibels) {
            let target = (1.0 + (db - self.peak_db) / RANGE_DB).clamp(0.0, 1.0);
            *level = target.max(*level - seconds * 2.5);
        }
        self.levels
    }
}

/// In-place radix-2 FFT. The length must be a power of two.
fn fft(real: &mut [f32], imaginary: &mut [f32]) {
    let n = real.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            real.swap(i, j);
            imaginary.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let half = size / 2;
        for k in 0..half {
            let (sin, cos) = (-PI * k as f32 / half as f32).sin_cos();
            for a in (k..n).step_by(size) {
                let b = a + half;
                let re = real[b] * cos - imaginary[b] * sin;
                let im = real[b] * sin + imaginary[b] * cos;
                (real[b], imaginary[b]) = (real[a] - re, imaginary[a] - im);
                real[a] += re;
                imaginary[a] += im;
            }
        }
        size *= 2;
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use anyhow::{Result, ensure};
    use crossbeam_channel::Sender;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
        IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
        eCapture, eConsole, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    };

    use super::{Levels, Spectrum};
    use crate::hid::HidCommand;

    const INTERVAL: Duration = Duration::from_millis(33);
    /// How often to look for a new default device, and the pause after an error.
    const DEVICE_CHECK: Duration = Duration::from_secs(2);

    /// Measures the levels until it is dropped and sends them to the HID thread.
    pub struct AudioCapture {
        stop: Arc<AtomicBool>,
        levels: Arc<Mutex<Levels>>,
        thread: Option<JoinHandle<()>>,
    }

    impl AudioCapture {
        pub fn spawn(hid: Sender<HidCommand>) -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let levels = Arc::new(Mutex::new(Levels::default()));
            let thread = std::thread::Builder::new()
                .name("audio".into())
                .spawn({
                    let (stop, levels) = (Arc::clone(&stop), Arc::clone(&levels));
                    move || run(&stop, &levels, &hid)
                })
                .inspect_err(|error| log::error!("cannot start the audio thread: {error}"))
                .ok();
            Self {
                stop,
                levels,
                thread,
            }
        }

        pub fn levels(&self) -> Levels {
            *self.levels.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl Drop for AudioCapture {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn run(stop: &AtomicBool, shared: &Mutex<Levels>, hid: &Sender<HidCommand>) {
        // SAFETY: called once at the start of this thread. The COM objects below live and die on
        // it, and the thread ends afterwards.
        if let Err(error) = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok() {
            log::error!("audio: {error}");
            return;
        }
        let publish = |levels: Levels| {
            *shared.lock().unwrap_or_else(PoisonError::into_inner) = levels;
            let _ = hid.send(HidCommand::SetLevels(levels));
        };
        while !stop.load(Ordering::Relaxed) {
            if let Err(error) = Loopback::open().and_then(|mut loopback| {
                let mut next_check = Instant::now() + DEVICE_CHECK;
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(INTERVAL);
                    publish(loopback.read()?);
                    if Instant::now() >= next_check {
                        next_check = Instant::now() + DEVICE_CHECK;
                        if device_id(&default_device(eRender)?)? != loopback.device {
                            break;
                        }
                    }
                }
                Ok(())
            }) {
                // No output device, or it was unplugged.
                log::debug!("audio: {error:#}");
                publish(Levels::default());
                let deadline = Instant::now() + DEVICE_CHECK;
                while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                    std::thread::sleep(INTERVAL);
                }
            }
        }
    }

    fn default_device(
        flow: windows::Win32::Media::Audio::EDataFlow,
    ) -> windows::core::Result<IMMDevice> {
        // SAFETY: COM is initialized on all threads that call this.
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            devices.GetDefaultAudioEndpoint(flow, eConsole)
        }
    }

    fn device_id(device: &IMMDevice) -> Result<String> {
        // SAFETY: the returned string is terminated and freed exactly once.
        unsafe {
            let id = device.GetId()?;
            let text = id.to_string();
            CoTaskMemFree(Some(id.0.cast()));
            Ok(text?)
        }
    }

    struct Loopback {
        device: String,
        client: IAudioClient,
        capture: IAudioCaptureClient,
        channels: usize,
        spectrum: Spectrum,
        last_read: Instant,
    }

    impl Loopback {
        fn open() -> Result<Self> {
            let device = default_device(eRender)?;
            // SAFETY: `format` is valid until it is freed.
            unsafe {
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                let format = client.GetMixFormat()?;
                let (channels, rate, bits) = (
                    usize::from((*format).nChannels),
                    (*format).nSamplesPerSec,
                    (*format).wBitsPerSample,
                );
                let started = client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    2_000_000, // 200 ms
                    0,
                    format,
                    None,
                );
                CoTaskMemFree(Some(format.cast_const().cast()));
                started?;
                // The Windows mixer always works with 32-bit floats.
                ensure!(bits == 32 && channels > 0, "unknown sample format");
                let capture = client.GetService()?;
                client.Start()?;
                Ok(Self {
                    device: device_id(&device)?,
                    client,
                    capture,
                    channels,
                    spectrum: Spectrum::new(rate as f32),
                    last_read: Instant::now(),
                })
            }
        }

        fn read(&mut self) -> Result<Levels> {
            let elapsed = self.last_read.elapsed();
            self.last_read = Instant::now();
            let mut received = false;
            // SAFETY: the buffer holds `frames * channels` floats until it is released.
            unsafe {
                while self.capture.GetNextPacketSize()? > 0 {
                    let mut data = std::ptr::null_mut();
                    let (mut frames, mut flags) = (0, 0);
                    self.capture
                        .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let count = frames as usize;
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        self.spectrum.push(std::iter::repeat_n(0.0, count));
                    } else {
                        let samples = std::slice::from_raw_parts(
                            data.cast_const().cast::<f32>(),
                            count * self.channels,
                        );
                        let channels = self.channels as f32;
                        self.spectrum.push(
                            samples
                                .chunks_exact(self.channels)
                                .map(|frame| frame.iter().sum::<f32>() / channels),
                        );
                    }
                    self.capture.ReleaseBuffer(frames)?;
                    received = true;
                }
            }
            if !received {
                // Nothing is delivered while nothing plays.
                self.spectrum
                    .push(std::iter::repeat_n(0.0, super::WINDOW / 2));
            }
            Ok(self.spectrum.update(elapsed.as_secs_f32()))
        }
    }

    impl Drop for Loopback {
        fn drop(&mut self) {
            // SAFETY: stopping a started client has no preconditions.
            let _ = unsafe { self.client.Stop() };
        }
    }

    /// Whether the default microphone is muted. Must be called on a thread with COM, such as the
    /// UI thread. `None` without a microphone.
    pub fn microphone_muted() -> Option<bool> {
        let device = default_device(eCapture).ok()?;
        // SAFETY: plain COM calls on a live object.
        unsafe {
            let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            volume.GetMute().ok().map(Into::into)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use crossbeam_channel::Sender;

    pub struct AudioCapture;

    impl AudioCapture {
        pub fn spawn(_: Sender<crate::hid::HidCommand>) -> Self {
            Self
        }
        pub fn levels(&self) -> super::Levels {
            super::Levels::default()
        }
    }

    pub fn microphone_muted() -> Option<bool> {
        None
    }
}

pub use imp::{AudioCapture, microphone_muted};

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, volume: f32) -> Levels {
        let mut spectrum = Spectrum::new(48_000.0);
        spectrum.push((0..WINDOW).map(|i| volume * (TAU * hz * i as f32 / 48_000.0).sin()));
        spectrum.update(0.033)
    }

    fn loudest(levels: &Levels) -> usize {
        (0..BANDS)
            .max_by(|&a, &b| levels[a].total_cmp(&levels[b]))
            .unwrap()
    }

    #[test]
    fn tones_light_their_band() {
        let bands: Vec<usize> = [60.0, 400.0, 2000.0, 9000.0]
            .into_iter()
            .map(|hz| loudest(&tone(hz, 0.5)))
            .collect();
        assert!(bands.is_sorted_by(|a, b| a < b), "{bands:?}");
        assert!(bands[0] <= 2 && bands[3] >= BANDS - 3, "{bands:?}");
    }

    #[test]
    fn volume_is_evened_out_but_silence_stays_dark() {
        let level = |volume| {
            let levels = tone(400.0, volume);
            levels[loudest(&levels)]
        };
        assert!(level(0.5) > 0.9);
        assert!(level(0.05) > 0.9);
        assert_eq!(tone(400.0, 0.0), Levels::default());
    }

    #[test]
    fn levels_fall_after_the_music_stops() {
        let mut spectrum = Spectrum::new(48_000.0);
        spectrum.push((0..WINDOW).map(|i| (i as f32 * 0.05).sin()));
        let before = spectrum.update(0.033);
        spectrum.push(std::iter::repeat_n(0.0, WINDOW));
        let after = spectrum.update(0.1);
        let band = loudest(&before);
        assert!(after[band] < before[band] && after[band] > 0.0);
        assert_eq!(spectrum.update(1.0), Levels::default());
    }
}
