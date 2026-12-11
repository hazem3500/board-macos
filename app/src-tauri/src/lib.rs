//! Board for macOS. The main window is the same https://board.zem.cool/oz/ page (Cloudflare Access session in
//! WebKit's persistent store, no UI fork). Native parts: a menu-bar count with a popover you can answer, snooze,
//! search and add from (a right-click still gives the plain menu), Dock
//! badge, notifications with answer buttons and inline reply, ⌥⌘B Quick add panel, Work mode, board:// links,
//! Services, the app menu and auto-update. Reads and answers use the signed device routes (api.rs), paired from the
//! signed-in Board page; Quick add goes through the signed-in page itself, so it adds no new credential.
mod api;
mod demo;
pub mod logic;
#[cfg(target_os = "macos")]
mod mac;
mod menu;
mod update;

use crate::menu::show_menu;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::menu::{AboutMetadata, CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::webview::PageLoadEvent;
use tauri::window::Color;
use tauri::{AppHandle, Emitter, Manager, RunEvent, Theme, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::UpdaterExt;

use crate::api::{Answer, Api, ApiError, Credential};
use crate::logic::{Nav, board_url, card_url, is_board, js_string, parse_link, parse_page_message, quick_add_body, short, Item, Link, Needs, PageMessage, UpdateAsk, Work};

const POLL: Duration = Duration::from_secs(30);
const UPDATE_EVERY: Duration = Duration::from_secs(6 * 3600);
const MENU_ITEMS: usize = 8;
const QUICK_SHORTCUT: &str = "CmdOrCtrl+Alt+B";

static APP: OnceLock<AppHandle> = OnceLock::new();

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn user_agent() -> String {
    // Safari's own string, so sign-in pages treat the window like Safari, plus a token the Board page looks for.
    format!(
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15 BoardMac/{}",
        env!("CARGO_PKG_VERSION")
    )
}

#[derive(Default)]
struct State {
    needs: Option<Needs>,
    work: Option<Work>,
    offline: bool,
    /// Every card id seen this run (so a card is announced once), and the ones with a notification showing.
    ever: HashSet<String>,
    shown: HashSet<String>,
    seeded: bool,
    /// Cards by id, for answering from a notification after the list moved on.
    known: HashMap<String, Item>,
    /// What the tray menu lists, by index (menu ids carry the index, not the card id).
    menu: Vec<Item>,
    /// A newer version already downloaded and installed: the next launch runs it.
    update: Option<String>,
    upd: update::Upd,
    /// The page the main window last loaded, so page messages are only taken from the Board itself.
    page: Option<Url>,
    pair_prompted: bool,
    panel: Panel,
    zoom: f64,
    /// Cards snoozed from the popover: card id to the time (ms) they come back. Kept in the app config dir.
    snoozed: HashMap<String, u64>,
    /// When the popover last hid because it lost focus: a click on the tray icon that caused it shouldn't reopen it.
    menu_hidden: Option<Instant>,
}

#[derive(Clone, Default, Serialize)]
struct Panel {
    mode: String,
    prefill: String,
    card: Option<String>,
    title: String,
    text: String,
}

struct Shared {
    state: Mutex<State>,
    cred: Mutex<Option<Credential>>,
    api: Api,
    wake: tokio::sync::Notify,
    demo: bool,
    /// BOARD_DEMO=unpaired: the demo as a Mac that isn't connected yet (for the not-connected screenshot).
    unpaired_demo: bool,
    pending: Mutex<HashMap<String, tokio::sync::oneshot::Sender<i32>>>,
}

fn shared(app: &AppHandle) -> Arc<Shared> {
    app.state::<Arc<Shared>>().inner().clone()
}

fn paired(app: &AppHandle) -> bool {
    let s = shared(app);
    (s.demo && !s.unpaired_demo) || s.cred.lock().unwrap().is_some()
}

// ---------- main window ----------

/// Glue for the Board page inside the app (only on board.zem.cool): links to other sites open in the default browser,
/// the page is told it runs in the Mac app (`board-mac` on <html>, so its header becomes the title bar beside the
/// traffic lights), a press on that header moves the window, and the page's surface colour reaches the window so the
/// edges, the title bar and the overscroll read as one surface. The page paints its colours in oklch, which the app
/// can't parse, so a 1×1 canvas turns whatever the page uses into sRGB; transparent layers are skipped.
const PAGE_SCRIPT: &str = r#"(() => {
  if (location.origin !== 'https://board.zem.cool') return;
  const root = document.documentElement;
  root.classList.add('board-mac');
  const send = path => location.assign('board-app://' + path);
  const outside = href => { try { const u = new URL(href, location.href); return /^(https?|mailto):$/.test(u.protocol) && u.origin !== location.origin ? u.href : null } catch { return null } };
  document.addEventListener('click', e => {
    const a = e.target instanceof Element ? e.target.closest('a[href]') : null;
    const u = a && outside(a.href);
    if (u) { e.preventDefault(); e.stopPropagation(); send('external?u=' + encodeURIComponent(u)) }
  }, true);
  const open = window.open;
  window.open = (url, ...rest) => { const u = outside(url); if (u) { send('external?u=' + encodeURIComponent(u)); return null } return open.call(window, url, ...rest) };

  // The header is the title bar: drag it to move the window, double-click it to zoom. Controls in it stay controls.
  const still = 'a,button,input,select,textarea,label,summary,[role=button],[role=tab],[role=link],[contenteditable=""],[contenteditable=true]';
  const onBar = t => t instanceof Element && !!t.closest('[data-app-drag]') && !t.closest(still);
  // The second press of a double-click zooms: the first already went to the native drag, so no dblclick follows.
  addEventListener('mousedown', e => { if (e.button === 0 && e.detail <= 2 && onBar(e.target)) { e.preventDefault(); send(e.detail === 2 ? 'zoom' : 'drag') } }, true);
  // Full screen hides the traffic lights, so the header gives their room back.
  const full = () => root.classList.toggle('board-mac-full', innerWidth === screen.width && innerHeight === screen.height);
  addEventListener('resize', full);
  full();

  const ink = document.createElement('canvas'); ink.width = ink.height = 1;
  const pen = ink.getContext('2d', { willReadFrequently: true });
  const solid = c => {
    if (!c || !pen) return null;
    pen.clearRect(0, 0, 1, 1); pen.fillStyle = 'rgba(0, 0, 0, 0)'; pen.fillStyle = c; pen.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = pen.getImageData(0, 0, 1, 1).data;
    return a >= 250 ? 'rgb(' + r + ', ' + g + ', ' + b + ')' : null;
  };
  const surface = () => {
    for (const el of [document.body, root]) { const c = el && solid(getComputedStyle(el).backgroundColor); if (c) return c }
    return solid(document.querySelector('meta[name="theme-color"]')?.content);
  };
  let last = '';
  const tell = force => { const bg = surface(); if (bg && (force || bg !== last)) { last = bg; send('theme?bg=' + encodeURIComponent(bg)) } };
  addEventListener('DOMContentLoaded', () => {
    tell();
    new MutationObserver(() => requestAnimationFrame(() => tell())).observe(root, { attributes: true, attributeFilter: ['class', 'style', 'data-theme'] });
    matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => requestAnimationFrame(() => tell(true)));
  });
  // The app takes messages only once the page has finished loading: say the colour again then.
  addEventListener('load', () => setTimeout(() => tell(true), 300));
})();"#;

