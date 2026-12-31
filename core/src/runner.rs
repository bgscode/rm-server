//! Runs an API for a request: parameters → store → SQL → JSON, with caching and sharing of identical reads.
use crate::connections::{now_ms, Connection};
use crate::db::Job;
use crate::errors::{ApiError, Trace};
use crate::http::{Ctx, Server};
use crate::metrics::Record;
use crate::params::{self, js_string, Input, Param, Resolved};
use crate::registry::Api;
use crate::rows::Rows;
use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::task::AbortHandle;

const GZIP_MIN_BYTES: usize = 2048;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Payload {
    body: Bytes,
    gz: tokio::sync::OnceCell<Bytes>,
    rows: usize,
    trace: Trace,
}

impl Payload {
    fn new(rows: Rows, trace: Trace) -> Payload {
        let body = if rows.count > 0 {
            format!("{{\"message\":\"Data fetch successful\",\"data\":[{}]}}", rows.json)
        } else {
            "{\"message\":\"Data not found\",\"data\":[]}".into()
        };
        Payload { body: body.into(), gz: Default::default(), rows: rows.count, trace }
    }

    async fn gzipped(&self) -> &Bytes {
        self.gz
            .get_or_init(|| async {
                let body = self.body.clone();
                let work = tokio::task::spawn_blocking(move || {
                    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                    gz.write_all(&body).and_then(|_| gz.finish()).unwrap_or_default()
                });
                work.await.unwrap_or_default().into()
            })
            .await
    }
}

/// Least-recently-used answers, with a time limit and a memory limit.
#[derive(Default)]
pub struct Cache {
    max_bytes: usize,
    bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    map: HashMap<String, Cached>,
}

struct Cached {
    value: Arc<Payload>,
    size: usize,
    expires: u64,
    used: u64,
}

impl Cache {
    pub fn new(max_bytes: u64) -> Cache {
        Cache { max_bytes: max_bytes as usize, ..Default::default() }
    }

    fn get(&mut self, key: &str) -> Option<Arc<Payload>> {
        self.clock += 1;
        if let Some(row) = self.map.get_mut(key).filter(|r| r.expires > now_ms()) {
            row.used = self.clock;
            self.hits += 1;
            return Some(row.value.clone());
        }
        self.remove(key);
        self.misses += 1;
        None
    }

    fn set(&mut self, key: &str, value: Arc<Payload>, ttl_ms: u64) {
        self.remove(key);
        // Room for the compressed copy too
        let size = value.body.len() + value.body.len() / 3 + key.len() + 500;
        if size > self.max_bytes / 4 {
            return;
        }
        while self.bytes + size > self.max_bytes {
            let Some(oldest) = self.map.iter().min_by_key(|(_, r)| r.used).map(|(k, _)| k.clone()) else { break };
            self.remove(&oldest);
        }
        self.clock += 1;
        self.bytes += size;
        self.map.insert(key.into(), Cached { value, size, expires: now_ms() + ttl_ms, used: self.clock });
    }

    fn remove(&mut self, key: &str) {
        if let Some(row) = self.map.remove(key) {
            self.bytes -= row.size;
        }
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }

    pub fn stats(&self) -> Value {
        json!({ "entries": self.map.len(), "bytes": self.bytes, "maxBytes": self.max_bytes, "hits": self.hits, "misses": self.misses })
    }
}

type Outcome = Result<Arc<Payload>, ApiError>;

/// One trip to SQL Server that several identical requests wait for.
struct Flight {
    id: u64,
    waiters: usize,
    result: Shared<BoxFuture<'static, Outcome>>,
    task: AbortHandle,
}

#[derive(Default)]
pub struct Flights {
    next: u64,
    map: HashMap<String, Flight>,
}

/// A place in a flight. When the last one leaves early, the query is stopped.
struct Seat {
    srv: Arc<Server>,
    key: String,
    id: u64,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut flights = lock(&self.srv.flights);
        let Some(f) = flights.map.get_mut(&self.key).filter(|f| f.id == self.id) else { return };
        f.waiters -= 1;
        if f.waiters == 0 {
            f.task.abort();
            flights.map.remove(&self.key);
        }
    }
}

struct Work {
    api: Arc<Api>,
    resolved: Resolved,
    connection: Arc<Connection>,
    label: String,
}

