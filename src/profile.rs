//! Profiles (`*.openapex`) and the application's own files.
//!
//! A profile is a JSON document. Every section is optional; a missing section leaves the
//! corresponding settings alone, which allows profiles that only contain colors, for example.
//! The README documents the format.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::analog::calibration::Spans;
use crate::effects::{BrokenLeds, LightingConfig};
use crate::gamepad::ControllerConfig;
use crate::oled::convert::ConvertOptions;
use crate::oled::engine::OledSource;
use crate::oled::playback::SPEED_RANGE;
use crate::oled::wear::WearMap;
use crate::protocol::actuation::{ActuationConfig, KeyActuation, MAX_MM, MIN_MM};
use crate::protocol::keys::{Layout, actuation_keys};

/// File extension of profiles, without the dot.
pub const EXTENSION: &str = "openapex";

const FORMAT: &str = "openapex-profile";
const VERSION: u32 = 1;
/// Real profiles have a few kilobytes; do not read a video that was picked by accident.
const MAX_FILE_SIZE: u64 = 1024 * 1024;

const SESSION_FILE: &str = "last-session.openapex";
const SETTINGS_FILE: &str = "settings.json";

/// Everything a profile can contain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lighting: Option<LightingSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actuation: Option<ActuationSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oled: Option<OledSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<ControllerConfig>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingSection {
    /// `false` leaves the keyboard's own lighting on.
    pub enabled: bool,
    #[serde(flatten)]
    pub colors: LightingConfig,
}

