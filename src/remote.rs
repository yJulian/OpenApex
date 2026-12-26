//! Lets other programs on this computer set key colors and the display.
//!
//! They connect to the named pipe [`PIPE`] and send one JSON object per line, see [`Request`].
//! Each line is answered with `{"ok":true}` or `{"ok":false,"error":"..."}`. What a program has
//! set lasts until it disconnects. If several are connected, the latest one is on top.
//!
//! The interface is off by default, does not use the network and only accepts programs of the
//! same user.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::oled::framebuffer::{FRAME_BYTES, FrameBuffer};
use crate::oled::widgets;
use crate::protocol::lighting::{Color, led_keys};

pub const PIPE: &str = r"\\.\pipe\openapex";

/// Colors by HID usage code, on top of the user's own lighting.
pub type KeyColors = BTreeMap<u8, Color>;

/// One line from a program. Everything is optional; what is missing stays as it is.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    /// Color of all keys, applied before `keys`.
    all: Option<Color>,
    /// Colors by key code, such as `{"0x1A": "#FF0000"}`. Replaces the earlier ones, so `{}`
    /// returns all keys to the user's lighting.
    keys: Option<Keys>,
    /// Text on the display; `""` returns to the user's content.
    text: Option<String>,
    /// Picture for the display: 128x40 pixels, 1 bit each, row by row, as 1280 hex digits.
    frame: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Keys(#[serde(with = "crate::profile::hid_keys")] KeyColors);

/// What one program shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Content {
    colors: KeyColors,
    frame: Option<FrameBuffer>,
}

impl Content {
    fn apply(&mut self, line: &str) -> Result<()> {
        let request: Request = serde_json::from_str(line)?;
        let frame = request.frame.as_deref().map(parse_frame).transpose()?;
        if request.all.is_some() || request.keys.is_some() {
            self.colors = request
                .all
                .into_iter()
                .flat_map(|color| led_keys().map(move |hid| (hid, color)))
                .chain(request.keys.into_iter().flat_map(|keys| keys.0))
                .collect();
        }
        if let Some(text) = request.text {
            self.frame = (!text.is_empty()).then(|| widgets::render_text(&text));
        }
        if frame.is_some() {
            self.frame = frame;
        }
        Ok(())
    }
}

fn parse_frame(hex: &str) -> Result<FrameBuffer> {
    ensure!(
        hex.len() == FRAME_BYTES * 2 && hex.is_ascii(),
        "a frame needs {} hex digits",
        FRAME_BYTES * 2
    );
    let mut bytes = [0; FRAME_BYTES];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).context("invalid hex digit")?;
    }
    Ok(FrameBuffer::from_bytes(bytes))
}

fn reply(result: &Result<()>) -> String {
    let mut line = match result {
        Ok(()) => serde_json::json!({ "ok": true }),
        Err(error) => serde_json::json!({ "ok": false, "error": format!("{error:#}") }),
    }
    .to_string();
    line.push('\n');
    line
}

