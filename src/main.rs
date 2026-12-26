//! A desktop app for working with any AI model.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// A shortcut with the main modifier key of the system.
macro_rules! shortcut {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

mod access;
mod app;
mod chat;
mod command;
mod connections;
mod conversation;
mod markdown;
mod provider;
mod store;
mod tools;
mod views;

use std::path::PathBuf;

use gpui::{App, AppContext, TaskExt, px, size};

use crate::{app::Workbench, store::Store};

/// The name of the desktop entry and of the data directory.
const APP_ID: &str = "ai-workbench";

fn main() {
    let root = data_folder(std::env::args_os().skip(1))
        .or_else(|| Store::default_root(APP_ID))
        .unwrap_or_else(|| PathBuf::from(APP_ID));
    gpui_platform::application().run(move |cx: &mut App| {
        oxigen_ui::init(cx);
        app::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options =
            oxigen_ui::window_options("AI Workbench", APP_ID, size(px(1100.), px(740.)), cx);
        cx.open_window(options, |window, cx| {
            cx.new(|cx| Workbench::new(Store::new(root), window, cx))
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

/// `--data <folder>` keeps everything in another place, for example on a drive
/// that is carried along.
fn data_folder(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Option<PathBuf> {
    arguments.find(|argument| argument == "--data")?;
    arguments.next().map(PathBuf::from)
}
