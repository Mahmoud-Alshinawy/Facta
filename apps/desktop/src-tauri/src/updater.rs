//! Download signed updates in the background; install only after Restart.
//! Check failures are logged without interrupting startup.
//! A managed copy (a Flatpak) is updated by the system's software store, so
//! the in-app updater stays off there and reports the state "managed".

use crate::update_handshake as handshake;
use semver::Version;
use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const WAIT_POLL: Duration = Duration::from_millis(500);
const RUNNING_POLL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct UpdaterState {
    inner: Mutex<Inner>,
    checking: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Inner {
    ready: Option<(Update, Vec<u8>)>,
    installing: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// "idle" | "ready" | "installing" | "managed" (updated by the system's
    /// software store; the in-app updater is off)
    state: &'static str,
    version: Option<String>,
    current: String,
}

/// Whether this copy is updated by the system instead of by Facta.
fn managed() -> bool {
    crate::packaging::running_in_flatpak()
}

/// The state shown to the page. "managed" wins over everything else.
fn state_name(managed: bool, installing: bool, ready: bool) -> &'static str {
    if managed {
        "managed"
    } else if installing {
        "installing"
    } else if ready {
        "ready"
    } else {
        "idle"
    }
}

/// What Settings → "Check for updates" does.
#[derive(Debug, PartialEq)]
enum CheckAction {
    /// Managed copy: answer with the status, no request to the update server.
    Skip,
    Check,
}

fn check_action(managed: bool) -> CheckAction {
    if managed {
        CheckAction::Skip
    } else {
        CheckAction::Check
    }
}

/// Prepare and install refuse to run in a managed copy.
fn refuse_if_managed(managed: bool) -> Result<(), String> {
    if managed {
        Err("Updates for this copy of Facta come from your system's software store.".into())
    } else {
        Ok(())
    }
}

fn status(app: &AppHandle) -> UpdateStatus {
    let current = app.package_info().version.to_string();
    let state = app.state::<UpdaterState>();
    let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    let version = inner.ready.as_ref().map(|(u, _)| u.version.clone());
    UpdateStatus {
        state: state_name(managed(), inner.installing, version.is_some()),
        version,
        current,
    }
}

fn log(message: &str) {
    eprintln!("[Facta] updater: {message}");
}

/// Start-up housekeeping and the background check loop.
/// In a managed copy nothing starts, so no update is ever downloaded:
/// `ready` stays None, `is_ready` stays false and the tray never shows
/// "Restart to update".
pub fn start(app: &AppHandle) {
    if managed() {
        log("updates come from the system's software store; in-app updates are off");
        return;
    }
    // Facta never removes update-approved.json: the widgets may not have acted
    // on it yet (closed at Restart, or a slow download), and only they know
    // when it is satisfied. A satisfied approval is ignored by both apps.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            if let Err(error) = check_and_download(&handle).await {
                log(&error);
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Returns Ok(true) when an update is ready (new or already downloaded).
async fn check_and_download(app: &AppHandle) -> Result<bool, String> {
    let state = app.state::<UpdaterState>();
    let _guard = state.checking.lock().await;
    let updater = app
        .updater_builder()
        // The plugin would restart Facta with its current arguments, which
        // after a login start include --hidden. Restart without them: the
        // user just pressed Restart and expects to see Facta.
        .restart_after_install(false)
        .installer_arg("/R")
        .build()
        .map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(state.inner.lock().map(|i| i.ready.is_some()).unwrap_or(false));
    };
    {
        let inner = state.inner.lock().map_err(|_| "updater lock failed")?;
        if inner.installing {
            return Ok(true);
        }
        if inner.ready.as_ref().is_some_and(|(ready, _)| ready.version == update.version) {
            return Ok(true);
        }
    }
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    let version = update.version.clone();
    {
        let mut inner = state.inner.lock().map_err(|_| "updater lock failed")?;
        if inner.installing {
            return Ok(true);
        }
        inner.ready = Some((update, bytes));
    }
    log(&format!("{version} downloaded and ready"));
    let _ = app.emit("update-ready", version);
    crate::refresh_tray_menu(app);
    Ok(true)
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> UpdateStatus {
    status(&app)
}

/// Settings → "Check for updates".
#[tauri::command]
pub async fn check_for_updates(app: AppHandle) -> Result<UpdateStatus, String> {
    if check_action(managed()) == CheckAction::Check {
        check_and_download(&app).await?;
    }
    Ok(status(&app))
}

/// Approve the version and wait for widgets before the page saves and installs.
/// Saving after the wait preserves edits made while the widgets update.
#[tauri::command]
pub async fn prepare_update(app: AppHandle) -> Result<(), String> {
    refuse_if_managed(managed())?;
    let state = app.state::<UpdaterState>();
    let version = {
        let mut inner = state.inner.lock().map_err(|_| "updater lock failed")?;
        if inner.installing {
            return Err("An update is already being installed.".into());
        }
        let version = inner
            .ready
            .as_ref()
            .map(|(u, _)| u.version.clone())
            .ok_or("No update is ready.")?;
        inner.installing = true;
        version
    };
    let _ = app.emit("update-installing", ());
    crate::refresh_tray_menu(&app);

    if let Err(error) = wait_for_widgets(&version).await {
        log(&error);
    }
    Ok(())
}

/// Step two of Restart: install Facta. On Windows the process exits here and
/// the installer starts the new version.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    refuse_if_managed(managed())?;
    let state = app.state::<UpdaterState>();
    let ready = {
        let mut inner = state.inner.lock().map_err(|_| "updater lock failed")?;
        if !inner.installing {
            return Err("Prepare the update first.".into());
        }
        inner.ready.take()
    };
    let Some((update, bytes)) = ready else {
        reset_installing(&app);
        return Err("No update is ready.".into());
    };
    log(&format!("installing {}", update.version));
    // On Windows this starts the installer and exits the process.
    let result = update.install(&bytes);
    // Reached on failure, or on macOS/Linux after installing.
    match result {
        Ok(()) => {
            app.restart();
        }
        Err(error) => {
            let message = format!("Could not install the update: {error}");
            log(&message);
            if let Ok(mut inner) = state.inner.lock() {
                inner.ready = Some((update, bytes));
            }
            reset_installing(&app);
            Err(message)
        }
    }
}

