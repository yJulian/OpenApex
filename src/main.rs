// Release builds must not open a console window; debug builds keep it for log output.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::PathBuf;

use openapex::ui::{self, LaunchOptions};

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let mut options = LaunchOptions::default();
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--mock" => options.mock = true,
            "--minimized" => options.minimized = true,
            "--gif" => options.gif = args.next().map(absolute),
            "--profile" => options.profile = args.next().map(absolute),
            "--data-dir" => options.data_dir = args.next().map(absolute),
            other => log::warn!("ignoring unknown argument {other}"),
        }
    }
    ui::run(options);
}

/// Paths may be stored and used again from another working directory.
fn absolute(path: OsString) -> PathBuf {
    std::path::absolute(&path).unwrap_or_else(|_| path.into())
}
