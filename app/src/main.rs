//! RM Server's desktop app: the server, a tray icon, one window, and automatic updates.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod updates;

use rm_core::http::{self, Running, VERSION};
use rm_core::{log, settings::Settings};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::{DownloadEvent, NewWindowResponse, WebviewWindowBuilder};
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

const SEED: &str = include_str!("../../data/apis.seed.json");
/// One slow answer is not a crash: restarting would cut off every running request.
const FAILS_BEFORE_RESTART: u32 = 3;
/// Time for running queries when settings change
const RESTART_DRAIN: Duration = Duration::from_secs(30);

pub struct App {
    data: PathBuf,
    server: tokio::sync::Mutex<Option<Running>>,
    /// False after "Stop" in the menu
    wanted: AtomicBool,
    quitting: AtomicBool,
    status: Mutex<String>,
    /// Why the server could not start, in words for the user
    problem: Mutex<String>,
    /// The message about it is on the screen
    telling: AtomicBool,
    updates: updates::Updates,
}

impl App {
    fn settings(&self) -> Settings {
        Settings::load(Some(&self.data.join(".env")), &self.data)
    }

    /// Queries running or waiting
    async fn running(&self) -> usize {
        self.server.lock().await.as_ref().map_or(0, |r| {
            let (active, waiting) = r.server.db.load();
            active + waiting
        })
    }
}

fn arg(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn spawn(work: impl std::future::Future<Output = ()> + Send + 'static) {
    tauri::async_runtime::spawn(work);
}

fn set_status(app: &AppHandle, status: &str) {
    *app.state::<App>().status.lock().unwrap() = status.into();
    refresh_menu(app);
}

pub fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        log!("notification: {e}");
    }
}

/* Server */

/// What the user should do about a server that does not start.
fn explain(e: &std::io::Error, port: u16, env: &std::path::Path) -> (String, String) {
    use std::io::ErrorKind::{AddrInUse, PermissionDenied};
    let env = env.display();
    match e.kind() {
        AddrInUse | PermissionDenied => {
            let airplay = if cfg!(target_os = "macos") && port == 5000 { " On a Mac this is often AirPlay Receiver: switch it off in System Settings, General, AirDrop & Handoff." } else { "" };
            let why = if e.kind() == AddrInUse { "Another program on this computer is using it." } else { "This computer does not allow it. Another program may have reserved it." };
            (
                format!("port {port} is busy"),
                format!("RM Server cannot start, because port {port} is not free. {why}{airplay}\n\nClose that program, or change PORT in this file:\n{env}\nWith a new port, every app must call the new one.\n\nRM Server keeps trying and starts by itself as soon as the port is free."),
            )
        }
        _ => ("error, trying again".into(), format!("RM Server cannot start.\n\n{e}\n\nIt keeps trying. The logs folder in the tray menu has more details.")),
    }
}

/// Show why the server is not running. One message at a time.
fn tell_problem(app: &AppHandle) {
    let state = app.state::<App>();
    let text = state.problem.lock().unwrap().clone();
    if text.is_empty() || state.telling.swap(true, SeqCst) {
        return;
    }
    let app2 = app.clone();
    app.dialog().message(text).title("RM Server").kind(MessageDialogKind::Error).show(move |_| app2.state::<App>().telling.store(false, SeqCst));
}

