//! Small pieces of Windows integration: single instance, autostart, idle time, foreground
//! program and keyboard layouts.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

/// File through which a second instance talks to the running one.
const REQUEST_FILE: &str = "request";
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "OpenApex";

/// What another instance asks the running one to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Show,
    /// Open a profile, for example after a double click in Explorer.
    Open(PathBuf),
    Quit,
}

impl Request {
    fn encode(&self) -> String {
        match self {
            Self::Show => "show".into(),
            Self::Open(path) => format!("open\n{}", path.display()),
            Self::Quit => "quit".into(),
        }
    }

    fn decode(text: &str) -> Option<Self> {
        match text.split_once('\n') {
            Some(("open", path)) => Some(Self::Open(path.into())),
            None if text == "show" => Some(Self::Show),
            None if text == "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

/// Proof that this is the only instance using a data directory.
pub struct Instance {
    request: PathBuf,
    _lock: Lock,
}

impl Instance {
    /// Returns `None` if another instance already uses `dir`.
    pub fn acquire(dir: &Path) -> Option<Self> {
        let lock = Lock::acquire(dir)?;
        let request = dir.join(REQUEST_FILE);
        // Left over from a crash.
        let _ = std::fs::remove_file(&request);
        Some(Self {
            request,
            _lock: lock,
        })
    }

    /// The request of another instance, if there is a new one.
    pub fn poll(&self) -> Option<Request> {
        let text = std::fs::read_to_string(&self.request).ok()?;
        let _ = std::fs::remove_file(&self.request);
        Request::decode(&text)
    }
}

/// Passes a request to the running instance.
pub fn send_request(dir: &Path, request: &Request) -> Result<()> {
    allow_foreground();
    // Renaming makes the file appear complete.
    let temporary = dir.join(format!("{REQUEST_FILE}.{}", std::process::id()));
    std::fs::write(&temporary, request.encode())
        .and_then(|()| std::fs::rename(&temporary, dir.join(REQUEST_FILE)))
        .context("cannot reach the running instance")
}

/// Asks a running instance to quit and waits for it. Returns whether none is left.
pub fn quit_running(dir: &Path) -> bool {
    if Lock::acquire(dir).is_some() {
        return true;
    }
    if let Err(error) = send_request(dir, &Request::Quit) {
        log::error!("{error:#}");
        return false;
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        if Lock::acquire(dir).is_some() {
            return true;
        }
    }
    false
}

/// A keyboard layout installed in Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledLayout {
    pub id: u32,
    pub name: String,
}

#[cfg(windows)]
mod imp {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::time::Duration;

    use anyhow::{Result, ensure};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE,
    };
    use windows_sys::Win32::Globalization::{GetLocaleInfoW, LOCALE_SLANGUAGE};
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, GetLastInputInfo, LASTINPUTINFO,
        VK_CAPITAL, VK_NUMLOCK, VK_SCROLL,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
    };

    use super::{InstalledLayout, RUN_KEY, RUN_VALUE};

    fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    /// A named mutex; it exists as long as a process holds it.
    pub struct Lock(HANDLE);

    impl Lock {
        pub fn acquire(dir: &Path) -> Option<Self> {
            let mut hasher = DefaultHasher::new();
            let dir = std::path::absolute(dir).unwrap_or_else(|_| dir.into());
            dir.to_string_lossy().to_lowercase().hash(&mut hasher);
            let name = wide(format!("Local\\OpenApex-{:016x}", hasher.finish()));
            // SAFETY: `name` is a terminated UTF-16 string that outlives the call.
            let (handle, error) = unsafe {
                let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                (handle, GetLastError())
            };
            if handle.is_null() {
                // Rather run twice than not at all.
                log::warn!("cannot create the instance mutex: {error}");
                return Some(Self(handle));
            }
            let lock = Self(handle);
            (error != ERROR_ALREADY_EXISTS).then_some(lock)
        }
    }

    impl Drop for Lock {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle is owned by this value and closed only here.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub fn allow_foreground() {
        // SAFETY: no preconditions.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    }

    pub fn idle_time() -> Duration {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is valid and its size is set.
        let elapsed = unsafe {
            if GetLastInputInfo(&mut info) == 0 {
                return Duration::ZERO;
            }
            GetTickCount().wrapping_sub(info.dwTime)
        };
        Duration::from_millis(u64::from(elapsed))
    }

    /// Whether the user minimized one of our windows.
    pub fn is_minimized(window: &impl HasWindowHandle) -> bool {
        match window.window_handle().map(|handle| handle.as_raw()) {
            // SAFETY: the handle is valid as long as `window` is borrowed.
            Ok(RawWindowHandle::Win32(handle)) => unsafe {
                IsIconic(handle.hwnd.get() as *mut core::ffi::c_void) != 0
            },
            _ => false,
        }
    }

    /// Whether Caps Lock, Num Lock and Scroll Lock are on.
    pub fn lock_keys() -> [bool; 3] {
        // SAFETY: no preconditions. The lowest bit is the toggle state.
        [VK_CAPITAL, VK_NUMLOCK, VK_SCROLL]
            .map(|key| unsafe { GetKeyState(i32::from(key)) } & 1 != 0)
    }

