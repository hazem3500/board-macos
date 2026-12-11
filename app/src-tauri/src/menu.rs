//! The menu-bar popover: a local page (web/menu.html) in a borderless vibrancy window under the tray icon. It lists
//! what needs you (answer, reply or snooze in place), the Now threads waiting on a reply, the work in motion with who
//! is on it, one field that searches the Board or adds to its Inbox, and the app's own controls. Only this window and
//! the Quick add panel get the app's commands (capabilities/menu.json); the Board page in the main window gets none.
use serde_json::{json, Value};

use super::*;

const WIDTH: f64 = 380.0;
const MAX_HEIGHT: f64 = 620.0;
/// A tray click within this long after the popover hid on losing focus is the click that hid it: don't reopen.
const REOPEN_GUARD: Duration = Duration::from_millis(250);

pub(crate) fn menu_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(w) = app.get_webview_window("menu") {
        return Ok(w);
    }
    let builder = WebviewWindowBuilder::new(app, "menu", WebviewUrl::App("menu.html".into()))
        .title("Board")
        .inner_size(WIDTH, 420.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .shadow(true)
        .focused(true)
        .visible(false);
    #[cfg(target_os = "macos")]
    let builder = builder.effects(
        tauri::window::EffectsBuilder::new()
            .effect(tauri::window::Effect::Popover)
            .state(tauri::window::EffectState::Active)
            .radius(12.0)
            .build(),
    );
    builder.build()
}

/// Opens the popover under the tray icon (or the top right of the screen when there's no click to go by), or closes it.
pub(crate) fn toggle_menu(app: &AppHandle, rect: Option<tauri::Rect>) {
    let s = shared(app);
    let visible = app.get_webview_window("menu").and_then(|w| w.is_visible().ok()).unwrap_or(false);
    let just_hid = s.state.lock().unwrap().menu_hidden.is_some_and(|t| t.elapsed() < REOPEN_GUARD);
    if visible {
        hide(app);
    } else if !just_hid {
        show_menu(app, rect);
    }
}

pub(crate) fn show_menu(app: &AppHandle, rect: Option<tauri::Rect>) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Ok(w) = menu_window(&app2) else { return };
        place(&app2, &w, rect);
        let _ = w.show();
        let _ = w.set_focus();
        let _ = w.eval("window.boardMenu && window.boardMenu.opened()");
    });
}

fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("menu") {
        let _ = w.hide();
    }
}

/// Centred under the icon, 6 pt below the menu bar, kept 8 pt inside the screen's edges.
fn place(app: &AppHandle, w: &WebviewWindow, rect: Option<tauri::Rect>) {
    let scale = w.scale_factor().unwrap_or(2.0);
    let width = WIDTH * scale;
    let (cx, bottom) = match rect {
        Some(r) => {
            let p = r.position.to_physical::<f64>(scale);
            let z = r.size.to_physical::<f64>(scale);
            (p.x + z.width / 2.0, p.y + z.height)
        }
        None => (f64::MAX, 0.0),
    };
    let monitor = if rect.is_some() { app.monitor_from_point(cx, bottom.max(1.0)).ok().flatten() } else { None };
    let Some(monitor) = monitor.or_else(|| app.primary_monitor().ok().flatten()) else { return };
    let (mx, my) = (monitor.position().x as f64, monitor.position().y as f64);
    let mw = monitor.size().width as f64;
    let menu_bar = monitor.work_area().position.y as f64 - my;
    let top = if rect.is_some() { bottom.max(my + menu_bar) + 6.0 * scale } else { my + menu_bar.max(24.0 * scale) + 6.0 * scale };
    let cx = if cx == f64::MAX { mx + mw - width / 2.0 - 12.0 * scale } else { cx };
    let x = (cx - width / 2.0).clamp(mx + 8.0 * scale, mx + mw - width - 8.0 * scale);
    let _ = w.set_position(tauri::PhysicalPosition::new(x.round() as i32, top.round() as i32));
}

fn snooze_file(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("snoozed.json"))
}

pub(crate) fn load_snoozed(app: &AppHandle) -> HashMap<String, u64> {
    let now = now_ms();
    snooze_file(app)
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<HashMap<String, u64>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, until)| *until > now)
        .collect()
}

