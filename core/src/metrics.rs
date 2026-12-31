//! Request history and statistics.
//!  - the last N requests in memory, for the live view
//!  - every request in data/logs/requests-YYYY-MM-DD.jsonl, for older days
//!  - per-minute totals and 5-minute API/store totals for the last 24 hours
//!  - totals of every 3 hours for the last 7 days
use crate::connections::now_ms;
use crate::errors::Trace;
use crate::log;
use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

const MIN: u64 = 60_000;
const SLOT: u64 = 5 * MIN;
const DAY: u64 = 24 * 60 * MIN;
/// One bar of the 7-day graph, and how many there are
const PART: u64 = 3 * 60 * MIN;
const PARTS: u64 = 7 * DAY / PART;
const EDGES: [u64; 14] = [10, 25, 50, 100, 200, 400, 800, 1500, 3000, 6000, 12000, 30000, 60000, 120000];

/// One request, as written to the log.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub id: String,
    /// Start time, ms since 1970
    pub t: u64,
    pub ms: u64,
    pub method: String,
    pub path: String,
    pub ip: String,
    /// Name of the app key that was used; none for the key from the setup
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    /// For a request that ran on several stores: how many, and which of them failed
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stores: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Map<String, Value>>,
    pub status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<bool>,
    #[serde(flatten)]
    pub trace: Trace,
}

impl Record {
    /// ok: data returned · empty: ran fine, no rows · rejected: caller's mistake · failed: ours or the store's
    fn outcome(&self) -> &'static str {
        match self.status {
            0..=399 => "ok",
            _ if self.code.as_deref() == Some("NO_DATA") => "empty",
            500.. => "failed",
            _ => "rejected",
        }
    }
}

#[derive(Clone, Default)]
struct Tally {
    ok: u64,
    empty: u64,
    rejected: u64,
    failed: u64,
    cached: u64,
    sum_ms: u64,
    max_ms: u64,
    rows: u64,
    hist: [u64; EDGES.len() + 1],
}

impl Tally {
    fn add(&mut self, r: &Record) {
        *match r.outcome() {
            "ok" => &mut self.ok,
            "empty" => &mut self.empty,
            "failed" => &mut self.failed,
            _ => &mut self.rejected,
        } += 1;
        self.cached += r.cache.unwrap_or(false) as u64;
        self.sum_ms += r.ms;
        self.max_ms = self.max_ms.max(r.ms);
        self.rows += r.rows.unwrap_or(0);
        self.hist[EDGES.partition_point(|e| *e < r.ms)] += 1;
    }

    fn merge(&mut self, o: &Tally) {
        self.ok += o.ok;
        self.empty += o.empty;
        self.rejected += o.rejected;
        self.failed += o.failed;
        self.cached += o.cached;
        self.sum_ms += o.sum_ms;
        self.rows += o.rows;
        self.max_ms = self.max_ms.max(o.max_ms);
        for (a, b) in self.hist.iter_mut().zip(o.hist) {
            *a += b;
        }
    }

    fn total(&self) -> u64 {
        self.ok + self.empty + self.rejected + self.failed
    }

    fn percentile(&self, q: f64) -> u64 {
        let target = self.total() as f64 * q;
        if target == 0.0 {
            return 0;
        }
        let mut seen = 0.0;
        for (i, n) in self.hist.iter().map(|n| *n as f64).enumerate() {
            if n > 0.0 && seen + n >= target {
                let lo = if i > 0 { EDGES[i - 1] } else { 0 } as f64;
                let hi = EDGES.get(i).copied().unwrap_or(self.max_ms).min(self.max_ms) as f64;
                return (lo + (hi - lo).max(0.0) * ((target - seen) / n)).round() as u64;
            }
            seen += n;
        }
        self.max_ms
    }

    fn json(&self) -> Map<String, Value> {
        let total = self.total();
        let avg = if total > 0 { (self.sum_ms as f64 / total as f64).round() as u64 } else { 0 };
        let v = json!({
            "total": total, "ok": self.ok, "empty": self.empty, "rejected": self.rejected, "failed": self.failed,
            "cached": self.cached, "rows": self.rows, "avgMs": avg,
            "p50Ms": self.percentile(0.5), "p95Ms": self.percentile(0.95), "maxMs": self.max_ms,
        });
        v.as_object().cloned().unwrap_or_default()
    }
}