pub async fn start(app: &AppHandle) {
    let state = app.state::<App>();
    state.wanted.store(true, SeqCst);
    let mut server = state.server.lock().await;
    if server.is_some() {
        return;
    }
    let known = !state.problem.lock().unwrap().is_empty();
    if !known {
        set_status(app, "starting");
    }
    let mut problem = (String::new(), String::new());
    for _ in 0..8 {
        let settings = state.settings();
        let port = settings.port();
        match http::start(settings, SEED).await {
            Ok(running) => {
                state.problem.lock().unwrap().clear();
                let bell = running.server.restart.clone();
                *server = Some(running);
                set_status(app, "running");
                restart_when_asked(app.clone(), bell);
                return;
            }
            // After an update the old one may still be letting go of the port.
            Err(e) => {
                log!("could not start on port {port}: {e}");
                problem = explain(&e, port, &state.data.join(".env"));
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (status, text) = problem;
    set_status(app, &status);
    // Told once, and again only if the reason changes. It stays in the tray menu.
    let new = std::mem::replace(&mut *state.problem.lock().unwrap(), text.clone()) != text;
    if new {
        tell_problem(app);
    }
}

/// New settings were saved in the admin screens.
fn restart_when_asked(app: AppHandle, bell: std::sync::Arc<tokio::sync::Notify>) {
    spawn(async move {
        bell.notified().await;
        log!("restarting with new settings");
        stop_within(&app, RESTART_DRAIN).await;
        start(&app).await;
    });
}

pub async fn stop(app: &AppHandle) {
    stop_within(app, Duration::from_secs(5)).await
}

pub async fn stop_within(app: &AppHandle, drain: Duration) {
    let state = app.state::<App>();
    state.wanted.store(false, SeqCst);
    if let Some(running) = state.server.lock().await.take() {
        running.stop_within(drain).await;
    }
    set_status(app, "stopped");
}

async fn answers(port: u16) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
        tcp.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").await?;
        let mut head = [0u8; 12];
        tcp.read_exact(&mut head).await?;
        Ok::<_, std::io::Error>(&head == b"HTTP/1.1 200")
    };
    matches!(tokio::time::timeout(Duration::from_secs(4), ask).await, Ok(Ok(true)))
}

/// Restart the server if it stops answering, and tell the user about stores that went down.
async fn watch(app: AppHandle) {
    let state = app.state::<App>();
    let mut fails = 0;
    let mut told: HashSet<String> = HashSet::new();
    for tick in 1u64.. {
        tokio::time::sleep(Duration::from_secs(10)).await;
        if !state.wanted.load(SeqCst) || state.quitting.load(SeqCst) {
            continue;
        }
        let running = state.server.lock().await.as_ref().map(|r| (r.port, r.alive(), r.server.clone()));
        let Some((port, alive, server)) = running else {
            start(&app).await;
            continue;
        };
        if alive && answers(port).await {
            fails = 0;
            if tick % 3 == 0 {
                tell_about_stores(&app, rm_core::alerts(&server).await, &mut told);
            }
            continue;
        }
        fails += 1;
        log!("watchdog: no answer from server ({fails}/{FAILS_BEFORE_RESTART})");
        if fails >= FAILS_BEFORE_RESTART || !alive {
            fails = 0;
            stop(&app).await;
            start(&app).await;
        }
    }
}

fn tell_about_stores(app: &AppHandle, alerts: Vec<Value>, told: &mut HashSet<String>) {
    let text = |a: &Value, k: &str| a[k].as_str().unwrap_or("").to_string();
    let now: HashSet<String> = alerts.iter().map(|a| text(a, "key")).collect();
    told.retain(|k| now.contains(k));
    let fresh: Vec<&Value> = alerts.iter().filter(|a| told.insert(text(a, "key"))).collect();
    if fresh.len() > 3 {
        notify(app, &format!("{} stores are not connecting", fresh.len()), "Check the internet and VPN of this computer.");
    } else {
        fresh.iter().for_each(|a| notify(app, &text(a, "title"), &text(a, "body")));
    }
}

/* Window */

fn local_url(app: &AppHandle) -> String {
    format!("http://localhost:{}", app.state::<App>().settings().port())
}

/// Never call this directly from a menu or window event: creating a window there hangs on Windows.
async fn open_window(app: AppHandle, page: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        if !page.is_empty() {
            let _ = win.eval(format!("location.hash = {}", json!(format!("#/{page}"))));
        }
        return;
    }
    // Another program may be answering on this port.
    if app.state::<App>().server.lock().await.is_none() {
        if app.state::<App>().wanted.load(SeqCst) {
            tell_problem(&app);
        } else {
            notify(&app, "RM Server is stopped", "Choose Start in its menu first.");
        }
        return;
    }
    let home = local_url(&app);
    let page = if page.is_empty() { "overview" } else { page };
    let Ok(url) = Url::parse(&format!("{home}/admin/#/{page}")) else { return };
    let (opener, opener2) = (app.clone(), app.clone());
    let built = WebviewWindowBuilder::new(&app, "main", WebviewUrl::External(url))
        .title("RM Server")
        .inner_size(1320.0, 860.0)
        .min_inner_size(860.0, 600.0)
        .center()
        .on_navigation(move |to| {
            // Read afresh: the port can be changed while the window is open.
            let own = Url::parse(&local_url(&opener)).is_ok_and(|u| u.origin() == to.origin());
            if own || !matches!(to.scheme(), "http" | "https") {
                return true;
            }
            let _ = opener.opener().open_url(to.as_str(), None::<&str>);
            false
        })
        .on_new_window(move |to, _| {
            if matches!(to.scheme(), "http" | "https") {
                let _ = opener2.opener().open_url(to.as_str(), None::<&str>);
            }
            NewWindowResponse::Deny
        })
        .on_download(|view, event| {
            if let DownloadEvent::Finished { success: true, .. } = event {
                notify(view.app_handle(), "File saved", "It is in your Downloads folder.");
            }
            true
        })
        .build();
    match built {
        Ok(win) => {
            let _ = win.set_focus();
        }
        Err(e) => log!("window: {e}"),
    }
}