fn save_snoozed(app: &AppHandle, snoozed: &HashMap<String, u64>) {
    if let Some(p) = snooze_file(app) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, serde_json::to_vec(snoozed).unwrap_or_default());
    }
}

fn cred(app: &AppHandle) -> Result<Credential, String> {
    shared(app).cred.lock().unwrap().clone().ok_or_else(|| ApiError::NotPaired.to_string())
}

/// Everything the popover shows, read fresh each time it opens: the desk (cards waiting on you with their times, plus
/// the Now threads waiting on a reply) and the work in motion. A Mac paired before it had its own device kind can't
/// read the desk: it gets the plain needs list and a nudge to reconnect.
#[tauri::command]
pub(crate) async fn menu_load(app: AppHandle) -> Value {
    let s = shared(&app);
    let is_paired = paired(&app);
    let (needs, work, offline, update, snoozed) = {
        let state = s.state.lock().unwrap();
        (state.needs.clone(), state.work.clone(), state.offline, state.update.clone(), state.snoozed.clone())
    };
    let (latest, checking) = { let st = s.state.lock().unwrap(); (st.upd.latest.clone(), st.upd.checking || st.upd.installing) };
    let base = json!({
        "paired": is_paired,
        "version": env!("CARGO_PKG_VERSION"),
        "update": update,
        "latest": latest,
        "checking": checking,
        "login": app.autolaunch().is_enabled().unwrap_or(false),
        "work": work.map(|w| json!({ "on": w.on, "label": w.label })),
        "offline": offline,
        "snoozed": snoozed,
    });
    if !is_paired {
        return base;
    }
    let (desk, now, error, reconnect) = if s.demo {
        (Some(demo::desk()), Some(demo::now()), None, false)
    } else {
        let cred = s.cred.lock().unwrap().clone();
        match cred {
            None => (None, None, Some(ApiError::NotPaired.to_string()), false),
            Some(c) => {
                let (desk, now) = tokio::join!(s.api.get_value(&c, "/api/device/desk"), s.api.get_value(&c, "/api/device/now"));
                match desk {
                    Ok(d) => (Some(d), now.ok(), None, false),
                    Err(ApiError::DeskOnly) => (None, now.ok(), None, true),
                    Err(e) => (None, now.ok(), Some(e.to_string()), false),
                }
            }
        }
    };
    // Without the desk, the last needs read stands in (no times, no Now threads).
    let desk = desk.or_else(|| needs.map(|n| json!({ "needs": n.items, "count": n.count, "now": [] })));
    let mut out = base;
    out["desk"] = desk.unwrap_or(Value::Null);
    out["now"] = now.unwrap_or(Value::Null);
    out["error"] = error.map(Value::from).unwrap_or(Value::Null);
    out["reconnect"] = reconnect.into();
    out
}

/// Answers a card that needs you: one of its options, or a written reply.
#[tauri::command]
pub(crate) async fn menu_answer(app: AppHandle, card: String, option: Option<String>, text: Option<String>) -> Result<(), String> {
    let reply = match (option, text.map(|t| t.trim().to_string())) {
        (Some(o), _) => Answer::Option(o),
        (None, Some(t)) if !t.is_empty() && t.chars().count() <= 2000 && !t.contains("{{") => Answer::Text(t),
        (None, Some(t)) if t.contains("{{") => return Err("Answers can't contain “{{”".into()),
        _ => return Err("Write 1 to 2000 characters".into()),
    };
    send_answer(&app, &card, reply).await.map_err(|e| e.to_string())
}

/// A Now thread waiting on you: reply, pick, snooze until a time, or mark done (devices.mjs deskAct).
#[tauri::command]
pub(crate) async fn menu_act(app: AppHandle, id: String, kind: String, text: Option<String>, until: Option<String>) -> Result<(), String> {
    let mut body = json!({ "rid": uuid::Uuid::new_v4().simple().to_string(), "id": id, "kind": kind });
    match kind.as_str() {
        "reply" => {
            let t = text.unwrap_or_default().trim().to_string();
            if t.is_empty() || t.chars().count() > 2000 {
                return Err("Write 1 to 2000 characters".into());
            }
            body["text"] = t.into();
        }
        "snooze" => body["until"] = until.ok_or("No time to snooze until")?.into(),
        "done" => {}
        _ => return Err("Unknown action".into()),
    }
    let s = shared(&app);
    if s.demo {
        return Ok(());
    }
    s.api.post_value(&cred(&app)?, "/api/device/desk", body).await.map(|_| ()).map_err(|e| e.to_string())
}

