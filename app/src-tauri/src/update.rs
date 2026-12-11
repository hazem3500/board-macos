//! App updates: checking, downloading and installing, and the status Settings shows in its "App version" row (the page
//! asks with `board-app://update?…`, the app answers through `window.boardMacApp.status`). The same check runs from the
//! app menu, the tray menu and the popover footer. "Update automatically" (on by default) downloads in the background so
//! the next restart is the new version; off, a check only says what's available until "Update and restart".

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::*;

#[derive(Clone, Default)]
pub(crate) struct Upd {
    pub checking: bool,
    pub installing: bool,
    /// When the last check finished (ms), whatever it found.
    pub checked: Option<u64>,
    /// A newer version the last check found, downloaded or not.
    pub latest: Option<String>,
    pub error: Option<String>,
    pub auto: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    auto: bool,
    checked: Option<u64>,
}

/// How a check was asked for: the hourly background one stays quiet, a menu pick answers with a notification, Settings
/// reads the answer in its own row, and Install goes on to restart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Background,
    Manual,
    Page,
    Install,
}

fn file(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("update.json"))
}

pub(crate) fn load(app: &AppHandle) -> Upd {
    let saved = file(app).and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice::<Saved>(&b).ok());
    Upd { auto: saved.as_ref().map_or(true, |s| s.auto), checked: saved.and_then(|s| s.checked), ..Upd::default() }
}

fn save(app: &AppHandle, u: &Upd) {
    if let Some(p) = file(app) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, serde_json::to_vec(&Saved { auto: u.auto, checked: u.checked }).unwrap_or_default());
    }
}

/// What Settings shows: this app's version, whether this Mac is paired, and where updates stand.
pub(crate) fn status(app: &AppHandle) -> Value {
    let is_paired = paired(app);
    let s = shared(app);
    let state = s.state.lock().unwrap();
    let u = &state.upd;
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "paired": is_paired,
        "auto": u.auto,
        "checking": u.checking,
        "installing": u.installing,
        "checked": u.checked,
        "latest": u.latest,
        "ready": state.update,
        "error": u.error,
    })
}

/// Hands the status to the Board page (Settings listens while it's open) and repaints the menus.
pub(crate) fn push(app: &AppHandle) {
    if let Some(w) = main_window(app) {
        let script = format!("window.boardMacApp && window.boardMacApp.status({})", status(app));
        let _ = w.eval(script);
    }
    render(app);
}

pub(crate) fn set_auto(app: &AppHandle, on: bool) {
    let s = shared(app);
    {
        let mut state = s.state.lock().unwrap();
        state.upd.auto = on;
        save(app, &state.upd);
    }
    push(app);
    // Switched on with a newer version waiting: fetch it now rather than at the next hourly check.
    let waiting = { let st = s.state.lock().unwrap(); on && st.upd.latest.is_some() && st.update.is_none() };
    if waiting {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { check(&app, How::Background).await });
    }
}

/// A short reason for the row, not the updater's raw error.
fn reason(e: &str) -> String {
    let lower = e.to_lowercase();
    if lower.contains("network") || lower.contains("dns") || lower.contains("connect") || lower.contains("timed out") || lower.contains("request") {
        "Couldn't reach the update server. Check the connection and try again.".into()
    } else if lower.contains("signature") {
        "The update didn't pass its signature check, so it wasn't installed.".into()
    } else {
        format!("Couldn't check for updates: {e}")
    }
}

pub(crate) async fn check(app: &AppHandle, how: How) {
    let s = shared(app);
    // Already downloaded: Install only has to restart into it.
    if how == How::Install && s.state.lock().unwrap().update.is_some() {
        app.restart();
    }
    {
        let mut state = s.state.lock().unwrap();
        if state.upd.checking || state.upd.installing {
            return;
        }
        state.upd.checking = true;
        state.upd.error = None;
    }
    push(app);
    let found = match app.updater() {
        Ok(updater) => updater.check().await.map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let auto = {
        let mut state = s.state.lock().unwrap();
        state.upd.checking = false;
        state.upd.checked = Some(now_ms());
        match &found {
            Ok(Some(u)) => state.upd.latest = Some(u.version.clone()),
            Ok(None) => state.upd.latest = None,
            Err(e) => state.upd.error = Some(reason(e)),
        }
        save(app, &state.upd);
        state.upd.auto
    };
    push(app);
    match found {
        Ok(Some(update)) => {
            let version = update.version.clone();
            let ready = s.state.lock().unwrap().update.as_deref() == Some(version.as_str());
            if !ready && (auto || how == How::Install) {
                s.state.lock().unwrap().upd.installing = true;
                push(app);
                let out = update.download_and_install(|_, _| {}, || {}).await;
                {
                    let mut state = s.state.lock().unwrap();
                    state.upd.installing = false;
                    match &out {
                        Ok(()) => state.update = Some(version.clone()),
                        Err(e) => state.upd.error = Some(format!("Couldn't install {version}: {e}")),
                    }
                }
                push(app);
                match out {
                    Ok(()) if how == How::Install => app.restart(),
                    Ok(()) if how != How::Page => note(app, &format!("Board {version} is ready"), "Restart Board to finish updating."),
                    Err(e) if how == How::Manual => note(app, "Couldn't install the update", &e.to_string()),
                    _ => {}
                }
            } else if ready && how == How::Install {
                app.restart();
            } else if how == How::Manual && !ready {
                note(app, &format!("Board {version} is available"), "Choose Update and Restart in the menu bar.");
            }
        }
        Ok(None) if how == How::Manual => note(app, "Board is up to date", &format!("You have version {}.", env!("CARGO_PKG_VERSION"))),
        Err(e) if how == How::Manual => note(app, "Couldn't check for updates", &reason(&e)),
        _ => {}
    }
}
