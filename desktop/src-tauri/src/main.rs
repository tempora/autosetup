//! autosetup desktop app: the web UI (web/) in one window, served by the
//! pitwall engine linked in directly. The UI talks to it over one Tauri IPC
//! command (`api`, see api.rs) instead of HTTP.
//!
//! On start it finds the LMU install, opens pitwall's database in the data
//! folder (%LOCALAPPDATA%\autosetup\pitwall.duckdb), re-analyses stints
//! stored by older metrics, and keeps two background threads: the telemetry
//! watcher (imports finished outings) and the live feed (which session is
//! open in LMU).
//!
//! Updates come signed from GitHub Releases (updates.rs); the UI asks for
//! them through the `update_*` commands.
//!
//! The `debug-build` feature makes "autosetup debug" (desktop\build.ps1
//! -Flavour debug): it runs beside the installed app with its own data
//! folder (%LOCALAPPDATA%\autosetup debug) and database, About names the
//! branch and commit it was built from, and the window shows web/ from that
//! checkout live (webdir.rs).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod live;
mod updates;
mod webdir;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pitwall::lmu::paths::find_install;
use pitwall::store::watch::Watcher;
use pitwall::store::STORE_FILE;
use serde_json::Value;
use tauri::image::Image;
use tauri::{AppHandle, Emitter, Manager, State, Theme, WindowEvent};

use crate::app::{App, WATCH_EVERY};

#[cfg(feature = "debug-build")]
const DATA_DIR: &str = "autosetup debug";
#[cfg(all(feature = "beta-build", not(feature = "debug-build")))]
const DATA_DIR: &str = "autosetup (beta)";
#[cfg(not(any(feature = "debug-build", feature = "beta-build")))]
const DATA_DIR: &str = "autosetup";
/// What this build is, shown in About (set by build.ps1, e.g. "debug rewrite/rust-core a8b9cbf").
const BUILD: Option<&str> = option_env!("AUTOSETUP_BUILD");
const LIVE_EVERY: Duration = Duration::from_secs(2);

fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join(DATA_DIR)
}

#[tauri::command]
async fn api(handle: AppHandle, app: State<'_, Arc<App>>, path: String, body: Option<Value>) -> Result<Value, String> {
    let app = Arc::clone(&app);
    tauri::async_runtime::spawn_blocking(move || {
        api::call_with_progress(&app, &path, body, &|ev| {
            let _ = handle.emit("proposal-progress", ev);
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn update_check(handle: AppHandle, app: State<'_, Arc<App>>) -> Result<updates::UpdateState, String> {
    Ok(updates::check(&handle, &app, &app.updates, false).await)
}

#[tauri::command]
fn update_dismiss(app: State<'_, Arc<App>>) -> Result<updates::UpdateState, String> {
    updates::dismiss(&app, &app.updates)
}

#[tauri::command]
async fn update_install(app: State<'_, Arc<App>>) -> Result<(), String> {
    let app = Arc::clone(&app);
    updates::install(&app.updates).await
}

fn start_threads(app: &Arc<App>) {
    let a = Arc::clone(app);
    std::thread::spawn(move || {
        if let Err(e) = a.recompute(false) {
            a.status().last_error = Some(e);
        }
        let (mut watcher, t0) = (Watcher::default(), Instant::now());
        loop {
            match a.watch_once(&mut watcher, t0.elapsed().as_secs_f64()) {
                Ok(_) => {}
                Err(e) => a.status().last_error = Some(e.to_string()),
            }
            if a.relabelled.swap(false, Ordering::Relaxed) {
                if let Err(e) = a.recompute(false) {
                    a.status().last_error = Some(e);
                }
            }
            std::thread::sleep(WATCH_EVERY);
        }
    });
    let a = Arc::clone(app);
    std::thread::spawn(move || loop {
        let running = a.game_running();
        a.sync_liveries(running);
        let state = live::poll(running);
        *a.live.lock().unwrap_or_else(|e| e.into_inner()) = state;
        std::thread::sleep(LIVE_EVERY);
    });
}

async fn tokio_sleep(d: Duration) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(d)).await;
}

const ICON_LIGHT: &[u8] = include_bytes!("../icons/icon-light.png");
const ICON_DARK: &[u8] = include_bytes!("../icons/icon-dark.png");

fn apply_theme_icon(win: &tauri::Window, theme: Theme) {
    let bytes = match theme {
        Theme::Light => ICON_LIGHT,
        _ => ICON_DARK,
    };
    if let Ok(img) = Image::from_bytes(bytes) {
        let _ = win.set_icon(img);
    }
}

fn main() {
    let mut context = tauri::generate_context!();
    webdir::use_checkout(&mut context);
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![api, update_check, update_dismiss, update_install])
        .on_window_event(|win, event| {
            if let WindowEvent::ThemeChanged(theme) = event {
                apply_theme_icon(win, *theme);
            }
        })
        .setup(|tauri_app| {
            if let Some(win) = tauri_app.get_webview_window("main") {
                let theme = win.theme().unwrap_or(Theme::Dark);
                apply_theme_icon(&win.as_ref().window(), theme);
            }
            let paths = find_install().ok();
            let app = Arc::new(App::open(data_dir().join(STORE_FILE), paths, BUILD)?);
            if app.paths.is_none() {
                app.status().last_error = Some("Le Mans Ultimate not found; set AUTOSETUP_LMU_DIR to the install folder".into());
            }
            start_threads(&app);
            app.updates.enable(updates::configured(tauri_app.handle()));
            if app.updates.state().enabled {
                let (handle, core) = (tauri_app.handle().clone(), Arc::clone(&app));
                tauri::async_runtime::spawn(async move {
                    tokio_sleep(updates::STARTUP_DELAY).await;
                    updates::check(&handle, &core, &core.updates, true).await;
                });
            }
            tauri_app.manage(app);
            Ok(())
        })
        .run(context)
        .expect("error while running autosetup");
}