/// The page warns about unsaved SQL through "beforeunload"; ask it.
pub async fn unsaved(win: &WebviewWindow) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = Mutex::new(Some(tx));
    let ask = "(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; })()";
    let sent = win.eval_with_callback(ask, move |answer| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(answer.trim() == "true");
        }
    });
    sent.is_ok() && matches!(tokio::time::timeout(Duration::from_secs(2), rx).await, Ok(Ok(true)))
}

async fn close_window(win: WebviewWindow) {
    if !unsaved(&win).await {
        let _ = win.destroy();
        return;
    }
    let buttons = MessageDialogButtons::OkCancelCustom("Close without saving".into(), "Keep editing".into());
    let dialog = win.dialog().message("Your changes are not saved.").title("RM Server").buttons(buttons).parent(&win);
    let win2 = win.clone();
    dialog.show(move |close| {
        if close {
            let _ = win2.destroy();
        }
    });
}

/* First run */

fn open_setup(app: &AppHandle) {
    let app = app.clone();
    spawn(async move {
        let built = WebviewWindowBuilder::new(&app, "setup", WebviewUrl::default())
            .title("Set up RM Server")
            .inner_size(600.0, 610.0)
            .resizable(false)
            .center()
            .build();
        match built {
            Ok(win) => {
                let _ = win.set_focus();
            }
            Err(e) => {
                log!("setup window: {e}");
                app.exit(1);
            }
        }
    });
}

fn setup_done(win: &WebviewWindow) {
    let app = win.app_handle().clone();
    boot(&app, true);
    let _ = win.destroy();
}

/// Only the setup window may use these.
fn from_setup(win: &WebviewWindow) -> Result<PathBuf, String> {
    if win.label() == "setup" { Ok(win.state::<App>().data.clone()) } else { Err("Not allowed".into()) }
}

#[tauri::command]
fn setup_defaults(win: WebviewWindow) -> Result<Value, String> {
    from_setup(&win)?;
    let random = || uuid::Uuid::new_v4().simple().to_string();
    let key = random() + &random()[..16];
    Ok(json!({ "yonolightUrl": rm_core::connections::DEFAULT_URL, "port": 5000, "newKey": key }))
}

#[tauri::command]
async fn setup_save(win: WebviewWindow, form: config::Form) -> Result<(), String> {
    config::save(&from_setup(&win)?, &form)?;
    setup_done(&win);
    Ok(())
}

