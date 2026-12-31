//! Work that goes on by itself: checking the chosen stores, sending alerts, and the daily backup.
use crate::connections::{details, news as list_news, now_ms, Connection};
use crate::http::Server;
use crate::messages::{self, Kind, Letter, Note, CHANNELS};
use crate::{backup, log};
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Value};
use chrono::Timelike;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

const AT_ONCE: usize = 5;
/// A store that just failed gets a second look before anyone is told.
const SECOND_LOOK: Duration = Duration::from_secs(30);
/// Trying a refused password often can lock the SQL login.
const REFUSED_LOGIN: Duration = Duration::from_secs(60 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(15);

/// An API that fails this often within `API_WINDOW_MS` is worth a message, at most once in `API_QUIET`.
const API_FAILS: u64 = 5;
const API_WINDOW_MS: u64 = 10 * 60_000;
const API_QUIET: Duration = Duration::from_secs(60 * 60);
/// A store that stays offline is mentioned again this often.
const REMIND_MS: u64 = 60 * 60_000;
/// Stores named one by one in a message
const NAMED: usize = 3;

/// With no internet an alert waits, and goes out when it is back.
const RETRY_EVERY: Duration = Duration::from_secs(60);
const RETRY_FOR: Duration = Duration::from_secs(6 * 60 * 60);

/* Yonolight */

/// Follow the store list. Requests that run keep their connection; the next one uses the new details.
pub async fn yonolight(srv: Arc<Server>) {
    let mut known = details(&srv.catalog.all().await.unwrap_or_default());
    let mut failing = false;
    loop {
        match srv.catalog.sync().await {
            Err(e) => {
                if !failing {
                    log!("Yonolight cannot be asked for changes, the present store list stays in use: {e}");
                }
                failing = true;
            }
            Ok(list) => {
                if failing {
                    log!("Yonolight answers again");
                }
                failing = false;
                let (changed, added, gone) = list_news(&known, &list);
                known = details(&list);
                if !changed.is_empty() || added + gone > 0 {
                    let names: Vec<String> = changed.iter().map(|c| c.label()).collect();
                    log!("Yonolight changed: {} with new details{}{}, {added} new, {gone} removed", names.len(), if names.is_empty() { "" } else { ": " }, few(&names));
                }
                let due: Vec<Arc<Connection>> = changed.into_iter().filter(|c| srv.db.in_use(&c.id)).collect();
                stream::iter(due).for_each_concurrent(AT_ONCE, |c| { let srv = &srv; async move { let _ = srv.db.test(&c).await; } }).await;
            }
        }
        tokio::time::sleep(Duration::from_secs(srv.limits.yonolight_check_s)).await;
    }
}

/* Store checks */

/// `refused`: connection id → when its login was refused, and with which details
async fn check(srv: &Arc<Server>, ids: &[String], refused: &mut HashMap<String, (Instant, String)>) {
    let all = srv.catalog.all().await.unwrap_or_default();
    refused.retain(|_, (at, _)| at.elapsed() < REFUSED_LOGIN);
    // A new password is tried straight away.
    let wait = |c: &Connection| refused.get(&c.id).is_some_and(|(_, with)| *with == c.fingerprint());
    let due: Vec<Arc<Connection>> = all.iter().filter(|c| ids.contains(&c.id) && !wait(c)).cloned().collect();
    let done: Vec<(String, String)> = stream::iter(due)
        .map(|c| async move {
            let _ = srv.db.test(&c).await;
            (c.id.clone(), c.fingerprint())
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    for (id, with) in done {
        if srv.db.store_health(&id)["auth"] == true {
            refused.insert(id, (Instant::now(), with));
        }
    }
}

pub async fn checks(srv: Arc<Server>) {
    let mut refused = HashMap::new();
    loop {
        let plan = srv.options.get().checks.clone();
        let started = Instant::now();
        if plan.enabled && !plan.stores.is_empty() {
            check(&srv, &plan.stores, &mut refused).await;
            let once = |id: &String| {
                let h = srv.db.store_health(id);
                h["state"] == "down" && h["auth"] != true && h["fails"].as_u64() < Some(2)
            };
            let again: Vec<String> = plan.stores.iter().filter(|id| once(id)).cloned().collect();
            if !again.is_empty() {
                tokio::time::sleep(SECOND_LOOK).await;
                check(&srv, &again, &mut refused).await;
            }
            srv.checked_at.store(now_ms(), std::sync::atomic::Ordering::Relaxed);
        }
        // A new choice in the settings starts at once.
        while srv.options.get().checks == plan && (!plan.enabled || started.elapsed() < Duration::from_secs(plan.minutes.max(1) * 60)) {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
}

/* What to tell */

struct Down {
    name: String,
    since: u64,
    /// Last message about it
    told_at: u64,
}

#[derive(Default)]
struct Told {
    /// By store id
    down: HashMap<String, Down>,
    apis: HashMap<String, Instant>,
    backup: Option<String>,
}

fn lasted(ms: u64) -> String {
    match ms / 60_000 {
        0 => "less than a minute".into(),
        m @ 1..60 => format!("{m} min"),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

fn few(names: &[String]) -> String {
    let more = names.len().saturating_sub(20);
    let shown = names.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{shown} and {more} more") } else { shown }
}

/// (name, login refused, id, since)
type Offline = (String, bool, String, u64);

/// One note for each store, or a single one for many.
fn about(kind: Kind, state: &str, stores: Vec<(String, String)>, help: &str) -> Vec<Note> {
    if stores.len() > NAMED {
        let mut names: Vec<String> = stores.iter().take(20).map(|s| s.0.clone()).collect();
        if stores.len() > 20 {
            names.push(format!("and {} more", stores.len() - 20));
        }
        return vec![Note { list: names, ..Note::new(kind, format!("{} stores are {state}", stores.len()), help) }];
    }
    stores.into_iter().map(|(name, text)| Note::new(kind, format!("Store {name} is {state}"), text)).collect()
}

/// Notes about stores that went offline, stay offline, or came back since the last look.
/// `up` says since when a store answers, if it does now.
fn store_news(told: &mut Told, down: Vec<Offline>, watched: &[String], up: impl Fn(&str) -> Option<u64>, now: u64) -> Vec<Note> {
    told.down.retain(|id, _| watched.contains(id));
    let mut back: Vec<(String, String)> = vec![];
    told.down.retain(|id, d| match up(id) {
        Some(at) => {
            back.push((d.name.clone(), format!("It was offline for {}.", lasted(at.clamp(d.since, now.max(d.since)) - d.since))));
            false
        }
        None => true,
    });
    back.sort();
    let (mut fresh, mut still) = (vec![], vec![]);
    for (name, refused, id, since) in down {
        let why = if refused { "The SQL login was refused. Check the password in Yonolight." } else { "Check its internet and VPN." };
        match told.down.get_mut(&id) {
            None => {
                // Known for a while: it went offline in the night.
                let since_when = if now.saturating_sub(since) >= 10 * 60_000 { format!("Since {}. ", messages::clock(since)) } else { String::new() };
                fresh.push((name.clone(), format!("{since_when}{why}")));
                told.down.insert(id, Down { name, since, told_at: now });
            }
            Some(known) if now.saturating_sub(known.told_at) >= REMIND_MS => {
                known.told_at = now;
                still.push((name, format!("For {} now. {why}", lasted(now.saturating_sub(known.since)))));
            }
            Some(_) => {}
        }
    }
    let help = "Check the internet and VPN of the RM Server computer.";
    let mut notes = about(Kind::Bad, "offline", fresh, help);
    notes.extend(about(Kind::Still, "still offline", still, help));
    notes.extend(about(Kind::Good, "online again", back, ""));
    notes
}

async fn news(srv: &Arc<Server>, told: &mut Told) -> Vec<Note> {
    let o = srv.options.get();
    let mut lines = vec![];
    if o.alerts.stores && o.checks.enabled {
        let all = srv.catalog.all().await.unwrap_or_default();
        let name = |id: &str| {
            all.iter().find(|c| c.id == id).map_or(id.to_string(), |c| {
                if c.year().trim().eq_ignore_ascii_case("live") || c.year().is_empty() { c.label() } else { format!("{} ({})", c.label(), c.year()) }
            })
        };
        // A refused login is tried once an hour only, so it counts the first time.
        let sure = srv.db.down_stores().into_iter().filter(|d| o.checks.stores.contains(&d.id) && (d.fails >= 2 || d.auth));
        let mut down: Vec<Offline> = sure.map(|d| (name(&d.id), d.auth, d.id, d.since)).collect();
        down.sort();
        lines = store_news(told, down, &o.checks.stores, |id| {
            let h = srv.db.store_health(id);
            (h["state"] == "up").then(|| h["since"].as_u64().unwrap_or_else(now_ms))
        }, now_ms());
    } else {
        told.down.clear();
    }
    told.apis.retain(|_, at| at.elapsed() < API_QUIET);
    if o.alerts.apis {
        for (api, count, last) in srv.metrics.failing(now_ms() - API_WINDOW_MS) {
            if count >= API_FAILS && !told.apis.contains_key(&api) {
                let last: String = last.chars().take(200).collect();
                lines.push(Note::new(Kind::Bad, format!("API {api} is failing"), format!("{count} failures in 10 minutes. Last error: {last}")));
                told.apis.insert(api, Instant::now());
            }
        }
    }
    let failed = srv.backup.lock().unwrap_or_else(|e| e.into_inner()).error.clone();
    if failed != told.backup {
        lines.extend(failed.iter().map(|e| Note::new(Kind::Bad, "The daily backup failed", e.to_string())));
        told.backup = failed;
    }
    lines
}

/* Sending */

struct Waiting {
    channel: &'static str,
    letter: Letter,
    since: Instant,
    next: Instant,
}

fn note(srv: &Server, channel: &str, result: &Result<(), String>) {
    let row = json!({ "at": now_ms(), "ok": result.is_ok(), "error": result.as_ref().err() });
    srv.sent.lock().unwrap_or_else(|e| e.into_inner()).insert(channel.into(), row);
}

pub async fn send_test(srv: &Server, channel: &str) -> Result<(), String> {
    let o = srv.options.get();
    let letter = Letter { notes: vec![Note::new(Kind::Good, "Test message", "It works. Alerts from RM Server will come here.")], at: now_ms() };
    let result = messages::send(&srv.settings, &o.alerts, channel, &letter).await;
    note(srv, channel, &result);
    result
}

pub fn sent(srv: &Server) -> Value {
    json!(*srv.sent.lock().unwrap_or_else(|e| e.into_inner()))
}

pub async fn alerts_and_backup(srv: Arc<Server>) {
    let mut told = Told::default();
    let mut waiting: Vec<Waiting> = vec![];
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        let me = srv.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if backup::due(&me) {
                if let Err(e) = backup::run(&me) {
                    log!("backup failed: {e}");
                }
            }
        })
        .await;

        let alerts = srv.options.get().alerts.clone();
        // Nothing is looked at in the night, so the morning tells what is wrong then, and not what came and went.
        if !alerts.awake(chrono::Local::now().hour()) {
            continue;
        }
        let lines = news(&srv, &mut told).await;
        if !lines.is_empty() {
            let letter = Letter { notes: lines, at: now_ms() };
            log!("alert: {}", letter.plain().replace('\n', " | "));
            let now = Instant::now();
            waiting.extend(CHANNELS.into_iter().map(|channel| Waiting { channel, letter: letter.clone(), since: now, next: now }));
        }
        waiting.retain(|w| messages::enabled(&alerts, w.channel) && w.since.elapsed() < RETRY_FOR);
        let mut left = vec![];
        for mut w in std::mem::take(&mut waiting) {
            if w.next > Instant::now() {
                left.push(w);
                continue;
            }
            let result = messages::send(&srv.settings, &alerts, w.channel, &w.letter).await;
            note(&srv, w.channel, &result);
            if let Err(e) = result {
                log!("alert by {} not sent: {e}", w.channel);
                w.next = Instant::now() + RETRY_EVERY;
                left.push(w);
            }
        }
        waiting = left;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn ids() -> Vec<String> {
        ["1", "2", "3", "4"].map(String::from).to_vec()
    }
    fn off(n: usize, since: u64) -> Vec<Offline> {
        ids().iter().take(n).map(|i| (format!("S{i}"), false, i.clone(), since)).collect()
    }
    fn look(told: &mut Told, down: Vec<Offline>, up: Option<u64>, now: u64) -> String {
        Letter { notes: store_news(told, down, &ids(), |_| up, now), at: now }.plain()
    }

    #[test]
    fn stores_are_told_once_and_again_when_back() {
        let mut told = Told::default();
        assert_eq!(look(&mut told, vec![("S1".into(), true, "1".into(), 0)], None, 0), "Store S1 is offline. The SQL login was refused. Check the password in Yonolight.");
        assert_eq!(look(&mut told, off(1, 0), None, 0), "");
        // It came back before anyone looked.
        assert_eq!(look(&mut told, vec![], Some(25 * MIN), 40 * MIN), "Store S1 is online again. It was offline for 25 min.");
        assert!(look(&mut told, off(4, 0), None, 0).starts_with("4 stores are offline: S1, S2, S3, S4."));
        // No longer watched: nothing more to say
        assert!(store_news(&mut told, vec![], &[], |_| Some(0), 0).is_empty());
    }

    #[test]
    fn a_store_that_stays_offline_is_mentioned_every_hour() {
        let mut told = Told::default();
        look(&mut told, off(1, 0), None, 0);
        assert_eq!(look(&mut told, off(1, 0), None, 59 * MIN), "");
        assert_eq!(look(&mut told, off(1, 0), None, 60 * MIN), "Store S1 is still offline. For 1 h 0 min now. Check its internet and VPN.");
        assert_eq!(look(&mut told, off(1, 0), None, 61 * MIN), "");
        assert!(look(&mut told, off(4, 0), None, 120 * MIN).contains("still offline"));
        assert!(look(&mut told, off(4, 0), None, 180 * MIN).starts_with("4 stores are still offline: S1, S2, S3, S4."));
    }

    #[test]
    fn the_morning_says_since_when() {
        assert!(look(&mut Told::default(), off(1, 0), None, 300 * MIN).starts_with("Store S1 is offline. Since "));
    }
}
