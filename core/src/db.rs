//! Connections to the stores' SQL Servers.
use crate::connections::{now_ms, Catalog, Connection, Reason};
use crate::errors::{Attempt, DbError, Trace};
use crate::log;
use crate::params::Bind;
use crate::registry::valid_param_name;
use crate::rows::Rows;
use crate::settings::Limits;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, Query, QueryItem};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

/// How long SQL Server gets to confirm that it stopped a query.
const CANCEL_WAIT: Duration = Duration::from_secs(5);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn ms(since: Instant) -> u64 {
    since.elapsed().as_millis() as u64
}

/// Limits concurrent work; extras wait in arrival order.
struct Gate {
    slots: Arc<Semaphore>,
    max: usize,
    waiting: Arc<AtomicUsize>,
}

struct Waiting(Arc<AtomicUsize>);
impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

impl Gate {
    fn new(max: u64) -> Gate {
        Gate { slots: Arc::new(Semaphore::new(max as usize)), max: max as usize, waiting: Arc::default() }
    }
    async fn enter(&self, wait_ms: u64) -> Result<OwnedSemaphorePermit, DbError> {
        if let Ok(p) = self.slots.clone().try_acquire_owned() {
            return Ok(p);
        }
        self.waiting.fetch_add(1, Relaxed);
        let _waiting = Waiting(self.waiting.clone());
        match tokio::time::timeout(Duration::from_millis(wait_ms), self.slots.clone().acquire_owned()).await {
            Ok(Ok(p)) => Ok(p),
            _ => Err(DbError::QueueTimeout(wait_ms)),
        }
    }
    fn active(&self) -> usize {
        self.max - self.slots.available_permits().min(self.max)
    }
    fn waiting(&self) -> usize {
        self.waiting.load(Relaxed)
    }
}

/// One open connection.
struct Conn {
    client: Client<Compat<TcpStream>>,
    /// Second handle to the same socket, to notice that the other side hung up
    probe: std::net::TcpStream,
    idle_since: Instant,
}

impl Conn {
    /// An idle connection has nothing to read. Anything else means it was closed.
    fn alive(&self) -> bool {
        matches!(self.probe.peek(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    }
}

/// The address that works for a store, with its open connections.
struct Link {
    host: String,
    kind: &'static str,
    fingerprint: String,
    connection: Arc<Connection>,
    idle: Mutex<Vec<Conn>>,
}

#[derive(Clone, Default)]
struct Health {
    state: &'static str,
    host: Option<String>,
    host_kind: Option<&'static str>,
    since: u64,
    fails: u64,
    paused_until: u64,
    fingerprint: String,
    error: Option<DbError>,
    failed_at: Option<Instant>,
}

struct Store {
    gate: Gate,
    link: Mutex<Option<Arc<Link>>>,
    connecting: tokio::sync::Mutex<()>,
    health: Mutex<Health>,
}

pub struct Db {
    /// Where large answers wait while they are sent
    dir: PathBuf,
    limits: Limits,
    pub catalog: Arc<Catalog>,
    gate: Gate,
    stores: Mutex<HashMap<String, Arc<Store>>>,
    connecting: AtomicUsize,
}

pub struct Job<'a> {
    pub store_key: &'a str,
    pub fiscal_year: Option<&'a str>,
    pub connection: Arc<Connection>,
    pub sql: &'a str,
    pub binds: &'a [Bind],
    pub timeout_ms: u64,
    pub read_only: bool,
    /// Keep only this many rows, for the Test panel; 0 keeps all
    pub keep: usize,
}

fn map_error(e: tiberius::error::Error) -> DbError {
    use tiberius::error::Error::*;
    match e {
        Server(t) => DbError::Sql {
            number: t.code(),
            line: t.line(),
            state: t.state(),
            class: t.class(),
            procedure: t.procedure().to_string(),
            message: t.message().to_string(),
        },
        Io { message, .. } => DbError::Link(message),
        Tls(m) => DbError::Link(format!("TLS: {m}")),
        Protocol(m) => DbError::Link(m.into_owned()),
        other => DbError::Other(other.to_string()),
    }
}

/// "1.2.3.4:1500" → ("1.2.3.4", 1500)
fn host_port(text: &str, default: u16) -> (String, u16) {
    match text.split_once(':') {
        Some((host, port)) if !text.contains("://") => (host.trim().into(), port.trim().parse().unwrap_or(default)),
        _ => (text.into(), default),
    }
}

async fn open(c: &Connection, address: &str, limits: &Limits, timeout_ms: u64) -> Result<Conn, DbError> {
    let (host, port) = host_port(address, limits.db_port);
    let mut config = Config::new();
    config.host(&host);
    config.port(port);
    config.database(&c.db_name);
    config.application_name("RM Server");
    config.authentication(AuthMethod::sql_server(&c.username, &c.password));
    config.encryption(EncryptionLevel::Required);
    // Our own time limits apply; the driver would otherwise cut off any query that is silent for 30 seconds.
    config.handshake_timeout(None);
    config.command_timeout(None);
    config.lossy_utf16_decoding(true);
    // No certificate can be issued for a bare IP address, and SQL Server makes its own.
    if c.trust_cert || host.parse::<std::net::IpAddr>().is_ok() {
        config.trust_cert();
    }
    let connect = async {
        let tcp = TcpStream::connect((host.as_str(), port)).await?;
        tcp.set_nodelay(true)?;
        let alive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(30)).with_interval(Duration::from_secs(10));
        socket2::SockRef::from(&tcp).set_tcp_keepalive(&alive)?;
        let std = tcp.into_std()?;
        let probe = std.try_clone()?;
        let client = Client::connect(config, TcpStream::from_std(std)?.compat_write()).await?;
        Ok::<_, tiberius::error::Error>(Conn { client, probe, idle_since: Instant::now() })
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), connect).await {
        Ok(r) => r.map_err(map_error),
        Err(_) => Err(DbError::Link(format!("Failed to connect to {host}:{port} in {timeout_ms}ms"))),
    }
}

