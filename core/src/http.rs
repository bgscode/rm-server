//! The web server: request ids, API keys, routing, and errors as readable JSON.
use crate::auth::Auth;
use crate::connections::{now_ms, Catalog, Reason};
use crate::db::Db;
use crate::errors::ApiError;
use crate::metrics::{Metrics, Record};
use crate::options::{AppKey, Options};
use crate::params::Input;
use crate::registry::{Registry, DEFAULT_METHODS, METHODS};
use crate::runner::{self, Cache, Flights};
use crate::settings::{Limits, Settings};
use crate::{admin, backup, log, watch};
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::response::Response;
use futures_util::FutureExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Time for running requests to finish when the server stops.
const DRAIN: Duration = Duration::from_secs(5);
/// How often to ask Yonolight for new stores, when an API runs on all of them
const NEW_STORES_EVERY: Duration = Duration::from_secs(30 * 60);
const MB: usize = 1024 * 1024;

pub struct Server {
    pub settings: Settings,
    pub limits: Limits,
    pub registry: Registry,
    pub metrics: Metrics,
    pub catalog: Arc<Catalog>,
    pub db: Arc<Db>,
    pub auth: Auth,
    pub cache: Mutex<Cache>,
    pub flights: Mutex<Flights>,
    pub started: Instant,
    pub options: Options,
    pub backup: Mutex<backup::State>,
    /// Channel → how the last alert went
    pub sent: Mutex<HashMap<String, Value>>,
    /// When the chosen stores were last checked
    pub checked_at: AtomicU64,
    /// Rung when new settings need a restart
    pub restart: Arc<tokio::sync::Notify>,
}

/// One HTTP request.
pub struct Ctx {
    pub id: String,
    pub started: Instant,
    pub t: u64,
    pub ip: String,
    pub method: Method,
    /// As sent, not decoded
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    /// Name of the app key, once it is known
    pub key: OnceLock<String>,
}

impl Ctx {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").trim()
    }

    /// The key from X-API-Key, or from "Authorization: Bearer …".
    pub fn api_key(&self) -> &str {
        let key = self.header("x-api-key");
        if !key.is_empty() {
            return key;
        }
        match self.header("authorization").split_once(char::is_whitespace) {
            Some((kind, key)) if kind.eq_ignore_ascii_case("bearer") || kind.eq_ignore_ascii_case("apikey") => key.trim(),
            _ => "",
        }
    }

    pub fn secure(&self) -> bool {
        self.header("x-forwarded-proto").split(',').next().is_some_and(|p| p.trim() == "https")
    }

    pub fn record(&self, status: u16) -> Record {
        Record {
            id: self.id.clone(),
            t: self.t,
            ms: self.started.elapsed().as_millis() as u64,
            method: self.method.to_string(),
            path: self.path.chars().take(200).collect(),
            ip: self.ip.clone(),
            key: self.key.get().cloned(),
            status,
            ..Default::default()
        }
    }

    pub fn error_record(&self, base: Record, e: &ApiError) -> Record {
        if e.status >= 500 {
            log!("[{}] {} {}: {}", self.id, self.path, e.code, e.detail.as_ref().unwrap_or(&e.message));
        }
        Record {
            code: Some(e.code.into()),
            message: Some(e.message.clone()),
            detail: e.detail.clone(),
            hint: e.hint.clone(),
            sql: e.sql.clone(),
            ..base
        }
    }

    pub fn error_response(&self, e: &ApiError, api: Option<&str>, store: Option<&str>) -> Response {
        let mut body = e.body();
        for (k, v) in [("api", api), ("store", store)] {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                body.insert(k.into(), json!(v));
            }
        }
        body.insert("durationMs".into(), json!(self.started.elapsed().as_millis() as u64));
        body.insert("requestId".into(), json!(self.id));
        let mut res = json_response(e.status, &Value::Object(body));
        if let Some(sec) = e.retry_after_sec {
            res.headers_mut().insert(header::RETRY_AFTER, sec.into());
        }
        res
    }
}

pub fn text_response(status: u16, kind: &'static str, body: impl Into<Body>) -> Response {
    let mut res = Response::new(body.into());
    *res.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    res
}

