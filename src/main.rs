// Release builds must not open a console window; debug builds keep it for log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use openapex::profile::Store;
use openapex::system::{self, Instance, Request};
use openapex::ui::{self, LaunchOptions};

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut options = LaunchOptions::default();
    let mut quit = false;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--mock" => options.mock = true,
            "--minimized" => options.minimized = true,
            "--quit" => quit = true,
            "--gif" => options.gif = args.next().map(absolute),
            "--profile" => options.profile = args.next().map(absolute),
            "--data-dir" => options.data_dir = args.next().map(absolute),
            other if other.starts_with("--") => log::warn!("ignoring unknown argument {other}"),
            // Explorer passes the file that was double-clicked.
            _ => options.profile = Some(absolute(arg)),
        }
    }

    let dir = options.data_dir.clone().unwrap_or_else(Store::default_dir);
    if quit {
        return if system::quit_running(&dir) {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if let Err(error) = std::fs::create_dir_all(&dir) {
        log::error!("cannot create {}: {error}", dir.display());
    }
    let Some(instance) = Instance::acquire(&dir) else {
        let request = options.profile.map_or(Request::Show, Request::Open);
        return match system::send_request(&dir, &request) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                log::error!("{error:#}");
                ExitCode::FAILURE
            }
        };
    };
    ui::run(options, instance);
    ExitCode::SUCCESS
}

/// Paths may be stored and used again from another working directory.
fn absolute(path: OsString) -> PathBuf {
    std::path::absolute(&path).unwrap_or_else(|_| path.into())
}