/// Index 0: by API, index 1: by store
type PerName<T> = [HashMap<String, T>; 2];
fn names(r: &Record) -> [Option<&String>; 2] {
    [r.api.as_ref(), r.store.as_ref()]
}

/// Remember this as the last request of an API or store, unless a later one is known.
fn note_last(last: &mut Map<String, Value>, r: &Record) {
    let newer = |seen: Option<&Value>| seen.and_then(Value::as_u64).is_none_or(|t| r.t >= t);
    if newer(last.get("at")) {
        last.insert("at".into(), json!(r.t));
    }
    match r.outcome() {
        "failed" if newer(last.get("error").map(|e| &e["t"])) => {
            last.insert("error".into(), json!({ "t": r.t, "id": r.id, "code": r.code, "message": r.message }));
        }
        "ok" | "empty" if newer(last.get("okAt")) => {
            last.insert("okAt".into(), json!(r.t));
        }
        _ => {}
    }
}

#[derive(Default)]
struct State {
    recent: VecDeque<Arc<Record>>,
    minutes: BTreeMap<u64, Tally>,
    slots: BTreeMap<u64, PerName<Tally>>,
    week: BTreeMap<u64, (Tally, PerName<Tally>)>,
    last: PerName<Map<String, Value>>,
    unsaved: Vec<Arc<Record>>,
}

pub struct Metrics {
    pub dir: PathBuf,
    memory: usize,
    keep_days: u64,
    /// Requests before this were not read when the server started; `load_week` reads them.
    opened_from: u64,
    /// Local time minus UTC, so that the parts of the week start at midnight
    offset_ms: i64,
    state: Mutex<State>,
}

pub fn local_day(t: u64) -> String {
    Local.timestamp_millis_opt(t as i64).single().unwrap_or_else(Local::now).format("%Y-%m-%d").to_string()
}

#[derive(Default)]
pub struct Filter {
    pub outcome: String,
    pub api: String,
    pub store: String,
    pub q: String,
}

impl Filter {
    fn matches(&self, r: &Record) -> bool {
        let outcome = r.outcome();
        let q = self.q.trim().to_lowercase();
        (match self.outcome.as_str() {
            "" => true,
            "problems" => matches!(outcome, "failed" | "rejected"),
            wanted => wanted == outcome,
        }) && (self.api.is_empty() || r.api.as_ref() == Some(&self.api))
            && (self.store.is_empty() || r.store.as_ref() == Some(&self.store))
            && (q.is_empty() || serde_json::to_string(r).unwrap_or_default().to_lowercase().contains(&q))
    }
}

