//! Work that goes on by itself: checking the chosen stores, sending alerts, and the daily backup.
use crate::connections::{now_ms, Connection};
use crate::http::Server;
use crate::messages::{self, CHANNELS};
use crate::{backup, log};
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Value};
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
/// Stores named one by one in a message
const NAMED: usize = 3;

/// With no internet an alert waits, and goes out when it is back.
const RETRY_EVERY: Duration = Duration::from_secs(60);
const RETRY_FOR: Duration = Duration::from_secs(6 * 60 * 60);

/* Store checks */

async fn check(srv: &Arc<Server>, ids: &[String], refused: &mut HashMap<String, Instant>) {
    let all = srv.catalog.all().await.unwrap_or_default();
    refused.retain(|_, at| at.elapsed() < REFUSED_LOGIN);
    let due: Vec<Arc<Connection>> = all.iter().filter(|c| ids.contains(&c.id) && !refused.contains_key(&c.id)).cloned().collect();
    let done: Vec<String> = stream::iter(due)
        .map(|c| async move {
            let _ = srv.db.test(&c).await;
            c.id.clone()
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;
    for id in done {
        if srv.db.store_health(&id)["auth"] == true {
            refused.insert(id, Instant::now());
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

#[derive(Default)]
struct Told {
    /// Store id → its name and when it went offline
    down: HashMap<String, (String, u64)>,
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

/// Lines about stores that went offline or came back since the last look. `up` says whether a store answers now.
fn store_news(told: &mut Told, down: Vec<Offline>, watched: &[String], up: impl Fn(&str) -> bool, now: u64) -> Vec<String> {
    let mut lines = vec![];
    let fresh: Vec<&Offline> = down.iter().filter(|d| !told.down.contains_key(&d.2)).collect();
    if fresh.len() > NAMED {
        lines.push(format!("{} stores are offline: {}. Check the internet and VPN of the RM Server computer.", fresh.len(), few(&fresh.iter().map(|d| d.0.clone()).collect::<Vec<_>>())));
    } else {
        lines.extend(fresh.iter().map(|(name, refused, ..)| {
            let why = if *refused { "The SQL login was refused. Check the password in Yonolight." } else { "Check its internet and VPN." };
            format!("Store {name} is offline. {why}")
        }));
    }
    told.down.retain(|id, _| watched.contains(id));
    let back: Vec<String> = told.down.keys().filter(|id| up(id)).cloned().collect();
    let mut back: Vec<(String, u64)> = back.iter().filter_map(|id| told.down.remove(id)).collect();
    back.sort();
    if back.len() > NAMED {
        lines.push(format!("{} stores are online again: {}.", back.len(), few(&back.into_iter().map(|b| b.0).collect::<Vec<_>>())));
    } else {
        lines.extend(back.into_iter().map(|(name, since)| format!("Store {name} is online again. It was offline for {}.", lasted(now.saturating_sub(since)))));
    }
    told.down.extend(down.into_iter().map(|(name, _, id, since)| (id, (name, since))));
    lines
}

async fn news(srv: &Arc<Server>, told: &mut Told) -> Vec<String> {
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
        lines = store_news(told, down, &o.checks.stores, |id| srv.db.store_health(id)["state"] == "up", now_ms());
    } else {
        told.down.clear();
    }
    told.apis.retain(|_, at| at.elapsed() < API_QUIET);
    if o.alerts.apis {
        for (api, count, last) in srv.metrics.failing(now_ms() - API_WINDOW_MS) {
            if count >= API_FAILS && !told.apis.contains_key(&api) {
                let last: String = last.chars().take(200).collect();
                lines.push(format!("API {api} failed {count} times in 10 minutes. Last error: {last}"));
                told.apis.insert(api, Instant::now());
            }
        }
    }
    let failed = srv.backup.lock().unwrap_or_else(|e| e.into_inner()).error.clone();
    if failed != told.backup {
        lines.extend(failed.iter().map(|e| format!("The daily backup failed. {e}")));
        told.backup = failed;
    }
    lines
}

/* Sending */

struct Waiting {
    channel: &'static str,
    text: String,
    since: Instant,
    next: Instant,
}

fn note(srv: &Server, channel: &str, result: &Result<(), String>) {
    let row = json!({ "at": now_ms(), "ok": result.is_ok(), "error": result.as_ref().err() });
    srv.sent.lock().unwrap_or_else(|e| e.into_inner()).insert(channel.into(), row);
}

pub async fn send_test(srv: &Server, channel: &str) -> Result<(), String> {
    let o = srv.options.get();
    let result = messages::send(&srv.settings, &o.alerts, channel, "This is a test. Alerts from RM Server will come here.").await;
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

        let lines = news(&srv, &mut told).await;
        let alerts = srv.options.get().alerts.clone();
        if !lines.is_empty() {
            log!("alert: {}", lines.join(" | "));
            let now = Instant::now();
            let text = lines.join("\n");
            waiting.extend(CHANNELS.into_iter().map(|channel| Waiting { channel, text: text.clone(), since: now, next: now }));
        }
        waiting.retain(|w| messages::enabled(&alerts, w.channel) && w.since.elapsed() < RETRY_FOR);
        let mut left = vec![];
        for mut w in std::mem::take(&mut waiting) {
            if w.next > Instant::now() {
                left.push(w);
                continue;
            }
            let late = w.since.elapsed().as_millis() as u64;
            let text = if late > 5 * 60_000 { format!("{}\n(This was {} ago.)", w.text, lasted(late)) } else { w.text.clone() };
            let result = messages::send(&srv.settings, &alerts, w.channel, &text).await;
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

    #[test]
    fn stores_are_told_once_and_again_when_back() {
        let mut told = Told::default();
        let ids: Vec<String> = ["1", "2", "3", "4"].map(String::from).to_vec();
        let off = |n: usize| -> Vec<Offline> { ids.iter().take(n).map(|i| (format!("S{i}"), i == "1", i.clone(), 0)).collect() };
        assert!(store_news(&mut told, off(1), &ids, |_| false, 0)[0].contains("Store S1 is offline. The SQL login"));
        assert!(store_news(&mut told, off(1), &ids, |_| false, 0).is_empty());
        assert_eq!(store_news(&mut told, vec![], &ids, |_| true, 25 * 60_000), ["Store S1 is online again. It was offline for 25 min."]);
        let many = store_news(&mut told, off(4), &ids, |_| false, 0);
        assert!(many.len() == 1 && many[0].starts_with("4 stores are offline: S1, S2, S3, S4."));
        // No longer watched: nothing more to say
        assert!(store_news(&mut told, vec![], &[], |_| true, 0).is_empty());
    }
}
