//! Everything under /admin: the screens, and the calls they make.
use crate::auth::{Auth, Lock};
use crate::connections::{now_ms, Reason};
use crate::errors::ApiError;
use crate::http::{json_response, read_json, text_response, Ctx, Server, VERSION};
use crate::metrics::{is_day, local_day, Filter};
use crate::params::{js_string, truthy, Input, TOKENS, TYPES};
use crate::registry::{check_many, store_ids, Api, METHODS};
use crate::runner;
use crate::sql_text::{is_read_only, used_params};
use axum::body::Body;
use axum::http::{header, HeaderValue, Method};
use axum::response::Response;
use include_dir::{include_dir, Dir};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

static UI: Dir = include_dir!("$CARGO_MANIFEST_DIR/../ui");
const TEST_ROWS: usize = 200;
/// The same when a test runs on several stores, shared out between them
const TEST_ROWS_MANY: usize = 5000;

type Json = Map<String, Value>;

pub async fn handle(srv: &Arc<Server>, ctx: &Ctx, body: Body) -> Response {
    let mut res = match respond(srv, ctx, body).await {
        Ok(r) => r,
        Err(e) => {
            if e.code == "INTERNAL_ERROR" {
                crate::log!("admin error: {} {}", e.message, e.detail.as_deref().unwrap_or(""));
            }
            let mut body = e.body();
            body.insert("requestId".into(), json!(ctx.id));
            json_response(e.status, &Value::Object(body))
        }
    };
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    res
}

fn screen(ctx: &Ctx, path: &str) -> Option<Response> {
    if !matches!(ctx.method, Method::GET | Method::HEAD) {
        return None;
    }
    if ctx.path == "/admin" {
        let mut res = text_response(301, "text/plain", "");
        res.headers_mut().insert(header::LOCATION, HeaderValue::from_static("/admin/"));
        return Some(res);
    }
    let file = UI.get_file(if path.is_empty() { "admin.html" } else { path })?;
    let kind = match file.path().extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    };
    let tag = format!("\"{}\"", &hex::encode(Sha256::digest(file.contents()))[..20]);
    let mut res = if ctx.header("if-none-match") == tag { text_response(304, kind, "") } else { text_response(200, kind, file.contents()) };
    res.headers_mut().insert(header::ETAG, HeaderValue::from_str(&tag).ok()?);
    Some(res)
}

fn blocked(sec: u64) -> Response {
    let message = format!("Blocked. Try again in {:02}:{:02}", sec / 60, sec % 60);
    let mut res = json_response(429, &json!({ "error": "Too Many Requests", "message": message, "retryAfterSec": sec }));
    res.headers_mut().insert(header::RETRY_AFTER, sec.into());
    res
}

fn with_cookie(mut res: Response, cookie: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(cookie) {
        res.headers_mut().insert(header::SET_COOKIE, v);
    }
    res
}

fn iso(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64).unwrap_or_default().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn unauthorized() -> Response {
    json_response(401, &json!({ "error": "Unauthorized", "message": "Sign in required" }))
}

fn login(srv: &Server, ctx: &Ctx, body: &Value) -> Response {
    let sent = body["apiKey"].as_str().map(str::trim).filter(|k| !k.is_empty()).unwrap_or(ctx.api_key());
    if !srv.auth.key_matches(sent) {
        let Lock { blocked: wait, attempts_left } = srv.auth.failed(&ctx.ip);
        if let Some(sec) = wait {
            return blocked(sec);
        }
        let message = format!("Wrong key · {attempts_left} left");
        return json_response(401, &json!({ "error": "Unauthorized", "message": message, "attemptsLeft": attempts_left }));
    }
    srv.auth.succeeded(&ctx.ip);
    let (cookie, exp) = srv.auth.start_session(ctx.secure());
    with_cookie(json_response(200, &json!({ "message": "Signed in", "expiresAt": iso(exp) })), &cookie)
}

fn with_endpoints(mut api: Json) -> Value {
    let name = api.get("name").and_then(js_string).unwrap_or_default();
    let read_only = is_read_only(api.get("sql").and_then(Value::as_str).unwrap_or(""));
    api.insert("endpoints".into(), json!([format!("/{name}/"), format!("/api/{name}/")]));
    api.insert("readOnly".into(), json!(read_only));
    Value::Object(api)
}

