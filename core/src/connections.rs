//! The store list from Yonolight: memory first, then disk, then the internet.
use crate::errors::DbError;
use crate::log;
use crate::params::{js_string, truthy};
use crate::settings::Settings;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_URL: &str = "https://link.yonolight.com/api/connections";
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const DISK_CHECK: Duration = Duration::from_secs(2);

/// Yonolight's own test results. They change all the time and say nothing new about a connection.
const RESTLESS: [&str; 4] = ["lastTestedAt", "latencyMs", "connectedVia", "updatedAt"];

/// One database of one store.
#[derive(Clone, Default, PartialEq)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub db_name: String,
    pub username: String,
    pub password: String,
    pub vpn_ip: String,
    pub static_ip: String,
    pub trust_cert: bool,
    store_id: String,
    store: [String; 3],
    fiscal: [String; 3],
    pub raw: Value,
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

impl Connection {
    fn from_json(raw: &Value) -> Connection {
        let at = |v: &Value, k: &str| v.get(k).and_then(js_string).unwrap_or_default();
        let (store, fy) = (&raw["store"], &raw["fiscalYear"]);
        Connection {
            id: at(raw, "id"),
            name: at(raw, "name"),
            db_name: at(raw, "dbName"),
            username: at(raw, "username"),
            password: at(raw, "password"),
            vpn_ip: at(raw, "vpnIp").trim().to_string(),
            static_ip: at(raw, "staticIp").trim().to_string(),
            trust_cert: raw.get("trustCert").is_some_and(truthy),
            store_id: at(raw, "storeId"),
            store: [at(store, "code"), at(store, "name"), at(store, "id")],
            fiscal: [at(fy, "name"), at(raw, "fiscalYearId"), at(fy, "id")],
            raw: match raw.clone() {
                Value::Object(mut all) => {
                    all.retain(|k, _| !RESTLESS.contains(&k.as_str()));
                    all.into()
                }
                other => other,
            },
        }
    }

    /// Short name used in logs and statistics.
    pub fn label(&self) -> String {
        let [code, name, _] = &self.store;
        [code, name, &self.name].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
    }

    pub fn year(&self) -> &str {
        &self.fiscal[0]
    }

    fn in_year(&self, fy: &str) -> bool {
        self.fiscal.iter().any(|f| norm(f) == norm(fy))
    }

    fn of_store(&self, key: &str) -> bool {
        norm(&self.store_id) == key || self.store.iter().any(|s| norm(s) == key)
    }

    /// Whether a caller's `store` (one name, or several with commas) and year mean this connection.
    pub fn wanted(&self, stores: &str, fy: Option<&str>) -> bool {
        let named = |key: String| !key.is_empty() && (self.of_store(&key) || [&self.id, &self.name, &self.db_name].iter().any(|s| norm(s) == key));
        let by_store = stores.trim().is_empty() || named(norm(stores)) || stores.split(',').any(|s| named(norm(s)));
        by_store && fy.filter(|f| !f.trim().is_empty()).is_none_or(|f| self.in_year(f))
    }

    pub fn long_name(&self) -> String {
        [&self.store[1], &self.name, &self.id].into_iter().find(|s| !s.is_empty()).cloned().unwrap_or_default()
    }

    /// Changes whenever anything needed to connect changes.
    pub fn fingerprint(&self) -> String {
        let trust = if self.trust_cert { "1" } else { "0" };
        [&self.id, &self.username, &self.password, &self.vpn_ip, &self.static_ip, &self.db_name, trust].join("\u{1f}")
    }

    /// Addresses to try: VPN first, then static, without blanks or repeats.
    pub fn hosts(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![];
        if !self.vpn_ip.is_empty() {
            out.push(("vpn", self.vpn_ip.clone()));
        }
        if !self.static_ip.is_empty() && !self.static_ip.eq_ignore_ascii_case(&self.vpn_ip) {
            out.push(("static", self.static_ip.clone()));
        }
        out
    }

