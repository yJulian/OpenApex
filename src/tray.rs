//! System tray icon.
//!
//! The icon must be created on the UI thread, whose message loop also serves it. Events are
//! polled by the UI loop.

use std::path::PathBuf;

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What the user asked for through the tray.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    OpenProfile(PathBuf),
    Quit,
}

/// The visible tray icon. Dropping it removes the icon.
pub struct Tray {
    _icon: TrayIcon,
    menu: Menu,
    /// Entries between the first and the last one.
    profiles: Vec<(MenuItem, PathBuf)>,
    show: MenuItem,
    quit: MenuItem,
}

impl Tray {
    pub fn new() -> Result<Self> {
        let show = MenuItem::new("Open OpenApex", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &show,
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("OpenApex")
            .with_icon(icon()?)
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            _icon: icon,
            menu,
            profiles: Vec::new(),
            show,
            quit,
        })
    }

    /// Offers these profiles in the menu.
    pub fn set_profiles(&mut self, paths: &[PathBuf]) {
        if self.profiles.iter().map(|(_, path)| path).eq(paths) {
            return;
        }
        for (item, _) in self.profiles.drain(..) {
            if let Err(error) = self.menu.remove(&item) {
                log::warn!("tray menu: {error}");
            }
        }
        for (i, path) in paths.iter().enumerate() {
            // An ampersand would mark a shortcut letter.
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let item = MenuItem::new(name.replace('&', "&&"), true, None);
            if let Err(error) = self.menu.insert(&item, i + 2) {
                log::warn!("tray menu: {error}");
            }
            self.profiles.push((item, path.clone()));
        }
    }

    /// Returns the actions requested since the last call.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        for event in MenuEvent::receiver().try_iter() {
            if event.id == *self.show.id() {
                actions.push(TrayAction::ShowWindow);
            } else if event.id == *self.quit.id() {
                actions.push(TrayAction::Quit);
            } else if let Some((_, path)) = self
                .profiles
                .iter()
                .find(|(item, _)| event.id == *item.id())
            {
                actions.push(TrayAction::OpenProfile(path.clone()));
            }
        }
        for event in TrayIconEvent::receiver().try_iter() {
            if let TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = event
            {
                actions.push(TrayAction::ShowWindow);
            }
        }
        actions
    }
}

/// The icon embedded in the executable by `build.rs`.
fn icon() -> Result<Icon> {
    Ok(Icon::from_resource(1, None)?)
}