async fn down_list(srv: &Server) -> Vec<Value> {
    let down = srv.db.down_stores();
    if down.is_empty() {
        return vec![];
    }
    let all = srv.catalog.all().await.unwrap_or_default();
    down.into_iter()
        .map(|d| {
            let c = all.iter().find(|c| c.id == d.id);
            json!({
                "id": d.id, "store": c.map_or(d.id.clone(), |c| c.label()), "name": c.map_or(d.id.clone(), |c| c.long_name()),
                "fails": d.fails, "since": d.since, "auth": d.auth, "error": d.error,
            })
        })
        .collect()
}

/// Stores that stopped connecting, for desktop notifications.
pub async fn alerts(srv: &Server) -> Vec<Value> {
    let down = down_list(srv).await;
    let steady = down.iter().filter(|s| s["fails"].as_u64() >= Some(2));
    steady
        .map(|s| {
            let body = if s["auth"] == true { "SQL login was refused. Check the password in Yonolight." } else { "Check its internet and VPN." };
            json!({
                "key": format!("store:{}:{}", s["id"].as_str().unwrap_or(""), s["since"]),
                "title": format!("Store {} is not connecting", s["store"].as_str().unwrap_or("")),
                "body": body,
            })
        })
        .collect()
}

fn system(srv: &Server) -> Value {
    use sysinfo::{Networks, ProcessRefreshKind, ProcessesToUpdate, System};
    let memory = System::new().ok().map(|mut sys| {
        sys.refresh_memory();
        let used = sysinfo::get_current_pid().ok().and_then(|pid| {
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing().with_memory());
            sys.process(pid).map(|p| p.memory())
        });
        json!({ "rss": used, "total": sys.total_memory(), "free": sys.available_memory() })
    });
    let mut addresses: Vec<String> = Networks::new_with_refreshed_list()
        .iter()
        .flat_map(|all| all.values())
        .flat_map(|n| n.ip_networks().iter().map(|i| i.addr))
        .filter(|a| a.is_ipv4() && !a.is_loopback())
        .map(|a| a.to_string())
        .collect();
    addresses.sort();
    addresses.dedup();
    json!({
        "version": VERSION,
        "platform": System::long_os_version().unwrap_or_default(),
        "host": System::host_name().unwrap_or_default(),
        "addresses": addresses,
        "port": srv.settings.port(),
        "uptimeSec": srv.started.elapsed().as_secs(),
        "memory": memory,
        "queries": srv.db.query_stats(),
        "pools": srv.db.pool_stats(),
        "cache": srv.cache.lock().unwrap_or_else(|e| e.into_inner()).stats(),
        "catalog": srv.catalog.info(),
        "paths": { "apis": srv.registry.file, "logs": srv.metrics.dir },
        "limits": srv.limits,
    })
}