pub fn json_response(status: u16, body: &Value) -> Response {
    text_response(status, "application/json; charset=utf-8", body.to_string())
}

/// The JSON body; empty when none was sent as JSON.
pub async fn read_json(ctx: &Ctx, body: Body, limit: usize) -> Result<Value, ApiError> {
    let kind = ctx.header("content-type").split(';').next().unwrap_or("").trim().to_lowercase();
    if kind != "application/json" {
        return Ok(Value::Null);
    }
    let too_large = || ApiError::new(413, "BODY_TOO_LARGE", "The request body is too large");
    if ctx.header("content-length").parse::<usize>().is_ok_and(|n| n > limit) {
        return Err(too_large());
    }
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| too_large())?;
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let bad = |why: String| ApiError::new(400, "BODY_INVALID", "The request body is not valid JSON").detail(why);
    match serde_json::from_slice(&bytes) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => Ok(v),
        Ok(_) => Err(bad("Send an object like {\"store\": \"A01\"}".into())),
        Err(e) => Err(bad(e.to_string())),
    }
}

impl Server {
    pub fn new(settings: Settings, seed: &str) -> Arc<Server> {
        let limits = settings.limits();
        let dir = settings.data_dir.clone();
        let catalog = Arc::new(Catalog::new(&settings));
        let options = Options::open(dir.join("options.json"));
        let auth = Auth::new(settings.get("RM_API_KEY"), options.get().admin_password.clone());
        auth.set_users(options.get().users.clone());
        Arc::new(Server {
            registry: Registry::open(dir.join("apis.json"), seed),
            metrics: Metrics::open(dir.join("logs"), limits.log_memory, limits.log_retention_days),
            db: Db::new(limits.clone(), catalog.clone(), dir.clone()),
            catalog,
            auth,
            cache: Mutex::new(Cache::new(limits.cache_max_bytes)),
            flights: Mutex::default(),
            started: Instant::now(),
            options,
            backup: Mutex::default(),
            sent: Mutex::default(),
            checked_at: AtomicU64::new(0),
            restart: Default::default(),
            limits,
            settings,
        })
    }

