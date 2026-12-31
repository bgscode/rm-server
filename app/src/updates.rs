//! Checks every two minutes, downloads in the background, installs at once between two queries.
use crate::App;
use rm_core::log;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const CHECK_EVERY: Duration = Duration::from_secs(120);
/// The longest a query may run is ten minutes, so by then every one that was running is done.
const LONGEST_WAIT: Duration = Duration::from_secs(600);
/// For a query that started in the very last moment, or on a server that is never free
const LAST_QUERIES: Duration = Duration::from_secs(120);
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
pub struct Updates(Mutex<State>, Mutex<String>);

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

/// Install now? Right away, but no running query is cut off and no unsaved SQL is lost.
/// A server that is never free for an instant stops taking requests after a while, finishes and installs.
pub fn good_moment(running: usize, unsaved: bool, waited: Duration) -> bool {
    !unsaved && (running == 0 || waited > LONGEST_WAIT)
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
    loop {
        check(&app, false).await;
        let next = Instant::now() + CHECK_EVERY;
        while Instant::now() < next {
            // Look often: on a busy server the gap between two queries is short.
            let pause = if install_if_free(&app).await { 100 } else { 2000 };
            tokio::time::sleep(Duration::from_millis(pause)).await;
        }
    }
}

/// `shown`: someone pressed the button, so say in the menu that it is checking.
pub async fn check(app: &AppHandle, shown: bool) {
    let updates = &app.state::<App>().updates;
    let waiting = match &*updates.0.lock().unwrap() {
        State::Idle => None,
        State::Ready { update, since, .. } => Some((update.version.clone(), *since)),
        _ => return,
    };
    if shown && waiting.is_none() {
        updates.set(app, State::Checking);
    }
    if let Err(e) = download(app, waiting.clone()).await {
        // Without internet this comes every two minutes: once in the log is enough.
        let text = e.to_string();
        let mut last = updates.1.lock().unwrap();
        if *last != text {
            log!("update problem: {text}");
            *last = text;
        }
    }
    if matches!(&*updates.0.lock().unwrap(), State::Checking | State::Downloading { .. }) {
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

/// Installs if it can. True while an update waits only for running queries.
async fn install_if_free(app: &AppHandle) -> bool {
    let state = app.state::<App>();
    let (version, since) = match &*state.updates.0.lock().unwrap() {
        State::Ready { update, since, .. } => (update.version.clone(), *since),
        _ => return false,
    };
    if attempts(app, &version) >= MAX_ATTEMPTS {
        return false;
    }
    if !good_moment(state.running().await, false, since.elapsed()) {
        return true;
    }
    if let Some(win) = app.get_webview_window("main") {
        if crate::unsaved(&win).await {
            return false;
        }
    }
    install(app).await;
    false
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
    crate::stop_within(app, LAST_QUERIES).await;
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
    fn installs_at_once_but_never_cuts_off_work() {
        let now = Duration::ZERO;
        assert!(good_moment(0, false, now));
        assert!(!good_moment(1, false, now), "a query is running");
        assert!(good_moment(1, false, LONGEST_WAIT * 2), "never free");
        assert!(!good_moment(0, true, LONGEST_WAIT * 2), "unsaved SQL");
    }
}
