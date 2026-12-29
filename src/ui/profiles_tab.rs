//! Saving, loading and the startup profile.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use gpui::{Context, PathPromptOptions, div, prelude::*};

use super::LaunchOptions;
use super::components::{ButtonStyle, button, hint, panel, toggle};
use super::root::RootView;
use super::theme;
use crate::hid::HidCommand;
use crate::hotkeys::Hotkey;
use crate::oled::engine::OledCommand;
use crate::profile::{
    ActuationSection, AppRule, AppSettings, LightingSection, OledSection, Profile, Store,
    with_extension,
};

/// Changes are written this often, so that they also survive a shutdown of Windows.
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(2);

/// Files the settings are stored in.
pub struct ProfileState {
    store: Store,
    pub settings: AppSettings,
    /// The profile the user works with, and its content on disk.
    current: Option<(PathBuf, Profile)>,
    /// Content of the session file.
    session: Option<Profile>,
    next_autosave: Instant,
    /// Why the wanted settings could not be restored.
    pub startup_error: Option<String>,
    /// Set while a program's profile replaces the normal settings.
    rule: Option<ActiveRule>,
}

/// The settings to return to when the program is no longer in the foreground.
struct ActiveRule {
    program: String,
    settings: Profile,
    current: Option<(PathBuf, Profile)>,
}