impl Default for LightingSection {
    fn default() -> Self {
        Self {
            enabled: true,
            colors: LightingConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActuationSection {
    /// Send the values to the keyboard. `false` only fills in the controls.
    pub apply: bool,
    #[serde(flatten)]
    pub config: ActuationConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OledSection {
    pub send_to_keyboard: bool,
    pub source: OledSource,
    pub text: String,
    /// Show seconds wherever the time is shown.
    pub clock_seconds: bool,
    /// The GIF itself is not embedded.
    pub gif: Option<PathBuf>,
    #[serde(rename = "loop")]
    pub looping: bool,
    pub speed: f32,
    /// `null` turns the cap off.
    pub fps_cap: Option<u32>,
    pub convert: ConvertOptions,
}

impl Default for OledSection {
    fn default() -> Self {
        Self {
            send_to_keyboard: true,
            source: OledSource::default(),
            text: "OpenApex".into(),
            clock_seconds: true,
            gif: None,
            looping: true,
            speed: 1.0,
            fps_cap: Some(30),
            convert: ConvertOptions::default(),
        }
    }
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Serialize)]
struct Document<'a> {
    format: &'static str,
    version: u32,
    #[serde(flatten)]
    profile: &'a Profile,
}

impl Profile {
    pub fn to_json(&self) -> Result<String> {
        let mut json = serde_json::to_string_pretty(&Document {
            format: FORMAT,
            version: VERSION,
            profile: self,
        })?;
        json.push('\n');
        Ok(json)
    }

    pub fn from_json(json: &str) -> Result<Self> {
        // Some editors add a byte order mark.
        let json = json.trim_start_matches('\u{FEFF}');
        // Check the header first: other versions may not match the structure below.
        let header: Header = serde_json::from_str(json).context("not an OpenApex profile")?;
        if header.format != FORMAT {
            bail!("not an OpenApex profile");
        }
        if header.version != VERSION {
            bail!(
                "profile version {} is not supported by this version of OpenApex",
                header.version
            );
        }
        let mut profile: Self = serde_json::from_str(json).context("invalid profile")?;
        profile.sanitize();
        Ok(profile)
    }

    /// Profiles may be edited by hand or come from other people; bring values into range.
    fn sanitize(&mut self) {
        if let Some(lighting) = &mut self.lighting {
            lighting.colors.sanitize();
        }
        if let Some(controller) = &mut self.controller {
            controller.sanitize();
        }
        if let Some(ActuationSection { config, .. }) = &mut self.actuation {
            let known: BTreeSet<u8> = actuation_keys().collect();
            config.per_key.retain(|hid, _| known.contains(hid));
            let clamp = |key: &mut KeyActuation| {
                key.actuation_mm = key.actuation_mm.clamp(MIN_MM, MAX_MM);
                key.sensitivity_mm = key.sensitivity_mm.clamp(MIN_MM, MAX_MM);
            };
            clamp(&mut config.global);
            config.per_key.values_mut().for_each(clamp);
        }
        if let Some(oled) = &mut self.oled {
            oled.speed = oled.speed.clamp(SPEED_RANGE.0, SPEED_RANGE.1);
            oled.fps_cap = oled.fps_cap.map(|fps| fps.clamp(1, 60));
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        read(path)
            .and_then(|json| Self::from_json(&json))
            .with_context(|| format!("Cannot load {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.to_json()
            .and_then(|json| write(path, &json))
            .with_context(|| format!("Cannot save {}", path.display()))
    }
}

/// Color scheme of the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Follow Windows.
    #[default]
    System,
    Dark,
    Light,
}

/// What is known about one keyboard model of the user.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyboardSettings {
    /// Layout recognized the last time the sensors were read.
    pub layout: Option<Layout>,
    #[serde(with = "hid_keys")]
    pub calibration: Spans,
    /// LEDs the user marked as broken.
    #[serde(with = "hid_keys")]
    pub broken_leds: BrokenLeds,
}

/// Loads a profile while a program is in the foreground.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRule {
    /// File name of the program, such as `game.exe`.
    pub program: String,
    pub profile: PathBuf,
}

/// Application settings that do not belong into a profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: ThemeMode,
    /// Index into the accent colors of the UI.
    pub accent: usize,
    /// Closing the window keeps the application in the tray.
    pub close_to_tray: bool,
    /// The navigation shows only icons.
    pub sidebar_collapsed: bool,
    /// Shows the pages for device details and raw HID access.
    pub developer: bool,
    /// Physical layout chosen by the user; `None` detects it.
    pub layout: Option<Layout>,
    /// Windows keyboard layout for the key labels; `None` follows the active one.
    pub labels: Option<u32>,
    /// Turn lighting and display dark after this many minutes without input.
    pub idle_minutes: Option<u32>,
    /// Moves the picture on the display against burn-in.
    pub oled_protection: bool,
    pub keyboards: BTreeMap<u16, KeyboardSettings>,
    pub app_rules: Vec<AppRule>,
    /// Profiles in the tray menu and for the key combinations.
    pub quick_profiles: Vec<PathBuf>,
    /// Switch between them with Ctrl+Alt+Page Up/Down.
    pub hotkeys: bool,
    /// Other programs may set colors and the display, see [`crate::remote`].
    pub remote_control: bool,
    /// Ask GitHub for a newer version once per start.
    pub check_updates: bool,
    /// Profile to load at startup instead of the last session.
    pub startup_profile: Option<PathBuf>,
    /// PIDs for which the user allowed experimental writes. Deliberately not part of profiles:
    /// a profile from somebody else must not be able to give this consent.
    pub experimental_models: BTreeSet<u16>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            accent: 0,
            close_to_tray: true,
            sidebar_collapsed: false,
            developer: false,
            layout: None,
            labels: None,
            idle_minutes: None,
            oled_protection: true,
            keyboards: BTreeMap::new(),
            app_rules: Vec::new(),
            quick_profiles: Vec::new(),
            hotkeys: false,
            remote_control: false,
            check_updates: false,
            startup_profile: None,
            experimental_models: BTreeSet::new(),
        }
    }
}