/// Snoozes a card that needs you on this Mac: it leaves the count, the popover and the notifications until `until`
/// (ms since 1970), then comes back. `until` 0 wakes it now.
#[tauri::command]
pub(crate) fn menu_snooze(app: AppHandle, card: String, until: u64) {
    let s = shared(&app);
    let snoozed = {
        let mut state = s.state.lock().unwrap();
        if until > now_ms() {
            state.snoozed.insert(card.clone(), until);
            state.shown.remove(&card);
        } else {
            state.snoozed.remove(&card);
        }
        state.snoozed.clone()
    };
    save_snoozed(&app, &snoozed);
    if until > now_ms() {
        remove_notifications(&app, vec![card]);
    }
    render(&app);
}

#[tauri::command]
pub(crate) async fn menu_search(app: AppHandle, q: String) -> Result<Value, String> {
    let q = q.trim().chars().take(100).collect::<String>();
    if q.is_empty() {
        return Ok(json!({ "cards": [] }));
    }
    let s = shared(&app);
    if s.demo {
        return Ok(demo::search(&q));
    }
    s.api.post_value(&cred(&app)?, "/api/device/desk/search", json!({ "q": q })).await.map_err(|e| e.to_string())
}

/// Adds a task to the Board's Inbox: through the signed desk route, or through the signed-in Board page for a Mac
/// paired before it had its own device kind.
#[tauri::command]
pub(crate) async fn menu_add(app: AppHandle, title: String) -> Result<(), String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() || title.chars().count() > 500 {
        return Err("Write a title (up to 500 characters)".into());
    }
    if title.contains("{{") {
        return Err("Tasks can't contain “{{”".into());
    }
    let s = shared(&app);
    if s.demo {
        return Ok(());
    }
    match s.api.post_value(&cred(&app)?, "/api/device/desk/tasks", json!({ "title": title })).await {
        Ok(_) => Ok(()),
        Err(ApiError::DeskOnly) => quick_add(&app, &title, "").await,
        Err(e) => Err(e.to_string()),
    }
}

/// Opens a card (or a view, or the Board) in the main window and closes the popover.
#[tauri::command]
pub(crate) fn menu_open(app: AppHandle, card: Option<String>, view: Option<String>) {
    hide(&app);
    match (card, view.as_deref()) {
        (Some(id), _) if !id.is_empty() && id.len() <= 200 => open_in_main(&app, card_url(&id, None)),
        (_, Some("needs")) => page_view(&app, "you"),
        _ => show_main(&app),
    }
}

#[tauri::command]
pub(crate) fn menu_do(app: AppHandle, action: String) {
    match action.as_str() {
        "hide" => hide(&app),
        "pair" => {
            hide(&app);
            shared(&app).state.lock().unwrap().pair_prompted = true;
            start_pairing(&app);
        }
        "check" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { update::check(&app, update::How::Manual).await });
        }
        "restart" => app.restart(),
        "install" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { update::check(&app, update::How::Install).await });
        }
        "login" => {
            let auto = app.autolaunch();
            let _ = if auto.is_enabled().unwrap_or(false) { auto.disable() } else { auto.enable() };
            render(&app);
        }
        "work" => toggle_work(&app),
        "quit" => app.exit(0),
        _ => {}
    }
}

/// The page's own height, so the popover hugs its content (up to MAX_HEIGHT or the screen, then it scrolls).
#[tauri::command]
pub(crate) fn menu_resize(window: WebviewWindow, height: f64) {
    let screen = window.current_monitor().ok().flatten().map(|m| m.work_area().size.height as f64 / m.scale_factor()).unwrap_or(900.0);
    let h = height.clamp(120.0, MAX_HEIGHT.min(screen - 24.0));
    let _ = window.set_size(tauri::LogicalSize::new(WIDTH, h.round()));
}