fn reset_installing(app: &AppHandle) {
    if let Ok(mut inner) = app.state::<UpdaterState>().inner.lock() {
        inner.installing = false;
    }
    crate::refresh_tray_menu(app);
}

async fn wait_for_widgets(version: &str) -> Result<(), String> {
    let dir = handshake::shared_dir().ok_or("Could not find local app data")?;
    let version = Version::parse(version).map_err(|e| e.to_string())?;
    handshake::write_approval(&dir, &version, handshake::now_ms())
        .map_err(|e| format!("Could not write the update approval: {e}"))?;
    let started = std::time::Instant::now();
    let mut marker_seen = false;
    // Each running check spawns tasklist: do it about once a second, while
    // the marker file is read every 500 ms.
    let mut running = false;
    let mut running_checked: Option<std::time::Instant> = None;
    loop {
        let marker_now = handshake::updating_exists(&dir);
        marker_seen |= marker_now;
        if running_checked.map_or(true, |at| at.elapsed() >= RUNNING_POLL) {
            running = crate::widget_app_running().await.unwrap_or(false);
            running_checked = Some(std::time::Instant::now());
        }
        let elapsed = started.elapsed().as_millis() as i64;
        match handshake::facta_wait_step(elapsed, running, marker_now, marker_seen) {
            handshake::WaitStep::Wait => tokio::time::sleep(WAIT_POLL).await,
            handshake::WaitStep::WidgetsDone => {
                log("widgets finished updating");
                return Ok(());
            }
            handshake::WaitStep::Proceed => {
                if marker_now {
                    log("widgets install still running after the timeout; continuing");
                }
                return Ok(());
            }
        }
    }
}

pub fn is_ready(app: &AppHandle) -> bool {
    let state = app.state::<UpdaterState>();
    let inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.ready.is_some() && !inner.installing
}

#[cfg(test)]
mod tests {
    use super::{check_action, refuse_if_managed, state_name, CheckAction, UpdateStatus};

    #[test]
    fn managed_state_wins_over_everything() {
        assert_eq!(state_name(true, false, false), "managed");
        assert_eq!(state_name(true, true, true), "managed");
        assert_eq!(state_name(false, true, true), "installing");
        assert_eq!(state_name(false, false, true), "ready");
        assert_eq!(state_name(false, false, false), "idle");
    }

    #[test]
    fn managed_status_reaches_the_page_as_managed() {
        let status = UpdateStatus {
            state: state_name(true, false, false),
            version: None,
            current: "1.0.0".into(),
        };
        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains(r#""state":"managed""#), "{json}");
    }

    #[test]
    fn managed_copy_skips_the_update_check() {
        assert_eq!(check_action(true), CheckAction::Skip);
        assert_eq!(check_action(false), CheckAction::Check);
    }

    #[test]
    fn managed_copy_refuses_prepare_and_install() {
        assert!(refuse_if_managed(true).is_err());
        assert!(refuse_if_managed(false).is_ok());
    }
}