    fn client_ip(&self, headers: &HeaderMap, peer: SocketAddr) -> String {
        if self.settings.get("TRUST_PROXY") == "1" {
            let sent = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).unwrap_or("");
            let first = sent.split(',').next().unwrap_or("").trim();
            if !first.is_empty() {
                return first.into();
            }
        }
        peer.ip().to_canonical().to_string()
    }

    pub fn health(&self) -> Value {
        json!({
            "ok": true,
            "version": VERSION,
            "uptimeSec": self.started.elapsed().as_secs(),
            "pid": std::process::id(),
            "workersHint": 1,
            "apis": self.registry.live_names().len(),
            "storesDown": self.db.down_stores().len(),
            "idleSec": self.metrics.idle_sec(),
            "load": { "queries": self.db.query_stats(), "pools": self.db.pool_stats() },
        })
    }

    /// The app key that was sent, or None for the main key.
    fn check_key(&self, ctx: &Ctx) -> Result<Option<AppKey>, ApiError> {
        if !self.auth.configured() {
            return Err(ApiError::new(503, "AUTH_NOT_CONFIGURED", "API key auth is not configured")
                .hint("Set RM_API_KEY in the .env file and restart RM Server."));
        }
        match ctx.api_key() {
            "" => Err(ApiError::new(401, "API_KEY_MISSING", "Missing X-API-Key header")
                .hint("Send the API key in the X-API-Key header.")),
            key if self.auth.key_matches(key) => Ok(None),
            key => match self.options.find_key(key) {
                Some(k) => {
                    let _ = ctx.key.set(k.name.clone());
                    if k.enabled {
                        return Ok(Some(k));
                    }
                    Err(ApiError::new(403, "API_KEY_OFF", format!("The key \"{}\" is switched off", k.name))
                        .hint("Switch it on in RM Server → Keys, or use another key."))
                }
                None => Err(ApiError::new(401, "API_KEY_INVALID", "Invalid API key")
                    .hint("This key is not known on this server. Keys are on the Keys page of RM Server.")),
            },
        }
    }

    fn fail(&self, ctx: &Ctx, e: ApiError, api: Option<&str>) -> Response {
        let base = Record { api: api.map(Into::into), ..ctx.record(e.status) };
        self.metrics.record(ctx.error_record(base, &e));
        ctx.error_response(&e, api, None)
    }

    async fn api_request(self: &Arc<Self>, ctx: &Ctx, body: Body) -> Response {
        let key = match self.check_key(ctx) {
            Ok(key) => key,
            Err(e) if e.status < 500 && !self.auth.should_note(&ctx.ip) => return ctx.error_response(&e, None, None),
            Err(e) => return self.fail(ctx, e, None),
        };
        let body = match read_json(ctx, body, MB).await {
            Ok(b) => b,
            Err(e) => return self.fail(ctx, e, None),
        };

        let path = ctx.path.trim_matches('/');
        let name = path.strip_prefix("api/").unwrap_or(path).trim_matches('/');
        let method = ctx.method.as_str();
        let api = self.registry.find(name).filter(|a| {
            METHODS.contains(&method) && (!a.methods.is_empty() || DEFAULT_METHODS.contains(&method))
        });
        let Some(api) = api else {
            let e = ApiError::new(404, "API_NOT_FOUND", format!("Not found: {method} {}", ctx.path))
                .hint("Check the API name. All live names are on the APIs page of RM Server.");
            return self.fail(ctx, e, None);
        };
        if !key.as_ref().map_or(api.main_key, |k| k.apis.contains(&api.id)) {
            let who = key.map_or("The main key".into(), |k| format!("The key \"{}\"", k.name));
            let e = ApiError::new(403, "API_NOT_ALLOWED", format!("{who} may not call API \"{}\"", api.name))
                .hint("Give a key access to this API in RM Server → Keys, and send that key.");
            return self.fail(ctx, e, Some(&api.name));
        }
        if !api.enabled {
            let e = ApiError::new(404, "API_DISABLED", format!("API \"{}\" is switched off", api.name))
                .hint("Switch it on in RM Server → APIs.");
            return self.fail(ctx, e, Some(&api.name));
        }
        if !api.methods.is_empty() && !api.methods.iter().any(|m| m == method) {
            let e = ApiError::new(405, "METHOD_NOT_ALLOWED", format!("API \"{}\" does not accept {method} requests", api.name))
                .hint(format!("Send it as {}.", api.methods.join(" or ")));
            let mut res = self.fail(ctx, e, Some(&api.name));
            if let Ok(v) = HeaderValue::from_str(&api.methods.join(", ")) {
                res.headers_mut().insert(header::ALLOW, v);
            }
            return res;
        }
        let text = |v: &HeaderValue| String::from_utf8_lossy(v.as_bytes()).into_owned();
        let input = Input {
            query: Input::parse_query(&ctx.query),
            body: body.as_object().cloned().unwrap_or_else(Map::new),
            headers: ctx.headers.iter().filter(|(k, _)| k.as_str().starts_with("x-")).map(|(k, v)| (k.to_string(), text(v))).collect(),
        };
        runner::run(self, ctx, api, input).await
    }

    async fn route(self: &Arc<Self>, ctx: &Ctx, body: Body) -> Response {
        if ctx.method == Method::OPTIONS {
            let mut res = Response::new(Body::empty());
            *res.status_mut() = StatusCode::NO_CONTENT;
            let h = res.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET,HEAD,PUT,PATCH,POST,DELETE"));
            if let Some(asked) = ctx.headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS) {
                h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, asked.clone());
            }
            return res;
        }
        let path = ctx.path.trim_end_matches('/');
        if path == "/health" && matches!(ctx.method, Method::GET | Method::HEAD) {
            return json_response(200, &self.health());
        }
        if path == "/admin" || path.starts_with("/admin/") {
            return admin::handle(self, ctx, body).await;
        }
        self.api_request(ctx, body).await
    }
}

