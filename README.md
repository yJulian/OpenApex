<img src="assets/logo-256.png" width="96" alt="">

# OpenApex

A native, lightweight replacement for SteelSeries GG on Windows, written in Rust with
[GPUI](https://crates.io/crates/gpui). One process, no web view, no web server, no admin rights.
Only the optional virtual controller needs a driver.

> Prototype. Not affiliated with or endorsed by SteelSeries.

- **Lighting:** animated backgrounds (rainbow, aurora, fire, music and more) with your own palettes,
  effects on key presses, and a color for every key. A key can show
  a muted microphone. The keyboard's own lighting can be restored at any time.
- **Controller:** analog keys drive the sticks, triggers and buttons of a virtual Xbox 360 controller.
  A key can do something extra when it is pressed all the way.
- **OLED:** clock, CPU/RAM, text and GIFs on the 128x40 display, with a live preview. Keeps running in
  the tray after the window is closed. Moves the picture against burn-in.
- **Analog Monitor:** live travel of every analog key in % and mm, with guided calibration.
- **Actuation:** 0.1–4.0 mm globally or per key, and Rapid Trigger where the command is known. Can measure
  how deep you press the keys and suggest a matching depth for typing or gaming.
- **Profiles:** save all settings to a file, pick one for every start, tie one to a program, or
  switch in the tray menu and with Ctrl+Alt+Page Up/Down.
- **Remote control:** scripts and other programs can set key colors and the display.
- **Your keyboard on screen:** ANSI, ISO or JIS is detected; labels follow the Windows layout.
- **Settings:** dark and light mode, accent color, autostart, lights off when idle.
- **Developer pages** (switch in the settings): HID interfaces and a console for raw reports.
- **Simulated keyboard:** everything above works without hardware.

## Supported keyboards

| PID | Model | OLED | Analog | Actuation | Rapid Trigger | Lighting |
|---|---|---|---|---|---|---|
| `0x1610` | Apex Pro (Gen 1) | yes | yes | yes | – | yes |
| `0x1614` | Apex Pro TKL (Gen 1) | yes | yes | yes | – | yes |
| `0x1628` | Apex Pro TKL (2023) | yes | yes | yes | experimental | yes |
| `0x1640` | Apex Pro (Gen 3) | yes | experimental | experimental | experimental | yes |
| `0x1642` | Apex Pro TKL (Gen 3) | yes | experimental | yes | yes | yes |
| `0x1644`, `0x1646` | Apex Pro TKL Wireless (Gen 3) | experimental | – | – | – | yes |
| `0x1630`, `0x1632`, `0x161E`, `0x1648`, others | | – | – | – | – | – |

*yes* means that the projects listed under [Credits](#credits) document the command for that exact
model. *Experimental* means that it is derived from a sibling model. OpenApex itself has only been run
on a `0x1610` with firmware 4.16.6: detection, analog read-out, OLED, lighting and actuation. The virtual controller has
so far only been tested with the simulated keyboard.

Devices without a profile are listed and can be used in the console. OpenApex never sends anything to
them on its own.

## Install

Download a version from the [releases](https://github.com/yJulian/OpenApex/releases).

**Portable:** unpack `OpenApex-<version>-portable.zip` anywhere and start `openapex.exe`. Settings stay in
its `data` folder.

**Installer:** run `OpenApex-<version>-setup.exe`. It installs to `%LOCALAPPDATA%\Programs\OpenApex` for the current user
and opens `.openapex` files with OpenApex. Uninstalling keeps your settings in `%APPDATA%\OpenApex`. 

The files are not signed, so Windows SmartScreen may warn about them.

To build both yourself, install [Inno Setup](https://jrsoftware.org/isinfo.php), compile the program as
described below and run `installer\package.ps1`. The result is in `target\installer`.

## Build

You need:

1. [Rust](https://rustup.rs). `rust-toolchain.toml` selects the version. The **MSVC** host is required:
   `rustup set default-host x86_64-pc-windows-msvc`.
2. [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the
   workload *Desktop development with C++*, including a Windows 10 or 11 SDK. GPUI needs the SDK; it
   renders with Direct3D 11.

```powershell
cargo run --release              # connects to the first supported keyboard
cargo run --release -- --mock    # simulated keyboard
cargo test
```

| Option | Effect |
|---|---|
| `--mock` | Start with the simulated keyboard |
| `--minimized` | Start in the tray, for example from autostart |
| `--gif <file>` | Play a GIF right away |
| `<file>` or `--profile <file>` | Open this profile, in the running instance if there is one |
| `--quit` | Ask the running instance to quit and wait for it |
| `--data-dir <dir>` | Keep settings here instead of in `%APPDATA%\OpenApex` |

Set `RUST_LOG=openapex=debug` for more log output (debug builds only; release builds have no console).

Quit SteelSeries GG before using OpenApex. Otherwise both programs write to the display and read each
other's replies.

### Releasing a version

GitHub Actions checks every push to `main`. To publish a version, raise `version` in `Cargo.toml`, run
`cargo check` so that `Cargo.lock` follows, commit, then push a matching tag:

```powershell
git tag v0.2.0
git push origin main v0.2.0
```

The release workflow compares the tag with `Cargo.toml`, runs the checks, builds the installer and the
portable version, and publishes them as a new release. A stage only starts if the one before succeeded.
Started by hand, it stops after the build and keeps the files with the run.

## Calibration

Sensors differ from key to key, and many never reach the range OpenApex assumes at first. *Analog >
Calibrate keys* measures each key: press every key firmly once, then finish. Full travel is reached
slightly before the measured end, so that 100 % is always possible. The result is stored on the computer
per keyboard model, not on the keyboard, and also applies to the virtual controller.

## Burn-in protection

Pixels of an OLED get darker the longer they are lit. OpenApex records how long each pixel of the
display was on, and once a minute moves the picture to where it adds the least to worn pixels. Clock,
text and pictures of other programs are never cut off; of a GIF, up to two pixels may leave the display
on each side. *Display > Burn-in protection* shows the record and turns the movement off.

The record is stored per keyboard model in `oled-wear-<PID>.json` in the settings folder. Quit OpenApex and
delete the file to start over, for example with a new keyboard. Time in which the keyboard shows its own
picture is not known and therefore not counted. *Settings > When idle* protects the display even better.

## Broken LEDs

Single red, green or blue LEDs of these keyboards fail over time, and purple on such a key becomes plain
blue. *Settings > Check LEDs* lights all keys red, green and blue in turn; click the keys that stay
dark. Starlight, Rain, Music and the key press effects then leave out a key whose color needs a broken LED.
Effects that light all keys, such as the rainbows, and key presses in rainbow colors are not changed. The marks are stored in
`settings.json` per keyboard model, not in profiles.

## Virtual controller

Install the [ViGEmBus](https://github.com/nefarius/ViGEmBus/releases) driver, open *Controller*, pick a
preset or bind keys, and switch it on. Notes:

- Keys keep typing. Unbind them in the game, or use a game that accepts both inputs at once.
- Opposite directions cancel each other out.
- If the keyboard stops answering, everything is released after 0.3 seconds.
- Some anti-cheat systems do not allow virtual controllers. Check the rules of your game.

## Remote control

Turn on *Settings > Allow other programs to control the keyboard*. OpenApex then listens on the named pipe
`\\.\pipe\openapex`, which only programs of the same user can open. Send one JSON object per line (UTF-8) and
read one line as the answer: `{"ok":true}` or `{"ok":false,"error":"..."}`.

```json
{ "all": "#000000", "keys": { "0x1A": "#FF0000" }, "text": "Hello" }
```

| Field | Meaning |
|---|---|
| `all` | Color of every key |
| `keys` | Colors by HID usage code. Replaces what the program has set before; `{}` clears it. |
| `text` | Text on the display; `""` returns to your own content |
| `frame` | Picture instead of text: 128x40 pixels, 1 bit each, row by row, as 1280 hex digits |

Every field is optional. When the program disconnects, your own lighting and display return.
[`examples/remote.ps1`](examples/remote.ps1) shows the processor load in 30 lines.

## Profiles

OpenApex saves its settings on exit, and about two seconds after a change so that they survive a
shutdown of Windows. The next start restores them, unless a startup profile is selected in the
*Profiles* page: then that file is loaded every time, and changes only last if you save them to it.

Profiles are JSON files with the extension `.openapex`:

```json
{
  "format": "openapex-profile",
  "version": 1,
  "lighting": {
    "enabled": true,
    "base": "#0000FF",
    "keys": { "0x1A": "#FF0000" },
    "effect": { "kind": "breathing", "speed": 0.5, "reverse": false },
    "palette": ["#FF3C00", "#6E00C8"],
    "indicators": { "mic_muted": { "key": "0x48", "color": "#FF0000" } },
    "press": { "kind": "ripple", "color": "#FFFFFF", "rainbow": false, "speed": 0.5 },
    "brightness": 1.0
  },
  "controller": {
    "enabled": false,
    "keys": { "0x1A": "left_up", "0x2C": "a" },
    "deep_keys": { "0x1A": "left_stick" }, "deep_point": 0.85,
    "start": 0.08, "end": 0.9, "curve": 1.0, "button_point": 0.4
  },
  "actuation": {
    "apply": true,
    "global": { "actuation_mm": 1.8, "rapid_trigger": false, "sensitivity_mm": 0.2 },
    "keys": { "0x1A": { "actuation_mm": 0.4 } }
  },
  "oled": {
    "send_to_keyboard": true,
    "source": "gif",
    "text": "OpenApex",
    "clock_seconds": true,
    "gif": "C:\\gifs\\cat.gif",
    "loop": true,
    "speed": 1.0,
    "fps_cap": 30,
    "convert": { "scale": "fit", "mono": "floyd_steinberg", "threshold": 128, "invert": false }
  }
}
```

- A missing section leaves those settings alone; a missing value gets its default. A file with only
  `lighting` is a color profile.
- `keys` overrides single keys by HID usage code (`0x1A` is W on a US layout).
- `palette` replaces the colors of the rainbow, color cycle, aurora and music effects; empty means built-in.
- `indicators` can be `mic_muted`. The keyboard shows its lock keys on its own.
- `deep_keys` are active in addition to `keys` while a key is pressed beyond `deep_point`.
- `lighting.enabled: false` keeps the keyboard's own lighting.
- `actuation.apply` sends the values to the keyboard. OpenApex only writes `true` if you applied exactly
  these values. Models with experimental support also need the switch on the *Actuation* page. That
  consent is stored on your computer, never in a profile.
- `source` is `system`, `clock`, `text` or `gif`; `scale` is `fit`, `crop` or `stretch`; `mono` is
  `threshold` or `floyd_steinberg`. `fps_cap: null` turns the cap off.
- `clock_seconds` applies to `system` and `clock`.
- GIFs are referenced by path, not embedded.

A file in `%APPDATA%\OpenApex` that cannot be read is renamed to `*.invalid` instead of being overwritten.

## Architecture

```text
 UI thread (GPUI, tray) ──HidCommand──► HID thread ──► keyboard or simulation
        │        ▲                        ▲   │
        │        └──HidEvent──────────────│───┤
        └─OledCommand─► OLED thread ──ShowFrame└─AnalogFrame─► AnalogSink(s)
```

| Path | Content |
|---|---|
| `src/hid/` | Device scan, transports (real, simulated), worker thread |
| `src/protocol/` | Pure encoders and decoders per firmware family, no I/O |
| `src/analog/` | Calibration to 0.0–1.0, distribution to sinks, actuation suggestions |
| `src/oled/` | Framebuffer, GIF decoding, 1-bit conversion, playback, widgets, burn-in protection |
| `src/effects.rs` | Lighting effects, shared by the keyboard and the preview |
| `src/key_events.rs` | Key presses from Windows for the press effects |
| `src/gamepad.rs` | Mapping of keys to the virtual controller |
| `src/audio.rs` | Loudness for the music effect, microphone state |
| `src/remote.rs` | Named pipe for other programs |
| `src/hotkeys.rs`, `src/update.rs` | Global key combinations, search for new versions |
| `src/system.rs` | Windows integration: single instance, autostart, idle time, layouts |
| `src/profile.rs` | Profile format, session and application settings |
| `src/ui/` | One file per page; `mod.rs` contains tests that run without a window |

### Using the analog data

Implement `AnalogSink` and register it with `HidCommand::AddSink`. `src/gamepad.rs` is
the built-in example.

```rust
struct Throttle;

impl AnalogSink for Throttle {
    fn name(&self) -> &str { "throttle" }

    // Runs on the HID thread: do not block. Return false to unregister.
    fn on_frame(&mut self, frame: &AnalogFrame) -> bool {
        if let Some(w) = frame.key(0x1A) { // HID usage of W
            println!("{:.2}", w.depth);    // 0.0 to 1.0
        }
        true
    }

    // Polling stopped or the keyboard is gone: release everything.
    fn on_stream_end(&mut self) {}
}
```

Frames only arrive while polling is enabled with `HidCommand::SetAnalogPolling(true)`. The application
reads the sensors only when something needs them: the virtual controller, the *Key depth* effect, a running
calibration or depth measurement, or a visible page that shows key travel. All other press effects use the key events that Windows
delivers anyway (Raw Input, `src/key_events.rs`) and therefore work for every key.

### Adding a keyboard

Add its PID to `profile_for` in `src/protocol/mod.rs`. If its commands differ, implement
`KeyboardProtocol` next to the existing families in `src/protocol/families.rs`. Mark everything you
have not tried on that exact model as `Experimental`; the UI then asks before writing settings.

## Finding out about unknown keyboards

1. Run `cargo run --example probe`, or open the *Devices* page (enable the
   developer pages in the settings). Note the PID and the collection with usage
   page `0xFFC0`, usage `0x0001`: it carries the commands. The report sizes include the report ID byte.
2. Install [Wireshark](https://www.wireshark.org) with the optional **USBPcap** component and reboot.
3. Start Wireshark as administrator and capture the `USBPcap` interface that lists the keyboard. **Do
   not type passwords while capturing: the trace contains all key presses.**
4. Reconnect the keyboard and find its address with `usb.idVendor == 0x1038`. Then filter with
   `usb.device_address == <n>`.
5. Change exactly **one** setting in SteelSeries GG and look for host-to-device transfers:
   - Feature reports are control transfers: `usbhid.setup.bRequest == 0x09` (SET_REPORT). A `wValue` of
     `0x03xx` means feature and `0x02xx` means output; `xx` is the report ID.
   - Output reports may also use an interrupt OUT endpoint: `usb.transfer_type == 0x01`.
   - Replies are interrupt IN transfers on the same interface.
6. Repeat with a second value and compare the bytes. Setting one key, then another, reveals the
   position of the key code.
7. Replay only commands you understand in the *HID Console*. The first byte is the report ID, `00` on all
   known boards, which is not part of the captured payload.

### Dangerous commands

The console sends whatever you type. Commands seen in vendor traffic or in the referenced projects that
touch flash memory, profiles or the firmware include `02`, `03`, `05`, `75`, `88` and `EB`. `02 01 <file>`
erases a file, possibly the firmware. **Never guess or brute-force opcodes; this can brick the
keyboard.** The read-only requests behind the preset buttons are safe on the families they are named
after.

## Known limits

- Travel in mm is an estimate based on the vendor's threshold table. Without calibration,
  some keys may not reach 100 %.
- Gen 1 boards deliver about 50 samples per second, because one sweep takes five USB round trips.
- Only the 60 % block has analog switches; F-keys, arrows and the numpad are not reported.
- Colors and effects run on the computer (up to 30 updates per second) and are not stored on the keyboard.
- A keyboard does not report the language printed on its keys; the labels come from Windows.
- No Rapid Trigger command is publicly known for Gen 1.
- The keyboard's current settings cannot be read back.
- A few actuation steps have no trustworthy threshold value. The nearest known step is used and shown.

## Credits

The protocol knowledge comes from these projects:
[apex-tux](https://github.com/not-jan/apex-tux),
[apex-analog-mapper](https://github.com/lavindeep/apex-analog-mapper),
[apex-wasd](https://github.com/Akeksi/apex-wasd),
[mdapex](https://github.com/Kaan88/mdapex),
[zunuza/apex-control](https://github.com/zunuza/apex-control),
[Rikearon/apex-control](https://github.com/Rikearon/apex-control),
[OpenRGB](https://gitlab.com/CalcProgrammer1/OpenRGB) (lighting commands; no code was copied),
[websteel](https://github.com/riotw/websteel-pages) and
[SteelSeries-OpenGG](https://github.com/GUHPY/SteelSeries-OpenGG).

## License

MIT or Apache-2.0, at your option.