/// The page's own surface colours (styles.css --background), used before the page has painted so a dark Mac never
/// flashes white: light oklch(0.978 0 0), dark oklch(0.18 0 0).
const LIGHT_SURFACE: Color = Color(247, 247, 247, 255);
const DARK_SURFACE: Color = Color(18, 18, 18, 255);

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("main")
}

fn create_main(app: &AppHandle, visible: bool) -> tauri::Result<WebviewWindow> {
    let handle = app.clone();
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(board_url("/oz/")))
        .title("Board")
        .inner_size(1200.0, 820.0)
        .min_inner_size(420.0, 520.0)
        .visible(false)
        .user_agent(&user_agent())
        .initialization_script(PAGE_SCRIPT)
        .on_navigation(move |url| on_navigation(&handle, url))
        .on_page_load(|window, payload| {
            if payload.event() == PageLoadEvent::Finished {
                page_loaded(window.app_handle(), payload.url().clone());
            } else {
                // A page still loading can't send messages under the previous page's URL (review, optional hardening).
                shared(window.app_handle()).state.lock().unwrap().page = None;
            }
        });
    // The page runs under a transparent title bar and its 52 px header is the title bar: the traffic lights sit in it,
    // centred, beside "Board" (styles.css `.board-mac`).
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(20.0, 20.0));
    let window = builder.build()?;
    fit_to_screen(&window);
    // Built hidden, so its first frame is already the page's last surface (or the Mac's light or dark one), never a
    // white window.
    let dark = window.theme().map(|t| t == Theme::Dark).unwrap_or(false);
    let surface = saved_surface(app).unwrap_or(if dark { DARK_SURFACE } else { LIGHT_SURFACE });
    let _ = window.set_background_color(Some(surface));
    let Color(r, g, b, _) = surface;
    let _ = window.set_theme(Some(if logic::is_dark(r, g, b) { Theme::Dark } else { Theme::Light }));
    if visible {
        let _ = window.show();
    }
    Ok(window)
}

/// Keeps the main window inside the usable part of its screen (logic::fit_frame). Runs after the saved size and place
/// are restored, and again when the window lands on a display with another scale.
fn fit_to_screen(window: &WebviewWindow) {
    if window.is_fullscreen().unwrap_or(false) || window.is_maximized().unwrap_or(false) {
        return;
    }
    let Some(monitor) = window.current_monitor().ok().flatten().or_else(|| window.primary_monitor().ok().flatten()) else {
        return;
    };
    let (Ok(pos), Ok(outer), Ok(inner)) = (window.outer_position(), window.outer_size(), window.inner_size()) else {
        return;
    };
    let area = monitor.work_area();
    let frame = (pos.x, pos.y, outer.width, outer.height);
    let usable = (area.position.x, area.position.y, area.size.width, area.size.height);
    if let Some((x, y, w, h)) = logic::fit_frame(frame, usable) {
        // set_size takes the inner size; the frame around it keeps its own thickness.
        let (dw, dh) = (outer.width.saturating_sub(inner.width), outer.height.saturating_sub(inner.height));
        let _ = window.set_size(tauri::PhysicalSize::new(w.saturating_sub(dw), h.saturating_sub(dh)));
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

/// The page's surface colour from the last run (app config dir, `surface`: "r,g,b").
fn saved_surface(app: &AppHandle) -> Option<Color> {
    let text = std::fs::read_to_string(app.path().app_config_dir().ok()?.join("surface")).ok()?;
    let mut parts = text.trim().split(',').map(|p| p.trim().parse::<u8>().ok());
    let (r, g, b) = (parts.next()??, parts.next()??, parts.next()??);
    Some(Color(r, g, b, 255))
}

fn save_surface(app: &AppHandle, r: u8, g: u8, b: u8) {
    if let Ok(dir) = app.path().app_config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("surface"), format!("{r},{g},{b}"));
    }
}

/// Every navigation in the main window (logic::navigation, review change 1). `board-app://` is the page talking to the
/// app: handled here and cancelled, so it never leaves the app. Only the Board and its Access sign-in load in place;
/// other web pages open in the default browser; only mailto: and T3 Code thread links go to macOS; anything else is dropped.
fn on_navigation(app: &AppHandle, url: &Url) -> bool {
    match logic::navigation(url) {
        Nav::Load => true,
        Nav::Message => {
            let (app, url) = (app.clone(), url.clone());
            tauri::async_runtime::spawn(async move { page_message(&app, &url).await });
            false
        }
        Nav::Browser | Nav::MacOs => {
            let _ = app.opener().open_url(url.as_str(), None::<&str>);
            false
        }
        Nav::Drop => false,
    }
}