/// Run one query and turn its first result into JSON.
async fn fetch(conn: &mut Conn, sql: &str, binds: &[Bind], keep: usize, dir: &Path) -> Result<Rows, DbError> {
    // The SQL runs through sp_executesql with the parameters' own names and types, so
    // indexes are used as if the values were typed in, and error line numbers match the editor.
    let mut call = String::from("EXEC sp_executesql @P1");
    let mut declared = vec![];
    for b in binds {
        if !valid_param_name(&b.name) {
            return Err(DbError::Other(format!("Parameter name \"{}\" is not valid", b.name)));
        }
        declared.push(format!("@{} {}", b.name, b.sql_type));
    }
    let declared = declared.join(", ");
    if !binds.is_empty() {
        call.push_str(", @P2");
        for (i, b) in binds.iter().enumerate() {
            call.push_str(&format!(", @{}=@P{}", b.name, i + 3));
        }
    }
    let mut query = Query::new(call);
    query.bind(sql);
    if !binds.is_empty() {
        query.bind(declared.as_str());
        for b in binds {
            query.bind(b.value.as_deref());
        }
    }

    let mut rows = Rows::keeping(keep);
    let mut stream = query.query(&mut conn.client).await.map_err(map_error)?;
    let mut first = None;
    while let Some(item) = stream.next().await {
        match item.map_err(map_error)? {
            QueryItem::Metadata(m) => {
                if first.is_none() {
                    first = Some(m.result_index());
                    rows.columns(m.columns());
                }
            }
            QueryItem::Row(r) if Some(r.result_index()) == first => {
                rows.push(&r);
                rows.make_room(dir).await.map_err(|e| DbError::Disk(e.to_string()))?;
            }
            QueryItem::Row(_) => {}
        }
    }
    rows.finish();
    Ok(rows)
}

/// A connection in use. If the query is abandoned (time limit, caller gone), SQL Server is told
/// to stop working on it, and the connection is reused only once that is confirmed.
struct Lease {
    db: Arc<Db>,
    store: Arc<Store>,
    link: Arc<Link>,
    conn: Option<Conn>,
    reuse: bool,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(mut conn) = self.conn.take() else { return };
        let (db, store, link, reuse) = (self.db.clone(), self.store.clone(), self.link.clone(), self.reuse);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            match tokio::time::timeout(CANCEL_WAIT, conn.client.cancel_query()).await {
                Ok(Ok(())) if reuse => db.give_back(&link, conn),
                Ok(_) => {}
                Err(_) => {
                    log!("Link to {} looks dead; it will reconnect on the next request", link.host);
                    db.drop_link(&store, &link);
                }
            }
        });
    }
}

