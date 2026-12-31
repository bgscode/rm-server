//! Runs an API for a request: parameters → store → SQL → JSON, with caching and sharing of identical reads.
use crate::connections::{current_stores, now_ms, Connection, List, Reason};
use crate::db::Job;
use crate::errors::{ApiError, Trace};
use crate::http::{Ctx, Server};
use crate::metrics::Record;
use crate::params::{self, js_string, Input, Param, Resolved};
use crate::registry::{on_all_stores, Api};
use crate::rows::Rows;
use crate::spool::{self, Piece};
use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use futures_util::future::{BoxFuture, FutureExt, Shared};
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::task::AbortHandle;

const GZIP_MIN_BYTES: usize = 2048;
/// Failed stores written to the log for one request
const LOGGED_FAILURES: usize = 30;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Payload {
    /// What comes before the rows, the rows, and what comes after them
    pieces: Vec<Piece>,
    /// The compressed form of a small answer, made once
    gz: tokio::sync::OnceCell<Bytes>,
    rows: usize,
    trace: Trace,
}

impl Payload {
    fn new(rows: Rows, trace: Trace) -> Payload {
        let message = if rows.count > 0 { "Data fetch successful" } else { "Data not found" };
        let count = rows.count;
        let mut pieces = vec![Piece::text(format!("{{\"message\":\"{message}\",\"data\":["))];
        pieces.extend(rows.into_pieces());
        pieces.push(Piece::text("]}"));
        Payload { pieces, gz: Default::default(), rows: count, trace }
    }

    /// The rows, without the list around them
    fn list(&self) -> &[Piece] {
        &self.pieces[1..self.pieces.len() - 1]
    }

    fn size(&self) -> usize {
        spool::size(&self.pieces) as usize
    }

    /// A small answer goes out at once, a large one in chunks.
    async fn body(&self, gzip: bool) -> Body {
        match spool::whole(&self.pieces) {
            Some(all) if gzip => {
                let pack = || async { tokio::task::spawn_blocking(move || spool::gzip(&all)).await.unwrap_or_default() };
                Body::from(self.gz.get_or_init(pack).await.clone())
            }
            Some(all) => Body::from(all),
            None => Body::from_stream(spool::chunks(self.pieces.clone(), gzip)),
        }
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
        let size = value.size() + value.size() / 3 + key.len() + 500;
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

/// The answer for one store: kept, shared with an identical request, or fetched now. True when it was kept.
async fn one_store(srv: &Arc<Server>, ctx: &Ctx, w: Work) -> Result<(Arc<Payload>, bool), ApiError> {
    let ttl_ms = if w.api.read_only { w.api.cache_seconds * 1000 } else { 0 };
    // Only reads may share an answer; a write always runs once per request.
    let key = if w.api.read_only {
        json!([w.api.id, w.api.updated_at, w.api.sql, w.connection.id, w.resolved.values]).to_string()
    } else {
        ctx.id.clone()
    };
    if ttl_ms > 0 {
        if let Some(p) = lock(&srv.cache).get(&key) {
            return Ok((p, true));
        }
    }
    let (_seat, result) = join(srv, &key, ttl_ms, || w);
    Ok((result.await?, false))
}

/// A store an API runs on, or why it cannot.
type Target = (String, Result<Arc<Connection>, ApiError>);

/// For an API on all stores: the current ones, or those of the year the caller asked for.
fn from_all(list: &List, r: &Resolved) -> Vec<Target> {
    let year = r.fiscal_year.as_deref();
    let stores = if year.is_some_and(|f| !f.trim().is_empty()) { list.to_vec() } else { current_stores(list) };
    stores.into_iter().filter(|c| c.wanted(&r.store, year)).map(|c| (c.label(), Ok(c))).collect()
}

/// The connections of an API with its own list, narrowed to what the caller named.
async fn targets(srv: &Arc<Server>, api: &Api, r: &Resolved) -> Result<Vec<Target>, ApiError> {
    if !api.read_only {
        return Err(ApiError::new(500, "API_INVALID", format!("API \"{}\" runs on several stores, so it can only read data", api.name))
            .hint("Use a plain SELECT, or switch the API to one store."));
    }
    let narrowed = !r.store.is_empty() || r.fiscal_year.is_some();
    let mut out: Vec<Target> = vec![];
    if on_all_stores(&api.stores) {
        out = from_all(&srv.catalog.all().await.map_err(|e| e.to_api("", &api.name))?, r);
        if out.is_empty() {
            // Perhaps a store that opened today
            let again = srv.catalog.refresh(Reason::MissingStore).await.map_err(|e| e.to_api("", &api.name))?;
            out = from_all(&again.list, r);
        }
    }
    for id in api.stores.iter().filter(|_| !on_all_stores(&api.stores)) {
        match srv.catalog.resolve(id, None).await {
            Ok(c) if c.wanted(&r.store, r.fiscal_year.as_deref()) => out.push((c.label(), Ok(c))),
            Ok(_) => {}
            Err(_) if narrowed => {}
            Err(e) => out.push((id.clone(), Err(e.to_api(id, &api.name)))),
        }
    }
    if out.is_empty() {
        let year = r.fiscal_year.as_ref().map_or(String::new(), |f| format!(" (fiscal year \"{f}\")"));
        return Err(ApiError::new(400, "STORE_NOT_FOUND", format!("\"{}\"{year} is not one of the stores this API runs on", r.store))
            .hint("Leave store out to get all of them, or add the store to this API in RM Server."));
    }
    Ok(out)
}

/// Run something on every target, a limited number at a time so other callers still get their turn. Keeps the order.
async fn on_each<T, F: std::future::Future<Output = T>>(srv: &Server, work: Vec<F>) -> Vec<T> {
    let at_once = (srv.limits.max_concurrent_queries as usize / 2).max(1);
    let numbered = work.into_iter().enumerate().map(|(i, f)| async move { (i, f.await) });
    let mut done: Vec<(usize, T)> = stream::iter(numbered.collect::<Vec<_>>()).buffer_unordered(at_once).collect().await;
    done.sort_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, t)| t).collect()
}