async fn entry(State(srv): State<Arc<Server>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let ctx = Ctx {
        id: uuid::Uuid::new_v4().simple().to_string()[..12].into(),
        started: Instant::now(),
        t: now_ms(),
        ip: srv.client_ip(&parts.headers, peer),
        method: parts.method,
        path: parts.uri.path().into(),
        query: parts.uri.query().unwrap_or("").into(),
        headers: parts.headers,
        key: OnceLock::new(),
    };
    // A bug in one request must never take the others down.
    let mut res = AssertUnwindSafe(srv.route(&ctx, body)).catch_unwind().await.unwrap_or_else(|_| {
        srv.fail(&ctx, ApiError::new(500, "INTERNAL_ERROR", "Unexpected server error"), None)
    });
    let h = res.headers_mut();
    if let Ok(id) = HeaderValue::from_str(&ctx.id) {
        h.insert("x-request-id", id);
    }
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("X-Request-Id,X-Response-Time,X-Cache,Retry-After"));
    res
}

/// A server that is answering requests.
pub struct Running {
    pub server: Arc<Server>,
    pub port: u16,
    stop: tokio::sync::oneshot::Sender<()>,
    serving: tokio::task::JoinHandle<()>,
    chores: Vec<tokio::task::JoinHandle<()>>,
}

pub async fn start(settings: Settings, seed: &str) -> std::io::Result<Running> {
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", settings.port())).await?;
    let port = listener.local_addr()?.port();
    let server = Server::new(settings, seed);
    let app = axum::Router::new().fallback(entry).with_state(server.clone());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        let service = app.into_make_service_with_connect_info::<SocketAddr>();
        let done = axum::serve(listener, service).with_graceful_shutdown(async { drop(stopped.await) }).await;
        if let Err(e) = done {
            log!("Server stopped: {e}");
        }
    });

    let me = server.clone();
    let chores = tokio::spawn(async move {
        for tick in 0u64.. {
            if tick % 4 == 0 {
                me.registry.reload_if_changed();
            }
            if tick % (2 * 60 * 60 * 6) == 0 {
                me.metrics.prune();
            }
            me.metrics.flush();
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });

    let me = server.clone();
    std::thread::spawn(move || me.metrics.load_week());
    let me = server.clone();
    let new_stores = tokio::spawn(async move {
        loop {
            if me.registry.follows_all_stores() {
                if let Err(e) = me.catalog.refresh(Reason::MissingStore).await {
                    log!("could not look for new stores: {}", e.to_api("", "").message);
                }
            }
            tokio::time::sleep(NEW_STORES_EVERY).await;
        }
    });

    let chores = vec![chores, new_stores, tokio::spawn(watch::checks(server.clone())), tokio::spawn(watch::alerts_and_backup(server.clone()))];

    let mut names = server.registry.live_names();
    names.sort();
    log!("RM Server {VERSION} running on http://localhost:{port} (pid {})", std::process::id());
    log!("Dynamic APIs ({}): {}", names.len(), names.join(", "));
    Ok(Running { server, port, stop, serving, chores })
}

impl Running {
    /// Finish running requests for a few seconds, then stop.
    pub async fn stop(self) {
        self.stop_within(DRAIN).await
    }

    /// Take no new requests, give the running ones this long, then stop.
    pub async fn stop_within(self, drain: Duration) {
        let _ = self.stop.send(());
        let abort = self.serving.abort_handle();
        if tokio::time::timeout(drain, self.serving).await.is_err() {
            abort.abort();
        }
        self.chores.iter().for_each(|c| c.abort());
        self.server.metrics.flush();
        self.server.db.close_all();
        log!("Server stopped");
    }

    /// Back to signing in with the main key. Only offered on the server computer itself.
    pub fn reset_password(&self) -> Result<(), String> {
        let forget = |d: &mut crate::options::Data| {
            d.admin_password = None;
            Ok(())
        };
        self.server.options.change(forget).map_err(|e| e.message)?;
        self.server.auth.set_password(None);
        log!("admin password reset from the tray menu");
        Ok(())
    }

    /// False if the server ended by itself.
    pub fn alive(&self) -> bool {
        !self.serving.is_finished()
    }
}
