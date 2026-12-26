//! GPUI front end.
//!
//! [`root::RootView`] owns all application state, including the handles of the background
//! threads. It outlives its window: closing the window destroys the GPU resources but keeps the
//! entity, so the OLED stays active from the tray and reopening restores everything.

mod actuation_tab;
mod analog_tab;
mod broken_leds;
mod components;
mod console_tab;
mod controller_tab;
mod devices_tab;
mod keyboard;
mod lighting_tab;
mod oled_tab;
mod preview;
mod profiles_tab;
mod root;
mod settings_tab;
mod text_field;
mod theme;
mod titlebar;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, AsyncApp, Bounds, Entity, QuitMode, TitlebarOptions, WindowBounds,
    WindowHandle, WindowOptions, px, size,
};

use crate::system::{self, Instance, Request};
use crate::tray::{Tray, TrayAction};
use root::RootView;

/// UI refresh period while the window is open.
const ACTIVE_TICK: Duration = Duration::from_millis(16);
/// Period while only the tray icon or the taskbar button is visible.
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
pub fn run(options: LaunchOptions, instance: Instance) {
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
        cx.spawn(async move |cx| main_loop(root, tray, instance, show_window, cx).await)
            .detach();
    });
}

/// Serves the tray icon and feeds background events into the view.
async fn main_loop(
    root: Entity<RootView>,
    mut tray: Option<Tray>,
    instance: Instance,
    mut show_window: bool,
    cx: &mut AsyncApp,
) {
    let mut window: Option<WindowHandle<RootView>> = None;
    let mut was_open = false;
    let mut next_request_check = Instant::now();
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

        // Nobody sees a minimized window, so it needs no fresh data.
        let minimized = window.is_some_and(|handle| {
            handle
                .update(cx, |_, window, _| system::is_minimized(window))
                .unwrap_or(false)
        });
        let mut quit = false;
        let is_visible = cx.update(|cx| {
            if Instant::now() >= next_request_check {
                next_request_check = Instant::now() + BACKGROUND_TICK;
                match instance.poll() {
                    Some(Request::Show) => show_window = true,
                    Some(Request::Open(path)) => {
                        show_window = true;
                        root.update(cx, |root, cx| root.open_requested(path, cx));
                    }
                    Some(Request::Quit) => quit = true,
                    None => {}
                }
            }
            for action in tray.iter().flat_map(Tray::poll) {
                match action {
                    TrayAction::ShowWindow => show_window = true,
                    TrayAction::OpenProfile(path) => {
                        root.update(cx, |root, cx| root.switch_profile(path, cx));
                    }
                    TrayAction::Quit => quit = true,
                }
            }
            if let Some(tray) = &mut tray {
                tray.set_profiles(root.read(cx).quick_profiles());
            }
            let is_open = !cx.windows().is_empty();
            quit |= was_open && !is_open && !root.read(cx).closes_to_tray();
            was_open = is_open;
            if quit {
                root.update(cx, |root, cx| root.shutdown(cx));
                cx.quit();
                return false;
            }
            let is_visible = is_open && !minimized;
            root.update(cx, |root, cx| root.pump(is_visible, cx));
            is_visible
        });
        let tick = if is_visible {
            ACTIVE_TICK
        } else {
            BACKGROUND_TICK
        };
        cx.background_executor().timer(tick).await;
    }
}

async fn open_window(root: Entity<RootView>, cx: &mut AsyncApp) -> Option<WindowHandle<RootView>> {
    let bounds = cx.update(|cx| Bounds::centered(None, size(px(1180.0), px(880.0)), cx));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(1140.0), px(640.0))),
        titlebar: Some(TitlebarOptions {
            title: Some("OpenApex".into()),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, _| {
        window
            .observe_window_appearance(|window, _| window.refresh())
            .detach();
        root
    })
    .await
    .inspect_err(|error| log::error!("cannot open the window: {error:#}"))
    .ok()
}

/// Runs the views on GPUI's test platform: everything is laid out and painted, but no window
/// opens and only the simulated keyboard is used.
#[cfg(test)]
mod tests {
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    use super::root::Tab;
    use super::*;
    use crate::effects::{Channel, Effect, Indicator, IndicatorKey, PressEffect};
    use crate::gamepad::PadTarget;
    use crate::hid::HidCommand;
    use crate::oled::engine::OledSource;
    use crate::profile::{AppRule, Profile, ThemeMode};
    use crate::protocol::keys::Layout;
    use crate::protocol::lighting::Color;