async fn execute(srv: &Arc<Server>, api: &Api, r: &Resolved, c: Arc<Connection>, keep: usize, trace: &Mutex<Trace>) -> Result<Rows, crate::errors::DbError> {
    let job = Job {
        store_key: &r.store,
        fiscal_year: r.fiscal_year.as_deref(),
        connection: c,
        sql: &api.sql,
        binds: &r.binds,
        timeout_ms: api.timeout_ms.unwrap_or(srv.limits.db_request_timeout_ms),
        read_only: api.read_only,
        keep,
    };
    srv.db.run(job, trace).await
}

fn join(srv: &Arc<Server>, key: &str, ttl_ms: u64, work: impl FnOnce() -> Work) -> (Seat, Shared<BoxFuture<'static, Outcome>>) {
    let mut flights = lock(&srv.flights);
    if let Some(f) = flights.map.get_mut(key) {
        f.waiters += 1;
        return (Seat { srv: srv.clone(), key: key.into(), id: f.id }, f.result.clone());
    }
    flights.next += 1;
    let id = flights.next;
    let (w, me, k) = (work(), srv.clone(), key.to_string());
    let task = tokio::spawn(async move {
        let trace = Mutex::default();
        let done = execute(&me, &w.api, &w.resolved, w.connection, 0, &trace).await;
        let trace = lock(&trace).clone();
        let out: Outcome = match done {
            Ok(rows) => Ok(Arc::new(Payload::new(rows, trace))),
            Err(e) => Err(ApiError { trace, ..e.to_api(&w.label, &w.api.name) }),
        };
        if let Some(p) = out.as_ref().ok().filter(|_| ttl_ms > 0) {
            lock(&me.cache).set(&k, p.clone(), ttl_ms);
        }
        let mut flights = lock(&me.flights);
        if flights.map.get(&k).is_some_and(|f| f.id == id) {
            flights.map.remove(&k);
        }
        out
    });
    let abort = task.abort_handle();
    let result = async move {
        task.await.unwrap_or_else(|e| Err(ApiError::new(500, "INTERNAL_ERROR", "Unexpected server error").detail(e.to_string())))
    }
    .boxed()
    .shared();
    flights.map.insert(key.into(), Flight { id, waiters: 1, result: result.clone(), task: abort });
    (Seat { srv: srv.clone(), key: key.into(), id }, result)
}

/// Values as the log keeps them: never longer than 200 characters each.
fn clip(values: &Map<String, Value>) -> Map<String, Value> {
    let short = |v: &Value| js_string(v).unwrap_or_default().chars().take(200).collect::<String>();
    values.iter().map(|(k, v)| (k.clone(), json!(short(v)))).collect()
}

/// Notes a request that ended because the caller hung up; such a request never reaches its own logging.
struct Call<'a> {
    srv: &'a Arc<Server>,
    ctx: &'a Ctx,
    api: &'a str,
    store: String,
    values: Map<String, Value>,
    trace: Trace,
    done: bool,
}

impl Call<'_> {
    fn record(&mut self, r: Record) {
        self.done = true;
        let trace = Trace { fy: self.trace.fy.clone(), ..r.trace };
        let store = (!self.store.is_empty()).then(|| self.store.clone());
        self.srv.metrics.record(Record { api: Some(self.api.into()), store, params: Some(clip(&self.values)), trace, ..r });
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        if !self.done {
            let base = self.ctx.record(499);
            self.record(Record {
                code: Some("CLIENT_CLOSED".into()),
                message: Some("The caller disconnected before the answer was ready".into()),
                ..base
            });
        }
    }
}

pub async fn run(srv: &Arc<Server>, ctx: &Ctx, api: Arc<Api>, input: Input) -> Response {
    let mut call = Call { srv, ctx, api: &api.name, store: String::new(), values: Map::new(), trace: Trace::default(), done: false };
    match answer(srv, ctx, &api, &input, &mut call).await {
        Ok(response) => response,
        Err(e) => {
            let base = ctx.record(e.status);
            call.record(Record { trace: e.trace.clone(), ..ctx.error_record(base, &e) });
            ctx.error_response(&e, Some(&api.name), Some(&call.store))
        }
    }
}