fn for_store(r: &Resolved, c: &Connection) -> Resolved {
    Resolved { store: c.id.clone(), fiscal_year: None, ..r.clone() }
}

/// The start of one store's part of the answer. Its rows and `PART_END` follow.
fn part(label: &str, c: Option<&Connection>, result: Result<usize, &ApiError>) -> String {
    let mut head = json!({ "store": label, "connection": c.map(|c| &c.name), "fiscalYear": c.map(|c| c.year()), "ok": result.is_ok() });
    match result {
        Ok(rows) => head["rows"] = json!(rows),
        Err(e) => {
            let mut error = e.body();
            error.retain(|k, _| k != "success" && k != "error");
            head["rows"] = json!(0);
            head["error"] = Value::Object(error);
        }
    }
    let head = head.to_string();
    format!("{},\"data\":[", &head[..head.len() - 1])
}
const PART_END: &str = "]}";

fn all_failed(failed: &[(&str, &ApiError)]) -> ApiError {
    let (store, first) = failed[0];
    if failed.len() == 1 {
        return first.clone();
    }
    let same = failed.iter().all(|(_, e)| e.code == first.code);
    let detail: Vec<String> = failed.iter().take(10).map(|(s, e)| format!("{s}: {}", e.message)).collect();
    ApiError {
        status: if same { first.status } else { 503 },
        code: if same { first.code } else { "STORES_FAILED" },
        message: format!("All {} stores failed. {store}: {}", failed.len(), first.message),
        detail: Some(detail.join("\n")),
        ..first.clone()
    }
}