    struct Setup {
        root: Entity<RootView>,
        dir: PathBuf,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn open<'a>(name: &str, cx: &'a mut TestAppContext) -> (Setup, &'a mut VisualTestContext) {
        let dir = std::env::temp_dir().join(format!("openapex-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The simulation and its clock run on real threads.
        cx.executor().allow_parking();
        let options = LaunchOptions {
            mock: true,
            data_dir: Some(dir.clone()),
            ..Default::default()
        };
        let (root, cx) = cx.add_window_view(|_, cx| RootView::new(&options, cx));
        cx.simulate_resize(size(px(1180.0), px(800.0)));
        let setup = Setup { root, dir };
        pump_until(&setup.root, cx, |root| root.analog.is_some());
        (setup, cx)
    }

    /// Drives the view like the main loop does.
    fn pump_until(
        root: &Entity<RootView>,
        cx: &mut VisualTestContext,
        done: impl Fn(&RootView) -> bool,
    ) {
        for _ in 0..400 {
            root.update(cx, |root, cx| root.pump(true, cx));
            cx.run_until_parked();
            if root.read_with(cx, |root, _| done(root)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("condition not met");
    }

    #[gpui::test]
    fn every_page_renders_in_every_look(cx: &mut TestAppContext) {
        let (setup, cx) = open("pages", cx);
        let root = &setup.root;
        root.update(cx, |root, cx| {
            root.change_settings(|settings| settings.developer = true, cx);
            root.send_hid(HidCommand::StartCalibration);
        });
        pump_until(root, cx, |root| root.calibrated_keys.is_some());
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::System] {
            for layout in [Layout::Ansi, Layout::Iso, Layout::Jis] {
                for (tab, ..) in Tab::ALL {
                    root.update(cx, |root, cx| {
                        root.tab = tab;
                        root.lighting.active = true;
                        root.lighting.config.effect.kind = Effect::RainbowWave;
                        root.lighting.config.press.kind = PressEffect::Ripple;
                        root.controller.selected = [0x1A].into();
                        root.controller.config.deep_bindings =
                            [(0x1A, PadTarget::LeftStick)].into();
                        root.lighting.config.palette = vec![Color::new(1, 2, 3)];
                        root.lighting.config.indicators = Indicator::ALL
                            .map(|(indicator, _, key)| {
                                let color = Color::new(255, 0, 0);
                                (indicator, IndicatorKey { key, color })
                            })
                            .into();
                        root.change_settings(
                            |settings| {
                                settings.theme = theme;
                                settings.layout = Some(layout);
                            },
                            cx,
                        );
                        root.pump(true, cx);
                    });
                    cx.run_until_parked();
                    assert!(root.read_with(cx, |root, _| root.tab == tab));
                }
            }
        }
        // The developer pages disappear together with their switch.
        root.update(cx, |root, cx| {
            root.tab = Tab::Console;
            root.change_settings(|settings| settings.developer = false, cx);
        });
        cx.run_until_parked();
        assert!(root.read_with(cx, |root, _| root.tab == Tab::Settings));
    }

    #[gpui::test]
    fn typing_suggestion_is_taken_over(cx: &mut TestAppContext) {
        let (setup, cx) = open("typing", cx);
        let root = &setup.root;
        root.update(cx, |root, cx| {
            root.tab = Tab::Actuation;
            root.typing.start();
            root.typing.stop();
            root.actuation.per_key.insert(0x04, Default::default());
            for _ in 0..60 {
                for mm in [0.0, 3.05, 0.0] {
                    root.typing.recorder.observe(0x1A, mm);
                }
            }
            cx.notify();
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            root.use_suggestion(false, cx);
            assert_eq!(root.actuation.global.actuation_mm, 1.8);
            assert_eq!(root.actuation.key(0x04).actuation_mm, 1.8);
            assert!(!root.actuation.per_key.contains_key(&0x1A));
            root.use_suggestion(true, cx);
            assert!(root.actuation.per_key.contains_key(&0x1A));
            // Only the button sends it.
            assert!(root.applied_actuation.is_none());
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn display_page_renders_for_every_source(cx: &mut TestAppContext) {
        let (setup, cx) = open("sources", cx);
        for source in [
            OledSource::System,
            OledSource::Clock,
            OledSource::Text,
            OledSource::Gif,
        ] {
            setup.root.update(cx, |root, cx| {
                root.tab = Tab::Oled;
                root.oled.source = source;
                cx.notify();
            });
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn led_test_marks_keys_and_ends_with_the_page(cx: &mut TestAppContext) {
        let (setup, cx) = open("leds", cx);
        let root = &setup.root;
        for (channel, _) in Channel::ALL {
            root.update(cx, |root, cx| {
                root.tab = Tab::Settings;
                root.set_led_test(Some(channel), cx);
                root.toggle_broken_led(0x1A, channel, cx);
                root.toggle_broken_led(0x04, channel, cx);
                root.toggle_broken_led(0x04, channel, cx);
            });
            cx.run_until_parked();
        }
        root.update(cx, |root, cx| {
            let marked: Vec<u8> = root.lighting.broken.keys().copied().collect();
            assert_eq!(marked, [0x1A]);
            // Nothing is stored for the simulated keyboard.
            assert!(root.profiles.settings.keyboards.is_empty());
            root.pump(true, cx);
            assert!(root.lighting.test.is_some());
            root.tab = Tab::Lighting;
            root.pump(true, cx);
            assert!(root.lighting.test.is_none());
            assert_eq!(root.lighting.preview.live.broken, root.lighting.broken);
        });
    }

    #[gpui::test]
    fn navigation_and_enter_key_react_to_clicks(cx: &mut TestAppContext) {
        let (setup, cx) = open("clicks", cx);
        let root = &setup.root;
        let click = |cx: &mut VisualTestContext, x: f32, y: f32| {
            cx.simulate_click(point(px(x), px(y)), Modifiers::default());
            cx.run_until_parked();
        };
        // The first button of the navigation collapses it. The pages follow.
        let entry = |i: f32| titlebar::HEIGHT + 8.0 + i * 40.0 + 18.0;
        for collapsed in [true, false] {
            click(cx, 24.0, entry(0.0));
            assert!(root.read_with(cx, |root, _| {
                root.profiles.settings.sidebar_collapsed == collapsed
            }));
            for (i, tab) in [(3.0, Tab::Analog), (2.0, Tab::Actuation)] {
                click(cx, 24.0, entry(i));
                assert!(root.read_with(cx, |root, _| root.tab == tab));
            }
        }

        root.update(cx, |root, cx| {
            root.tab = Tab::Lighting;
            root.change_settings(|settings| settings.layout = Some(Layout::Iso), cx);
        });
        cx.run_until_parked();
        // Find the keyboard by probing: the first hit is the left edge of Esc.
        let selected = |cx: &mut VisualTestContext, x: f32, y: f32| {
            root.update(cx, |root, _| root.lighting.selected.clear());
            click(cx, x, y);
            root.read_with(cx, |root, _| root.lighting.selected.first().copied())
        };
        let left = 170.0 + 20.0 + 16.0 + 1.0;
        let unit = lighting_tab::FULL_UNIT;
        let top = (100..300)
            .step_by(2)
            .map(|y| y as f32)
            .find(|&y| selected(cx, left + 10.0, y) == Some(0x29))
            .expect("Esc not found");
        // `at` addresses the middle of a place on the board, in key units.
        let mut at = |x: f32, y: f32| selected(cx, left + x * unit, top + y * unit);
        assert_eq!(at(14.5, 2.4), Some(0x28), "upper half of Enter");
        assert_eq!(at(14.5, 3.4), Some(0x28), "lower half of Enter");
        // The notch belongs to '#'.
        assert_eq!(at(13.6, 3.4), Some(0x32));
        assert_eq!(at(13.6, 2.4), Some(0x28));
    }

    #[gpui::test]
    fn quick_profiles_are_cycled(cx: &mut TestAppContext) {
        use crate::hotkeys::Hotkey::{NextProfile, PreviousProfile};

        let (setup, cx) = open("quick", cx);
        let root = &setup.root;
        let colors = ["#110000", "#220000", "#330000"];
        let paths = colors.map(|color| {
            let path = setup.dir.join(format!("{}.openapex", &color[1..]));
            let json = format!(
                r#"{{"format":"openapex-profile","version":1,"lighting":{{"base":"{color}"}}}}"#
            );
            Profile::from_json(&json).unwrap().save(&path).unwrap();
            path
        });
        root.update(cx, |root, cx| {
            root.cycle_profile(NextProfile, cx);
            root.change_settings(|settings| settings.quick_profiles = paths.to_vec(), cx);
        });
        for (hotkey, red) in [
            (NextProfile, 0x11),
            (NextProfile, 0x22),
            (PreviousProfile, 0x11),
            (PreviousProfile, 0x33),
            (NextProfile, 0x11),
        ] {
            root.update(cx, |root, cx| root.cycle_profile(hotkey, cx));
            assert_eq!(
                root.read_with(cx, |root, _| root.lighting.config.base.r),
                red
            );
        }
    }

    #[gpui::test]
    fn program_profile_is_used_and_undone(cx: &mut TestAppContext) {
        let (setup, cx) = open("rules", cx);
        let root = &setup.root;
        let game = setup.dir.join("game.openapex");
        Profile::from_json(
            r##"{"format":"openapex-profile","version":1,"lighting":{"base":"#FF0000"}}"##,
        )
        .unwrap()
        .save(&game)
        .unwrap();
        let blue = Color::new(0, 0, 255);
        let base =
            |cx: &mut VisualTestContext| root.read_with(cx, |root, _| root.lighting.config.base);
        root.update(cx, |root, cx| {
            root.lighting.config.base = blue;
            root.change_settings(
                |settings| {
                    settings.app_rules.push(AppRule {
                        program: "Game.exe".into(),
                        profile: game,
                    });
                },
                cx,
            );
            root.follow_program("explorer.exe", cx);
        });
        assert_eq!(base(cx), blue);
        root.update(cx, |root, cx| root.follow_program("game.exe", cx));
        assert_eq!(base(cx), Color::new(255, 0, 0));
        // Quitting during the game must keep the normal settings.
        root.update(cx, |root, cx| root.save_session(cx));
        let session = Profile::load(&setup.dir.join("last-session.openapex")).unwrap();
        assert_eq!(session.lighting.unwrap().colors.base, blue);
        root.update(cx, |root, cx| root.follow_program("explorer.exe", cx));
        assert_eq!(base(cx), blue);
    }
}
