//! Checks every ten minutes, downloads in the background, installs when nothing is running.
use crate::App;
use rm_core::log;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const HOUR: Duration = Duration::from_secs(3600);
const CHECK_EVERY_MIN: u64 = 10;
const MAX_ATTEMPTS: u64 = 3;

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Downloading { version: String, percent: u64 },
    Ready { update: Box<Update>, bytes: Vec<u8>, since: Instant },
    Installing { version: String },
}

#[derive(Default)]
pub struct Updates(Mutex<State>);

impl Updates {
    fn set(&self, app: &AppHandle, state: State) {
        *self.0.lock().unwrap() = state;
        crate::refresh_menu(app);
    }

    /// Menu text, and whether it can be clicked
    pub fn label(&self) -> (String, bool) {
        match &*self.0.lock().unwrap() {
            State::Idle => ("Check for updates".into(), true),
            State::Checking => ("Checking for updates".into(), false),
            State::Downloading { version, percent } => (format!("Downloading version {version} ({percent}%)"), false),
            State::Ready { update, .. } => (format!("Install version {} now", update.version), true),
            State::Installing { version } => (format!("Installing version {version}"), false),
        }
    }
}

/// Is this a good moment to restart the server for a few seconds?
/// Never while a query runs or SQL is unsaved. Otherwise in the first minute without requests,
/// and on a server that is never quiet, after an hour.
pub fn good_moment(running: usize, idle_sec: Option<u64>, unsaved: bool, waited: Duration) -> bool {
    running == 0 && !unsaved && (waited > HOUR || idle_sec.is_none_or(|s| s >= 60))
}

fn attempt_file(app: &AppHandle) -> PathBuf {
    app.state::<App>().data.join("update-attempt.json")
}

fn attempt(app: &AppHandle) -> Option<(String, u64, Option<String>)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(attempt_file(app)).ok()?).ok()?;
    Some((v["version"].as_str()?.into(), v["count"].as_u64()?, v["page"].as_str().map(Into::into)))
}

fn attempts(app: &AppHandle, version: &str) -> u64 {
    attempt(app).filter(|(v, ..)| v == version).map_or(0, |(_, n, _)| n)
}

/// How this start came about
pub enum Start {
    Normal,
    /// By an update; with the page that was open, if any
    Updated(Option<String>),
}

/// After a restart: say whether the last install worked.
pub fn report(app: &AppHandle) -> Start {
    let Some((version, count, page)) = attempt(app) else { return Start::Normal };
    if version == rm_core::http::VERSION {
        let _ = std::fs::remove_file(attempt_file(app));
        log!("updated to {version}");
        crate::notify(app, "RM Server is updated", &format!("Version {version} is running."));
        return Start::Updated(page);
    }
    log!("update to {version} did not finish (try {count} of {MAX_ATTEMPTS})");
    if count == MAX_ATTEMPTS {
        crate::notify(app, "RM Server could not update", &format!("Version {version} must be installed by hand on this computer."));
    }
    Start::Normal
}

pub async fn run(app: AppHandle) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    for minute in 0u64.. {
        if minute % CHECK_EVERY_MIN == 0 {
            check(&app).await;
        }
        install_if_quiet(&app).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

pub async fn check(app: &AppHandle) {
    let updates = &app.state::<App>().updates;
    let waiting = match &*updates.0.lock().unwrap() {
        State::Idle => None,
        State::Ready { update, since, .. } => Some((update.version.clone(), *since)),
        _ => return,
    };
    if waiting.is_none() {
        updates.set(app, State::Checking);
    }
    if let Err(e) = download(app, waiting.clone()).await {
        log!("update problem: {e}");
    }
    if !matches!(&*updates.0.lock().unwrap(), State::Ready { .. } | State::Installing { .. }) {
        updates.set(app, State::Idle);
    }
}

async fn download(app: &AppHandle, waiting: Option<(String, Instant)>) -> tauri_plugin_updater::Result<()> {
    let updates = &app.state::<App>().updates;
    let Some(update) = app.updater()?.check().await? else { return Ok(()) };
    let version = update.version.clone();
    if waiting.as_ref().is_some_and(|(v, _)| *v == version) {
        return Ok(());
    }
    log!("update {version} found, downloading");
    updates.set(app, State::Downloading { version: version.clone(), percent: 0 });
    let (mut got, mut shown) = (0u64, 0);
    let progress = |part: usize, total: Option<u64>| {
        got += part as u64;
        let percent = got * 100 / total.unwrap_or(u64::MAX).max(1) / 10 * 10;
        if percent != shown {
            shown = percent;
            updates.set(app, State::Downloading { version: version.clone(), percent });
        }
    };
    // The download is refused unless it was signed with our key.
    let bytes = update.download(progress, || {}).await?;
    log!("update {} is ready to install", update.version);
    let since = waiting.map_or_else(Instant::now, |(_, s)| s);
    updates.set(app, State::Ready { update: Box::new(update), bytes, since });
    Ok(())
}

async fn install_if_quiet(app: &AppHandle) {
    let state = app.state::<App>();
    let (version, since) = match &*state.updates.0.lock().unwrap() {
        State::Ready { update, since, .. } => (update.version.clone(), *since),
        _ => return,
    };
    if attempts(app, &version) >= MAX_ATTEMPTS {
        return;
    }
    let (running, idle) = state.activity().await;
    let unsaved = match app.get_webview_window("main") {
        Some(win) => crate::unsaved(&win).await,
        None => false,
    };
    if good_moment(running, idle, unsaved, since.elapsed()) {
        install(app).await;
    }
}

/// Stop the server cleanly, then replace the app and start the new version.
pub async fn install(app: &AppHandle) {
    let state = app.state::<App>();
    let taken = std::mem::take(&mut *state.updates.0.lock().unwrap());
    let State::Ready { update, bytes, since } = taken else {
        *state.updates.0.lock().unwrap() = taken;
        return;
    };
    let version = update.version.clone();
    let count = attempts(app, &version) + 1;
    log!("installing {version} (try {count})");
    state.updates.set(app, State::Installing { version: version.clone() });
    // The new version opens the window again where it was.
    let page = app.get_webview_window("main").and_then(|w| w.url().ok()).map(|u| u.fragment().unwrap_or("").trim_start_matches('/').to_string());
    let _ = std::fs::write(attempt_file(app), json!({ "version": version, "count": count, "page": page }).to_string());
    crate::stop(app).await;
    // On Windows this ends the app: the installer replaces it and starts the new one.
    match update.install(&bytes) {
        Ok(()) => app.restart(),
        Err(e) => {
            log!("install failed: {e}");
            state.updates.set(app, State::Ready { update, bytes, since });
            crate::start(app).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_as_soon_as_nothing_is_running() {
        let soon = Duration::from_secs(1);
        assert!(good_moment(0, None, false, soon), "never used");
        assert!(good_moment(0, Some(60), false, soon), "a quiet minute");
        assert!(!good_moment(0, Some(5), false, soon), "requests are coming in");
        assert!(good_moment(0, Some(5), false, 2 * HOUR), "never quiet, waited an hour");
        assert!(!good_moment(1, None, false, 48 * HOUR), "a query is running");
        assert!(!good_moment(0, None, true, 48 * HOUR), "unsaved SQL");
    }
}