async fn respond(srv: &Arc<Server>, ctx: &Ctx, body: Body) -> Result<Response, ApiError> {
    let path = ctx.path.strip_prefix("/admin").unwrap_or("").trim_matches('/');
    let parts: Vec<&str> = path.split('/').collect();
    let method = ctx.method.as_str();
    let ok = |v: Value| Ok(json_response(200, &v));

    // Before signing in
    match (method, path) {
        ("POST", "logout") => return Ok(with_cookie(json_response(200, &json!({ "message": "Signed out" })), &Auth::end_session(ctx.secure()))),
        ("GET", "session") => {
            return Ok(match srv.auth.session(ctx.header("cookie")) {
                Some(exp) => json_response(200, &json!({ "ok": true, "expiresAt": iso(exp) })),
                None => unauthorized(),
            })
        }
        ("GET", "lock") => {
            let l = srv.auth.lock_state(&ctx.ip);
            return ok(json!({ "blocked": l.blocked.is_some(), "retryAfterSec": l.blocked.unwrap_or(0), "attemptsLeft": l.attempts_left }));
        }
        _ => {}
    }
    if let Some(res) = screen(ctx, path) {
        return Ok(res);
    }
    if !srv.auth.configured() {
        return Ok(json_response(503, &json!({ "error": "Service Unavailable", "message": "API key auth is not configured" })));
    }
    if let Some(sec) = srv.auth.lock_state(&ctx.ip).blocked {
        return Ok(blocked(sec));
    }
    if (method, path) == ("POST", "login") {
        let body = read_json(ctx, body, 64 * 1024).await?;
        return Ok(login(srv, ctx, &body));
    }
    if srv.auth.session(ctx.header("cookie")).is_none() {
        let key = ctx.api_key();
        if key.is_empty() {
            return Ok(unauthorized());
        }
        if !srv.auth.key_matches(key) {
            return Ok(srv.auth.failed(&ctx.ip).blocked.map_or_else(unauthorized, blocked));
        }
        srv.auth.succeeded(&ctx.ip);
    }

    // Imports can carry many APIs.
    let body = read_json(ctx, body, 10 * 1024 * 1024).await?;
    let empty = Json::new();
    let input = body.as_object().unwrap_or(&empty);
    let text = |k: &str| body.get(k).and_then(js_string).unwrap_or_default();
    let query: HashMap<String, String> = Input::parse_query(&ctx.query);
    let q = |k: &str| query.get(k).cloned().unwrap_or_default();
    let reg = &srv.registry;

    match (method, parts.as_slice()) {
        ("GET", ["apis"]) => ok(json!({
            "message": "OK", "data": reg.list().into_iter().map(with_endpoints).collect::<Vec<_>>(),
            "types": TYPES, "methods": METHODS, "folders": reg.folders(), "tokens": TOKENS,
        })),
        ("GET", ["apis", id]) => ok(json!({ "message": "OK", "data": with_endpoints(reg.get(id)?) })),
        ("POST", ["apis"]) => Ok(json_response(201, &json!({ "message": "API created", "data": with_endpoints(reg.create(input)?) }))),
        ("PUT", ["apis", id]) => ok(json!({ "message": "API updated", "data": with_endpoints(reg.update(id, input)?) })),
        ("DELETE", ["apis", id]) => {
            reg.remove(id)?;
            ok(json!({ "message": "API deleted" }))
        }
        ("POST", ["apis", id, "move"]) => ok(json!({ "message": "API moved", "data": with_endpoints(reg.move_api(id, &text("folder"))?) })),
        ("POST", ["folders"]) => Ok(json_response(201, &json!({ "message": "Folder created", "folder": reg.create_folder(&text("name"))? }))),
        ("POST", ["folders", "delete"]) => {
            reg.remove_folder(&text("name"))?;
            ok(json!({ "message": "Folder deleted" }))
        }
        ("POST", ["folders", "rename"]) => ok(json!({ "message": "Folder renamed", "moved": reg.rename_folder(&text("from"), &text("to"))? })),
        // Instant feedback while typing SQL
        ("POST", ["check"]) => ok(json!({ "readOnly": is_read_only(&text("sql")), "used": used_params(&text("sql")) })),
        // Run SQL from the editor without saving it
        ("POST", ["run"]) => {
            let sql = text("sql");
            if sql.trim().is_empty() {
                return Err(ApiError::invalid("Write some SQL first"));
            }
            let read_only = is_read_only(&sql);
            let stores = store_ids(&body["stores"]);
            check_many(&stores, &sql)?;
            if !read_only && !body.get("confirmWrite").is_some_and(truthy) {
                return Err(ApiError::new(409, "CONFIRM_WRITE", "This SQL can change data in the store’s database"));
            }
            let name = Some(text("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "test".into());
            let timeout_ms = text("timeoutMs").parse::<f64>().ok().filter(|n| *n > 0.0).map(|n| n as u64);
            let keep = if stores.is_empty() { TEST_ROWS } else { (TEST_ROWS_MANY / stores.len()).max(20) };
            let api = Api { name, sql, read_only, timeout_ms, stores, ..Default::default() };
            let answer = runner::test(srv, api, &body["params"], &body["values"], keep).await;
            Ok(text_response(200, "application/json; charset=utf-8", answer))
        }
        ("GET", ["export"]) => {
            let mut res = json_response(200, &json!({ "app": "rm-server", "version": VERSION, "exportedAt": iso(now_ms()), "apis": reg.list() }));
            let name = format!("attachment; filename=\"rm-server-apis-{}.json\"", local_day(now_ms()));
            if let Ok(v) = HeaderValue::from_str(&name) {
                res.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            Ok(res)
        }
        ("POST", ["import"]) => {
            let list = body.as_array().or_else(|| body["apis"].as_array());
            let (added, updated) = reg.import(list.map_or(&[], |l| l))?;
            ok(json!({ "message": "Imported", "added": added, "updated": updated }))
        }
        ("GET", ["history"]) => {
            let api = q("api");
            let rows: Vec<Value> = reg.history().into_iter().filter(|h| api.is_empty() || h["api"]["id"] == api.as_str()).collect();
            ok(json!({ "data": rows }))
        }
        ("POST", ["history", id, "restore"]) => ok(json!({ "message": "Restored", "data": with_endpoints(reg.restore(id)?) })),

        ("GET", ["overview"]) => {
            let hours = q("hours").parse().ok().filter(|h| [1, 6, 24].contains(h)).unwrap_or(1);
            let mut out = srv.metrics.overview(hours);
            out.insert("live".into(), json!(srv.metrics.search(&Filter::default(), "", 120).iter().map(|r| &**r).collect::<Vec<_>>()));
            out.insert("storesDown".into(), json!(down_list(srv).await));
            out.insert("queries".into(), srv.db.query_stats());
            out.insert("pools".into(), srv.db.pool_stats());
            ok(Value::Object(out))
        }
        ("GET", ["alerts"]) => ok(json!({ "data": alerts(srv).await })),
        ("GET", ["logs"]) => {
            let day = q("day");
            if !day.is_empty() && !is_day(&day) {
                return Err(ApiError::invalid("day must be YYYY-MM-DD"));
            }
            let filter = Filter { outcome: q("outcome"), api: q("api"), store: q("store"), q: q("q") };
            let limit = q("limit").parse().unwrap_or(200);
            let me = srv.clone();
            let (rows, days) = blocking(move || (me.metrics.search(&filter, &day, limit), me.metrics.days())).await?;
            ok(json!({ "data": rows.iter().map(|r| &**r).collect::<Vec<_>>(), "days": days }))
        }
        ("GET", ["logs", id]) => {
            let day = Some(q("day")).filter(|d| is_day(d)).unwrap_or_else(|| local_day(now_ms()));
            let (me, id) = (srv.clone(), id.to_string());
            let found = blocking(move || me.metrics.find(&id, &day)).await?;
            let found = found.ok_or_else(|| ApiError::not_found("This request is no longer in the log"))?;
            ok(json!({ "data": &*found }))
        }

        ("GET", ["stores"]) => {
            let list = srv.catalog.all().await.map_err(|e| e.to_api("", "admin"))?;
            let stats = srv.metrics.stores();
            let data: Vec<Value> = list
                .iter()
                .map(|c| {
                    let mut row = c.public();
                    row.insert("label".into(), json!(c.label()));
                    row.insert("health".into(), srv.db.store_health(&c.id));
                    row.insert("stats".into(), json!(stats.get(&c.label())));
                    Value::Object(row)
                })
                .collect();
            ok(json!({ "catalog": srv.catalog.info(), "data": data }))
        }
        ("POST", ["stores", "refresh"]) => {
            let r = srv.catalog.refresh(Reason::Manual).await.map_err(|e| e.to_api("", "admin"))?;
            ok(json!({ "count": r.list.len(), "changed": r.changed }))
        }
        ("POST", ["stores", id, "test"]) => {
            let list = srv.catalog.all().await.map_err(|e| e.to_api("", "admin"))?;
            let c = list.iter().find(|c| c.id == **id).ok_or_else(|| ApiError::not_found("Store not found"))?;
            let mut out = Json::new();
            match srv.db.test(c).await {
                Ok(result) => {
                    out.insert("ok".into(), json!(true));
                    out.extend(result.as_object().cloned().unwrap_or_default());
                }
                Err(e) => {
                    out.insert("ok".into(), json!(false));
                    out.insert("error".into(), Value::Object(e.to_api(&c.label(), "test").body()));
                }
            }
            out.insert("health".into(), srv.db.store_health(&c.id));
            ok(Value::Object(out))
        }

        ("POST", ["cache", "clear"]) => {
            srv.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
            ok(json!({ "message": "Cache cleared" }))
        }
        ("GET", ["system"]) => {
            let me = srv.clone();
            ok(blocking(move || system(&me)).await?)
        }
        _ => Ok(json_response(404, &json!({ "success": false, "error": "Not Found", "message": format!("Not found: /{path}") }))),
    }
}

/// File reading and system calls, kept off the threads that answer requests.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work).await.map_err(|e| ApiError::new(500, "INTERNAL_ERROR", "Unexpected server error").detail(e.to_string()))
}