/// Run on every store of the API. A store that fails is reported in its own part; the others still answer.
async fn many_stores(srv: &Arc<Server>, ctx: &Ctx, api: &Arc<Api>, resolved: &Resolved, call: &mut Call<'_>) -> Result<(Arc<Payload>, bool, Value), ApiError> {
    let targets = targets(srv, api, resolved).await?;
    call.store = if targets.len() == 1 { targets[0].0.clone() } else { format!("{} stores", targets.len()) };
    let alone = targets.len() == 1;
    let work = targets.iter().map(|(label, target)| async move {
        let c = target.clone()?;
        if let Some(e) = srv.db.known_down(&c).filter(|_| !alone) {
            return Err(e.to_api(label, &api.name));
        }
        one_store(srv, ctx, Work { api: api.clone(), resolved: for_store(resolved, &c), connection: c, label: label.clone() }).await
    });
    let results = on_each(srv, work.collect()).await;

    let all = || targets.iter().zip(&results);
    let failed: Vec<(&str, &ApiError)> = all().filter_map(|((label, _), r)| Some((label.as_str(), r.as_ref().err()?))).collect();
    if failed.len() == targets.len() {
        return Err(all_failed(&failed));
    }
    let (total, good) = (targets.len(), targets.len() - failed.len());
    let rows: usize = results.iter().flatten().map(|(p, _)| p.rows).sum();
    let hit = results.iter().all(|r| r.as_ref().is_ok_and(|(_, hit)| *hit));
    let message = match (rows, failed.len()) {
        (0, 0) => "Data not found".to_string(),
        (_, 0) => "Data fetch successful".to_string(),
        _ => format!("Answered by {good} of {total} stores"),
    };
    let summary = json!({ "stores": total, "ok": good, "failed": failed.len(), "rows": rows });
    let mut pieces = vec![];
    let mut text = format!("{{\"message\":\"{message}\",\"summary\":{summary},\"data\":[");
    for (i, ((label, c), r)) in all().enumerate() {
        text.push_str(if i > 0 { "," } else { "" });
        text.push_str(&part(label, c.as_deref().ok(), r.as_ref().map(|(p, _)| p.rows)));
        if let Ok((p, _)) = r {
            pieces.push(Piece::text(std::mem::take(&mut text)));
            pieces.extend_from_slice(p.list());
        }
        text.push_str(PART_END);
    }
    text.push_str("]}");
    pieces.push(Piece::text(text));
    let note = json!({
        "total": total,
        "failed": failed.len(),
        "errors": failed.iter().take(LOGGED_FAILURES).map(|(s, e)| json!({ "store": s, "code": e.code, "message": e.message })).collect::<Vec<_>>(),
    });
    Ok((Arc::new(Payload { pieces, gz: Default::default(), rows, trace: Trace::default() }), hit, note))
}