    /// What the admin screen may see. Never the username or password.
    pub fn public(&self) -> Map<String, Value> {
        let r = &self.raw;
        let pick = |v: &Value, keys: &[&str]| -> Value {
            if !v.is_object() {
                return Value::Null;
            }
            keys.iter().map(|k| (k.to_string(), v[*k].clone())).collect::<Map<_, _>>().into()
        };
        let mut out = Map::new();
        for k in ["id", "name", "dbName", "storeId"] {
            out.insert(k.into(), r[k].clone());
        }
        out.insert("store".into(), pick(&r["store"], &["id", "name", "code"]));
        out.insert("group".into(), pick(&r["group"], &["id", "name"]));
        out.insert("fiscalYearId".into(), r["fiscalYearId"].clone());
        out.insert("fiscalYear".into(), pick(&r["fiscalYear"], &["id", "name"]));
        for k in ["status", "vpnIp", "staticIp"] {
            out.insert(k.into(), r[k].clone());
        }
        out
    }
}

pub type List = Arc<Vec<Arc<Connection>>>;

#[derive(Default)]
struct Cache {
    list: List,
    fetched_at: u64,
    disk_mtime: Option<SystemTime>,
    disk_checked: Option<Instant>,
    remote_at: Option<Instant>,
    /// Yonolight's mark for the list in memory, if it gives one
    etag: Option<String>,
    unchanged_at: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reason {
    Manual,
    Auth,
    Timeout,
    MissingStore,
}

pub struct Refreshed {
    pub list: List,
    pub skipped: bool,
    pub changed: bool,
}

pub struct Catalog {
    url: String,
    key: String,
    file: PathBuf,
    cooldown: Duration,
    http: reqwest::Client,
    cache: Mutex<Cache>,
    fetching: tokio::sync::Mutex<()>,
}

fn parse_list(v: &Value) -> Option<List> {
    let list = v.as_array().or_else(|| v.get("data")?.as_array())?;
    Some(Arc::new(list.iter().map(|c| Arc::new(Connection::from_json(c))).collect()))
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn changed(before: &List, after: &List) -> bool {
    let prints = |l: &List| {
        let mut all: Vec<String> = l.iter().map(|c| c.fingerprint()).collect();
        all.sort();
        all
    };
    prints(before) != prints(after)
}

impl Catalog {
    pub fn new(settings: &Settings) -> Catalog {
        let url = settings.get("YONOLIGHT_API_URL");
        Catalog {
            url: if url.is_empty() { DEFAULT_URL.into() } else { url.into() },
            key: settings.get("YONOLIGHT_API_KEY").into(),
            file: match settings.get("CONNECTIONS_CACHE_PATH") {
                "" => settings.data_dir.join("connections.cache.json"),
                path => path.into(),
            },
            cooldown: Duration::from_millis(settings.limits().connections_refresh_cooldown_ms),
            http: reqwest::Client::builder().timeout(FETCH_TIMEOUT).build().unwrap_or_default(),
            cache: Mutex::default(),
            fetching: tokio::sync::Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn info(&self) -> Value {
        let c = self.lock();
        json!({ "count": c.list.len(), "fetchedAt": (c.fetched_at > 0).then_some(c.fetched_at) })
    }

    /// Use the copy on disk when it is newer than the one in memory.
    fn current(&self) -> List {
        let mut c = self.lock();
        if !c.list.is_empty() && c.disk_checked.is_some_and(|t| t.elapsed() < DISK_CHECK) {
            return c.list.clone();
        }
        c.disk_checked = Some(Instant::now());
        let mtime = std::fs::metadata(&self.file).and_then(|m| m.modified()).ok();
        if mtime.is_none() || mtime == c.disk_mtime {
            return c.list.clone();
        }
        let parsed = std::fs::read_to_string(&self.file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
        if let Some(list) = parsed.as_ref().and_then(parse_list).filter(|l| !l.is_empty()) {
            log!("Loaded {} connections from disk cache", list.len());
            c.fetched_at = parsed.as_ref().and_then(|p| p["fetchedAt"].as_u64()).unwrap_or_else(now_ms);
            c.list = list;
            c.etag = None;
        }
        c.disk_mtime = mtime;
        c.list.clone()
    }

    /// The list and its mark, or None when it is still the one marked `etag`.
    async fn download(&self, etag: Option<String>) -> Result<Option<(Value, Option<String>)>, String> {
        if self.key.is_empty() {
            return Err("YONOLIGHT_API_KEY is not set in .env".into());
        }
        let explain = |e: reqwest::Error| {
            let mut text = e.without_url().to_string();
            if text.contains("error sending request") {
                text = "Yonolight did not answer".into();
            }
            text
        };
        let mut ask = self.http.get(&self.url).header("Accept", "application/json").header("X-API-Key", &self.key);
        if let Some(etag) = &etag {
            ask = ask.header("If-None-Match", etag);
        }
        let res = ask.send().await.map_err(explain)?;
        let status = res.status();
        if status.as_u16() == 304 && etag.is_some() {
            return Ok(None);
        }
        let mark = res.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
        let text = res.text().await.map_err(explain)?;
        if !status.is_success() {
            let start: String = text.chars().take(200).collect();
            return Err(format!("Failed to fetch connections ({}): {start}", status.as_u16()));
        }
        serde_json::from_str(&text).map(|v| Some((v, mark))).map_err(|e| format!("Yonolight sent something that is not JSON: {e}"))
    }

    /// Fetch now. Callers that arrive together share one download.
    async fn fetch(&self) -> Result<List, String> {
        let asked = Instant::now();
        let _one = self.fetching.lock().await;
        {
            let c = self.lock();
            if c.remote_at.is_some_and(|t| t > asked) {
                return Ok(c.list.clone());
            }
        }
        let etag = self.lock().etag.clone();
        let Some((json, etag)) = self.download(etag).await? else {
            let mut c = self.lock();
            c.fetched_at = now_ms();
            c.remote_at = Some(Instant::now());
            return Ok(c.list.clone());
        };
        let list = parse_list(&json).unwrap_or_default();
        let mut c = self.lock();
        if list.is_empty() && !c.list.is_empty() {
            return Err("Yonolight returned an empty list".into());
        }
        c.fetched_at = now_ms();
        c.remote_at = Some(Instant::now());
        c.etag = etag;
        // Asked all the time: the same list again is not worth a write or a line in the log.
        if c.list == list && self.file.exists() {
            return Ok(c.list.clone());
        }
        c.list = list.clone();
        let data = json.get("data").unwrap_or(&json);
        if let Err(e) = self.write_disk(&json!({ "fetchedAt": c.fetched_at, "data": data })) {
            log!("Could not write connections cache: {e}");
        }
        c.disk_mtime = std::fs::metadata(&self.file).and_then(|m| m.modified()).ok();
        log!("Loaded {} connections from yonolight", list.len());
        Ok(list)
    }

    /// This file holds passwords: only this user may read it.
    fn write_disk(&self, v: &Value) -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&self.file)?.write_all(v.to_string().as_bytes())
    }

    async fn fetch_or_keep(&self) -> Result<List, DbError> {
        match self.fetch().await {
            Ok(list) => Ok(list),
            Err(e) => {
                let kept = self.current();
                if kept.is_empty() {
                    return Err(DbError::CatalogUnavailable(e));
                }
                log!("yonolight fetch failed, keeping {} cached connections: {e}", kept.len());
                Ok(kept)
            }
        }
    }

    /// Ask Yonolight now. On an error the list stays as it is.
    pub async fn sync(&self) -> Result<List, String> {
        self.current();
        self.fetch().await
    }

    pub async fn all(&self) -> Result<List, DbError> {
        let list = self.current();
        if list.is_empty() { self.fetch_or_keep().await } else { Ok(list) }
    }

    /// Ask Yonolight again: for changed passwords or addresses, or a new store. Not more often than needed.
    pub async fn refresh(&self, reason: Reason) -> Result<Refreshed, DbError> {
        let before = self.current();
        if reason == Reason::Manual {
            let list = self.fetch().await.map_err(DbError::CatalogUnavailable)?;
            return Ok(Refreshed { skipped: false, changed: changed(&before, &list), list });
        }
        {
            let c = self.lock();
            let within = |t: Option<Instant>, d: Duration| t.is_some_and(|t| t.elapsed() < d);
            let pause = Duration::from_secs(if reason == Reason::Auth { 10 } else { 30 });
            let cooling = reason != Reason::Auth && within(c.unchanged_at, self.cooldown);
            if !before.is_empty() && (within(c.remote_at, pause) || cooling) {
                return Ok(Refreshed { list: before, skipped: true, changed: false });
            }
        }
        let list = self.fetch_or_keep().await?;
        let changed = changed(&before, &list);
        self.lock().unchanged_at = (!changed).then(Instant::now);
        log!("Yonolight catalog refresh: {} connections, {}", list.len(), if changed { "details changed" } else { "unchanged" });
        Ok(Refreshed { list, skipped: false, changed })
    }

    /// By connection id, store id/code/name, or connection/database name.
    /// The fiscal year is "Live" unless another one is asked for.
    pub async fn find(&self, store: &str, fiscal_year: Option<&str>) -> Result<Option<Arc<Connection>>, DbError> {
        Ok(pick(&self.all().await?, store, fiscal_year))
    }

    /// Like `find`, but a store missing from the cached list triggers one refresh.
    pub async fn resolve(&self, store: &str, fiscal_year: Option<&str>) -> Result<Arc<Connection>, DbError> {
        if let Some(c) = self.find(store, fiscal_year).await? {
            return Ok(c);
        }
        let again = self.refresh(Reason::MissingStore).await?;
        if let Some(c) = pick(&again.list, store, fiscal_year) {
            return Ok(c);
        }
        let fy = fiscal_year.map(str::trim).filter(|f| !f.is_empty()).unwrap_or("Live");
        Err(DbError::StoreNotFound(format!("No connection found for store \"{store}\" (fiscal year \"{fy}\")")))
    }
}

/// Each store's Live database, or whatever it has when there is none. "Current" in the admin screens means the same.
pub fn current_stores(list: &List) -> Vec<Arc<Connection>> {
    let live: HashSet<String> = list.iter().filter(|c| norm(c.year()) == "live").map(|c| c.label()).collect();
    list.iter().filter(|c| norm(c.year()) == "live" || !live.contains(&c.label())).cloned().collect()
}

fn pick(list: &List, store: &str, fiscal_year: Option<&str>) -> Option<Arc<Connection>> {
    let key = norm(store);
    if key.is_empty() {
        return None;
    }
    let fy = fiscal_year.map(norm).filter(|f| !f.is_empty()).unwrap_or_else(|| "live".into());
    let in_year = |c: &&Arc<Connection>| c.in_year(&fy);
    if let Some(c) = list.iter().find(|c| norm(&c.id) == key) {
        return Some(c.clone());
    }
    let of_store: Vec<_> = list.iter().filter(|c| c.of_store(&key)).collect();
    if !of_store.is_empty() {
        return of_store.into_iter().find(in_year).cloned();
    }
    let named: Vec<_> = list.iter().filter(|c| norm(&c.name) == key || norm(&c.db_name) == key).collect();
    match named.len() {
        1 => Some(named[0].clone()),
        _ => named.into_iter().find(in_year).cloned(),
    }
}

/// What is needed to connect, by connection id
pub type Details = HashMap<String, String>;

pub fn details(list: &List) -> Details {
    list.iter().map(|c| (c.id.clone(), c.fingerprint())).collect()
}

/// Connections with another password, address or database than before; how many are new; how many are gone.
pub fn news(before: &Details, list: &List) -> (Vec<Arc<Connection>>, usize, usize) {
    let changed = list.iter().filter(|c| before.get(&c.id).is_some_and(|f| *f != c.fingerprint())).cloned().collect();
    let now: HashSet<&str> = list.iter().map(|c| c.id.as_str()).collect();
    let added = now.iter().filter(|id| !before.contains_key(**id)).count();
    (changed, added, before.keys().filter(|id| !now.contains(id.as_str())).count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_change_in_yonolight_arrives_by_itself() {
        let sent = Arc::new(Mutex::new(json!({"data":[{"id":"a","password":"old","vpnIp":"10.0.0.1"},{"id":"b","password":"x"}]})));
        let shared = sent.clone();
        let app = axum::Router::new().fallback(move || {
            let body = shared.lock().unwrap().to_string();
            async move { body }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let dir = std::env::temp_dir().join(format!("rm-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let catalog = Catalog::new(&Settings::load(None, &dir).with("YONOLIGHT_API_URL", &url).with("YONOLIGHT_API_KEY", "k"));
        let known = details(&catalog.sync().await.unwrap());
        let written = std::fs::metadata(&catalog.file).unwrap().modified().unwrap();
        sent.lock().unwrap()["data"][0]["latencyMs"] = json!(12);
        let (changed, added, gone) = news(&known, &catalog.sync().await.unwrap());
        assert_eq!((changed.len(), added, gone), (0, 0, 0));
        assert_eq!(std::fs::metadata(&catalog.file).unwrap().modified().unwrap(), written);

        *sent.lock().unwrap() = json!({"data":[{"id":"a","password":"new","vpnIp":"10.0.0.2"},{"id":"c"}]});
        let (changed, added, gone) = news(&known, &catalog.sync().await.unwrap());
        assert_eq!((changed.len(), added, gone), (1, 1, 1));
        let now = catalog.find("a", None).await.unwrap().unwrap();
        assert_eq!((now.password.as_str(), now.vpn_ip.as_str()), ("new", "10.0.0.2"));

        // A broken answer changes nothing.
        *sent.lock().unwrap() = json!({"data":[]});
        assert!(catalog.sync().await.is_err() && catalog.all().await.unwrap().len() == 2);
    }

    #[test]
    fn stores_are_found_by_code_name_or_id_and_year() {
        let list = parse_list(&json!({"data":[
            {"id":"c1","name":"Main","dbName":"DB1","storeId":"s1","store":{"id":"s1","code":"A01","name":"Alpha"},"fiscalYear":{"id":"f1","name":"Live"},"vpnIp":"10.0.0.1","staticIp":"10.0.0.1","password":"x"},
            {"id":"c2","name":"Old","dbName":"DB2","storeId":"s1","store":{"id":"s1","code":"A01","name":"Alpha"},"fiscalYear":{"id":"f2","name":"2024-25"},"staticIp":"1.2.3.4:1500"},
        ]})).unwrap();
        let id = |s: &str, fy: Option<&str>| pick(&list, s, fy).map(|c| c.id.clone());
        assert_eq!(id("a01", None).as_deref(), Some("c1"));
        assert_eq!(id(" Alpha ", Some("2024-25")).as_deref(), Some("c2"));
        assert_eq!(id("A01", Some("1999")), None);
        assert_eq!(id("C2", None).as_deref(), Some("c2"));
        assert_eq!(id("db2", None).as_deref(), Some("c2"));
        assert_eq!(id("nope", None), None);
        assert!(list[0].wanted("", None) && list[0].wanted("zz, a01", None) && list[0].wanted("Main", Some("live")));
        assert!(!list[0].wanted("zz", None) && !list[0].wanted("a01", Some("2024-25")) && !list[0].wanted(",", None));
        assert_eq!(list[0].hosts().len(), 1);
        let old_only = parse_list(&json!([{"id":"n","store":{"code":"N"},"fiscalYear":{"name":"2024-25"}}, list[0].raw, list[1].raw])).unwrap();
        assert_eq!(current_stores(&old_only).iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["n", "c1"]);
        assert!(!serde_json::to_string(&list[0].public()).unwrap().contains("password"));
    }
}