#[tauri::command]
async fn setup_pick(win: WebviewWindow) -> Result<(), String> {
    let data = from_setup(&win)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    win.dialog().file().set_title("Choose the settings file").set_parent(&win).pick_file(move |f| {
        let _ = tx.send(f);
    });
    let Some(file) = rx.await.ok().flatten() else { return Ok(()) };
    config::import(&data, &file.into_path().map_err(|e| e.to_string())?)?;
    setup_done(&win);
    Ok(())
}

/* Tray */

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let state = app.state::<App>();
    let status = state.status.lock().unwrap().clone();
    let (update, can_update) = state.updates.label();
    let item = |id: &str, text: &str, on: bool| MenuItem::with_id(app, id, text, on, None::<&str>);
    let line = || PredefinedMenuItem::separator(app);
    let login = if cfg!(windows) { "Start with Windows" } else { "Start at Login" };
    Menu::with_items(
        app,
        &[
            &item("status", &format!("Server: {status}"), false)?,
            &item("url", &local_url(app), false)?,
            &item("version", &format!("Version {VERSION}"), false)?,
            &item("update", &update, can_update)?,
            &line()?,
            &item("open", "Open RM Server", true)?,
            &item("failed", "Failed requests", true)?,
            &line()?,
            &item("start", "Start", true)?,
            &item("stop", "Stop", true)?,
            &item("restart", "Restart", true)?,
            &line()?,
            &CheckMenuItem::with_id(app, "login", login, true, autostart::is_on(app), None::<&str>)?,
            &item("logs", "Open logs folder", true)?,
            &item("password", "Reset admin password", true)?,
            &line()?,
            &item("quit", "Quit", true)?,
        ],
    )
}

pub fn refresh_menu(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("tray") else { return };
    match build_menu(app) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
        }
        Err(e) => log!("menu: {e}"),
    }
    let _ = tray.set_tooltip(Some(format!("RM Server: {}", app.state::<App>().status.lock().unwrap())));
}

fn on_menu(app: &AppHandle, id: &str) {
    let app = app.clone();
    let id = id.to_string();
    spawn(async move {
        match id.as_str() {
            "open" => open_window(app, "").await,
            "failed" => open_window(app, "requests?outcome=failed").await,
            "start" => start(&app).await,
            "stop" => stop(&app).await,
            "restart" => {
                stop(&app).await;
                start(&app).await;
            }
            "update" => {
                if app.state::<App>().updates.label().0.starts_with("Install") {
                    updates::install(&app).await;
                } else {
                    updates::check(&app, true).await;
                }
            }
            "login" => {
                let on = !autostart::is_on(&app);
                set_marker(&app, "no-autostart", !on);
                autostart::set(&app, on);
                refresh_menu(&app);
            }
            "logs" => {
                let dir = app.state::<App>().data.join("logs");
                let _ = app.opener().open_path(dir.to_string_lossy(), None::<&str>);
            }
            "password" => reset_password(&app),
            "quit" => quit(&app).await,
            _ => {}
        }
    });
}

/// For a forgotten password. Whoever can use this menu can read the settings file too.
fn reset_password(app: &AppHandle) {
    let buttons = MessageDialogButtons::OkCancelCustom("Reset password".into(), "Cancel".into());
    let ask = "Reset the admin password? Until you set a new one on the Keys page, you sign in with the main API key.";
    let app2 = app.clone();
    app.dialog().message(ask).title("RM Server").buttons(buttons).show(move |yes| {
        if !yes {
            return;
        }
        spawn(async move {
            let done = match app2.state::<App>().server.lock().await.as_ref() {
                Some(r) => r.reset_password(),
                None => Err("Start the server first.".into()),
            };
            match done {
                Ok(()) => notify(&app2, "Admin password reset", "Sign in with the main API key."),
                Err(e) => notify(&app2, "Password not reset", &e),
            }
        });
    });
}

/// Small files in the data folder that remember a choice.
fn set_marker(app: &AppHandle, name: &str, on: bool) {
    let file = app.state::<App>().data.join(name);
    let _ = if on { std::fs::write(file, "1") } else { std::fs::remove_file(file) };
}