async fn answer(srv: &Arc<Server>, ctx: &Ctx, api: &Arc<Api>, input: &Input, call: &mut Call<'_>) -> Result<Response, ApiError> {
    let mut resolved = Resolved::default();
    let many = !api.stores.is_empty();
    let ok = if many { params::resolve_many(&api.params, input, &mut resolved) } else { params::resolve(&api.params, input, &mut resolved) };
    call.store = resolved.store.clone();
    call.values = resolved.values.clone();
    call.trace.fy = resolved.fiscal_year.clone();
    ok?;

    let (payload, hit, stores) = if many {
        let (payload, hit, note) = many_stores(srv, ctx, api, &resolved, call).await?;
        (payload, hit, Some(note))
    } else {
        let found = srv.catalog.resolve(&resolved.store, resolved.fiscal_year.as_deref()).await;
        let connection = found.map_err(|e| e.to_api(&call.store, &api.name))?;
        call.store = Some(connection.label()).filter(|l| !l.is_empty()).unwrap_or(resolved.store.clone());
        let (payload, hit) = one_store(srv, ctx, Work { api: api.clone(), resolved, connection, label: call.store.clone() }).await?;
        (payload, hit, None)
    };

    // "No data" must mean every store was asked and had none.
    let some_failed = stores.as_ref().is_some_and(|s| s["failed"] != 0);
    let empty = payload.rows == 0 && !some_failed;
    let status = if empty { 404 } else { 200 };
    let size = payload.size();
    let gzip = size >= GZIP_MIN_BYTES && ctx.header("accept-encoding").contains("gzip");
    let mut res = Response::new(payload.body(gzip).await);
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or_default();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json; charset=utf-8"));
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if !gzip {
        // Lets the caller notice an answer that was cut off on the way.
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    }
    if gzip {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    if api.read_only && api.cache_seconds > 0 {
        h.insert("x-cache", HeaderValue::from_static(if hit { "HIT" } else { "MISS" }));
    }
    let base = ctx.record(status);
    if let Ok(v) = HeaderValue::from_str(&format!("{}ms", base.ms)) {
        h.insert("x-response-time", v);
    }
    call.record(Record {
        code: empty.then(|| "NO_DATA".into()),
        rows: Some(payload.rows as u64),
        bytes: Some(size as u64),
        cache: hit.then_some(true),
        stores,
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
    if !api.stores.is_empty() {
        let done = test_many(srv, &api, &params, &input, keep, started).await;
        return done.unwrap_or_else(|e| {
            let ms = started.elapsed().as_millis() as u64;
            json!({ "ok": false, "ms": ms, "status": e.status, "error": e.body() }).to_string()
        });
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
            let head = json!({ "ok": true, "ms": ms, "trace": trace, "values": resolved.values, "rows": rows.count, "bytes": rows.bytes + 2 });
            let head = head.to_string();
            // The rows are JSON text already: put them in just before the closing bracket.
            format!("{},\"data\":[{}]}}", &head[..head.len() - 1], rows.json)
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

/// The same for an API that runs on several stores. `keep` is for each of them.
async fn test_many(srv: &Arc<Server>, api: &Api, params: &[Param], input: &Input, keep: usize, started: Instant) -> Result<String, ApiError> {
    let mut resolved = Resolved::default();
    params::resolve_many(params, input, &mut resolved)?;
    let targets = targets(srv, api, &resolved).await?;
    let alone = targets.len() == 1;
    let work = targets.iter().map(|(label, target)| {
        let resolved = &resolved;
        async move {
            let c = target.clone()?;
            if let Some(e) = srv.db.known_down(&c).filter(|_| !alone) {
                return Err(e.to_api(label, &api.name));
            }
            let done = execute(srv, api, &for_store(resolved, &c), c, keep, &Mutex::default()).await;
            done.map_err(|e| e.to_api(label, &api.name))
        }
    });
    let results: Vec<Result<Rows, ApiError>> = on_each(srv, work.collect()).await;
    let good = || results.iter().flatten();
    let head = json!({
        "ok": true, "several": true, "ms": started.elapsed().as_millis() as u64, "values": resolved.values,
        "rows": good().map(|r| r.count).sum::<usize>(), "bytes": good().map(|r| r.bytes + 2).sum::<usize>(),
    });
    let parts: Vec<String> = targets
        .iter()
        .zip(&results)
        .map(|((label, c), r)| {
            let rows = r.as_ref().map_or("", |r| &r.json);
            format!("{}{rows}{PART_END}", part(label, c.as_deref().ok(), r.as_ref().map(|r| r.count)))
        })
        .collect();
    let head = head.to_string();
    Ok(format!("{},\"data\":[{}]}}", &head[..head.len() - 1], parts.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(size: usize) -> Arc<Payload> {
        Arc::new(Payload { pieces: vec![Piece::text(vec![b'x'; size])], gz: Default::default(), rows: 1, trace: Trace::default() })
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

    #[test]
    fn a_failed_store_is_reported_beside_the_others() {
        let whole = |head: String, rows: &str| serde_json::from_str::<Value>(&format!("{head}{rows}{PART_END}")).unwrap();
        let good = whole(part("A01", None, Ok(1)), "{\"A\":1}");
        assert_eq!((&good["ok"], &good["rows"], &good["data"][0]["A"]), (&json!(true), &json!(1), &json!(1)));
        let down = ApiError::new(503, "STORE_UNREACHABLE", "Could not reach it");
        let bad = whole(part("B02", None, Err(&down)), "");
        assert_eq!((&bad["ok"], &bad["error"]["code"], &bad["data"]), (&json!(false), &json!("STORE_UNREACHABLE"), &json!([])));
        let other = ApiError::new(500, "SQL_ERROR", "Bad column");
        assert_eq!(all_failed(&[("B02", &down), ("C", &down)]).code, "STORE_UNREACHABLE");
        assert_eq!(all_failed(&[("B02", &down), ("C", &other)]).code, "STORES_FAILED");
    }
}