impl Db {
    pub fn new(limits: Limits, catalog: Arc<Catalog>, dir: PathBuf) -> Arc<Db> {
        let db = Arc::new(Db {
            dir,
            gate: Gate::new(limits.max_concurrent_queries),
            limits,
            catalog,
            stores: Mutex::default(),
            connecting: AtomicUsize::new(0),
        });
        let weak = Arc::downgrade(&db);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let Some(db) = weak.upgrade() else { return };
                db.close_idle();
            }
        });
        db
    }

    fn store(&self, id: &str) -> Arc<Store> {
        lock(&self.stores)
            .entry(id.to_string())
            .or_insert_with(|| {
                Arc::new(Store {
                    gate: Gate::new(self.limits.max_queries_per_store),
                    link: Mutex::default(),
                    connecting: Default::default(),
                    health: Mutex::default(),
                })
            })
            .clone()
    }

    fn close_idle(&self) {
        let keep = self.limits.db_pool_min as usize;
        let limit = Duration::from_millis(self.limits.db_pool_idle_ms);
        for store in lock(&self.stores).values() {
            let link = lock(&store.link).clone();
            if let Some(link) = link {
                let mut idle = lock(&link.idle);
                // The oldest are first: connections are taken and returned at the end.
                while idle.len() > keep && idle[0].idle_since.elapsed() > limit {
                    idle.remove(0);
                }
            }
        }
    }

    fn give_back(&self, link: &Link, mut conn: Conn) {
        conn.idle_since = Instant::now();
        lock(&link.idle).push(conn);
    }

    /// Forget a broken link, unless another request has already replaced it.
    fn drop_link(&self, store: &Store, link: &Arc<Link>) {
        let mut current = lock(&store.link);
        if current.as_ref().is_some_and(|c| Arc::ptr_eq(c, link)) {
            *current = None;
        }
        lock(&link.idle).clear();
    }

    fn mark_up(&self, store: &Store, c: &Connection, link: &Link) {
        let mut h = lock(&store.health);
        if h.state == "down" {
            log!("Store back online: \"{}\"", c.name);
        }
        if h.state != "up" || h.host.as_ref() != Some(&link.host) {
            *h = Health { state: "up", host: Some(link.host.clone()), host_kind: Some(link.kind), since: now_ms(), ..Default::default() };
        }
    }

    /// While a store is down we answer at once with the last error instead of making every caller
    /// wait for a connect timeout. The pause doubles on each failure.
    fn mark_down(&self, store: &Store, c: &Connection, err: &DbError) {
        let mut h = lock(&store.health);
        h.fails += 1;
        let pause = (self.limits.store_retry_min_ms << (h.fails - 1).min(20)).min(self.limits.store_retry_max_ms);
        if h.state != "down" {
            h.since = now_ms();
        }
        h.state = "down";
        h.paused_until = now_ms() + pause;
        h.fingerprint = c.fingerprint();
        h.error = Some(err.clone());
        h.failed_at = Some(Instant::now());
    }

    fn check_paused(&self, store: &Store, c: &Connection, store_key: &str) -> Result<(), DbError> {
        let h = lock(&store.health);
        let left = h.paused_until.saturating_sub(now_ms());
        if h.state != "down" || left == 0 || h.fingerprint != c.fingerprint() {
            return Ok(());
        }
        let Some(DbError::Connect { message, attempts, .. }) = &h.error else { return Ok(()) };
        Err(DbError::Connect {
            message: format!("Store \"{store_key}\" is down: {message}"),
            attempts: attempts.clone(),
            retry_after_sec: Some(left.div_ceil(1000).max(1)),
        })
    }

    /// The last error of a store known to be down, for requests that ask many stores and must not
    /// wait for a dead one. When its pause is over it is tried again on the side, for the next request.
    pub fn known_down(self: &Arc<Self>, c: &Arc<Connection>) -> Option<DbError> {
        let store = self.store(&c.id);
        let (error, due) = {
            let h = lock(&store.health);
            if h.state != "down" || h.fingerprint != c.fingerprint() {
                return None;
            }
            (h.error.clone()?, h.paused_until <= now_ms())
        };
        if due && store.connecting.try_lock().is_ok() {
            let (db, c) = (self.clone(), c.clone());
            tokio::spawn(async move { db.link(&c, &c.id, None, false).await.map(|_| ()) });
        }
        Some(error)
    }

    /// Try VPN and static address together; the first that works is kept.
    async fn race(&self, c: &Arc<Connection>, store_key: &str) -> Result<(Link, Conn), DbError> {
        let hosts = c.hosts();
        if hosts.is_empty() {
            return Err(DbError::Connect { message: format!("Connection \"{}\" has no vpnIp/staticIp", c.name), attempts: vec![], retry_after_sec: None });
        }
        let mut tries: FuturesUnordered<_> = hosts
            .into_iter()
            .map(|(kind, host)| async move { (kind, open(c, &host, &self.limits, self.limits.db_connect_timeout_ms).await, host) })
            .collect();
        let mut attempts = vec![];
        while let Some((kind, result, host)) = tries.next().await {
            match result {
                Ok(conn) => {
                    log!("Connected to \"{}\" by {kind} {host}", c.name);
                    let link = Link { host, kind, fingerprint: c.fingerprint(), connection: c.clone(), idle: Mutex::default() };
                    return Ok((link, conn));
                }
                Err(e) => {
                    log!("SQL {kind} {host} failed for \"{}\": {}", c.name, e.message());
                    attempts.push(Attempt { kind, host, message: e.message() });
                }
            }
        }
        let tried: Vec<String> = attempts.iter().map(|a| format!("{}({}): {}", a.kind, a.host, a.message)).collect();
        Err(DbError::Connect {
            message: format!("Failed to connect SQL for store \"{store_key}\" via VPN and static IP. {}", tried.join(" | ")),
            attempts,
            retry_after_sec: None,
        })
    }

    /// The working link of a store, connecting if there is none. Callers that arrive together share one attempt.
    async fn link(self: &Arc<Self>, c: &Arc<Connection>, key: &str, fy: Option<&str>, force: bool) -> Result<Arc<Link>, DbError> {
        let store = self.store(&c.id);
        if let Some(l) = lock(&store.link).as_ref().filter(|l| l.fingerprint == c.fingerprint()) {
            return Ok(l.clone());
        }
        if !force {
            self.check_paused(&store, c, key)?;
        }
        // Runs on its own, so it is finished (and a dead store is remembered) even when the caller leaves.
        let (db, c, key, fy) = (self.clone(), c.clone(), key.to_string(), fy.map(str::to_string));
        tokio::spawn(async move { db.connect(store, c, &key, fy.as_deref()).await })
            .await
            .unwrap_or_else(|e| Err(DbError::Other(format!("Connecting failed: {e}"))))
    }

    async fn connect(self: Arc<Self>, store: Arc<Store>, c: Arc<Connection>, key: &str, fy: Option<&str>) -> Result<Arc<Link>, DbError> {
        let asked = Instant::now();
        let _one = store.connecting.lock().await;
        if let Some(l) = lock(&store.link).as_ref().filter(|l| l.fingerprint == c.fingerprint()) {
            return Ok(l.clone());
        }
        {
            let h = lock(&store.health);
            if let Some(e) = h.error.as_ref().filter(|_| h.failed_at.is_some_and(|t| t > asked)) {
                return Err(e.clone());
            }
        }
        self.connecting.fetch_add(1, Relaxed);
        let _count = CountDown(&self.connecting);
        let mut used = c.clone();
        let mut result = self.race(&c, key).await;
        if let Err(e) = &result {
            let reason = if e.is_auth() { Reason::Auth } else { Reason::Timeout };
            let _ = self.catalog.refresh(reason).await;
            // The same details would only fail again, and can lock the SQL login.
            if let Ok(Some(next)) = self.catalog.find(key, fy).await {
                if next.id == c.id && next.fingerprint() != c.fingerprint() {
                    log!("Retrying \"{key}\": Yonolight has new connection details");
                    result = self.race(&next, key).await;
                    used = next;
                }
            }
        }
        match result {
            Ok((link, conn)) => {
                let link = Arc::new(link);
                self.give_back(&link, conn);
                *lock(&store.link) = Some(link.clone());
                self.mark_up(&store, &used, &link);
                Ok(link)
            }
            Err(e) => {
                self.mark_down(&store, &used, &e);
                Err(e)
            }
        }
    }

    async fn lease(self: &Arc<Self>, c: &Arc<Connection>, key: &str, fy: Option<&str>, force: bool, reuse: bool) -> Result<Lease, DbError> {
        let store = self.store(&c.id);
        let mut again = true;
        loop {
            let link = self.link(c, key, fy, force).await?;
            loop {
                let Some(conn) = lock(&link.idle).pop() else { break };
                if conn.alive() {
                    return Ok(Lease { db: self.clone(), store, link, conn: Some(conn), reuse });
                }
            }
            match open(&link.connection, &link.host, &self.limits, self.limits.db_connect_timeout_ms).await {
                Ok(conn) => return Ok(Lease { db: self.clone(), store, link, conn: Some(conn), reuse }),
                Err(e) => {
                    self.drop_link(&store, &link);
                    if !again {
                        let attempts = vec![Attempt { kind: link.kind, host: link.host.clone(), message: e.message() }];
                        return Err(DbError::Connect { message: e.message(), attempts, retry_after_sec: None });
                    }
                    again = false;
                }
            }
        }
    }

    async fn query(self: &Arc<Self>, mut lease: Lease, sql: &str, binds: &[Bind], timeout_ms: u64, keep: usize) -> Result<Rows, DbError> {
        let conn = lease.conn.as_mut().expect("a lease has a connection until it is returned");
        match tokio::time::timeout(Duration::from_millis(timeout_ms), fetch(conn, sql, binds, keep, &self.dir)).await {
            Err(_) => Err(DbError::QueryTimeout(timeout_ms)), // dropping the lease stops the query
            Ok(result) => {
                // After an error in SQL that writes, a half-open transaction must not reach the next caller.
                let healthy = match &result {
                    Ok(_) => true,
                    Err(DbError::Sql { class, .. }) => *class < 20 && lease.reuse,
                    Err(_) => false,
                };
                if let Some(conn) = lease.conn.take().filter(|_| healthy) {
                    self.give_back(&lease.link, conn);
                }
                result
            }
        }
    }

    /// Run SQL on a store. Connecting happens before taking a shared slot, so an
    /// unreachable store cannot block queries to healthy stores.
    pub async fn run(self: &Arc<Self>, job: Job<'_>, trace: &Mutex<Trace>) -> Result<Rows, DbError> {
        let store = self.store(&job.connection.id);
        let queued = Instant::now();
        let _mine = store.gate.enter(self.limits.queue_timeout_ms).await?;
        let mut queue_ms = ms(queued);
        lock(trace).queue_ms = Some(queue_ms);
        let mut again = job.read_only;
        loop {
            let connect = Instant::now();
            let lease = self.lease(&job.connection, job.store_key, job.fiscal_year, false, job.read_only).await?;
            {
                let mut t = lock(trace);
                t.connect_ms = Some(t.connect_ms.unwrap_or(0) + ms(connect));
                t.host = Some(lease.link.host.clone());
                t.host_kind = Some(lease.link.kind.into());
            }
            let link = lease.link.clone();
            let slot = Instant::now();
            let shared = match self.gate.enter(self.limits.queue_timeout_ms).await {
                Ok(slot) => slot,
                Err(e) => {
                    self.unused(lease);
                    return Err(e);
                }
            };
            queue_ms += ms(slot);
            lock(trace).queue_ms = Some(queue_ms);
            let started = Instant::now();
            let result = self.query(lease, job.sql, job.binds, job.timeout_ms, job.keep).await;
            drop(shared);
            lock(trace).sql_ms = Some(ms(started));
            match result {
                Err(DbError::Link(why)) => {
                    // VPN or internet blinked: connect afresh. Only reads are safe to repeat.
                    self.drop_link(&store, &link);
                    if !again {
                        return Err(DbError::Link(why));
                    }
                    again = false;
                    lock(trace).retried = Some(true);
                    log!("Connection to \"{}\" dropped ({why}); retrying once", job.store_key);
                }
                other => return other,
            }
        }
    }

    fn unused(&self, mut lease: Lease) {
        if let Some(conn) = lease.conn.take() {
            self.give_back(&lease.link, conn);
        }
    }

    /// Whether anyone uses this store, or it is known to be down: then new details are worth trying at once.
    pub fn in_use(&self, id: &str) -> bool {
        let store = lock(&self.stores).get(id).cloned();
        store.is_some_and(|s| lock(&s.link).is_some() || lock(&s.health).state == "down")
    }

    /// Connect now, ignoring any pause, and time a trivial query. Used by "Test".
    pub async fn test(self: &Arc<Self>, c: &Arc<Connection>) -> Result<Value, DbError> {
        let started = Instant::now();
        let lease = self.lease(c, &c.id, None, true, true).await?;
        let connect_ms = ms(started);
        let (host, kind) = (lease.link.host.clone(), lease.link.kind);
        let sql = "SELECT DB_NAME() AS db, @@SERVERNAME AS server, CONVERT(varchar(19), GETDATE(), 120) AS clock, \
                   CONVERT(varchar(30), SERVERPROPERTY('ProductVersion')) AS version";
        let rows = self.query(lease, sql, &[], 10_000, 0).await?;
        let mut out: Value = serde_json::from_str(&rows.json).unwrap_or_else(|_| json!({}));
        out["host"] = json!(host);
        out["hostKind"] = json!(kind);
        out["connectMs"] = json!(connect_ms);
        out["totalMs"] = json!(ms(started));
        Ok(out)
    }

    pub fn close_all(&self) {
        for store in lock(&self.stores).values() {
            if let Some(link) = lock(&store.link).take() {
                lock(&link.idle).clear();
            }
        }
    }

    pub fn pool_stats(&self) -> Value {
        let open = lock(&self.stores).values().filter(|s| lock(&s.link).is_some()).count();
        json!({ "openPools": open, "preferredHosts": open, "connecting": self.connecting.load(Relaxed), "poolMax": self.limits.db_pool_max })
    }

    /// (running, waiting)
    pub fn load(&self) -> (usize, usize) {
        let queued: usize = lock(&self.stores).values().map(|s| s.gate.waiting()).sum();
        (self.gate.active(), self.gate.waiting() + queued)
    }

    pub fn query_stats(&self) -> Value {
        let (active, waiting) = self.load();
        json!({ "max": self.gate.max, "active": active, "waiting": waiting })
    }

    pub fn store_health(&self, id: &str) -> Value {
        let store = lock(&self.stores).get(id).cloned();
        let h = store.as_ref().map(|s| lock(&s.health).clone()).unwrap_or_default();
        let some = |n: u64| (n > 0).then_some(n);
        json!({
            "state": if h.state.is_empty() { "unknown" } else { h.state },
            "host": h.host, "hostKind": h.host_kind, "since": some(h.since), "fails": h.fails,
            "retryAt": some(h.paused_until), "auth": h.error.as_ref().is_some_and(|e| e.is_auth()), "error": h.error.map(|e| e.message()),
            "active": store.as_ref().map_or(0, |s| s.gate.active()),
            "waiting": store.as_ref().map_or(0, |s| s.gate.waiting()),
        })
    }

    pub fn down_stores(&self) -> Vec<Down> {
        lock(&self.stores)
            .iter()
            .filter_map(|(id, s)| {
                let h = lock(&s.health);
                let error = h.error.as_ref().filter(|_| h.state == "down")?;
                Some(Down { id: id.clone(), since: h.since, fails: h.fails, auth: error.is_auth(), error: error.message() })
            })
            .collect()
    }
}