impl Metrics {
    /// Loads the last 24 hours, so the dashboard survives a restart. `load_week` brings the rest.
    pub fn open(dir: PathBuf, memory: u64, keep_days: u64) -> Metrics {
        let _ = std::fs::create_dir_all(&dir);
        let since = now_ms() - DAY;
        let offset_ms = Local::now().offset().local_minus_utc() as i64 * 1000;
        let m = Metrics { dir, memory: memory as usize, keep_days, opened_from: since, offset_ms, state: Mutex::default() };
        for day in [local_day(since), local_day(now_ms())] {
            m.read_day(&day, |r| {
                if r.t >= since {
                    m.ingest(&mut m.lock(), &Arc::new(r));
                }
            });
        }
        m
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// When the 3 hours around this moment began
    fn part(&self, t: u64) -> u64 {
        let local = t as i64 + self.offset_ms;
        (local - local.rem_euclid(PART as i64) - self.offset_ms) as u64
    }

    fn week_start(&self) -> u64 {
        self.part(now_ms()) - (PARTS - 1) * PART
    }

    /// The days before the last 24 hours. Busy servers have large files, so this runs after the server has started. Call it once.
    pub fn load_week(&self) {
        let from = self.week_start();
        let mut days: Vec<String> = (0..=7).map(|d| local_day((from + d * DAY).min(self.opened_from))).collect();
        days.dedup();
        for day in days {
            self.read_day(&day, |r| {
                if r.t >= from && r.t < self.opened_from {
                    self.add_to_week(&mut self.lock(), &r);
                }
            });
        }
    }

    fn add_to_week(&self, s: &mut State, r: &Record) {
        let part = self.part(r.t);
        if !s.week.contains_key(&part) {
            s.week = s.week.split_off(&self.week_start());
        }
        let (all, by_name) = s.week.entry(part).or_default();
        all.add(r);
        for (dim, name) in names(r).into_iter().enumerate() {
            let Some(name) = name else { continue };
            by_name[dim].entry(name.clone()).or_default().add(r);
            note_last(s.last[dim].entry(name.clone()).or_default(), r);
        }
    }

    fn ingest(&self, s: &mut State, r: &Arc<Record>) {
        s.recent.push_back(r.clone());
        if s.recent.len() > self.memory {
            s.recent.pop_front();
        }
        s.minutes.entry(r.t / MIN * MIN).or_default().add(r);
        let slot = r.t / SLOT * SLOT;
        if !s.slots.contains_key(&slot) {
            let cutoff = now_ms().saturating_sub(DAY + SLOT);
            s.minutes = s.minutes.split_off(&cutoff);
            s.slots = s.slots.split_off(&cutoff);
        }
        let slot = s.slots.entry(slot).or_default();
        for (dim, name) in names(r).into_iter().enumerate() {
            let Some(name) = name else { continue };
            slot[dim].entry(name.clone()).or_default().add(r);
        }
        self.add_to_week(s, r);
    }

    pub fn record(&self, r: Record) {
        let r = Arc::new(r);
        let mut s = self.lock();
        self.ingest(&mut s, &r);
        s.unsaved.push(r);
    }

    /// Write waiting requests to today's file. Called twice a second.
    pub fn flush(&self) {
        let unsaved = std::mem::take(&mut self.lock().unsaved);
        let mut by_day: BTreeMap<String, String> = BTreeMap::new();
        for r in unsaved {
            let text = by_day.entry(local_day(r.t)).or_default();
            text.push_str(&serde_json::to_string(&*r).unwrap_or_default());
            text.push('\n');
        }
        for (day, text) in by_day {
            let file = self.dir.join(format!("requests-{day}.jsonl"));
            let done = std::fs::OpenOptions::new().create(true).append(true).open(file).and_then(|mut f| f.write_all(text.as_bytes()));
            if let Err(e) = done {
                log!("Could not write request log: {e}");
            }
        }
    }

    fn file_day(name: &str) -> Option<(&str, &str)> {
        let (kind, rest) = name.split_once('-')?;
        let day = rest.strip_suffix(".jsonl").or_else(|| rest.strip_suffix(".log"))?;
        (matches!(kind, "requests" | "server") && is_day(day)).then_some((kind, day))
    }

    fn files(&self) -> Vec<String> {
        let list = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        list.filter_map(|f| f.file_name().into_string().ok()).collect()
    }

    /// Delete logs older than LOG_RETENTION_DAYS.
    pub fn prune(&self) {
        let cutoff = local_day(now_ms().saturating_sub(self.keep_days * DAY));
        for name in self.files() {
            if Self::file_day(&name).is_some_and(|(_, day)| day < cutoff.as_str()) {
                let _ = std::fs::remove_file(self.dir.join(&name));
            }
        }
    }

    pub fn days(&self) -> Vec<String> {
        let files = self.files();
        let mut days: Vec<String> =
            files.iter().filter_map(|n| Self::file_day(n)).filter(|(k, _)| *k == "requests").map(|(_, d)| d.to_string()).collect();
        days.sort();
        days.reverse();
        days
    }

    fn read_day(&self, day: &str, mut each: impl FnMut(Record)) {
        self.read_while(day, |r| {
            each(r);
            true
        })
    }

    /// Until `each` says false
    fn read_while(&self, day: &str, mut each: impl FnMut(Record) -> bool) {
        let Ok(file) = std::fs::File::open(self.dir.join(format!("requests-{day}.jsonl"))) else { return };
        for line in std::io::BufReader::new(file).split(b'\n').map_while(Result::ok) {
            // A line can be half written after a power cut.
            if serde_json::from_slice(&line).is_ok_and(|r| !each(r)) {
                return;
            }
        }
    }

    fn dimension<'a>(s: &'a State, dim: usize, totals: impl Iterator<Item = &'a PerName<Tally>>) -> Vec<Map<String, Value>> {
        let mut sums: BTreeMap<&String, Tally> = BTreeMap::new();
        for slot in totals {
            for (name, tally) in &slot[dim] {
                sums.entry(name).or_default().merge(tally);
            }
        }
        sums.into_iter()
            .map(|(name, tally)| {
                let mut row = Map::from_iter([("name".to_string(), json!(name))]);
                row.extend(tally.json());
                row.insert("last".into(), json!(s.last[dim].get(name)));
                row
            })
            .collect()
    }