async fn quit(app: &AppHandle) {
    app.state::<App>().quitting.store(true, SeqCst);
    // Tells the five-minute check on Windows that this was on purpose.
    set_marker(app, "always-on", false);
    stop(app).await;
    app.exit(0);
}

/* Start */

fn boot(app: &AppHandle, show: bool) {
    let handle = app.clone();
    let tray = TrayIconBuilder::with_id("tray")
        .icon(tauri::include_image!("icons/128x128.png"))
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .on_tray_icon_event(|tray, event| {
            let left = matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. });
            if left && !cfg!(target_os = "macos") {
                let app = tray.app_handle().clone();
                spawn(async move { open_window(app, "").await });
            }
        })
        .build(app);
    if let Err(e) = tray {
        log!("tray: {e}");
    }
    refresh_menu(app);
    let updated = updates::report(app);
    if !cfg!(debug_assertions) {
        set_marker(app, "always-on", true);
        if !app.state::<App>().data.join("no-autostart").exists() {
            autostart::set(app, true);
        }
    }
    spawn(async move {
        start(&handle).await;
        match updated {
            updates::Start::Updated(Some(page)) => open_window(handle.clone(), &page).await,
            updates::Start::Normal if show => open_window(handle.clone(), "").await,
            _ => {}
        }
        if !cfg!(debug_assertions) {
            spawn(updates::run(handle.clone()));
        }
        watch(handle).await;
    });
}

/// Where versions 1 and 2 kept their keys.
fn older_settings() -> Vec<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    local.map(|l| l.join("Programs").join("RM Server").join("resources").join(".env")).into_iter().collect()
}

fn main() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            // Startup and five-minute checks carry --hidden: this one is already up, so nothing to do.
            if !args.iter().any(|a| a == "--hidden") && app.tray_by_id("tray").is_some() {
                let app = app.clone();
                spawn(async move { open_window(app, "").await });
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init());
    #[cfg(target_os = "macos")]
    let builder = builder.plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])));

    let app = builder
        .invoke_handler(tauri::generate_handler![setup_defaults, setup_save, setup_pick])
        .setup(|app| {
            let data = match std::env::var_os("RM_DATA_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => app.path().config_dir()?.join("RM Server"),
            };
            std::fs::create_dir_all(&data)?;
            if arg("--keepalive") && !data.join("always-on").exists() {
                std::process::exit(0);
            }
            log::set_dir(data.join("logs"));
            std::panic::set_hook(Box::new(|p| log!("panic: {p}")));
            app.manage(App {
                data: data.clone(),
                server: Default::default(),
                wanted: AtomicBool::new(true),
                quitting: AtomicBool::new(false),
                status: Mutex::new("starting".into()),
                problem: Default::default(),
                telling: AtomicBool::new(false),
                updates: Default::default(),
            });
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            log!("version {VERSION} starting");
            match config::find(&data, &older_settings()) {
                Some(_) => boot(app.handle(), !arg("--hidden")),
                None => open_setup(app.handle()),
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("the app could not be created");

    app.run(|app, event| match event {
        RunEvent::WindowEvent { label, event: WindowEvent::CloseRequested { api, .. }, .. } if label == "main" => {
            if let Some(win) = app.get_webview_window("main") {
                api.prevent_close();
                spawn(close_window(win));
            }
        }
        // Closing the window leaves the server running; closing the setup window without saving quits.
        RunEvent::ExitRequested { code: None, api, .. } if app.tray_by_id("tray").is_some() => api.prevent_exit(),
        // Quit from outside, such as a shutdown: still finish running requests and write the log.
        RunEvent::Exit => {
            if let Some(state) = app.try_state::<App>() {
                tauri::async_runtime::block_on(async {
                    if let Some(running) = state.server.lock().await.take() {
                        running.stop().await;
                    }
                });
            }
        }
        _ => {}
    });
}