/// Directory with the application's own files.
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The folder `data` next to the program if it exists (portable version), otherwise
    /// `%APPDATA%\OpenApex`.
    pub fn default_dir() -> PathBuf {
        let portable = std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name("data"))
            .filter(|dir| dir.is_dir());
        if let Some(dir) = portable {
            return dir;
        }
        std::env::var_os("APPDATA")
            .map_or_else(std::env::temp_dir, PathBuf::from)
            .join("OpenApex")
    }

    /// Settings of the previous run, or `None` on the first start.
    pub fn load_session(&self) -> Result<Option<Profile>> {
        self.load(SESSION_FILE, Profile::from_json)
    }

    pub fn save_session(&self, profile: &Profile) -> Result<()> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("Cannot create {}", self.dir.display()))?;
        profile.save(&self.dir.join(SESSION_FILE))
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        self.load(SETTINGS_FILE, parse)
            .map(Option::unwrap_or_default)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let path = self.dir.join(SETTINGS_FILE);
        std::fs::create_dir_all(&self.dir)
            .map_err(Into::into)
            .and_then(|()| Ok(serde_json::to_string_pretty(settings)?))
            .and_then(|json| write(&path, &json))
            .with_context(|| format!("Cannot save {}", path.display()))
    }

    /// How long each pixel of a keyboard's display was lit, or `None` if it was never recorded.
    pub fn load_wear(&self, pid: u16) -> Result<Option<WearMap>> {
        self.load(&wear_file(pid), parse)
    }

    pub fn save_wear(&self, pid: u16, wear: &WearMap) -> Result<()> {
        let path = self.dir.join(wear_file(pid));
        std::fs::create_dir_all(&self.dir)
            .map_err(Into::into)
            .and_then(|()| Ok(serde_json::to_string(wear)?))
            .and_then(|json| write(&path, &json))
            .with_context(|| format!("Cannot save {}", path.display()))
    }

    /// Reads a file. One that cannot be used is renamed, so that saving does not destroy it.
    fn load<T>(&self, name: &str, parse: impl Fn(&str) -> Result<T>) -> Result<Option<T>> {
        let path = self.dir.join(name);
        if !path.exists() {
            return Ok(None);
        }
        read(&path)
            .and_then(|json| parse(&json))
            .map(Some)
            .inspect_err(|_| {
                let backup = self.dir.join(format!("{name}.invalid"));
                if let Err(error) = std::fs::rename(&path, backup) {
                    log::warn!("cannot rename {}: {error}", path.display());
                }
            })
            .with_context(|| format!("Cannot load {}", path.display()))
    }
}

fn wear_file(pid: u16) -> String {
    format!("oled-wear-{pid:04X}.json")
}

fn parse<T: DeserializeOwned>(json: &str) -> Result<T> {
    Ok(serde_json::from_str(json)?)
}

fn read(path: &Path) -> Result<String> {
    if std::fs::metadata(path)?.len() > MAX_FILE_SIZE {
        bail!("the file is too large");
    }
    Ok(std::fs::read_to_string(path)?)
}

/// Replaces a file in one step, so that a crash never leaves half of it behind.
fn write(path: &Path, text: &str) -> Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temporary);
    })?;
    Ok(())
}

/// Appends the profile extension unless the name already has it.
pub fn with_extension(path: PathBuf) -> PathBuf {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
    {
        return path;
    }
    let mut name = path.into_os_string();
    name.push(".");
    name.push(EXTENSION);
    name.into()
}

/// (De)serializes one HID usage code as `"0x1A"`.
pub(crate) mod hid_key {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn parse(text: &str) -> Option<u8> {
        let digits = text.strip_prefix("0x")?;
        u8::from_str_radix(digits, 16).ok()
    }

