//! System tray icon.
//!
//! The icon must be created on the UI thread, whose message loop also serves it. Events are
//! polled by the UI loop.

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What the user asked for through the tray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    Quit,
}

/// The visible tray icon. Dropping it removes the icon.
pub struct Tray {
    _icon: TrayIcon,
    show: MenuItem,
    quit: MenuItem,
}

impl Tray {
    pub fn new() -> Result<Self> {
        let show = MenuItem::new("Open OpenApex", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("OpenApex")
            .with_icon(icon()?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            _icon: icon,
            show,
            quit,
        })
    }

    /// Returns the actions requested since the last call.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        for event in MenuEvent::receiver().try_iter() {
            if event.id == *self.show.id() {
                actions.push(TrayAction::ShowWindow);
            } else if event.id == *self.quit.id() {
                actions.push(TrayAction::Quit);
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