    fn slots_since(s: &State, since: u64) -> impl Iterator<Item = &PerName<Tally>> {
        s.slots.iter().filter(move |(t, _)| **t + SLOT > since).map(|(_, slot)| slot)
    }

    pub fn stores(&self) -> HashMap<String, Value> {
        let (s, since) = (self.lock(), now_ms() - DAY);
        Self::dimension(&s, 1, Self::slots_since(&s, since))
            .into_iter()
            .map(|r| (r["name"].as_str().unwrap_or("").to_string(), Value::Object(r)))
            .collect()
    }

    /// Failures of each API since then, with the last message. Offline stores are left out: they are told about by themselves.
    pub fn failing(&self, since: u64) -> Vec<(String, u64, String)> {
        let s = self.lock();
        let mut out: BTreeMap<&String, (u64, &str)> = BTreeMap::new();
        for r in s.recent.iter().filter(|r| r.t >= since && r.outcome() == "failed") {
            let code = r.code.as_deref().unwrap_or("");
            if let Some(api) = r.api.as_ref().filter(|_| !code.starts_with("STORE")) {
                let row = out.entry(api).or_default();
                *row = (row.0 + 1, r.message.as_deref().unwrap_or(code));
            }
        }
        out.into_iter().map(|(api, (n, last))| (api.clone(), n, last.to_string())).collect()
    }

    pub fn overview(&self, hours: u64) -> Map<String, Value> {
        let step = match hours {
            0..=1 => MIN,
            2..=6 => 5 * MIN,
            7..=24 => 15 * MIN,
            _ => PART,
        };
        let week = step == PART;
        let end = if week { self.part(now_ms()) } else { now_ms() / step * step };
        let start = end - hours * 60 * MIN + step;
        let s = self.lock();
        let mut points: BTreeMap<u64, Tally> = (0..hours * 60 * MIN / step).map(|i| (start + i * step, Tally::default())).collect();
        let mut totals = Tally::default();
        let mut add = |t: u64, tally: &Tally| {
            if let Some(p) = points.get_mut(&t) {
                p.merge(tally);
                totals.merge(tally);
            }
        };
        if week {
            s.week.iter().for_each(|(t, (all, _))| add(*t, all));
        } else {
            s.minutes.iter().for_each(|(t, tally)| add(t / step * step, tally));
        }

        let mut problems: HashMap<String, (Map<String, Value>, u64, Vec<String>)> = HashMap::new();
        for r in s.recent.iter().filter(|r| r.t >= start && r.outcome() == "failed") {
            let code = r.code.as_deref().unwrap_or("");
            let what = if code.starts_with("SQL_") { &r.message } else { &r.store };
            let key = format!("{code}|{}|{}", r.api.as_deref().unwrap_or(""), what.as_deref().unwrap_or(""));
            let (row, count, stores) = problems.entry(key).or_default();
            *count += 1;
            if let Some(store) = r.store.as_ref().filter(|n| !stores.contains(n)) {
                stores.push(store.clone());
            }
            stores.truncate(20);
            *row = json!({ "code": code, "api": r.api, "message": r.message, "hint": r.hint, "lastAt": r.t, "lastId": r.id })
                .as_object()
                .cloned()
                .unwrap_or_default();
        }
        let mut problems: Vec<Value> = problems
            .into_values()
            .map(|(mut row, count, stores)| {
                row.insert("count".into(), json!(count));
                row.insert("stores".into(), json!(stores));
                Value::Object(row)
            })
            .collect();
        problems.sort_by_key(|p| std::cmp::Reverse(p["lastAt"].as_u64()));
        problems.truncate(20);

        let mut apis = if week {
            Self::dimension(&s, 0, s.week.range(start..).map(|(_, (_, names))| names))
        } else {
            Self::dimension(&s, 0, Self::slots_since(&s, start))
        };
        apis.sort_by_key(|a| std::cmp::Reverse(a["total"].as_u64()));
        let series: Vec<Value> = points
            .iter()
            .map(|(t, tally)| {
                let mut p = Map::from_iter([("t".to_string(), json!(t))]);
                p.extend(tally.json());
                Value::Object(p)
            })
            .collect();
        let mut out = Map::new();
        out.insert("stepMs".into(), json!(step));
        out.insert("totals".into(), Value::Object(totals.json()));
        out.insert("series".into(), json!(series));
        out.insert("apis".into(), json!(apis));
        out.insert("problems".into(), json!(problems));
        out
    }