fn page_loaded(app: &AppHandle, url: Url) {
    let s = shared(app);
    let on_board = is_board(&url) && url.path().starts_with("/oz");
    let ask_pair = {
        let mut state = s.state.lock().unwrap();
        state.page = Some(url.clone());
        let ask = on_board && !s.demo && s.cred.lock().unwrap().is_none() && !state.pair_prompted;
        if ask {
            state.pair_prompted = true;
        }
        ask
    };
    // Signed in but not connected yet: the Board page offers "Connect" (pwa.js), once per launch.
    if ask_pair && url.query_pairs().all(|(k, _)| k != "device") {
        start_pairing(app);
    }
}

fn start_pairing(app: &AppHandle) {
    if let Some(w) = main_window(app) {
        let _ = w.navigate(board_url("/oz/?device=pair"));
        show_main(app);
    }
}

async fn page_message(app: &AppHandle, url: &Url) {
    let s = shared(app);
    let from_board = s.state.lock().unwrap().page.as_ref().is_some_and(is_board);
    if !from_board {
        return;
    }
    match parse_page_message(url) {
        PageMessage::Pair { code, client_id, client_secret } => {
            let name = computer_name();
            match s.api.pair(&code, &client_id, &client_secret, &name).await {
                Ok(cred) => {
                    *s.cred.lock().unwrap() = Some(cred);
                    s.state.lock().unwrap().seeded = false;
                    notify_permission(app);
                    update::push(app);
                    note(app, "This Mac is connected", "Cards that need you now show in the menu bar and as notifications you can answer.");
                    s.wake.notify_one();
                }
                Err(e) => note(app, "Couldn't connect this Mac", &e.to_string()),
            }
        }
        PageMessage::External(target) => {
            let _ = app.opener().open_url(target.as_str(), None::<&str>);
        }
        PageMessage::Theme(r, g, b) => {
            if let Some(w) = main_window(app) {
                let _ = w.set_background_color(Some(Color(r, g, b, 255)));
                // The traffic lights and window chrome follow the page's own pick (Light, Dark or System).
                let _ = w.set_theme(Some(if logic::is_dark(r, g, b) { Theme::Dark } else { Theme::Light }));
            }
            save_surface(app, r, g, b);
        }
        PageMessage::Drag => {
            if let Some(w) = main_window(app) {
                let _ = w.start_dragging();
            }
        }
        PageMessage::Zoom => {
            if let Some(w) = main_window(app) {
                let _ = if w.is_maximized().unwrap_or(false) { w.unmaximize() } else { w.maximize() };
            }
        }
        PageMessage::Done { request, status } => {
            if let Some(tx) = s.pending.lock().unwrap().remove(&request) {
                let _ = tx.send(status);
            }
        }
        PageMessage::Update(ask) => match ask {
            UpdateAsk::Status => update::push(app),
            UpdateAsk::Auto(on) => update::set_auto(app, on),
            UpdateAsk::Check | UpdateAsk::Install => {
                let how = if ask == UpdateAsk::Check { update::How::Page } else { update::How::Install };
                let app = app.clone();
                tauri::async_runtime::spawn(async move { update::check(&app, how).await });
            }
        },
        PageMessage::Unknown => {}
    }
}

fn computer_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Mac".into())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = main_window(app) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn open_in_main(app: &AppHandle, url: Url) {
    if let Some(w) = main_window(app) {
        let _ = w.navigate(url);
    }
    show_main(app);
}

/// Runs a key the Board page already understands (n: new task, /: search, ⌘K: commands).
fn page_key(app: &AppHandle, key: &str, meta: bool) {
    if let Some(w) = main_window(app) {
        let script = format!(
            "(() => {{ if (!{meta}) document.activeElement?.blur?.(); const t = document.activeElement || document.body; t.dispatchEvent(new KeyboardEvent('keydown', {{ key: {key}, metaKey: {meta}, bubbles: true, cancelable: true }})) }})()",
            key = js_string(key)
        );
        let _ = w.eval(script);
    }
    show_main(app);
}

/// Switches the Board page to one of its views by its link (#/needs), never by a key: a digit would reach the page's own
/// shortcuts (For you reads 1-9 as an answer to the selected ask).
fn page_view(app: &AppHandle, view: &str) {
    if let Some(w) = main_window(app) {
        let script = format!("(() => {{ location.hash = {hash} }})()", hash = js_string(&format!("#/{view}")));
        let _ = w.eval(script);
    }
    show_main(app);
}

// ---------- reading the Board ----------

async fn poll(app: AppHandle) {
    loop {
        refresh(&app).await;
        let s = shared(&app);
        tokio::select! {
            _ = tokio::time::sleep(POLL) => {}
            _ = s.wake.notified() => {}
        }
    }
}

async fn refresh(app: &AppHandle) {
    let s = shared(app);
    if s.demo && s.unpaired_demo {
        render(app);
        return;
    }
    if s.demo {
        let (needs, work) = {
            let state = s.state.lock().unwrap();
            (state.needs.clone().unwrap_or_else(demo::needs), state.work.clone().unwrap_or_else(demo::work))
        };
        apply(app, needs, Some(work));
        return;
    }
    let cred = s.cred.lock().unwrap().clone();
    let Some(cred) = cred else {
        render(app);
        return;
    };
    match s.api.needs(&cred).await {
        Ok(needs) => {
            let work = s.api.work(&cred).await.ok();
            s.state.lock().unwrap().offline = false;
            apply(app, needs, work);
        }
        Err(ApiError::Revoked) => {
            api::forget();
            *s.cred.lock().unwrap() = None;
            let shown: Vec<String> = {
                let mut state = s.state.lock().unwrap();
                state.needs = None;
                state.work = None;
                state.pair_prompted = false;
                state.shown.drain().collect()
            };
            remove_notifications(app, shown);
            render(app);
        }
        Err(_) => {
            s.state.lock().unwrap().offline = true;
            render(app);
        }
    }
}