pub struct Down {
    pub id: String,
    pub since: u64,
    pub fails: u64,
    pub auth: bool,
    pub error: String,
}

struct CountDown<'a>(&'a AtomicUsize);
impl Drop for CountDown<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_may_carry_a_port() {
        assert_eq!(host_port("1.2.3.4", 1433), ("1.2.3.4".into(), 1433));
        assert_eq!(host_port("1.2.3.4:1500", 1433), ("1.2.3.4".into(), 1500));
    }

    #[tokio::test]
    async fn gate_never_lets_too_many_in_and_times_out() {
        let gate = Arc::new(Gate::new(3));
        let (now, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let all = (0..50).map(|_| {
            let (gate, now, peak) = (gate.clone(), now.clone(), peak.clone());
            tokio::spawn(async move {
                let _slot = gate.enter(5000).await.unwrap();
                peak.fetch_max(now.fetch_add(1, Relaxed) + 1, Relaxed);
                tokio::time::sleep(Duration::from_millis(1)).await;
                now.fetch_sub(1, Relaxed);
            })
        });
        futures_util::future::join_all(all).await;
        assert_eq!(peak.load(Relaxed), 3);
        assert_eq!((gate.active(), gate.waiting()), (0, 0));

        let _held = futures_util::future::join_all((0..3).map(|_| gate.enter(1))).await;
        assert!(matches!(gate.enter(5).await, Err(DbError::QueueTimeout(5))));
        assert_eq!(gate.waiting(), 0);
    }
}