    /// Newest first, from memory; or from a day's file when a day is given.
    pub fn search(&self, filter: &Filter, day: &str, limit: usize) -> Vec<Arc<Record>> {
        let limit = limit.clamp(1, 1000);
        if day.is_empty() {
            return self.lock().recent.iter().rev().filter(|r| filter.matches(r)).take(limit).cloned().collect();
        }
        self.flush();
        let mut found = VecDeque::new();
        self.read_day(day, |r| {
            if filter.matches(&r) {
                found.push_front(Arc::new(r));
                found.truncate(limit);
            }
        });
        found.into()
    }

    /// Every matching request of a day, oldest first, in pieces. Stops when `send` says that nobody is reading any more.
    pub fn csv(&self, filter: &Filter, day: &str, mut send: impl FnMut(String) -> bool) {
        self.flush();
        // The mark at the start tells Excel that this is UTF-8.
        let mut text = String::from("\u{feff}time,api,store,status,code,message,detail,rows,ms,params,app_key,ip,request_id\r\n");
        let mut open = true;
        self.read_while(day, |r| {
            if filter.matches(&r) {
                csv_line(&mut text, &r);
            }
            if text.len() > 64 * 1024 {
                open = send(std::mem::take(&mut text));
            }
            open
        });
        if open && !text.is_empty() {
            send(text);
        }
    }

    pub fn find(&self, id: &str, day: &str) -> Option<Arc<Record>> {
        if let Some(r) = self.lock().recent.iter().rev().find(|r| r.id == id) {
            return Some(r.clone());
        }
        let mut found = None;
        self.read_day(day, |r| {
            if r.id == id {
                found = Some(Arc::new(r));
            }
        });
        found
    }

    /// Seconds since the last API request; None when there was none in the log.
    pub fn idle_sec(&self) -> Option<u64> {
        self.lock().recent.back().map(|r| now_ms().saturating_sub(r.t) / 1000)
    }
}

fn csv_line(out: &mut String, r: &Record) {
    let time = Local.timestamp_millis_opt(r.t as i64).single().map_or(String::new(), |t| t.format("%Y-%m-%d %H:%M:%S").to_string());
    let text = |t: &Option<String>| t.clone().unwrap_or_default();
    let number = |n: Option<u64>| n.map_or(String::new(), |n| n.to_string());
    let params = r.params.as_ref().map_or(String::new(), |p| json!(p).to_string());
    let api = r.api.clone().unwrap_or_else(|| r.path.clone());
    let cells = [
        time, api, text(&r.store), r.status.to_string(), text(&r.code), text(&r.message), text(&r.detail),
        number(r.rows), r.ms.to_string(), params, text(&r.key), r.ip.clone(), r.id.clone(),
    ];
    for (i, cell) in cells.iter().enumerate() {
        out.push_str(if i > 0 { "," } else { "" });
        // Excel would run text starting with these as a formula.
        let guard = if cell.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
        if cell.contains([',', '"', '\r', '\n']) {
            out.push_str(&format!("\"{guard}{}\"", cell.replace('"', "\"\"")));
        } else {
            out.push_str(guard);
            out.push_str(cell);
        }
    }
    out.push_str("\r\n");
}

