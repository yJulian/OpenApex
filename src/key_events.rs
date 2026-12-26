//! Key presses as reported by Windows, for effects that do not need the travel of a key.
//!
//! Uses Raw Input: Windows delivers a copy of each event, so typing is not delayed and the
//! keyboard gets no additional requests. Only SteelSeries keyboards are considered. Nothing is
//! stored; an event merely starts a light effect. The listener exists only while such an effect
//! is active.

/// A key went down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    /// HID usage code.
    pub hid: u8,
    pub pressed: bool,
}

/// HID usage of a set-1 scan code.
///
/// The key left of or above Enter shares its code between layouts; `0x32` is returned for it.
fn usage(scan_code: u16, extended: bool) -> Option<u8> {
    if extended {
        return Some(match scan_code {
            0x1C => 0x58, // numpad Enter
            0x1D => 0xE4,
            0x35 => 0x54, // numpad /
            0x37 => 0x46, // Print
            0x38 => 0xE6,
            0x46 => 0x48, // Ctrl+Pause
            0x47 => 0x4A,
            0x48 => 0x52,
            0x49 => 0x4B,
            0x4B => 0x50,
            0x4D => 0x4F,
            0x4F => 0x4D,
            0x50 => 0x51,
            0x51 => 0x4E,
            0x52 => 0x49,
            0x53 => 0x4C,
            0x5B => 0xE3,
            0x5C => 0xE7,
            0x5D => 0x65,
            _ => return None,
        });
    }
    /// Codes 0x00 to 0x58; `0` is unused.
    const MAIN: [u8; 0x59] = [
        0x00, 0x29, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E, 0x2A,
        0x2B, // Esc, digits, Backspace, Tab
        0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30, 0x28, 0xE0, 0x04,
        0x16, // Q to P, Enter, Ctrl, A, S
        0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x35, 0xE1, 0x32, 0x1D, 0x1B, 0x06,
        0x19, // D to L, Shift, Z to V
        0x05, 0x11, 0x10, 0x36, 0x37, 0x38, 0xE5, 0x55, 0xE2, 0x2C, 0x39, 0x3A, 0x3B, 0x3C, 0x3D,
        0x3E, // B to /, Shift, numpad *, Alt, Space, Caps Lock, F1 to F5
        0x3F, 0x40, 0x41, 0x42, 0x43, 0x53, 0x47, 0x5F, 0x60, 0x61, 0x56, 0x5C, 0x5D, 0x5E, 0x57,
        0x59, // F6 to F10, Num Lock, Scroll Lock, numpad
        0x5A, 0x5B, 0x62, 0x63, 0x46, 0x00, 0x64, 0x44, 0x45,
    ];
    match scan_code {
        0x70 => Some(0x88),
        0x73 => Some(0x87),
        0x79 => Some(0x8A),
        0x7B => Some(0x8B),
        0x7D => Some(0x89),
        _ => MAIN
            .get(usize::from(scan_code))
            .copied()
            .filter(|&hid| hid != 0),
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::{BTreeMap, HashMap};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};
    use crossbeam_channel::{Receiver, Sender, bounded};
    use windows_sys::Win32::Foundation::{GetLastError, HANDLE, HWND};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RAWKEYBOARD, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME,
        RIM_TYPEKEYBOARD, RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG,
        PostThreadMessageW, RI_KEY_BREAK, RI_KEY_E0, RI_KEY_E1, SetTimer, WM_INPUT, WM_QUIT,
        WM_TIMER,
    };
    use windows_sys::w;

    use super::{KeyEvent, usage};

    /// How often held keys are compared with the state Windows knows.
    const CHECK_INTERVAL: Duration = Duration::from_millis(500);
    /// A key is only corrected if it sent nothing for this long.
    const QUIET: Duration = Duration::from_secs(1);
    /// Virtual key of the padding that belongs to Print and Pause.
    const FAKE_KEY: u16 = 0xFF;

    /// Receives key events until it is dropped.
    pub struct KeyListener {
        events: Receiver<KeyEvent>,
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl KeyListener {
        pub fn spawn() -> Result<Self> {
            let (sender, events) = bounded(1024);
            let (started, start) = bounded(1);
            let thread = std::thread::Builder::new()
                .name("key-events".into())
                .spawn(move || match Sink::open() {
                    Ok(sink) => {
                        // SAFETY: no preconditions.
                        let _ = started.send(Ok(unsafe { GetCurrentThreadId() }));
                        sink.run(sender);
                    }
                    Err(error) => {
                        let _ = started.send(Err(error));
                    }
                })
                .context("cannot start the key listener")?;
            let thread_id = start.recv().context("the key listener stopped")??;
            Ok(Self {
                events,
                thread_id,
                thread: Some(thread),
            })
        }

        pub fn events(&self) -> &Receiver<KeyEvent> {
            &self.events
        }
    }

    impl Drop for KeyListener {
        fn drop(&mut self) {
            // SAFETY: the thread runs until it gets this message and has a message queue.
            let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0;
            if posted && let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn register(flags: u32, window: HWND) -> Result<()> {
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01, // generic desktop
            usUsage: 0x06,     // keyboard
            dwFlags: flags,
            hwndTarget: window,
        };
        // SAFETY: one valid entry with its size.
        if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
            // SAFETY: no preconditions.
            bail!("cannot register for key events: {}", unsafe {
                GetLastError()
            });
        }
        Ok(())
    }

    /// Invisible message-only window that receives the events.
    struct Sink(HWND);

    impl Sink {
        fn open() -> Result<Self> {
            // SAFETY: "Static" is a system class; the strings are terminated.
            let window = unsafe {
                CreateWindowExW(
                    0,
                    w!("Static"),
                    w!("OpenApex key events"),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            if window.is_null() {
                bail!("cannot create the window for key events");
            }
            let sink = Self(window);
            // Also receive events while another program is in the foreground.
            register(RIDEV_INPUTSINK, window)?;
            Ok(sink)
        }

        fn run(&self, events: Sender<KeyEvent>) {
            let mut keys = Keys {
                events,
                held: BTreeMap::new(),
                devices: HashMap::new(),
            };
            // SAFETY: the window belongs to this thread; `message` is valid.
            unsafe {
                SetTimer(self.0, 1, CHECK_INTERVAL.as_millis() as u32, None);
                let mut message: MSG = std::mem::zeroed();
                while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                    match message.message {
                        WM_INPUT => keys.input(message.lParam as HRAWINPUT),
                        WM_TIMER => keys.release_lost(),
                        _ => {}
                    }
                    // Lets Windows free the input data.
                    DispatchMessageW(&message);
                }
            }
        }
    }

    impl Drop for Sink {
        fn drop(&mut self) {
            if let Err(error) = register(RIDEV_REMOVE, std::ptr::null_mut()) {
                log::warn!("{error:#}");
            }
            // SAFETY: created by this thread and destroyed once.
            unsafe { DestroyWindow(self.0) };
        }
    }

    struct Keys {
        events: Sender<KeyEvent>,
        /// Virtual key and time of the last event.
        held: BTreeMap<u8, (u16, Instant)>,
        /// Whether a device is a SteelSeries keyboard.
        devices: HashMap<usize, bool>,
    }

    impl Keys {
        fn input(&mut self, handle: HRAWINPUT) {
            // SAFETY: an all-zero RAWINPUT is valid, and Windows writes at most `size` bytes.
            let input = unsafe {
                let mut input: RAWINPUT = std::mem::zeroed();
                let mut size = size_of::<RAWINPUT>() as u32;
                let read = GetRawInputData(
                    handle,
                    RID_INPUT,
                    (&raw mut input).cast(),
                    &mut size,
                    size_of::<RAWINPUTHEADER>() as u32,
                );
                if read == u32::MAX || input.header.dwType != RIM_TYPEKEYBOARD {
                    return;
                }
                input
            };
            let device = input.header.hDevice;
            if *self
                .devices
                .entry(device as usize)
                .or_insert_with(|| is_steelseries(device))
            {
                // SAFETY: the type was checked above.
                self.key(unsafe { &input.data.keyboard });
            }
        }

        fn key(&mut self, key: &RAWKEYBOARD) {
            let flags = u32::from(key.Flags);
            if key.VKey == FAKE_KEY {
                return;
            }
            let hid = if flags & RI_KEY_E1 != 0 {
                Some(0x48) // Pause
            } else {
                usage(key.MakeCode, flags & RI_KEY_E0 != 0)
            };
            let Some(hid) = hid else { return };
            if flags & RI_KEY_BREAK != 0 {
                if self.held.remove(&hid).is_some() {
                    self.send(hid, false);
                }
            } else if self.held.insert(hid, (key.VKey, Instant::now())).is_none() {
                // Everything else is auto-repeat.
                self.send(hid, true);
            }
        }

        /// Windows hides events from us while an elevated program or the lock screen is active.
        fn release_lost(&mut self) {
            let lost: Vec<u8> = self
                .held
                .iter()
                // SAFETY: no preconditions. The top bit means that the key is down.
                .filter(|(_, (key, last))| {
                    last.elapsed() > QUIET && unsafe { GetAsyncKeyState(i32::from(*key)) } >= 0
                })
                .map(|(&hid, _)| hid)
                .collect();
            for hid in lost {
                self.held.remove(&hid);
                self.send(hid, false);
            }
        }

        fn send(&self, hid: u8, pressed: bool) {
            let _ = self.events.try_send(KeyEvent { hid, pressed });
        }
    }

    fn is_steelseries(device: HANDLE) -> bool {
        let mut name = [0u16; 512];
        let mut length = name.len() as u32;
        // SAFETY: for names, the length counts characters; the buffer has that many.
        let read = unsafe {
            GetRawInputDeviceInfoW(
                device,
                RIDI_DEVICENAME,
                name.as_mut_ptr().cast(),
                &mut length,
            )
        };
        read != u32::MAX
            && String::from_utf16_lossy(&name[..(read as usize).min(name.len())])
                .to_ascii_uppercase()
                .contains("VID_1038")
    }
}

#[cfg(not(windows))]
mod imp {
    use crossbeam_channel::Receiver;

    pub struct KeyListener(Receiver<super::KeyEvent>);

    impl KeyListener {
        pub fn spawn() -> anyhow::Result<Self> {
            anyhow::bail!("not supported on this system")
        }

        pub fn events(&self) -> &Receiver<super::KeyEvent> {
            &self.0
        }
    }
}

pub use imp::KeyListener;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::protocol::keys::{Layout, character_scan_code, full_keys};

    #[test]
    fn every_key_of_the_board_has_exactly_one_scan_code() {
        for layout in [Layout::Iso, Layout::Jis] {
            let mut seen = BTreeSet::new();
            for code in 0..0x80 {
                // Print has a second code together with Alt, and Pause one with Ctrl.
                for extended in [false, true] {
                    if let Some(hid) = usage(code, extended) {
                        assert!(seen.insert(hid) || hid == 0x46, "{hid:#x}");
                    }
                }
            }
            for key in full_keys(layout, true) {
                // Windows does not see the Fn key.
                assert!(seen.contains(&key.hid) || key.hid == 0xF0, "{:#x}", key.hid);
            }
        }
    }

    #[test]
    fn codes_agree_with_the_table_for_key_labels() {
        for hid in 0x04..=0x64 {
            // ANSI and ISO share one code for these two.
            if hid != 0x31
                && let Some(code) = character_scan_code(hid)
            {
                assert_eq!(usage(code, false), Some(hid));
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn listener_starts_and_stops_repeatedly() {
        for _ in 0..3 {
            drop(KeyListener::spawn().unwrap());
        }
    }
}