#[cfg(windows)]
mod imp {
    use std::collections::BTreeMap;
    use std::fs::{File, OpenOptions};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, anyhow};
    use crossbeam_channel::Sender;
    use windows_sys::Win32::Foundation::{
        ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::IO::CancelIoEx;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    use super::{Content, KeyColors, reply};
    use crate::hid::HidCommand;
    use crate::oled::engine::OledCommand;

    /// Longest accepted line.
    const MAX_LINE: u64 = 64 * 1024;
    /// Programs connected at the same time.
    const MAX_CLIENTS: usize = 16;
    /// Full access for the owner of the pipe and the system, nothing for anybody else.
    const ACCESS: &str = "D:P(A;;GA;;;OW)(A;;GA;;;SY)";

    struct Client {
        /// Raw handle of the connection, to interrupt a waiting read.
        handle: usize,
        content: Content,
    }

    struct Shared {
        stop: AtomicBool,
        /// Ordered by age.
        clients: Mutex<BTreeMap<u64, Client>>,
        hid: Sender<HidCommand>,
        oled: Sender<OledCommand>,
    }

    impl Shared {
        fn clients(&self) -> MutexGuard<'_, BTreeMap<u64, Client>> {
            self.clients.lock().unwrap_or_else(PoisonError::into_inner)
        }

        /// Shows the combined content of all programs. The caller holds the lock, so that updates
        /// cannot overtake each other.
        fn publish(&self, clients: &BTreeMap<u64, Client>) {
            let _ = self
                .hid
                .send(HidCommand::SetRemoteColors(merged_colors(clients)));
            let frame = clients
                .values()
                .rev()
                .find_map(|client| client.content.frame.clone());
            let _ = self.oled.send(OledCommand::SetRemote(frame.map(Box::new)));
        }
    }

    fn merged_colors(clients: &BTreeMap<u64, Client>) -> KeyColors {
        clients
            .values()
            .flat_map(|client| client.content.colors.clone())
            .collect()
    }

    /// The running interface. Dropping it disconnects all programs.
    pub struct RemoteServer {
        shared: Arc<Shared>,
        pipe: String,
        thread: Option<JoinHandle<()>>,
    }

    impl RemoteServer {
        pub fn spawn(
            pipe: &str,
            hid: Sender<HidCommand>,
            oled: Sender<OledCommand>,
        ) -> Result<Self> {
            let shared = Arc::new(Shared {
                stop: AtomicBool::new(false),
                clients: Mutex::default(),
                hid,
                oled,
            });
            // Fails if another program already owns the name.
            let first = create(pipe, true)?;
            let thread = std::thread::Builder::new()
                .name("remote".into())
                .spawn({
                    let (shared, pipe) = (Arc::clone(&shared), pipe.to_owned());
                    move || accept(&shared, &pipe, first)
                })
                .context("cannot start the interface")?;
            Ok(Self {
                shared,
                pipe: pipe.to_owned(),
                thread: Some(thread),
            })
        }

        /// Colors of all connected programs.
        pub fn colors(&self) -> KeyColors {
            merged_colors(&self.shared.clients())
        }
    }

    impl Drop for RemoteServer {
        fn drop(&mut self) {
            self.shared.stop.store(true, Ordering::SeqCst);
            // A connection ends the waiting of the accept thread. It fails while the thread is
            // between two instances of the pipe, so repeat it.
            if let Some(thread) = self.thread.take() {
                while !thread.is_finished() {
                    let _ = OpenOptions::new().read(true).open(&self.pipe);
                    std::thread::sleep(Duration::from_millis(2));
                }
                let _ = thread.join();
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                {
                    let clients = self.shared.clients();
                    if clients.is_empty() {
                        return;
                    }
                    for client in clients.values() {
                        // SAFETY: a client removes itself, under this lock, before it closes the
                        // handle.
                        unsafe { CancelIoEx(client.handle as _, std::ptr::null()) };
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn create(pipe: &str, first: bool) -> Result<File> {
        let name: Vec<u16> = std::ffi::OsStr::new(pipe)
            .encode_wide()
            .chain([0])
            .collect();
        let only_first = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        let access: Vec<u16> = ACCESS.encode_utf16().chain([0]).collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: the text is terminated and the descriptor is freed below.
        let converted = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                access.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if converted == 0 {
            return Err(std::io::Error::last_os_error()).context("cannot restrict the interface");
        }
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: the name is terminated; `security` and its descriptor outlive the call.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | only_first,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &security,
            )
        };
        let error = std::io::Error::last_os_error();
        // SAFETY: allocated by the conversion above and not used any more.
        unsafe { LocalFree(descriptor) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(error).with_context(|| format!("cannot open the interface {pipe}"));
        }
        // SAFETY: the handle is valid and owned by nobody else.
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    fn accept(shared: &Arc<Shared>, name: &str, mut pipe: File) {
        for id in 0.. {
            // SAFETY: the handle is valid; without OVERLAPPED the call waits.
            let connected = unsafe {
                ConnectNamedPipe(pipe.as_raw_handle(), std::ptr::null_mut()) != 0
                    || GetLastError() == ERROR_PIPE_CONNECTED
            };
            if shared.stop.load(Ordering::SeqCst) {
                return;
            }
            let next = match create(name, false) {
                Ok(next) => next,
                Err(error) => {
                    log::error!("{error:#}");
                    return;
                }
            };
            let client = std::mem::replace(&mut pipe, next);
            // Closes the connection right away if there are too many.
            if connected && shared.clients().len() < MAX_CLIENTS {
                shared.clients().insert(
                    id,
                    Client {
                        handle: client.as_raw_handle() as usize,
                        content: Content::default(),
                    },
                );
                let connection = Connection {
                    shared: Arc::clone(shared),
                    id,
                    pipe: BufReader::new(client),
                };
                // If this fails, the connection is dropped, which also removes the client.
                if let Err(error) = std::thread::Builder::new()
                    .name("remote-client".into())
                    .spawn(move || {
                        let mut connection = connection;
                        serve(&connection.shared, id, &mut connection.pipe);
                    })
                {
                    log::error!("cannot serve a program: {error}");
                }
            }
        }
    }

    /// Removes the client before the pipe is closed.
    struct Connection {
        shared: Arc<Shared>,
        id: u64,
        pipe: BufReader<File>,
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let mut clients = self.shared.clients();
            clients.remove(&self.id);
            self.shared.publish(&clients);
        }
    }

    fn serve(shared: &Shared, id: u64, client: &mut BufReader<File>) {
        let mut line = String::new();
        while !shared.stop.load(Ordering::SeqCst) {
            line.clear();
            match client.by_ref().take(MAX_LINE).read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let too_long = !line.ends_with('\n') && line.len() as u64 == MAX_LINE;
            let text = line.trim_start_matches('\u{FEFF}').trim();
            if text.is_empty() {
                continue;
            }
            let result = if too_long {
                Err(anyhow!("the line is too long"))
            } else {
                let mut clients = shared.clients();
                let result = clients
                    .get_mut(&id)
                    .context("disconnected")
                    .and_then(|client| client.content.apply(text));
                if result.is_ok() {
                    shared.publish(&clients);
                }
                result
            };
            if client
                .get_mut()
                .write_all(reply(&result).as_bytes())
                .is_err()
                || too_long
            {
                return;
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use crossbeam_channel::Sender;

    pub struct RemoteServer;

    impl RemoteServer {
        pub fn spawn(
            _: &str,
            _: Sender<crate::hid::HidCommand>,
            _: Sender<crate::oled::engine::OledCommand>,
        ) -> anyhow::Result<Self> {
            anyhow::bail!("not supported on this system")
        }
        pub fn colors(&self) -> super::KeyColors {
            super::KeyColors::default()
        }
    }
}

pub use imp::RemoteServer;

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color::new(255, 0, 0);
    const BLUE: Color = Color::new(0, 0, 255);

    #[test]
    fn requests_change_only_what_they_name() {
        let mut content = Content::default();
        content
            .apply(r##"{"all":"#0000FF","keys":{"0x1A":"#FF0000"},"text":"Hi"}"##)
            .unwrap();
        assert_eq!(content.colors[&0x1A], RED);
        assert_eq!(content.colors[&0x04], BLUE);
        let text = content.frame.clone().unwrap();
        assert!(text.lit_pixels() > 0);

        content.apply(r#"{"keys":{}}"#).unwrap();
        assert!(content.colors.is_empty());
        assert_eq!(content.frame, Some(text));
        let hex = "80".repeat(FRAME_BYTES);
        content.apply(&format!(r#"{{"frame":"{hex}"}}"#)).unwrap();
        assert!(content.frame.as_ref().unwrap().get(0, 0));
        content.apply(r#"{"text":""}"#).unwrap();
        assert_eq!(content, Content::default());
    }

    #[test]
    fn invalid_requests_change_nothing() {
        let mut content = Content::default();
        for line in [
            "hello",
            r#"{"color":"red"}"#,
            r##"{"keys":{"W":"#FF0000"}}"##,
            r#"{"text":"x","frame":"00"}"#,
        ] {
            assert!(content.apply(line).is_err(), "{line}");
            assert_eq!(content, Content::default());
        }
    }

    #[test]
    #[cfg(windows)]
    fn programs_connect_share_and_disconnect() {
        use std::fs::{File, OpenOptions};
        use std::io::{BufRead, BufReader, Write};
        use std::time::Duration;

        use crate::hid::HidCommand;

        let pipe = format!(r"\\.\pipe\openapex-test-{}", std::process::id());
        let (hid, colors) = crossbeam_channel::unbounded();
        let (oled, _frames) = crossbeam_channel::unbounded();
        let server = RemoteServer::spawn(&pipe, hid.clone(), oled.clone()).unwrap();
        assert!(RemoteServer::spawn(&pipe, hid.clone(), oled.clone()).is_err());

        let connect = || {
            // The next instance of the pipe appears a moment after the last connection.
            for _ in 0..200 {
                if let Ok(file) = OpenOptions::new().read(true).write(true).open(&pipe) {
                    return BufReader::new(file);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("cannot connect");
        };
        let ask = |client: &mut BufReader<File>, line: &str| {
            client
                .get_mut()
                .write_all(format!("{line}\n").as_bytes())
                .unwrap();
            let mut answer = String::new();
            client.read_line(&mut answer).unwrap();
            answer.contains("true")
        };
        let mut first = connect();
        assert!(ask(
            &mut first,
            r##"{"keys":{"0x1A":"#FF0000","0x04":"#FF0000"}}"##
        ));
        let mut second = connect();
        assert!(ask(&mut second, r##"{"keys":{"0x1A":"#0000FF"}}"##));
        assert!(!ask(&mut second, "nonsense"));
        assert_eq!(server.colors(), [(0x04, RED), (0x1A, BLUE)].into());

        drop(second);
        let expected: KeyColors = [(0x04, RED), (0x1A, RED)].into();
        let last = std::iter::from_fn(|| colors.recv_timeout(Duration::from_secs(1)).ok())
            .filter_map(|command| match command {
                HidCommand::SetRemoteColors(colors) => Some(colors),
                _ => None,
            })
            .skip(1)
            .find(|colors| *colors == expected);
        assert!(last.is_some());

        // Stopping disconnects the waiting client and frees the name.
        drop(server);
        assert!(matches!(
            colors.try_iter().last(),
            Some(HidCommand::SetRemoteColors(colors)) if colors.is_empty()
        ));
        drop(RemoteServer::spawn(&pipe, hid, oled).unwrap());
    }
}