async fn answer(srv: &Arc<Server>, ctx: &Ctx, api: &Arc<Api>, input: &Input, call: &mut Call<'_>) -> Result<Response, ApiError> {
    let mut resolved = Resolved::default();
    let ok = params::resolve(&api.params, input, &mut resolved);
    call.store = resolved.store.clone();
    call.values = resolved.values.clone();
    call.trace.fy = resolved.fiscal_year.clone();
    ok?;

    let found = srv.catalog.resolve(&resolved.store, resolved.fiscal_year.as_deref()).await;
    let connection = found.map_err(|e| e.to_api(&call.store, &api.name))?;
    call.store = Some(connection.label()).filter(|l| !l.is_empty()).unwrap_or(resolved.store.clone());

    let ttl_ms = if api.read_only { api.cache_seconds * 1000 } else { 0 };
    // Only reads may share an answer; a write always runs once per request.
    let key = if api.read_only {
        json!([api.id, api.updated_at, api.sql, connection.id, resolved.values]).to_string()
    } else {
        ctx.id.clone()
    };
    let cached = if ttl_ms > 0 { lock(&srv.cache).get(&key) } else { None };
    let hit = cached.is_some();
    let payload = match cached {
        Some(p) => p,
        None => {
            let label = call.store.clone();
            let (_seat, result) = join(srv, &key, ttl_ms, || Work { api: api.clone(), resolved, connection, label });
            result.await?
        }
    };

    let status = if payload.rows > 0 { 200 } else { 404 };
    let gzip = payload.body.len() >= GZIP_MIN_BYTES && ctx.header("accept-encoding").contains("gzip");
    let body = if gzip { payload.gzipped().await.clone() } else { payload.body.clone() };
    let mut res = Response::new(Body::from(body));
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or_default();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if gzip {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if ttl_ms > 0 {
        h.insert("x-cache", HeaderValue::from_static(if hit { "HIT" } else { "MISS" }));
    }
    let base = ctx.record(status);
    if let Ok(v) = HeaderValue::from_str(&format!("{}ms", base.ms)) {
        h.insert("x-response-time", v);
    }
    call.record(Record {
        code: (payload.rows == 0).then(|| "NO_DATA".into()),
        rows: Some(payload.rows as u64),
        bytes: Some(payload.body.len() as u64),
        cache: hit.then_some(true),
        trace: if hit { Trace::default() } else { payload.trace.clone() },
        ..base
    });
    Ok(res)
}

/// Run unsaved SQL from the admin screen. Never cached, never counted in statistics.
/// Returns the JSON text of the answer.
pub async fn test(srv: &Arc<Server>, api: Api, params: &Value, values: &Value, keep: usize) -> String {
    let started = Instant::now();
    let trace = Mutex::default();
    let mut resolved = Resolved::default();
    let params: Vec<Param> = params.as_array().map_or(vec![], |p| p.iter().map(Param::from_json).collect());
    let mut input = Input::default();
    for (k, v) in values.as_object().into_iter().flatten() {
        input.query.extend(js_string(v).map(|v| (k.clone(), v)));
    }
    let result = async {
        params::resolve(&params, &input, &mut resolved)?;
        let c = srv.catalog.resolve(&resolved.store, resolved.fiscal_year.as_deref()).await;
        let c = c.map_err(|e| e.to_api(&resolved.store, &api.name))?;
        execute(srv, &api, &resolved, c, keep, &trace).await.map_err(|e| e.to_api(&resolved.store, &api.name))
    }
    .await;
    let ms = started.elapsed().as_millis() as u64;
    let trace = lock(&trace).clone();
    match result {
        Ok(rows) => {
            let head = json!({ "ok": true, "ms": ms, "trace": trace, "values": resolved.values, "rows": rows.count, "bytes": rows.json.len() + 2 });
            let head = head.to_string();
            // The rows are JSON text already: put them in just before the closing bracket.
            format!("{},\"data\":[{}]}}", &head[..head.len() - 1], rows.head())
        }
        Err(e) => {
            let mut error = e.body();
            error.insert("api".into(), json!(api.name));
            if !resolved.store.is_empty() {
                error.insert("store".into(), json!(resolved.store));
            }
            json!({ "ok": false, "ms": ms, "trace": trace, "status": e.status, "error": error }).to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(size: usize) -> Arc<Payload> {
        Arc::new(Payload { body: vec![b'x'; size].into(), gz: Default::default(), rows: 1, trace: Trace::default() })
    }

    #[test]
    fn cache_expires_and_stays_within_its_memory() {
        let mut c = Cache::new(10_000);
        for k in ["a", "b", "c", "d", "e", "f"] {
            c.set(k, payload(1000), 1000);
        }
        assert!(c.bytes <= 10_000);
        assert!(c.get("a").is_none() && c.get("f").is_some());
        c.set("old", payload(1), 0);
        assert!(c.get("old").is_none());
        c.set("huge", payload(5000), 1000);
        assert!(c.get("huge").is_none());
    }
}