    /// File name of the program that owns the foreground window.
    pub fn foreground_program() -> Option<String> {
        // SAFETY: all pointers refer to live local variables; the handle is closed below.
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
            if pid == 0 {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut buffer = [0u16; 1024];
            let mut length = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut length);
            CloseHandle(process);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&buffer[..length as usize]);
            path.rsplit('\\').next().map(str::to_owned)
        }
    }

    /// Layout of the foreground window, which may differ between programs.
    pub fn active_layout() -> u32 {
        // SAFETY: a null window yields thread 0, which means the calling thread.
        unsafe {
            let thread = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
            GetKeyboardLayout(thread) as usize as u32
        }
    }

    pub fn installed_layouts() -> Vec<InstalledLayout> {
        let mut handles = [std::ptr::null_mut(); 32];
        // SAFETY: the length matches the buffer.
        let count =
            unsafe { GetKeyboardLayoutList(handles.len() as i32, handles.as_mut_ptr()) }.max(0);
        handles[..count as usize]
            .iter()
            .map(|&handle| {
                let id = handle as usize as u32;
                InstalledLayout {
                    id,
                    name: layout_name(id),
                }
            })
            .collect()
    }

    /// The low word of a layout handle is the input language, the high word usually the layout.
    fn layout_name(layout: u32) -> String {
        let (language, keys) = (layout & 0xFFFF, layout >> 16);
        let name = language_name(language).unwrap_or_else(|| format!("0x{layout:08X}"));
        // Special variants have 0xF in front and no language of their own.
        if keys == language || keys == 0 || keys >= 0xF000 {
            return name;
        }
        match language_name(keys) {
            Some(keys) => format!("{name}, {keys} keys"),
            None => name,
        }
    }

    fn language_name(language: u32) -> Option<String> {
        let mut buffer = [0u16; 128];
        // SAFETY: the length matches the buffer.
        let length = unsafe {
            GetLocaleInfoW(
                language,
                LOCALE_SLANGUAGE,
                buffer.as_mut_ptr(),
                buffer.len() as i32,
            )
        };
        (length > 1).then(|| String::from_utf16_lossy(&buffer[..length as usize - 1]))
    }

    pub fn autostart() -> bool {
        let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
        // SAFETY: the strings are terminated; no data is requested.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        result == 0
    }

    pub fn set_autostart(enabled: bool) -> Result<()> {
        let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
        let result = if enabled {
            let program = std::env::current_exe()?;
            let command = wide(format!("\"{}\" --minimized", program.display()));
            // SAFETY: the strings are terminated and the size is given in bytes.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    REG_SZ,
                    command.as_ptr().cast(),
                    size_of_val(command.as_slice()) as u32,
                )
            }
        } else {
            // SAFETY: the strings are terminated.
            match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) } {
                ERROR_FILE_NOT_FOUND => 0,
                result => result,
            }
        };
        ensure!(result == 0, "cannot change autostart (error {result})");
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;
    use std::time::Duration;

    use super::InstalledLayout;

    pub struct Lock;

    impl Lock {
        pub fn acquire(_: &Path) -> Option<Self> {
            Some(Self)
        }
    }

    pub fn allow_foreground() {}
    pub fn idle_time() -> Duration {
        Duration::ZERO
    }
    pub fn is_minimized(_: &impl raw_window_handle::HasWindowHandle) -> bool {
        false
    }
    pub fn foreground_program() -> Option<String> {
        None
    }
    pub fn lock_keys() -> [bool; 3] {
        [false; 3]
    }
    pub fn active_layout() -> u32 {
        0
    }
    pub fn installed_layouts() -> Vec<InstalledLayout> {
        Vec::new()
    }
    pub fn autostart() -> bool {
        false
    }
    pub fn set_autostart(_: bool) -> anyhow::Result<()> {
        anyhow::bail!("not supported on this system")
    }
}

use imp::{Lock, allow_foreground};
pub use imp::{
    active_layout, autostart, foreground_program, idle_time, installed_layouts, is_minimized,
    lock_keys, set_autostart,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip() {
        for request in [
            Request::Show,
            Request::Quit,
            Request::Open(r"C:\Pröfile\my game.openapex".into()),
        ] {
            assert_eq!(Request::decode(&request.encode()), Some(request));
        }
        assert_eq!(Request::decode("format"), None);
        assert_eq!(Request::decode(""), None);
    }

    #[test]
    #[cfg(windows)]
    fn second_instance_is_detected_and_can_send_requests() {
        let dir = std::env::temp_dir().join(format!("openapex-instance-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = Instance::acquire(&dir).unwrap();
        assert!(Instance::acquire(&dir).is_none());
        assert_eq!(first.poll(), None);
        send_request(&dir, &Request::Show).unwrap();
        assert_eq!(first.poll(), Some(Request::Show));
        assert_eq!(first.poll(), None);
        drop(first);
        assert!(Instance::acquire(&dir).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