impl ProfileState {
    pub fn new(options: &LaunchOptions) -> Self {
        Self {
            store: Store::new(options.data_dir.clone().unwrap_or_else(Store::default_dir)),
            settings: AppSettings::default(),
            current: None,
            session: None,
            next_autosave: Instant::now() + AUTOSAVE_INTERVAL,
            startup_error: None,
            rule: None,
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Folder with the application's own files.
    pub fn dir(&self) -> &Path {
        self.store.dir()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

impl RootView {
    /// Restores the settings: `--profile`, else the startup profile, else the last session.
    pub(super) fn restore_settings(&mut self, profile: Option<PathBuf>, cx: &mut Context<Self>) {
        match self.profiles.store.load_settings() {
            Ok(settings) => self.profiles.settings = settings,
            Err(error) => self.profiles.startup_error = Some(format!("{error:#}")),
        }
        let path = profile.or_else(|| self.profiles.settings.startup_profile.clone());
        if let Some(path) = path {
            match self.open_profile(path, cx) {
                Ok(()) => return,
                Err(error) => {
                    self.profiles.startup_error =
                        Some(format!("{error:#}. Using the last settings instead."));
                }
            }
        }
        match self.profiles.store.load_session() {
            Ok(Some(session)) => {
                self.apply_profile(&session, cx);
                self.profiles.session = Some(session);
            }
            Ok(None) => {}
            Err(error) => self.profiles.startup_error = Some(format!("{error:#}")),
        }
    }

    /// All current settings.
    fn snapshot(&self, cx: &Context<Self>) -> Profile {
        let oled = &self.oled;
        Profile {
            lighting: Some(LightingSection {
                enabled: self.lighting.active,
                colors: self.lighting.config.clone(),
            }),
            actuation: Some(ActuationSection {
                // Values that were never sent must not be sent on their own later.
                apply: self.applied_actuation.as_ref() == Some(&self.actuation),
                config: self.actuation.clone(),
            }),
            oled: Some(OledSection {
                send_to_keyboard: oled.streaming,
                source: oled.source,
                text: self.oled_text.read(cx).text().to_owned(),
                clock_seconds: oled.clock_seconds,
                gif: oled.gif_path.clone(),
                looping: oled.looping,
                speed: oled.speed,
                fps_cap: oled.fps_cap,
                convert: oled.convert,
            }),
            controller: Some(self.controller.config.clone()),
        }
    }

    fn apply_profile(&mut self, profile: &Profile, cx: &mut Context<Self>) {
        if let Some(section) = &profile.lighting {
            let was_active = self.lighting.active;
            self.lighting.config = section.colors.clone();
            self.lighting.active = section.enabled;
            self.lighting.selected.clear();
            self.sync_color_controls(cx);
            if section.enabled {
                self.send_hid(HidCommand::SetLighting(Box::new(section.colors.clone())));
            } else if was_active {
                self.send_hid(HidCommand::ReleaseLighting);
            }
        }
        if let Some(section) = &profile.actuation {
            self.actuation = section.config.clone();
            self.selected_keys.clear();
            self.applied_actuation = section.apply.then(|| section.config.clone());
            self.send_applied_actuation();
        }
        // Unchanged content keeps playing instead of starting again.
        if profile.oled != self.snapshot(cx).oled
            && let Some(section) = &profile.oled
        {
            self.apply_oled(section, cx);
        }
        if let Some(config) = &profile.controller {
            self.controller.config = config.clone();
            self.controller.selected.clear();
            self.controller_changed(cx);
        }
        cx.notify();
    }

    fn apply_oled(&mut self, section: &OledSection, cx: &mut Context<Self>) {
        let stopped = self.oled.streaming && !section.send_to_keyboard;
        let oled = &mut self.oled;
        oled.streaming = section.send_to_keyboard;
        oled.source = section.source;
        oled.clock_seconds = section.clock_seconds;
        oled.looping = section.looping;
        oled.speed = section.speed;
        oled.fps_cap = section.fps_cap;
        oled.convert = section.convert;
        oled.gif = None;
        oled.gif_path = section.gif.clone();
        oled.loading = section.gif.clone();
        self.oled_text
            .update(cx, |field, cx| field.set_text(&section.text, cx));

        self.send_oled(OledCommand::SetStreaming(section.send_to_keyboard));
        if stopped {
            self.send_hid(HidCommand::ReleaseOled);
        }
        self.send_oled(OledCommand::SetClockSeconds(section.clock_seconds));
        self.send_oled(OledCommand::SetConvert(section.convert));
        self.send_oled(OledCommand::SetLooping(section.looping));
        self.send_oled(OledCommand::SetSpeed(section.speed));
        self.send_oled(OledCommand::SetFpsCap(section.fps_cap));
        self.send_oled(OledCommand::SetSource(section.source));
        self.send_oled(OledCommand::ClearGif);
        if let Some(path) = &section.gif {
            self.send_oled(OledCommand::LoadGif {
                path: path.clone(),
                show: false,
            });
        }
    }

    /// Loads and applies a profile.
    fn open_profile(&mut self, path: PathBuf, cx: &mut Context<Self>) -> Result<()> {
        let profile = Profile::load(&path)?;
        self.show_info(format!("Loaded {}", file_name(&path)));
        self.apply_profile(&profile, cx);
        // The snapshot also contains sections that the file does not have.
        let content = self.snapshot(cx);
        self.profiles.current = Some((path, content));
        Ok(())
    }

    fn save_profile(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let profile = self.snapshot(cx);
        match profile.save(&path) {
            Ok(()) => {
                self.show_info(format!("Saved {}", file_name(&path)));
                self.profiles.current = Some((path, profile));
            }
            Err(error) => self.show_error(format!("{error:#}")),
        }
        cx.notify();
    }

    /// Writes the session file if anything changed.
    pub(super) fn save_session(&mut self, cx: &mut Context<Self>) {
        let session = match &self.profiles.rule {
            Some(rule) => rule.settings.clone(),
            None => self.snapshot(cx),
        };
        if self.profiles.session.as_ref() == Some(&session) {
            return;
        }
        if let Err(error) = self.profiles.store.save_session(&session) {
            log::error!("{error:#}");
            self.show_error(format!("{error:#}"));
        }
        // Also after an error: try again with the next change instead of every time.
        self.profiles.session = Some(session);
    }

    pub(super) fn autosave(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if now >= self.profiles.next_autosave {
            self.profiles.next_autosave = now + AUTOSAVE_INTERVAL;
            self.save_session(cx);
        }
    }

    /// Loads a profile on behalf of the user and reports problems.
    pub(super) fn open_requested(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(error) = self.open_profile(path, cx) {
            self.show_error(format!("{error:#}"));
        }
        cx.notify();
    }

    pub fn quick_profiles(&self) -> &[PathBuf] {
        &self.profiles.settings.quick_profiles
    }

    /// Loads a profile while the window may be closed, so the display tells what happened.
    pub fn switch_profile(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let message = match self.open_profile(path, cx) {
            Ok(()) => name,
            Err(error) => {
                self.show_error(format!("{error:#}"));
                format!("Cannot load {name}")
            }
        };
        self.send_oled(OledCommand::Notify(message));
        cx.notify();
    }

    /// Goes to the next or previous quick profile.
    pub(super) fn cycle_profile(&mut self, hotkey: Hotkey, cx: &mut Context<Self>) {
        let paths = &self.profiles.settings.quick_profiles;
        let count = paths.len();
        if count == 0 {
            return;
        }
        let current = self
            .profiles
            .current
            .as_ref()
            .and_then(|(current, _)| paths.iter().position(|path| path == current));
        let index = match (hotkey, current) {
            (Hotkey::NextProfile, Some(index)) => (index + 1) % count,
            (Hotkey::PreviousProfile, Some(index)) => (index + count - 1) % count,
            (Hotkey::NextProfile, None) => 0,
            (Hotkey::PreviousProfile, None) => count - 1,
        };
        self.switch_profile(paths[index].clone(), cx);
    }

    /// Switches to the profile of the program in the foreground, and back.
    pub(super) fn follow_program(&mut self, program: &str, cx: &mut Context<Self>) {
        let active = self.profiles.rule.as_ref().map(|rule| &rule.program);
        if active.is_some_and(|active| active.eq_ignore_ascii_case(program)) {
            return;
        }
        let rule = self
            .profiles
            .settings
            .app_rules
            .iter()
            .find(|rule| rule.program.eq_ignore_ascii_case(program))
            .cloned();
        match (rule, self.profiles.rule.take()) {
            (Some(rule), previous) => {
                // From one program to another, still return to the original settings.
                let (settings, current) = match previous {
                    Some(previous) => (previous.settings, previous.current),
                    None => (self.snapshot(cx), self.profiles.current.clone()),
                };
                self.profiles.rule = Some(ActiveRule {
                    program: rule.program,
                    settings,
                    current,
                });
                self.open_requested(rule.profile, cx);
            }
            (None, Some(previous)) => {
                self.apply_profile(&previous.settings, cx);
                self.profiles.current = previous.current;
                self.show_info(format!("{} is no longer in front", previous.program));
            }
            (None, None) => {}
        }
    }

    pub(super) fn change_settings(
        &mut self,
        change: impl FnOnce(&mut AppSettings),
        cx: &mut Context<Self>,
    ) {
        self.profiles.startup_error = None;
        change(&mut self.profiles.settings);
        if let Err(error) = self.profiles.store.save_settings(&self.profiles.settings) {
            self.show_error(format!("{error:#}"));
        }
        cx.notify();
    }

    /// Runs `then` with the path once the user has confirmed a file dialog.
    pub(super) fn when_picked<E: std::fmt::Display>(
        selection: impl Future<Output = Result<Result<Option<PathBuf>>, E>> + 'static,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = selection.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(Some(path))) => then(this, path, cx),
                    Ok(Err(error)) => this.show_error(format!("File dialog failed: {error:#}")),
                    // Cancelled.
                    Ok(Ok(None)) | Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for one existing file.
    pub(super) fn pick_file(
        prompt: &'static str,
        then: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        let first = async move {
            selection
                .await
                .map(|result| result.map(|paths| paths.and_then(|p| p.into_iter().next())))
        };
        Self::when_picked(first, then, cx);
    }

    fn save_profile_as(&mut self, cx: &mut Context<Self>) {
        let current = self.profiles.current.as_ref().map(|(path, _)| path);
        let directory = current
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os("USERPROFILE").map(|home| Path::new(&home).join("Documents"))
            })
            .unwrap_or_default();
        let name = current.map_or_else(|| "profile.openapex".into(), |path| file_name(path));
        let selection = cx.prompt_for_new_path(&directory, Some(&name));
        Self::when_picked(
            selection,
            |this, picked, cx| {
                let path = with_extension(picked.clone());
                // The dialog only asked about replacing the name without the extension.
                if path != picked && path.exists() {
                    this.show_error(format!(
                        "{} already exists. Select it in the dialog to replace it.",
                        file_name(&path)
                    ));
                } else {
                    this.save_profile(path, cx);
                }
            },
            cx,
        );
    }

    pub(super) fn render_profiles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_current_profile(cx))
            .child(self.render_startup(cx))
            .child(self.render_quick_profiles(cx))
            .child(self.render_rules(cx))
    }

    fn render_current_profile(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.profiles.current.as_ref();
        let modified = current.is_some_and(|(_, content)| *content != self.snapshot(cx));
        let (title, location) = match current {
            Some((path, _)) => (
                format!(
                    "{}{}",
                    file_name(path),
                    if modified { " (modified)" } else { "" }
                ),
                path.display().to_string(),
            ),
            None => (
                "No profile open".to_owned(),
                "Use \"Save as...\" to write the current settings to a file.".to_owned(),
            ),
        };
        panel("Profile")
            .child(title)
            .child(hint(location))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "profile-open",
                        "Open...",
                        ButtonStyle::Normal,
                        true,
                        cx.listener(|_, _, _, cx| {
                            Self::pick_file(
                                "Open profile",
                                |this, path, cx| this.open_requested(path, cx),
                                cx,
                            );
                        }),
                    ))
                    .child(button(
                        "profile-save",
                        "Save",
                        ButtonStyle::Primary,
                        modified,
                        cx.listener(|this, _, _, cx| {
                            if let Some((path, _)) = &this.profiles.current {
                                this.save_profile(path.clone(), cx);
                            }
                        }),
                    ))
                    .child(button(
                        "profile-save-as",
                        "Save as...",
                        if current.is_some() {
                            ButtonStyle::Normal
                        } else {
                            ButtonStyle::Primary
                        },
                        true,
                        cx.listener(|this, _, _, cx| this.save_profile_as(cx)),
                    )),
            )
            .child(hint(
                "A profile contains colors, effects, actuation, controller and OLED settings. GIFs are referenced by their path, not embedded.",
            ))
    }

    fn render_quick_profiles(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.profiles.settings;
        let current = self.profiles.current.as_ref().map(|(path, _)| path.clone());
        let can_add = current
            .as_ref()
            .is_some_and(|path| !settings.quick_profiles.contains(path));
        panel("Quick switching")
            .child(hint(
                "These profiles are in the menu of the tray icon. The display shows the name after switching.",
            ))
            .children(settings.quick_profiles.iter().enumerate().map(|(i, path)| {
                let target = path.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(button(
                        ("quick-remove", i),
                        "Remove",
                        ButtonStyle::Normal,
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.change_settings(
                                |settings| {
                                    settings.quick_profiles.remove(i);
                                },
                                cx,
                            );
                        }),
                    ))
                    .child(button(
                        ("quick-open", i),
                        file_name(path),
                        if current.as_ref() == Some(path) {
                            ButtonStyle::Active
                        } else {
                            ButtonStyle::Normal
                        },
                        true,
                        cx.listener(move |this, _, _, cx| {
                            this.switch_profile(target.clone(), cx);
                        }),
                    ))
            }))
            .child(div().flex().child(button(
                "quick-add",
                "Add the open profile",
                ButtonStyle::Normal,
                can_add,
                cx.listener(|this, _, _, cx| {
                    if let Some((path, _)) = this.profiles.current.clone() {
                        this.change_settings(|settings| settings.quick_profiles.push(path), cx);
                    }
                }),
            )))
            .child(toggle(
                "hotkeys",
                "Switch with Ctrl+Alt+Page Up / Page Down",
                settings.hotkeys,
                true,
                cx.listener(|this, on: &bool, _, cx| {
                    let on = *on;
                    this.change_settings(|settings| settings.hotkeys = on, cx);
                    this.sync_services();
                }),
            ))
    }

    fn render_rules(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.profiles.current.as_ref().map(|(path, _)| path.clone());
        let active = self.profiles.rule.as_ref().map(|rule| &rule.program);
        panel("Programs")
            .child(hint(
                "Uses a profile while a program is in the foreground and returns to the previous settings afterwards. Changes made in between are only kept if you save them to the profile.",
            ))
            .children(
                self.profiles
                    .settings
                    .app_rules
                    .iter()
                    .enumerate()
                    .map(|(i, rule)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(button(
                                ("rule-remove", i),
                                "Remove",
                                ButtonStyle::Normal,
                                true,
                                cx.listener(move |this, _, _, cx| {
                                    this.change_settings(
                                        |settings| {
                                            settings.app_rules.remove(i);
                                        },
                                        cx,
                                    );
                                }),
                            ))
                            .child(rule.program.clone())
                            .child(
                                div()
                                    .text_color(theme::muted())
                                    .child(format!("uses {}", file_name(&rule.profile))),
                            )
                            .when(active == Some(&rule.program), |this| {
                                this.child(div().text_color(theme::accent()).child("active"))
                            })
                    }),
            )
            .child(div().flex().child(button(
                "rule-add",
                "Use the open profile for a program...",
                ButtonStyle::Normal,
                current.is_some(),
                cx.listener(move |_, _, _, cx| {
                    let Some(profile) = current.clone() else {
                        return;
                    };
                    Self::pick_file(
                        "Choose program",
                        move |this, path, cx| {
                            let program = file_name(&path);
                            if !program.to_ascii_lowercase().ends_with(".exe") {
                                this.show_error("Choose the .exe file of the program");
                                return;
                            }
                            this.change_settings(
                                |settings| {
                                    settings
                                        .app_rules
                                        .retain(|r| !r.program.eq_ignore_ascii_case(&program));
                                    settings.app_rules.push(AppRule { program, profile });
                                },
                                cx,
                            );
                        },
                        cx,
                    );
                }),
            )))
    }

    fn render_startup(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let startup = self.profiles.settings.startup_profile.as_ref();
        let current = self.profiles.current.as_ref().map(|(path, _)| path);
        let (title, detail) = match startup {
            Some(path) => (
                format!("OpenApex starts with {}", file_name(path)),
                format!(
                    "{}. Changes are only kept for the next start if you save them to this file.",
                    path.display()
                ),
            ),
            None => (
                "OpenApex starts with the settings from last time".to_owned(),
                "They are saved automatically. Open or save a profile to use that one instead."
                    .to_owned(),
            ),
        };
        panel("At startup")
            .child(title)
            .child(hint(detail))
            .children(
                self.profiles
                    .startup_error
                    .clone()
                    .map(|error| div().text_xs().text_color(theme::danger()).child(error)),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button(
                        "startup-current",
                        "Always start with the open profile",
                        ButtonStyle::Normal,
                        current.is_some() && current != startup,
                        cx.listener(|this, _, _, cx| {
                            let path = this.profiles.current.as_ref().map(|(path, _)| path.clone());
                            this.change_settings(|settings| settings.startup_profile = path, cx);
                        }),
                    ))
                    .child(button(
                        "startup-session",
                        "Start with the last settings",
                        ButtonStyle::Normal,
                        startup.is_some(),
                        cx.listener(|this, _, _, cx| {
                            this.change_settings(|settings| settings.startup_profile = None, cx);
                        }),
                    )),
            )
    }
}