    pub fn serialize<S: Serializer>(hid: &u8, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("0x{hid:02X}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| D::Error::custom(format!("invalid key code {text:?}")))
    }
}

/// (De)serializes maps keyed by HID usage code with keys like `"0x1A"`.
pub(crate) mod hid_keys {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<S: Serializer, T: Serialize>(
        map: &BTreeMap<u8, T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            map.iter()
                .map(|(hid, value)| (format!("0x{hid:02X}"), value)),
        )
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<u8, T>, D::Error> {
        BTreeMap::<String, T>::deserialize(deserializer)?
            .into_iter()
            .map(|(key, value)| {
                super::hid_key::parse(&key)
                    .map(|hid| (hid, value))
                    .ok_or_else(|| D::Error::custom(format!("invalid key code {key:?}")))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::BrokenLed;
    use crate::protocol::lighting::Color;

    /// A fresh directory that is removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("openapex-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn full_profile() -> Profile {
        let mut lighting = LightingSection::default();
        lighting.colors.base = Color::new(0, 0, 255);
        lighting.colors.per_key.insert(0x1A, Color::new(255, 0, 0));
        let mut actuation = ActuationSection {
            apply: true,
            ..Default::default()
        };
        actuation.config.per_key.insert(
            0x04,
            KeyActuation {
                actuation_mm: 0.4,
                rapid_trigger: true,
                sensitivity_mm: 0.3,
            },
        );
        Profile {
            lighting: Some(lighting),
            actuation: Some(actuation),
            oled: Some(OledSection {
                source: OledSource::Gif,
                gif: Some(r"C:\gifs\cat.gif".into()),
                fps_cap: None,
                ..Default::default()
            }),
            controller: Some(ControllerConfig {
                enabled: true,
                bindings: ControllerConfig::racing(),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn round_trip() {
        let profile = full_profile();
        let json = profile.to_json().unwrap();
        assert!(json.contains(r##""0x1A": "#FF0000""##), "{json}");
        assert_eq!(Profile::from_json(&json).unwrap(), profile);
    }

    #[test]
    fn missing_sections_and_fields_are_allowed() {
        let profile = Profile::from_json(
            r##"{"format":"openapex-profile","version":1,"lighting":{"base":"#102030"}}"##,
        )
        .unwrap();
        let lighting = profile.lighting.unwrap();
        assert!(lighting.enabled);
        assert_eq!(lighting.colors.base, Color::new(0x10, 0x20, 0x30));
        assert!(profile.actuation.is_none() && profile.oled.is_none());
    }

    #[test]
    fn values_are_brought_into_range() {
        let profile = Profile::from_json(
            r#"{"format":"openapex-profile","version":1,
                "actuation":{"global":{"actuation_mm":99},
                             "keys":{"0x04":{"sensitivity_mm":-1},"0xFF":{}}},
                "oled":{"speed":1000,"fps_cap":0}}"#,
        )
        .unwrap();
        let config = profile.actuation.unwrap().config;
        assert_eq!(config.global.actuation_mm, MAX_MM);
        assert_eq!(config.per_key[&0x04].sensitivity_mm, MIN_MM);
        assert!(!config.per_key.contains_key(&0xFF));
        let oled = profile.oled.unwrap();
        assert_eq!((oled.speed, oled.fps_cap), (SPEED_RANGE.1, Some(1)));
    }

    #[test]
    fn foreign_files_are_rejected() {
        for json in [
            "",
            "{}",
            r#"{"format":"other","version":1}"#,
            r#"{"format":"openapex-profile","version":2}"#,
            r#"{"format":"openapex-profile","version":1,"lighting":{"base":"red"}}"#,
            r#"{"format":"openapex-profile","version":1,"lighting":{"keys":{"W":"FF0000"}}}"#,
        ] {
            assert!(Profile::from_json(json).is_err(), "{json}");
        }
    }

    #[test]
    fn session_and_settings_survive_a_restart() {
        let dir = TempDir::new("restart");
        let store = Store::new(dir.0.clone());
        assert!(store.load_session().unwrap().is_none());
        assert_eq!(store.load_settings().unwrap(), AppSettings::default());

        let settings = AppSettings {
            startup_profile: Some("a.openapex".into()),
            experimental_models: [0x1610].into(),
            keyboards: BTreeMap::from([(
                0x1610,
                KeyboardSettings {
                    layout: Some(Layout::Iso),
                    calibration: Spans::from([(0x1A, 2500)]),
                    broken_leds: BrokenLeds::from([(
                        0x04,
                        BrokenLed {
                            red: true,
                            ..Default::default()
                        },
                    )]),
                },
            )]),
            ..Default::default()
        };
        // Saving twice covers replacing an existing file.
        for _ in 0..2 {
            store.save_session(&full_profile()).unwrap();
            store.save_settings(&settings).unwrap();
        }
        assert_eq!(store.load_session().unwrap(), Some(full_profile()));
        assert_eq!(store.load_settings().unwrap(), settings);
    }

    #[test]
    fn unreadable_session_is_kept_as_backup() {
        let dir = TempDir::new("backup");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join(SESSION_FILE), "broken").unwrap();
        let store = Store::new(dir.0.clone());
        assert!(store.load_session().is_err());
        assert!(store.load_session().unwrap().is_none());
        let backup = dir.0.join(format!("{SESSION_FILE}.invalid"));
        assert_eq!(std::fs::read_to_string(backup).unwrap(), "broken");
    }

    #[test]
    fn extension_is_added_once() {
        assert_eq!(with_extension("a".into()), Path::new("a.openapex"));
        assert_eq!(with_extension("v1.2".into()), Path::new("v1.2.openapex"));
        assert_eq!(with_extension("a.OpenApex".into()), Path::new("a.OpenApex"));
    }
}
