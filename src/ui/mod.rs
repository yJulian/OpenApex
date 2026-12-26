//! GPUI front end.
//!
//! [`root::RootView`] owns all application state, including the handles of the background
//! threads. It outlives its window: closing the window destroys the GPU resources but keeps the
//! entity, so the OLED stays active from the tray and reopening restores everything.

mod actuation_tab;
mod analog_tab;
mod components;
mod console_tab;
mod devices_tab;
mod keyboard;
mod lighting_tab;
mod oled_tab;
mod preview;
mod profiles_tab;
mod root;
mod text_field;
mod theme;

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    App, AppContext, AsyncApp, Bounds, Entity, QuitMode, TitlebarOptions, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};

use crate::tray::{Tray, TrayAction};
use root::RootView;

/// UI refresh period while the window is open.
const ACTIVE_TICK: Duration = Duration::from_millis(16);
/// Period while only the tray icon is visible.
const BACKGROUND_TICK: Duration = Duration::from_millis(100);

/// Command-line options.
#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    /// Start with the simulated keyboard.
    pub mock: bool,
    /// Start in the tray without a window.
    pub minimized: bool,
    /// GIF to play right away.
    pub gif: Option<PathBuf>,
    /// Profile to load instead of the startup profile or the last session.
    pub profile: Option<PathBuf>,
    /// Where to keep settings; `%APPDATA%\OpenApex` by default.
    pub data_dir: Option<PathBuf>,
}

/// Runs the application until the user quits.
pub fn run(options: LaunchOptions) {
    let app = gpui_platform::application().with_quit_mode(QuitMode::Explicit);
    app.run(move |cx: &mut App| {
        let root = cx.new(|cx| RootView::new(&options, cx));
        let tray = Tray::new()
            .inspect_err(|error| log::error!("no tray icon: {error:#}"))
            .ok();
        if tray.is_none() {
            // Without a tray icon a hidden application could not be reached any more.
            cx.set_quit_mode(QuitMode::LastWindowClosed);
        }
        let show_window = !options.minimized || tray.is_none();
        cx.spawn(async move |cx| main_loop(root, tray, show_window, cx).await)
            .detach();
    });
}

/// Serves the tray icon and feeds background events into the view.
async fn main_loop(
    root: Entity<RootView>,
    tray: Option<Tray>,
    mut show_window: bool,
    cx: &mut AsyncApp,
) {
    let mut window: Option<WindowHandle<RootView>> = None;
    loop {
        if std::mem::take(&mut show_window) {
            let activated = window.is_some_and(|handle| {
                handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
            });
            if !activated {
                window = open_window(root.clone(), cx).await;
            }
        }

        let is_open = cx.update(|cx| {
            for action in tray.iter().flat_map(Tray::poll) {
                match action {
                    TrayAction::ShowWindow => show_window = true,
                    TrayAction::Quit => {
                        root.update(cx, |root, cx| root.shutdown(cx));
                        cx.quit();
                    }
                }
            }
            let is_open = !cx.windows().is_empty();
            root.update(cx, |root, cx| root.pump(is_open, cx));
            is_open
        });
        let tick = if is_open {
            ACTIVE_TICK
        } else {
            BACKGROUND_TICK
        };
        cx.background_executor().timer(tick).await;
    }
}

async fn open_window(root: Entity<RootView>, cx: &mut AsyncApp) -> Option<WindowHandle<RootView>> {
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1120.0), px(760.0)), cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(980.0), px(640.0))),
        titlebar: Some(TitlebarOptions {
            title: Some("OpenApex".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |_, _| root)
        .await
        .inspect_err(|error| log::error!("cannot open the window: {error:#}"))
        .ok()
}