fn apply(app: &AppHandle, needs: Needs, work: Option<Work>) {
    let s = shared(app);
    let (fresh, gone) = {
        let mut state = s.state.lock().unwrap();
        for item in &needs.items {
            state.known.insert(item.id.clone(), item.clone());
        }
        let ids: HashSet<String> = needs.items.iter().map(|i| i.id.clone()).collect();
        let gone: Vec<String> = state.shown.iter().filter(|id| !ids.contains(*id)).cloned().collect();
        // The first read after launch or pairing only learns what's there (no burst of old cards), except in the demo.
        let fresh: Vec<Item> = if state.seeded || s.demo {
            needs.items.iter().filter(|i| !state.ever.contains(&i.id)).cloned().collect()
        } else {
            Vec::new()
        };
        state.seeded = true;
        state.ever.extend(ids.iter().cloned());
        for id in &gone {
            state.shown.remove(id);
        }
        state.shown.extend(fresh.iter().map(|i| i.id.clone()));
        state.needs = Some(needs.clone());
        if work.is_some() {
            state.work = work;
        }
        (fresh, gone)
    };
    #[cfg(target_os = "macos")]
    {
        let items = needs.items.clone();
        let _ = app.run_on_main_thread(move || {
            mac::set_categories(&items);
            for item in &fresh {
                mac::post(item);
            }
            mac::remove(&gone);
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (fresh, gone);
    render(app);
}

fn remove_notifications(app: &AppHandle, ids: Vec<String>) {
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(move || mac::remove(&ids));
    #[cfg(not(target_os = "macos"))]
    let _ = (app, ids);
}

fn note(app: &AppHandle, title: &str, body: &str) {
    #[cfg(target_os = "macos")]
    {
        let (title, body) = (title.to_string(), body.to_string());
        let _ = app.run_on_main_thread(move || mac::note(&title, &body));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, title, body);
}

fn notify_permission(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(mac::request_permission);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

// ---------- answering ----------

/// Sends one answer and, once the Board has it (or already had it), drops the card everywhere: list, count, notification.
async fn send_answer(app: &AppHandle, card: &str, reply: Answer) -> Result<(), ApiError> {
    let s = shared(app);
    let result = if s.demo {
        Ok(())
    } else {
        let cred = s.cred.lock().unwrap().clone();
        match cred {
            Some(cred) => s.api.answer(&cred, card, reply).await,
            None => Err(ApiError::NotPaired),
        }
    };
    match result {
        Ok(()) | Err(ApiError::Status(409, _)) => {
            {
                let mut state = s.state.lock().unwrap();
                if let Some(needs) = state.needs.as_mut() {
                    if needs.items.iter().any(|i| i.id == card) {
                        needs.count = needs.count.saturating_sub(1);
                    }
                    needs.items.retain(|i| i.id != card);
                }
                state.shown.remove(card);
                state.snoozed.remove(card);
            }
            remove_notifications(app, vec![card.to_string()]);
            render(app);
            if !s.demo {
                s.wake.notify_one();
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn answer(app: &AppHandle, card: String, reply: Answer) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let picked = match &reply {
            Answer::Option(o) => Some(o.clone()),
            Answer::Text(_) => None,
        };
        match send_answer(&app, &card, reply).await {
            Ok(()) => {}
            Err(e) => {
                // Like Android: open the card with the option picked, one tap to send it from the Board page.
                note(&app, "Couldn't send your answer", &format!("{e}. The card is open in Board."));
                let app2 = app.clone();
                let url = card_url(&card, picked.as_deref());
                let _ = app.run_on_main_thread(move || open_in_main(&app2, url));
            }
        }
    });
}

/// Called by mac.rs from any thread.
#[cfg(target_os = "macos")]
pub(crate) fn on_notification(response: mac::Response) {
    let Some(app) = APP.get().cloned() else { return };
    let s = shared(&app);
    match response {
        mac::Response::Open(card) => {
            let app2 = app.clone();
            let _ = app.run_on_main_thread(move || open_in_main(&app2, card_url(&card, None)));
        }
        mac::Response::Option(card, index) => {
            let known = s.state.lock().unwrap().known.get(&card).cloned();
            tauri::async_runtime::spawn(async move {
                // After a restart the app hasn't read this card yet: fetch it (it must still be waiting).
                let item = match known {
                    Some(item) => Some(item),
                    None => {
                        let s = shared(&app);
                        let cred = s.cred.lock().unwrap().clone();
                        match cred {
                            Some(cred) => s.api.card(&cred, &card).await.ok(),
                            None => None,
                        }
                    }
                };
                match item.and_then(|i| i.ordered_options().get(index).cloned()) {
                    Some(option) => answer(&app, card, Answer::Option(option)),
                    None => {
                        let app2 = app.clone();
                        let _ = app.run_on_main_thread(move || open_in_main(&app2, card_url(&card, None)));
                    }
                }
            });
        }
        mac::Response::Reply(card, text) => {
            let text = text.trim().to_string();
            if !text.is_empty() {
                answer(&app, card, Answer::Text(text));
            }
        }
    }
}

/// Services menu: "Add to Board" (selected text) or "Open in Board" (a selected link). Main thread.
#[cfg(target_os = "macos")]
pub(crate) fn on_service(open: bool, text: String) {
    let Some(app) = APP.get().cloned() else { return };
    if open {
        let link = text.split_whitespace().find(|w| w.starts_with("https://") || w.starts_with("board://")).unwrap_or("");
        handle_link(&app, link);
    } else {
        show_panel(&app, Panel { mode: "add".into(), prefill: short(&text, 500), ..Default::default() });
    }
}

// ---------- menu bar ----------

fn tray(app: &AppHandle) -> Option<TrayIcon> {
    app.tray_by_id("board")
}

fn render(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(e) = render_now(&app2) {
            eprintln!("Board: menu update failed: {e}");
        }
    });
}

fn render_now(app: &AppHandle) -> tauri::Result<()> {
    let s = shared(app);
    let is_paired = paired(app);
    let (needs, work, offline, update, latest) = {
        let mut state = s.state.lock().unwrap();
        let now = now_ms();
        state.snoozed.retain(|_, until| *until > now);
        let mut needs = state.needs.clone();
        // A snoozed card leaves the count and the lists until it comes back.
        if let Some(n) = needs.as_mut() {
            let before = n.items.len();
            n.items.retain(|i| !state.snoozed.contains_key(&i.id));
            n.count = n.count.saturating_sub(before - n.items.len());
        }
        (needs, state.work.clone(), state.offline, state.update.clone(), state.upd.latest.clone())
    };
    let count = needs.as_ref().map(|n| n.count).unwrap_or(0);
    let items: Vec<Item> = needs.as_ref().map(|n| n.items.iter().take(MENU_ITEMS).cloned().collect()).unwrap_or_default();

    let menu = Menu::new(app)?;
    let header = if !is_paired {
        "Connect this Mac to see what needs you".to_string()
    } else if needs.is_none() {
        "Reading the Board…".to_string()
    } else if count == 0 {
        "Nothing needs you".to_string()
    } else {
        format!("Waiting on you · {count}")
    };
    menu.append(&MenuItem::with_id(app, "header", header, false, None::<&str>)?)?;
    if offline && is_paired {
        menu.append(&MenuItem::with_id(app, "offline", "Offline: showing the last read", false, None::<&str>)?)?;
    }
    for (i, item) in items.iter().enumerate() {
        let sub = Submenu::with_id(app, format!("card:{i}"), short(&item.title, 56), true)?;
        let byline = item.byline();
        if !byline.is_empty() {
            sub.append(&MenuItem::with_id(app, format!("by:{i}"), short(&byline, 60), false, None::<&str>)?)?;
            sub.append(&PredefinedMenuItem::separator(app)?)?;
        }
        if item.is_choice() {
            for (j, option) in item.ordered_options().iter().enumerate() {
                let label = if Some(option) == item.recommend.as_ref() { format!("{option}  (recommended)") } else { option.clone() };
                sub.append(&MenuItem::with_id(app, format!("opt:{i}:{j}"), short(&label, 60), true, None::<&str>)?)?;
            }
            sub.append(&PredefinedMenuItem::separator(app)?)?;
        } else if item.is_text() {
            sub.append(&MenuItem::with_id(app, format!("reply:{i}"), "Reply…", true, None::<&str>)?)?;
            sub.append(&PredefinedMenuItem::separator(app)?)?;
        }
        sub.append(&MenuItem::with_id(app, format!("open:{i}"), "Open in Board", true, None::<&str>)?)?;
        menu.append(&sub)?;
    }
    if count > items.len() {
        menu.append(&MenuItem::with_id(app, "more", format!("{} more in Needs me…", count - items.len()), true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    if let Some(work) = &work {
        menu.append(&CheckMenuItem::with_id(app, "work", "Work mode", true, work.on, None::<&str>)?)?;
        if let Some(label) = work.label.as_deref().filter(|l| !l.is_empty()) {
            menu.append(&MenuItem::with_id(app, "work-label", format!("   {label}"), false, None::<&str>)?)?;
        }
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&MenuItem::with_id(app, "quick", "Quick Add…", true, Some(QUICK_SHORTCUT))?)?;
    menu.append(&MenuItem::with_id(app, "show", "Open Board", true, None::<&str>)?)?;
    if !is_paired {
        menu.append(&MenuItem::with_id(app, "pair", "Connect This Mac…", true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    match &update {
        Some(v) => menu.append(&MenuItem::with_id(app, "restart", format!("Restart to Update to {v}"), true, None::<&str>)?)?,
        None => match &latest {
            Some(v) => menu.append(&MenuItem::with_id(app, "install", format!("Update to {v} and Restart"), true, None::<&str>)?)?,
            None => menu.append(&MenuItem::with_id(app, "check", "Check for Updates…", true, None::<&str>)?)?,
        },
    }
    let login = app.autolaunch().is_enabled().unwrap_or(false);
    menu.append(&CheckMenuItem::with_id(app, "login", "Open at Login", true, login, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "quit", "Quit Board", true, Some("CmdOrCtrl+Q"))?)?;

    s.state.lock().unwrap().menu = items;
    if let Some(t) = tray(app) {
        t.set_menu(Some(menu))?;
        t.set_title(if is_paired && count > 0 { Some(count.to_string()) } else { None })?;
        t.set_tooltip(Some(if count > 0 { format!("Board: {count} waiting on you") } else { "Board".to_string() }))?;
    }
    if let Some(w) = main_window(app) {
        let _ = w.set_badge_count(if is_paired && count > 0 { Some(count as i64) } else { None });
    }
    // An open popover reads again (it keeps whatever is being typed).
    if let Some(w) = app.get_webview_window("menu").filter(|w| w.is_visible().unwrap_or(false)) {
        let _ = w.eval("window.boardMenu && window.boardMenu.changed()");
    }
    Ok(())
}

fn on_menu(app: &AppHandle, event: MenuEvent) {
    let id = event.id().as_ref().to_string();
    let s = shared(app);
    let item_at = |i: &str| i.parse::<usize>().ok().and_then(|i| s.state.lock().unwrap().menu.get(i).cloned());
    let parts: Vec<&str> = id.split(':').collect();
    match parts.as_slice() {
        ["opt", i, j] => {
            if let (Some(item), Ok(j)) = (item_at(i), j.parse::<usize>()) {
                if let Some(option) = item.ordered_options().get(j).cloned() {
                    answer(app, item.id, Answer::Option(option));
                }
            }
        }
        ["reply", i] => {
            if let Some(item) = item_at(i) {
                show_panel(app, Panel { mode: "reply".into(), card: Some(item.id.clone()), title: item.title.clone(), text: item.text.clone().unwrap_or_default(), ..Default::default() });
            }
        }
        ["open", i] => {
            if let Some(item) = item_at(i) {
                open_in_main(app, card_url(&item.id, None));
            }
        }
        ["more"] | ["view", "needs"] => page_view(app, "you"),
        ["view", "board"] => page_view(app, "board"),
        ["view", "priorities"] => page_view(app, "priorities"),
        ["view", "activity"] => page_view(app, "activity"),
        ["new-task"] => page_key(app, "n", false),
        ["find"] => page_key(app, "/", false),
        ["palette"] => page_key(app, "k", true),
        ["work"] => toggle_work(app),
        ["quick"] => show_panel(app, Panel { mode: "add".into(), ..Default::default() }),
        ["show"] => show_main(app),
        ["pair"] => {
            s.state.lock().unwrap().pair_prompted = true;
            start_pairing(app);
        }
        ["check"] => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { update::check(&app, update::How::Manual).await });
        }
        ["restart"] => app.restart(),
        ["install"] => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { update::check(&app, update::How::Install).await });
        }
        ["login"] => {
            let auto = app.autolaunch();
            let _ = if auto.is_enabled().unwrap_or(false) { auto.disable() } else { auto.enable() };
            render(app);
        }
        ["quit"] => app.exit(0),
        ["reload"] => {
            if let Some(w) = main_window(app) {
                let _ = w.reload();
            }
        }
        ["zoom", how] => {
            let zoom = {
                let mut state = s.state.lock().unwrap();
                let z = if state.zoom == 0.0 { 1.0 } else { state.zoom };
                state.zoom = match *how {
                    "in" => (z + 0.1).min(2.0),
                    "out" => (z - 0.1).max(0.6),
                    _ => 1.0,
                };
                state.zoom
            };
            if let Some(w) = main_window(app) {
                let _ = w.set_zoom(zoom);
            }
        }
        ["help"] => {
            let _ = app.opener().open_url("https://github.com/hazem3500/board-macos#readme", None::<&str>);
        }
        _ => {}
    }
}

fn toggle_work(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let s = shared(&app);
        let on = !s.state.lock().unwrap().work.as_ref().map(|w| w.on).unwrap_or(false);
        let result = if s.demo {
            Ok(Work { on, manual: true, label: Some(if on { "On until Fri 0:00" } else { "Off until Sun 8:00" }.into()) })
        } else {
            let cred = s.cred.lock().unwrap().clone();
            match cred {
                Some(cred) => s.api.set_work(&cred, on).await,
                None => Err(ApiError::NotPaired),
            }
        };
        match result {
            Ok(work) => s.state.lock().unwrap().work = Some(work),
            Err(e) => note(&app, "Couldn't switch Work mode", &e.to_string()),
        }
        render(&app);
    });
}

// ---------- Quick add / reply panel ----------

fn panel_window(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(w) = app.get_webview_window("quick") {
        return Ok(w);
    }
    let builder = WebviewWindowBuilder::new(app, "quick", WebviewUrl::App("quick.html".into()))
        .title("Quick Add")
        .inner_size(620.0, 132.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .shadow(true)
        .visible(false)
        .center();
    #[cfg(target_os = "macos")]
    let builder = builder.effects(
        tauri::window::EffectsBuilder::new()
            .effect(tauri::window::Effect::Popover)
            .state(tauri::window::EffectState::Active)
            .radius(14.0)
            .build(),
    );
    builder.build()
}

fn show_panel(app: &AppHandle, panel: Panel) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let reply = panel.mode == "reply";
        shared(&app2).state.lock().unwrap().panel = panel;
        if let Ok(w) = panel_window(&app2) {
            let _ = w.set_size(tauri::LogicalSize::new(620.0, if reply { 300.0 } else { 132.0 }));
            let _ = w.center();
            let _ = w.show();
            let _ = w.set_focus();
            let _ = w.emit("panel", ());
            let _ = w.eval("window.boardPanel && window.boardPanel.refresh()");
        }
    });
}

fn toggle_panel(app: &AppHandle) {
    let visible = app.get_webview_window("quick").and_then(|w| w.is_visible().ok()).unwrap_or(false);
    if visible {
        if let Some(w) = app.get_webview_window("quick") {
            let _ = w.hide();
        }
    } else {
        show_panel(app, Panel { mode: "add".into(), ..Default::default() });
    }
}

#[tauri::command]
fn panel_info(app: AppHandle) -> Panel {
    shared(&app).state.lock().unwrap().panel.clone()
}

#[tauri::command]
fn panel_hide(window: WebviewWindow) {
    let _ = window.hide();
}

#[tauri::command]
fn panel_open_board(app: AppHandle, window: WebviewWindow) {
    let _ = window.hide();
    show_main(&app);
}

#[tauri::command]
async fn panel_submit(app: AppHandle, text: String, note: String) -> Result<String, String> {
    let s = shared(&app);
    let panel = s.state.lock().unwrap().panel.clone();
    if panel.mode == "reply" {
        let card = panel.card.ok_or("No card")?;
        let text = text.trim().to_string();
        if text.is_empty() || text.chars().count() > 2000 {
            return Err("Write 1 to 2000 characters".into());
        }
        if text.contains("{{") {
            return Err("Answers can't contain “{{”".into());
        }
        if s.demo {
            return Ok("Sent".into());
        }
        let cred = s.cred.lock().unwrap().clone().ok_or("Connect this Mac first (menu bar → Connect This Mac…)")?;
        return match s.api.answer(&cred, &card, Answer::Text(text)).await {
            Ok(()) => {
                remove_notifications(&app, vec![card]);
                s.wake.notify_one();
                Ok("Sent".into())
            }
            Err(e) => Err(e.to_string()),
        };
    }
    quick_add(&app, &text, &note).await.map(|_| "Added to Inbox".to_string())
}

/// Adds a task through the signed-in Board page in the main window (its own Access session, the same request its Quick
/// add sends), so the app holds no owner credential. The page reports the status back through `board-app://done`.
async fn quick_add(app: &AppHandle, title: &str, note: &str) -> Result<(), String> {
    let s = shared(app);
    let body = quick_add_body(title, note, &format!("oz-ui-{}", uuid::Uuid::new_v4())).ok_or("Write a title (up to 500 characters)")?;
    if s.demo {
        return Ok(());
    }
    let on_board = s.state.lock().unwrap().page.as_ref().is_some_and(|u| is_board(u) && u.path().starts_with("/oz"));
    let Some(main) = main_window(app).filter(|_| on_board) else {
        show_main(app);
        return Err("Sign in to the Board first: it's open in the Board window.".into());
    };
    let request = uuid::Uuid::new_v4().simple().to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();
    s.pending.lock().unwrap().insert(request.clone(), tx);
    let script = format!(
        "(async () => {{ let s = -1; if (location.origin !== 'https://board.zem.cool') return location.assign('board-app://done?r={request}&s=0'); try {{ const r = await fetch('https://board.zem.cool/api/board/tasks', {{ method: 'POST', credentials: 'same-origin', redirect: 'manual', headers: {{ accept: 'application/json', 'content-type': 'application/json' }}, body: {body} }}); s = r.type === 'opaqueredirect' ? 0 : r.status }} catch {{}} location.assign('board-app://done?r={request}&s=' + s); if (s === 201 || s === 200) dispatchEvent(new Event('online')) }})()",
        body = js_string(&body.to_string())
    );
    main.eval(script).map_err(|e| e.to_string())?;
    let status = tokio::time::timeout(Duration::from_secs(15), rx).await;
    s.pending.lock().unwrap().remove(&request);
    match status {
        Ok(Ok(200 | 201)) => Ok(()),
        Ok(Ok(0 | 401 | 403)) => {
            show_main(app);
            Err("Your Board sign-in expired. Sign in again in the Board window.".into())
        }
        Ok(Ok(-1)) => Err("Can't reach the Board".into()),
        Ok(Ok(code)) => Err(format!("The Board answered {code}")),
        _ => Err("No answer from the Board".into()),
    }
}

// ---------- links, updates, app menu ----------

fn handle_link(app: &AppHandle, raw: &str) {
    match parse_link(raw) {
        Link::Show => show_main(app),
        Link::View(view) => match view.as_str() {
            "needs" => page_view(app, "you"),
            "board" => page_view(app, "board"),
            _ => open_in_main(app, board_url("/oz/#/projects")),
        },
        Link::Card(id) => open_in_main(app, card_url(&id, None)),
        Link::Add(text) => show_panel(app, Panel { mode: "add".into(), prefill: text, ..Default::default() }),
        Link::Open(url) => open_in_main(app, url),
        Link::Menu => show_menu(app, None),
        Link::Refused => {}
    }
}

fn app_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let about = AboutMetadata {
        name: Some("Board".into()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        copyright: Some("oz-home".into()),
        website: Some("https://board.zem.cool/oz/".into()),
        ..Default::default()
    };
    let item = |id: &str, text: &str, accel: Option<&str>| MenuItem::with_id(app, id, text, true, accel);
    let board = Submenu::with_items(
        app,
        "Board",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About Board"), Some(about))?,
            &item("check", "Check for Updates…", None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some("Hide Board"))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some("Quit Board"))?,
        ],
    )?;
    let file = Submenu::with_items(
        app,
        "File",
        true,
        &[
            &item("new-task", "New Task", Some("CmdOrCtrl+N"))?,
            &item("quick", "Quick Add…", Some(QUICK_SHORTCUT))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &item("find", "Find…", Some("CmdOrCtrl+F"))?,
            &item("palette", "Search or Jump To…", Some("CmdOrCtrl+K"))?,
        ],
    )?;
    let view = Submenu::with_items(
        app,
        "View",
        true,
        &[
            &item("view:needs", "For You", Some("CmdOrCtrl+1"))?,
            &item("view:board", "Board", Some("CmdOrCtrl+2"))?,
            &item("view:priorities", "Priorities", Some("CmdOrCtrl+3"))?,
            &item("view:activity", "Activity", Some("CmdOrCtrl+4"))?,
            &PredefinedMenuItem::separator(app)?,
            &item("reload", "Reload", Some("CmdOrCtrl+R"))?,
            &item("zoom:reset", "Actual Size", Some("CmdOrCtrl+0"))?,
            &item("zoom:in", "Zoom In", Some("CmdOrCtrl+Equal"))?,
            &item("zoom:out", "Zoom Out", Some("CmdOrCtrl+Minus"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::fullscreen(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, Some("Zoom"))?,
            &PredefinedMenuItem::separator(app)?,
            &item("show", "Board", Some("CmdOrCtrl+Shift+0"))?,
        ],
    )?;
    let help = Submenu::with_items(app, "Help", true, &[&item("help", "Board Help", None)?])?;
    #[cfg(target_os = "macos")]
    {
        let _ = window.set_as_windows_menu_for_nsapp();
        let _ = help.set_as_help_menu_for_nsapp();
    }
    Menu::with_items(app, &[&board, &file, &edit, &view, &window, &help])
}

/// Demo only (CI): proves the main window can't call the app's commands while the Quick add panel can, and writes
/// the result to /tmp/board-ipc-probe.txt for the workflow to check.
async fn ipc_probe(app: AppHandle) {
    tokio::time::sleep(Duration::from_secs(8)).await;
    let write = |line: String| {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open("/tmp/board-ipc-probe.txt") {
            let _ = writeln!(f, "{line}");
        }
    };
    if let Some(main) = main_window(&app) {
        let _ = main.eval("window.__probe = 'pending'; window.__TAURI_INTERNALS__ ? window.__TAURI_INTERNALS__.invoke('panel_info').then(() => { window.__probe = 'ALLOWED' }, e => { window.__probe = 'denied: ' + e }) : (window.__probe = 'no-ipc')");
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    if let Some(main) = main_window(&app) {
        let _ = main.eval_with_callback("String(window.__probe)", move |r| write(format!("main={r}")));
    }
    if let Some(quick) = app.get_webview_window("quick") {
        let _ = quick.eval_with_callback("String(window.__panelOk)", move |r| write(format!("panel={r}")));
    }
}

fn first_run(app: &AppHandle) -> bool {
    let Ok(dir) = app.path().app_config_dir() else { return false };
    let marker = dir.join("first-run-done");
    if marker.exists() {
        return false;
    }
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(marker, b"1").is_ok()
}

pub fn run() {
    let demo_env = std::env::var("BOARD_DEMO").unwrap_or_default();
    let demo = demo_env == "1" || demo_env == "unpaired";
    let hidden = std::env::args().any(|a| a == "--hidden");
    let shared_state = Arc::new(Shared {
        state: Mutex::new(State { zoom: 1.0, ..Default::default() }),
        cred: Mutex::new(None),
        api: Api::new(&user_agent()),
        wake: tokio::sync::Notify::new(),
        demo,
        unpaired_demo: demo_env == "unpaired",
        pending: Mutex::new(HashMap::new()),
    });

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_denylist(&["quick"])
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::SIZE
                        | tauri_plugin_window_state::StateFlags::POSITION
                        | tauri_plugin_window_state::StateFlags::MAXIMIZED
                        | tauri_plugin_window_state::StateFlags::FULLSCREEN,
                )
                .build(),
        )
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(shared_state.clone())
        .invoke_handler(tauri::generate_handler![
            panel_info,
            panel_hide,
            panel_submit,
            panel_open_board,
            menu::menu_load,
            menu::menu_answer,
            menu::menu_act,
            menu::menu_snooze,
            menu::menu_search,
            menu::menu_add,
            menu::menu_open,
            menu::menu_do,
            menu::menu_resize
        ])
        .on_menu_event(on_menu)
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                // Closing the window keeps Board in the menu bar; the Dock icon or ⌘⇧0 brings it back.
                api.prevent_close();
                let _ = window.hide();
            }
            WindowEvent::ScaleFactorChanged { .. } if window.label() == "main" => {
                if let Some(w) = main_window(window.app_handle()) {
                    fit_to_screen(&w);
                }
            }
            WindowEvent::Focused(false) if window.label() == "quick" => {
                let _ = window.hide();
            }
            WindowEvent::Focused(false) if window.label() == "menu" => {
                if window.is_visible().unwrap_or(false) {
                    shared(window.app_handle()).state.lock().unwrap().menu_hidden = Some(Instant::now());
                    let _ = window.hide();
                }
            }
            _ => {}
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            let _ = APP.set(handle.clone());
            if !demo {
                *shared_state.cred.lock().unwrap() = api::load();
            }
            #[cfg(target_os = "macos")]
            {
                if let Some(mtm) = objc2::MainThreadMarker::new() {
                    mac::install(mtm);
                }
                if paired(&handle) {
                    mac::request_permission();
                }
            }
            app.set_menu(app_menu(&handle)?)?;
            // A click opens the popover; a right-click (or ⌃-click) still gives the plain menu.
            TrayIconBuilder::with_id("board")
                .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?)
                .icon_as_template(true)
                .show_menu_on_left_click(false)
                .menu(&Menu::new(app)?)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } = event {
                        menu::toggle_menu(tray.app_handle(), Some(rect));
                    }
                })
                .build(app)?;
            shared_state.state.lock().unwrap().snoozed = menu::load_snoozed(&handle);
            shared_state.state.lock().unwrap().upd = update::load(&handle);
            create_main(&handle, !hidden)?;
            panel_window(&handle)?;
            menu::menu_window(&handle)?;

            let shortcut_app = handle.clone();
            if let Err(e) = handle.global_shortcut().on_shortcut(QUICK_SHORTCUT, move |_app, _shortcut, event| {
                if event.state() == ShortcutState::Pressed {
                    toggle_panel(&shortcut_app);
                }
            }) {
                eprintln!("Board: couldn't register {QUICK_SHORTCUT}: {e}");
            }

            let link_app = handle.clone();
            handle.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    handle_link(&link_app, url.as_str());
                }
            });
            if let Ok(Some(urls)) = handle.deep_link().get_current() {
                for url in urls {
                    handle_link(&handle, url.as_str());
                }
            }

            if first_run(&handle) && !demo {
                let _ = handle.autolaunch().enable();
            }

            render(&handle);
            tauri::async_runtime::spawn(poll(handle.clone()));
            if demo {
                tauri::async_runtime::spawn(ipc_probe(handle.clone()));
                if std::env::var("BOARD_DEMO_MENU").as_deref() == Ok("1") {
                    let menu_app = handle.clone();
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(4)).await;
                        show_menu(&menu_app, None);
                    });
                }
            }
            if !demo {
                let update_app = handle.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(20)).await;
                    loop {
                        update::check(&update_app, update::How::Background).await;
                        tokio::time::sleep(UPDATE_EVERY).await;
                    }
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Board");

    app.run(|app, event| {
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event {
            show_main(app);
        }
        let _ = (app, event);
    });
}