pub fn is_day(text: &str) -> bool {
    text.len() == 10 && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, ms: u64, status: u16, code: Option<&str>) -> Record {
        Record { id: id.into(), t: now_ms(), ms, status, code: code.map(Into::into), api: Some("a".into()), store: Some("S".into()), message: Some("m".into()), ..Default::default() }
    }

    #[test]
    fn history_survives_a_restart_and_counts_outcomes() {
        let dir = std::env::temp_dir().join(format!("rm-metrics-{}", uuid::Uuid::new_v4()));
        let m = Metrics::open(dir.clone(), 100, 14);
        for (id, ms, status, code) in [("1", 5, 200, None), ("2", 90, 404, Some("NO_DATA")), ("3", 700, 503, Some("STORE_UNREACHABLE")), ("4", 1, 400, Some("PARAM_MISSING"))] {
            m.record(rec(id, ms, status, code));
        }
        m.flush();
        std::fs::write(dir.join("server-2000-01-01.log"), "old").unwrap();
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        m.prune();
        assert!(!dir.join("server-2000-01-01.log").exists() && dir.join("notes.txt").exists());

        let m = Metrics::open(dir, 100, 14);
        let o = m.overview(1);
        let t = &o["totals"];
        assert_eq!((&t["ok"], &t["empty"], &t["failed"], &t["rejected"]), (&json!(1), &json!(1), &json!(1), &json!(1)));
        assert_eq!(t["maxMs"], 700);
        assert_eq!(o["problems"][0]["stores"], json!(["S"]));
        let problems = Filter { outcome: "problems".into(), ..Default::default() };
        let ids = |v: Vec<Arc<Record>>| v.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(m.search(&problems, "", 10)), ["4", "3"]);
        assert_eq!(ids(m.search(&problems, &local_day(now_ms()), 1)), ["4"]);
        assert_eq!(m.stores()["S"]["total"], 4);
    }

    fn line(r: &Record) -> String {
        format!("{}\n", serde_json::to_string(r).unwrap())
    }

    #[test]
    fn a_week_is_counted_once_also_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("rm-week-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // One every 6 hours for 9 days; the first ones are too old for the graph.
        let now = now_ms();
        let times: Vec<u64> = (0..36).map(|i| now - i * 6 * 60 * MIN).collect();
        for t in &times {
            let r = Record { t: *t, ..rec("x", 5, if *t == times[8] { 500 } else { 200 }, None) };
            let file = dir.join(format!("requests-{}.jsonl", local_day(*t)));
            let old = std::fs::read_to_string(&file).unwrap_or_default();
            std::fs::write(file, old + &line(&r)).unwrap();
        }
        let m = Metrics::open(dir, 100, 14);
        let before = m.overview(24)["totals"]["total"].clone();
        m.load_week();
        m.record(rec("new", 5, 200, None));
        let o = m.overview(168);
        let wanted = times.iter().filter(|t| **t >= m.week_start()).count() as u64 + 1;
        assert_eq!((&o["totals"]["total"], &o["totals"]["failed"], &o["apis"][0]["total"]), (&json!(wanted), &json!(1), &json!(wanted)));
        let series = o["series"].as_array().unwrap();
        assert_eq!((series.len(), &o["stepMs"]), (56, &json!(PART)));
        assert_eq!((series[0]["t"].as_u64().unwrap() as i64 + m.offset_ms) % PART as i64, 0);
        // The older days change neither the last 24 hours nor what happened last.
        assert_eq!(m.overview(24)["totals"]["total"], json!(before.as_u64().unwrap() + 1));
        assert!(o["apis"][0]["last"]["at"].as_u64().unwrap() >= now);
        assert_eq!(o["apis"][0]["last"]["error"]["t"], times[8]);
    }

    #[test]
    fn the_csv_has_the_whole_day_and_is_safe_in_excel() {
        let m = Metrics::open(std::env::temp_dir().join(format!("rm-csv-{}", uuid::Uuid::new_v4())), 10, 14);
        for i in 0..1500 {
            m.record(rec(&format!("r{i}"), 5, 200, None));
        }
        m.record(Record { message: Some("=1+1, \"x\"".into()), ..rec("bad", 5, 500, Some("SQL_ERROR")) });
        let all = |f: Filter| {
            let mut out = String::new();
            m.csv(&f, &local_day(now_ms()), |t| {
                out.push_str(&t);
                true
            });
            out
        };
        let text = all(Filter::default());
        assert_eq!(text.lines().count(), 1502);
        assert!(text.contains("\"'=1+1, \"\"x\"\"\"") && text.find("r0\r").unwrap() < text.find("r1499\r").unwrap());
        assert_eq!(all(Filter { outcome: "failed".into(), ..Default::default() }).lines().count(), 2);
        let mut sent = 0;
        m.csv(&Filter::default(), &local_day(now_ms()), |_| {
            sent += 1;
            false
        });
        assert_eq!(sent, 1);
    }
}
