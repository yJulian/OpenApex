//! Global key combinations for switching profiles.

/// What a combination asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hotkey {
    /// Ctrl+Alt+Page Down
    NextProfile,
    /// Ctrl+Alt+Page Up
    PreviousProfile,
}

#[cfg(windows)]
mod imp {
    use std::thread::JoinHandle;

    use anyhow::{Context, Result, ensure};
    use crossbeam_channel::{Receiver, bounded};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_NEXT, VK_PRIOR,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
    };

    use super::Hotkey;

    const KEYS: [(i32, u16, Hotkey); 2] = [
        (1, VK_NEXT, Hotkey::NextProfile),
        (2, VK_PRIOR, Hotkey::PreviousProfile),
    ];

    /// Reserves the combinations until it is dropped.
    pub struct Hotkeys {
        events: Receiver<Hotkey>,
        thread_id: u32,
        thread: Option<JoinHandle<()>>,
    }

    impl Hotkeys {
        pub fn spawn() -> Result<Self> {
            let (sender, events) = bounded(16);
            let (started, start) = bounded(1);
            let thread = std::thread::Builder::new()
                .name("hotkeys".into())
                .spawn(move || {
                    let null = std::ptr::null_mut();
                    // SAFETY: without a window, the messages go to this thread; `message` is
                    // valid. The combinations are released on the thread that reserved them.
                    unsafe {
                        let registered = KEYS.iter().all(|&(id, key, _)| {
                            let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                            RegisterHotKey(null, id, modifiers, u32::from(key)) != 0
                        });
                        let _ = started.send((registered, GetCurrentThreadId()));
                        let mut message: MSG = std::mem::zeroed();
                        while registered && GetMessageW(&mut message, null, 0, 0) > 0 {
                            let hotkey =
                                KEYS.iter().find(|(id, ..)| *id as usize == message.wParam);
                            if message.message == WM_HOTKEY
                                && let Some(&(_, _, hotkey)) = hotkey
                            {
                                let _ = sender.try_send(hotkey);
                            }
                        }
                        for (id, ..) in KEYS {
                            UnregisterHotKey(null, id);
                        }
                    }
                })
                .context("cannot start the hotkey thread")?;
            let (registered, thread_id) = start.recv().context("the hotkey thread stopped")?;
            ensure!(
                registered,
                "Ctrl+Alt+Page Up/Down is already used by another program"
            );
            Ok(Self {
                events,
                thread_id,
                thread: Some(thread),
            })
        }

        pub fn events(&self) -> &Receiver<Hotkey> {
            &self.events
        }
    }

    impl Drop for Hotkeys {
        fn drop(&mut self) {
            // SAFETY: the thread runs until it gets this message; registering created its queue.
            let posted = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0;
            if posted && let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use crossbeam_channel::Receiver;

    pub struct Hotkeys(Receiver<super::Hotkey>);

    impl Hotkeys {
        pub fn spawn() -> anyhow::Result<Self> {
            anyhow::bail!("not supported on this system")
        }
        pub fn events(&self) -> &Receiver<super::Hotkey> {
            &self.0
        }
    }
}

pub use imp::Hotkeys;
