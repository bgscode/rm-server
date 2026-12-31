//! The APIs people made, kept in apis.json. Unknown fields in the file are preserved.
use crate::errors::ApiError;
use crate::log;
use crate::params::{js_string, truthy, Param, TYPES};
use crate::sql_text::is_read_only;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

const RESERVED: [&str; 4] = ["health", "admin", "api", "favicon.ico"];
pub const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];
/// What an API answers to when no request type was chosen for it.
pub const DEFAULT_METHODS: [&str; 2] = ["GET", "POST"];
/// Old versions kept of each API
const VERSIONS_KEPT: usize = 3;
/// In place of a list of stores: every store Yonolight has, new ones too.
pub const ALL_STORES: &str = "*";

type Json = Map<String, Value>;

/// An API ready to run.
#[derive(Clone, Default)]
pub struct Api {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub sql: String,
    pub params: Vec<Param>,
    /// Empty means not limited
    pub methods: Vec<String>,
    pub cache_seconds: u64,
    pub timeout_ms: Option<u64>,
    pub updated_at: String,
    pub read_only: bool,
    /// Connection ids it runs on together, or only `ALL_STORES`. Empty means one store, named by the caller.
    pub stores: Vec<String>,
    /// Whether the main key may call it. APIs made before there were app keys: yes. New ones: no.
    pub main_key: bool,
}

impl Api {
    pub fn from_json(a: &Json) -> Api {
        let text = |k: &str| a.get(k).and_then(js_string).unwrap_or_default();
        let num = |k: &str| a.get(k).and_then(Value::as_f64).filter(|n| *n > 0.0).map(|n| n as u64);
        let sql = text("sql");
        Api {
            id: text("id"),
            name: text("name"),
            enabled: a.get("enabled") != Some(&Value::Bool(false)),
            params: a.get("params").and_then(Value::as_array).map_or(vec![], |p| p.iter().map(Param::from_json).collect()),
            methods: a.get("methods").and_then(Value::as_array).map_or(vec![], |m| m.iter().filter_map(js_string).collect()),
            cache_seconds: num("cacheSeconds").unwrap_or(0),
            timeout_ms: num("timeoutMs"),
            updated_at: text("updatedAt"),
            read_only: is_read_only(&sql),
            stores: a.get("stores").map_or(vec![], store_ids),
            main_key: main_key(a),
            sql,
        }
    }
}

pub fn main_key(a: &Json) -> bool {
    a.get("mainKey") != Some(&Value::Bool(false))
}

/// A list of ids without blanks and repeats.
pub fn store_ids(v: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    let ids = v.as_array().into_iter().flatten().filter_map(js_string).map(|s| s.trim().to_string());
    ids.filter(|s| !s.is_empty() && seen.insert(s.clone())).collect()
}

pub fn on_all_stores(stores: &[String]) -> bool {
    stores.iter().any(|s| s == ALL_STORES)
}

/// One call must never change many databases at once.
pub fn check_many(stores: &[String], sql: &str) -> Result<(), ApiError> {
    if !stores.is_empty() && !is_read_only(sql) {
        return Err(ApiError::invalid("An API that runs on several stores can only read data. Use a plain SELECT, or switch it to one store"));
    }
    Ok(())
}

fn str_of<'a>(a: &'a Json, key: &str) -> &'a str {
    a.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn normalize_name(name: &str) -> String {
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9/_-]").unwrap());
    static SLASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/+").unwrap());
    static DASHES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-+").unwrap());
    let n = name.trim().to_lowercase().replace('\\', "/");
    let n = SLASHES.replace_all(n.trim_matches('/'), "/").into_owned();
    let n = BAD.replace_all(&n, "-").into_owned();
    DASHES.replace_all(&n, "-").into_owned()
}

fn valid_name(name: &str) -> Result<String, ApiError> {
    let n = normalize_name(name);
    if n.is_empty() {
        return Err(ApiError::invalid("name is required"));
    }
    if n.len() > 80 {
        return Err(ApiError::invalid("name too long"));
    }
    if RESERVED.contains(&n.split('/').next().unwrap_or("")) {
        return Err(ApiError::invalid(format!("name \"{n}\" is reserved")));
    }
    if !n.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err(ApiError::invalid("name must be slug like audit-item or matka/customer-info"));
    }
    Ok(n)
}

pub fn valid_param_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn clean_params(params: Option<&Value>) -> Result<Value, ApiError> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for p in params.and_then(Value::as_array).into_iter().flatten() {
        let name = p.get("name").and_then(js_string).unwrap_or_default();
        let name = name.trim().trim_start_matches('@').to_string();
        if !valid_param_name(&name) {
            return Err(ApiError::invalid(format!("Parameter name \"{name}\" can only use letters, numbers and _")));
        }
        if !seen.insert(name.to_lowercase()) {
            return Err(ApiError::invalid(format!("Parameter \"{name}\" is listed twice")));
        }
        let wanted = p.get("type").and_then(js_string).filter(|t| !t.is_empty()).unwrap_or_else(|| "string".into());
        let Some(kind) = TYPES.iter().find(|t| t.eq_ignore_ascii_case(&wanted)) else {
            return Err(ApiError::invalid(format!("Parameter \"{name}\" has unknown type \"{wanted}\"")));
        };
        let mut clean = p.as_object().cloned().unwrap_or_default();
        clean.insert("name".into(), json!(name));
        clean.insert("type".into(), json!(kind));
        out.push(Value::Object(clean));
    }
    Ok(Value::Array(out))
}

fn limit(value: Option<&Value>, max: u64, label: &str) -> Result<Option<Value>, ApiError> {
    let Some(text) = value.and_then(js_string).filter(|t| !t.trim().is_empty()) else { return Ok(None) };
    match text.trim().parse::<f64>() {
        Ok(0.0) => Ok(None),
        Ok(n) if n.fract() == 0.0 && n > 0.0 && n <= max as f64 => Ok(Some(json!(n as u64))),
        _ => Err(ApiError::invalid(format!("{label} must be a whole number from 0 to {max}"))),
    }
}

/// Request types this API is limited to; none means not limited.
fn clean_methods(methods: Option<&Value>) -> Result<Option<Value>, ApiError> {
    let list = match methods {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(list)) => list,
        _ => return Err(ApiError::invalid("Request types must be a list like [\"GET\"]")),
    };
    let wanted: Vec<String> = list.iter().map(|m| js_string(m).unwrap_or_default().trim().to_uppercase()).collect();
    if let Some(unknown) = wanted.iter().find(|m| !METHODS.contains(&m.as_str())) {
        return Err(ApiError::invalid(format!("Unknown request type \"{unknown}\". Use {}", METHODS.join(", "))));
    }
    let kept: Vec<&str> = METHODS.into_iter().filter(|m| wanted.iter().any(|w| w == m)).collect();
    Ok((!kept.is_empty()).then(|| json!(kept)))
}

/// "Sales / Bills/" → "Sales/Bills". A slash puts a folder inside another. Empty means none.
fn clean_folder(folder: &str) -> Result<String, ApiError> {
    let clean = folder.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/");
    if clean.chars().count() > 120 {
        return Err(ApiError::invalid("Folder name is too long"));
    }
    Ok(clean)
}

/// Without a chosen folder, matka/customer-info sits in "matka".
fn name_folder(api: &Json) -> String {
    str_of(api, "name").rsplit_once('/').map_or(String::new(), |(f, _)| f.to_string())
}
/// The group "/" keeps matka/customer-info outside every folder.
fn folder_of(api: &Json) -> String {
    let group = str_of(api, "group").trim();
    if group.is_empty() { name_folder(api) } else { clean_folder(group).unwrap_or_default() }
}
/// What to save as the group so that the API sits in this folder; empty is outside every folder.
fn put_folder(api: &mut Json, folder: &str) {
    let own = folder == name_folder(api);
    put(api, "group", (!own).then(|| json!(if folder.is_empty() { "/" } else { folder })));
}
fn parent_of(folder: &str) -> &str {
    folder.rsplit_once('/').map_or("", |(parent, _)| parent)
}
fn inside(folder: &str, parent: &str) -> bool {
    folder.strip_prefix(parent).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn put(api: &mut Json, key: &str, value: Option<Value>) {
    match value {
        Some(v) => api.insert(key.into(), v),
        None => api.shift_remove(key),
    };
}

/// Fields shared by create, update and import.
fn put_options(api: &mut Json, input: &Json) -> Result<(), ApiError> {
    put(api, "cacheSeconds", limit(input.get("cacheSeconds"), 86400, "Cache seconds")?);
    put(api, "timeoutMs", limit(input.get("timeoutMs"), 600_000, "Time limit")?);
    let group = input.get("group").and_then(js_string).unwrap_or_default();
    match clean_folder(&group)? {
        folder if folder.is_empty() && group.trim().is_empty() => put(api, "group", None),
        folder if folder.is_empty() => put_folder(api, ""),
        folder => put(api, "group", Some(json!(folder))),
    }
    put(api, "methods", clean_methods(input.get("methods"))?);
    let mut stores = input.get("stores").map_or(vec![], store_ids);
    if on_all_stores(&stores) {
        stores = vec![ALL_STORES.into()];
    }
    check_many(&stores, str_of(api, "sql"))?;
    put(api, "stores", (!stores.is_empty()).then(|| json!(stores)));
    Ok(())
}

fn now() -> Value {
    json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}
fn new_id() -> Value {
    json!(uuid::Uuid::new_v4().to_string())
}

/// Keys missing from a backup or an old version mean "off", not "keep the present value".
fn with_options_off(input: &Json) -> Json {
    let mut all: Json = ["cacheSeconds", "timeoutMs", "group", "methods", "stores"].map(|k| (k.to_string(), Value::Null)).into_iter().collect();
    all.extend(input.clone());
    all
}

#[derive(Default)]
struct State {
    apis: Vec<Json>,
    by_name: Arc<HashMap<String, Arc<Api>>>,
    stamp: Option<(SystemTime, u64)>,
}

pub struct Registry {
    pub file: PathBuf,
    state: Mutex<State>,
}

/// For files with passwords or keys in them: only this user may read them.
pub fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // The final file takes over the permissions of this one.
    drop(options.open(format!("{}.tmp", file.display())));
    write_safely(file, text)
}

fn write_safely(file: &Path, text: &str) -> std::io::Result<()> {
    let tmp = PathBuf::from(format!("{}.tmp", file.display()));
    // On Windows an antivirus or backup program may hold a file for a moment.
    let patient = |work: &dyn Fn() -> std::io::Result<()>| {
        for _ in 0..20 {
            match work() {
                Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => std::thread::sleep(Duration::from_millis(25)),
                done => return done,
            }
        }
        work()
    };
    patient(&|| std::fs::write(&tmp, text))?;
    patient(&|| std::fs::rename(&tmp, file))
}

fn read_apis(file: &Path) -> Option<Vec<Json>> {
    let text = std::fs::read_to_string(file).ok()?;
    let parsed: Value = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(v) => v,
        Err(e) => {
            log!("Failed to read {}: {e}", file.display());
            return None;
        }
    };
    let list = parsed.as_array().or_else(|| parsed.get("apis")?.as_array())?;
    Some(list.iter().filter_map(|a| a.as_object().cloned()).collect())
}

/// Changes when the file does. The size too, as Windows gives two quick saves the same time.
fn stamp(file: &Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(file).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl State {
    fn index(&mut self) {
        self.by_name = Arc::new(self.apis.iter().map(|a| (str_of(a, "name").to_string(), Arc::new(Api::from_json(a)))).collect());
    }

    fn position(&self, id: &str) -> Result<usize, ApiError> {
        self.apis.iter().position(|a| str_of(a, "id") == id).ok_or_else(|| ApiError::not_found("API not found"))
    }

    fn check_name(&self, name: Option<&Value>, except: Option<&str>) -> Result<String, ApiError> {
        let name = valid_name(&name.and_then(js_string).unwrap_or_default())?;
        if self.apis.iter().any(|a| str_of(a, "name") == name && Some(str_of(a, "id")) != except) {
            return Err(ApiError::conflict(format!("API already exists: {name}")));
        }
        Ok(name)
    }

    fn build(&self, input: &Json) -> Result<Json, ApiError> {
        let sql = input.get("sql").and_then(js_string).filter(|s| !s.trim().is_empty());
        let sql = sql.ok_or_else(|| ApiError::invalid("sql is required"))?;
        let mut api = Json::new();
        api.insert("id".into(), new_id());
        api.insert("name".into(), json!(self.check_name(input.get("name"), None)?));
        api.insert("description".into(), json!(input.get("description").and_then(js_string).unwrap_or_default().trim()));
        api.insert("method".into(), json!("GET"));
        api.insert("enabled".into(), json!(input.get("enabled") != Some(&Value::Bool(false))));
        api.insert("sql".into(), json!(sql));
        api.insert("params".into(), clean_params(input.get("params"))?);
        put_options(&mut api, input)?;
        if !main_key(input) {
            api.insert("mainKey".into(), json!(false));
        }
        let at = now();
        api.insert("createdAt".into(), at.clone());
        api.insert("updatedAt".into(), at);
        Ok(api)
    }

    fn merged(&self, current: &Json, input: &Json) -> Result<Json, ApiError> {
        let sent = |k: &str| input.get(k).filter(|v| !v.is_null());
        let mut api = current.clone();
        if let Some(sql) = sent("sql").and_then(js_string) {
            if sql.trim().is_empty() {
                return Err(ApiError::invalid("sql is required"));
            }
            api.insert("sql".into(), json!(sql));
        }
        if let Some(name) = sent("name") {
            api.insert("name".into(), json!(self.check_name(Some(name), Some(str_of(current, "id")))?));
        }
        if let Some(d) = sent("description").and_then(js_string) {
            api.insert("description".into(), json!(d.trim()));
        }
        if let Some(e) = sent("enabled") {
            api.insert("enabled".into(), json!(truthy(e)));
        }
        if let Some(p) = sent("params") {
            api.insert("params".into(), clean_params(Some(p))?);
        }
        let mut options = current.clone();
        options.extend(input.clone());
        put_options(&mut api, &options)?;
        api.insert("updatedAt".into(), now());
        Ok(api)
    }
}

impl Registry {
    pub fn open(file: PathBuf, seed: &str) -> Registry {
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")));
        if !file.exists() {
            let _ = std::fs::write(&file, seed);
        }
        let backup = PathBuf::from(format!("{}.bak", file.display()));
        let apis = read_apis(&file).unwrap_or_else(|| match read_apis(&backup) {
            Some(list) => {
                log!("apis.json unreadable: restored from backup");
                let _ = std::fs::copy(&backup, &file);
                list
            }
            None => {
                log!("Failed to read apis.json; leaving the file on disk unchanged");
                vec![]
            }
        });
        let mut state = State { apis, stamp: stamp(&file), ..Default::default() };
        state.index();
        Registry { file, state: Mutex::new(state) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lock, after picking up any edit made by hand in apis.json.
    fn fresh(&self) -> MutexGuard<'_, State> {
        let mut s = self.lock();
        let on_disk = stamp(&self.file);
        if on_disk.is_some() && on_disk != s.stamp {
            s.stamp = on_disk;
            if let Some(apis) = read_apis(&self.file) {
                s.apis = apis;
                s.index();
            }
        }
        s
    }

    pub fn reload_if_changed(&self) {
        drop(self.fresh());
    }

    fn save(&self, s: &mut State, apis: Vec<Json>) -> Result<(), ApiError> {
        let text = format!("{}\n", serde_json::to_string_pretty(&apis).unwrap_or_default());
        if self.file.exists() {
            let _ = std::fs::copy(&self.file, format!("{}.bak", self.file.display()));
        }
        write_safely(&self.file, &text)
            .map_err(|e| ApiError::new(500, "INTERNAL_ERROR", "Could not save apis.json").detail(e.to_string()))?;
        s.apis = apis;
        s.stamp = stamp(&self.file);
        s.index();
        Ok(())
    }

    pub fn list(&self) -> Vec<Json> {
        self.lock().apis.clone()
    }

    /// Whether any API needs to know about new stores.
    pub fn follows_all_stores(&self) -> bool {
        self.lock().by_name.values().any(|a| a.enabled && on_all_stores(&a.stores))
    }

    pub fn live_names(&self) -> Vec<String> {
        self.lock().by_name.values().filter(|a| a.enabled).map(|a| a.name.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Result<Json, ApiError> {
        let s = self.lock();
        s.position(id).map(|i| s.apis[i].clone())
    }

    /// Includes switched-off APIs, so callers can say why nothing ran.
    pub fn find(&self, name: &str) -> Option<Arc<Api>> {
        let index = self.lock().by_name.clone();
        index.get(&normalize_name(name)).cloned()
    }

    pub fn create(&self, input: &Json) -> Result<Json, ApiError> {
        let mut s = self.fresh();
        let mut api = s.build(input)?;
        // A new API is closed until someone gives a key access to it.
        api.insert("mainKey".into(), json!(false));
        let mut apis = s.apis.clone();
        apis.push(api.clone());
        self.save(&mut s, apis)?;
        Ok(api)
    }

    /// `by` is the name of the person, for the history.
    pub fn update(&self, id: &str, input: &Json, by: &str) -> Result<Json, ApiError> {
        let mut s = self.fresh();
        let i = s.position(id)?;
        let updated = s.merged(&s.apis[i], input)?;
        self.remember("changed", by, [&s.apis[i]]);
        let mut apis = s.apis.clone();
        apis[i] = updated.clone();
        self.save(&mut s, apis)?;
        Ok(updated)
    }

    /// Exactly these APIs can be called with the main key.
    pub fn set_main_key(&self, ids: &[String]) -> Result<(), ApiError> {
        let mut s = self.fresh();
        let mut apis = s.apis.clone();
        for api in &mut apis {
            let open = ids.iter().any(|id| id == str_of(api, "id"));
            if open != main_key(api) {
                api.insert("mainKey".into(), json!(open));
            }
        }
        self.save(&mut s, apis)
    }

    pub fn remove(&self, id: &str, by: &str) -> Result<(), ApiError> {
        let mut s = self.fresh();
        let i = s.position(id)?;
        self.remember("deleted", by, [&s.apis[i]]);
        let mut apis = s.apis.clone();
        apis.remove(i);
        self.save(&mut s, apis)
    }

    /// Add new APIs and update same-named ones. Nothing is saved if any entry is invalid.
    pub fn import(&self, list: &[Value], by: &str) -> Result<(usize, usize), ApiError> {
        if list.is_empty() {
            return Err(ApiError::invalid("The file has no APIs in it"));
        }
        let mut s = self.fresh();
        let mut draft = State { apis: s.apis.clone(), ..Default::default() };
        let mut replaced: Vec<Json> = vec![];
        let mut added = 0;
        for item in list {
            let empty = Json::new();
            let item = item.as_object().unwrap_or(&empty);
            let name = normalize_name(&item.get("name").and_then(js_string).unwrap_or_default());
            let place = draft.apis.iter().position(|a| str_of(a, "name") == name);
            let result = match place {
                // Keeps its id, so that the app keys in the same backup still fit.
                None => draft.build(item).map(|mut api| {
                    let id = str_of(item, "id");
                    if !id.is_empty() && draft.position(id).is_err() {
                        api.insert("id".into(), json!(id));
                    }
                    api
                }),
                Some(i) => draft.merged(&draft.apis[i], &with_options_off(item)),
            };
            let shown = if name.is_empty() { "unnamed" } else { &name };
            let api = result.map_err(|e| ApiError::invalid(format!("\"{shown}\": {}", e.message)))?;
            match place {
                None => {
                    draft.apis.push(api);
                    added += 1;
                }
                Some(i) => replaced.push(std::mem::replace(&mut draft.apis[i], api)),
            }
        }
        self.remember("changed", by, &replaced);
        self.save(&mut s, draft.apis)?;
        Ok((added, replaced.len()))
    }

    fn beside(&self, ending: &str) -> PathBuf {
        PathBuf::from(format!("{}{ending}", self.file.with_extension("").display()))
    }

    /// Folders made by hand, kept so that an empty one does not disappear.
    pub fn folders(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.beside(".folders.json")).unwrap_or_default();
        serde_json::from_str::<Vec<Value>>(&text)
            .map_or(vec![], |l| l.iter().filter_map(|f| f.as_str().map(str::to_string)).collect())
    }

    fn save_folders(&self, list: impl IntoIterator<Item = String>) -> Result<(), ApiError> {
        let list: BTreeSet<String> = list.into_iter().filter(|f| !f.is_empty()).collect();
        write_safely(&self.beside(".folders.json"), &serde_json::to_string_pretty(&list).unwrap_or_default())
            .map_err(|e| ApiError::new(500, "INTERNAL_ERROR", "Could not save the folders").detail(e.to_string()))
    }

    pub fn create_folder(&self, name: &str) -> Result<String, ApiError> {
        let s = self.fresh();
        let folder = clean_folder(name)?;
        if folder.is_empty() {
            return Err(ApiError::invalid("Folder name is required"));
        }
        let mut made = self.folders();
        let lower = folder.to_lowercase();
        if made.iter().cloned().chain(s.apis.iter().map(folder_of)).any(|f| inside(&f.to_lowercase(), &lower)) {
            return Err(ApiError::conflict(format!("Folder already exists: {folder}")));
        }
        made.push(folder.clone());
        self.save_folders(made)?;
        Ok(folder)
    }

    /// Rename or move a folder with everything inside it. An empty new name returns APIs to the folder in their name.
    pub fn rename_folder(&self, from: &str, to: &str) -> Result<usize, ApiError> {
        let mut s = self.fresh();
        let source = clean_folder(from)?;
        if source.is_empty() {
            return Err(ApiError::invalid("Folder name is required"));
        }
        let target = clean_folder(to)?;
        let moved_name = |folder: &str| clean_folder(&format!("{target}{}", &folder[source.len()..]));
        let made = self.folders();
        let mut moved = 0;
        let mut apis = s.apis.clone();
        for api in &mut apis {
            let folder = folder_of(api);
            if !inside(&folder, &source) {
                continue;
            }
            moved += 1;
            let group = moved_name(&folder)?;
            let own = group.is_empty() || group == name_folder(api);
            put(api, "group", (!own).then(|| json!(group)));
        }
        let made_here = made.iter().any(|f| inside(f, &source));
        if moved == 0 && !made_here {
            return Err(ApiError::not_found("Folder not found"));
        }
        let next: Vec<String> =
            made.iter().map(|f| if inside(f, &source) { moved_name(f) } else { Ok(f.clone()) }).collect::<Result<_, _>>()?;
        if moved > 0 {
            self.save(&mut s, apis)?;
        }
        if made_here {
            self.save_folders(next)?;
        }
        self.keep_folder(&s, parent_of(&source))?;
        Ok(moved)
    }

    /// Put one API in a folder; empty takes it out of every folder. Its address stays the same.
    pub fn move_api(&self, id: &str, folder: &str) -> Result<Json, ApiError> {
        let mut s = self.fresh();
        let i = s.position(id)?;
        let from = folder_of(&s.apis[i]);
        let mut apis = s.apis.clone();
        put_folder(&mut apis[i], &clean_folder(folder)?);
        let moved = apis[i].clone();
        self.save(&mut s, apis)?;
        self.keep_folder(&s, &from)?;
        Ok(moved)
    }

    /// A folder stays when the last thing in it is moved out.
    fn keep_folder(&self, s: &State, folder: &str) -> Result<(), ApiError> {
        let mut made = self.folders();
        if folder.is_empty() || made.iter().cloned().chain(s.apis.iter().map(folder_of)).any(|f| inside(&f, folder)) {
            return Ok(());
        }
        made.push(folder.to_string());
        self.save_folders(made)
    }

    /// Only an empty folder can be deleted, so APIs are never lost with it.
    pub fn remove_folder(&self, name: &str) -> Result<(), ApiError> {
        let s = self.fresh();
        let source = clean_folder(name)?;
        if source.is_empty() {
            return Err(ApiError::invalid("Folder name is required"));
        }
        let made = self.folders();
        if made.iter().any(|f| *f != source && inside(f, &source)) || s.apis.iter().any(|a| inside(&folder_of(a), &source)) {
            return Err(ApiError::conflict(format!("Folder {source} is not empty")));
        }
        if !made.contains(&source) {
            return Err(ApiError::not_found("Folder not found"));
        }
        // Keep the folder around it, which may only exist because of this one.
        let parent = parent_of(&source).to_string();
        self.save_folders(made.into_iter().filter(|f| *f != source).chain([parent]))
    }

    pub fn history(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.beside(".history.json")).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    /// Keep the version that is about to be replaced.
    fn remember<'a>(&self, action: &str, by: &str, apis: impl IntoIterator<Item = &'a Json>) {
        let at = now();
        let mut rows: Vec<Value> =
            apis.into_iter().map(|a| json!({ "id": new_id(), "at": at, "action": action, "by": by, "api": a })).collect();
        if rows.is_empty() {
            return;
        }
        rows.extend(self.history());
        let mut kept: HashMap<String, usize> = HashMap::new();
        rows.retain(|r| {
            let n = kept.entry(r["api"]["id"].as_str().unwrap_or("").into()).or_default();
            *n += 1;
            *n <= VERSIONS_KEPT
        });
        if let Err(e) = write_safely(&self.beside(".history.json"), &serde_json::to_string(&rows).unwrap_or_default()) {
            log!("Could not save API history: {e}");
        }
    }

    pub fn restore(&self, history_id: &str, by: &str) -> Result<Json, ApiError> {
        let row = self.history().into_iter().find(|h| h["id"] == history_id);
        let old = row.as_ref().and_then(|r| r["api"].as_object());
        let old = old.ok_or_else(|| ApiError::not_found("This version is no longer available"))?;
        if self.fresh().position(str_of(old, "id")).is_ok() {
            return self.update(str_of(old, "id"), &with_options_off(old), by);
        }
        let mut s = self.fresh();
        s.check_name(old.get("name"), None)?;
        let mut api = old.clone();
        api.insert("updatedAt".into(), now());
        let mut apis = s.apis.clone();
        apis.push(api.clone());
        self.save(&mut s, apis)?;
        Ok(api)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(name: &str) -> Registry {
        let dir = std::env::temp_dir().join(format!("rm-core-{name}-{}", uuid::Uuid::new_v4()));
        Registry::open(dir.join("apis.json"), "[]")
    }
    fn obj(v: Value) -> Json {
        v.as_object().unwrap().clone()
    }
    fn make(r: &Registry, name: &str, group: Option<&str>) -> String {
        str_of(&r.create(&obj(json!({"name":name,"group":group,"sql":"SELECT 1"}))).unwrap(), "id").to_string()
    }
    fn group(r: &Registry, name: &str) -> Option<String> {
        r.list().iter().find(|a| str_of(a, "name") == name).unwrap().get("group").and_then(js_string)
    }

    #[test]
    fn history_restore_and_all_or_nothing_import() {
        let r = registry("history");
        let api = r.create(&obj(json!({"name":"one","sql":"SELECT 1","cacheSeconds":5}))).unwrap();
        let id = str_of(&api, "id").to_string();
        r.update(&id, &obj(json!({"sql":"SELECT 2","cacheSeconds":0})), "Asha").unwrap();
        assert_eq!(r.find("ONE").unwrap().sql, "SELECT 2");
        assert_eq!(r.find("one").unwrap().cache_seconds, 0);
        r.restore(r.history()[0]["id"].as_str().unwrap(), "Asha").unwrap();
        assert_eq!((r.find("one").unwrap().sql.as_str(), r.find("one").unwrap().cache_seconds), ("SELECT 1", 5));

        r.remove(&id, "Asha").unwrap();
        assert!(r.find("one").is_none());
        r.restore(r.history()[0]["id"].as_str().unwrap(), "Asha").unwrap();
        assert!(r.find("one").is_some());

        assert_eq!(r.import(&[json!({"name":"two","sql":"SELECT 1"}), json!({"name":"bad","sql":""})], "Asha").unwrap_err().code, "VALIDATION");
        assert_eq!(r.list().len(), 1);
        assert_eq!(r.import(&[json!({"name":"one","sql":"SELECT 9"}), json!({"name":"two","sql":"SELECT 1"})], "Asha").unwrap(), (1, 1));
        assert_eq!(r.create(&obj(json!({"name":"p","sql":"x","params":[{"name":"a"},{"name":"A"}]}))).unwrap_err().code, "VALIDATION");
        assert_eq!(r.create(&obj(json!({"name":"admin/x","sql":"x"}))).unwrap_err().code, "VALIDATION");
        assert_eq!(r.create(&obj(json!({"name":"Two","sql":"x"}))).unwrap_err().code, "CONFLICT");

        // Edits made by hand are picked up, and fields this version does not know survive a save.
        std::fs::write(&r.file, r#"{"apis":[{"id":"h","name":"hand","sql":"SELECT 3","note":"keep"}]}"#).unwrap();
        r.reload_if_changed();
        assert!(r.find("hand").is_some());
        r.update("h", &obj(json!({"description":"d"})), "Asha").unwrap();
        assert!(std::fs::read_to_string(&r.file).unwrap().contains("\"note\": \"keep\""));
        // A damaged file falls back to the backup.
        std::fs::write(&r.file, "{oops").unwrap();
        assert!(Registry::open(r.file.clone(), "[]").find("hand").is_some());
    }

    #[test]
    fn folders_nested_renamed_kept_and_removable() {
        let r = registry("folders");
        make(&r, "f1", Some(" Sales / Bills/ "));
        make(&r, "f2", Some("Sales"));
        make(&r, "f3", Some("SalesOld"));
        assert_eq!(group(&r, "f1").as_deref(), Some("Sales/Bills"));
        assert_eq!(r.rename_folder("Sales", "Shop/Sales").unwrap(), 2);
        assert_eq!(group(&r, "f1").as_deref(), Some("Shop/Sales/Bills"));
        assert_eq!(group(&r, "f3").as_deref(), Some("SalesOld"));
        r.rename_folder("Shop/Sales", "").unwrap();
        assert_eq!((group(&r, "f1").as_deref(), group(&r, "f2")), (Some("Bills"), None));
        make(&r, "matka/a", None);
        r.rename_folder("matka", "Games").unwrap();
        assert_eq!(group(&r, "matka/a").as_deref(), Some("Games"));
        r.rename_folder("Games", "matka").unwrap();
        assert_eq!(group(&r, "matka/a"), None);
        assert_eq!(r.rename_folder("Nope", "x").unwrap_err().code, "NOT_FOUND");

        assert_eq!(r.create_folder("box / inner").unwrap(), "box/inner");
        assert_eq!(r.create_folder("Box").unwrap_err().code, "CONFLICT");
        r.rename_folder("box", "crate").unwrap();
        // "Shop" lost its only folder above, and stays.
        assert_eq!(r.folders(), ["Shop", "crate/inner"]);
        r.remove_folder("Shop").unwrap();
        assert_eq!(r.remove_folder("crate").unwrap_err().code, "CONFLICT");
        let b = make(&r, "b", Some("crate/inner"));
        assert_eq!(r.remove_folder("crate/inner").unwrap_err().code, "CONFLICT");
        r.remove(&b, "Asha").unwrap();
        r.remove_folder("crate/inner").unwrap();
        assert_eq!(r.folders(), ["crate"]);
        r.remove_folder("crate").unwrap();
        assert_eq!(r.remove_folder("crate").unwrap_err().code, "NOT_FOUND");
    }

    #[test]
    fn apis_move_between_folders_and_out_of_them() {
        let r = registry("move");
        let (a, b) = (make(&r, "a", None), make(&r, "matka/b", None));
        r.move_api(&a, "Sales/Bills").unwrap();
        assert_eq!(group(&r, "a").as_deref(), Some("Sales/Bills"));
        r.move_api(&a, "").unwrap();
        assert_eq!((group(&r, "a"), r.folders()), (None, vec!["Sales/Bills".to_string()]));

        // The name alone would put this one in "matka".
        r.move_api(&b, "").unwrap();
        assert_eq!(group(&r, "matka/b").as_deref(), Some("/"));
        r.update(&b, &obj(json!({"description":"d"})), "Asha").unwrap();
        assert_eq!(group(&r, "matka/b").as_deref(), Some("/"));
        r.rename_folder("matka", "Games").unwrap();
        assert_eq!(group(&r, "matka/b").as_deref(), Some("/"));
        assert!(r.find("matka/b").is_some());
        r.move_api(&b, "matka").unwrap();
        assert_eq!(group(&r, "matka/b"), None);
        r.update(&b, &obj(json!({"group":"/"})), "Asha").unwrap();
        r.update(&b, &obj(json!({"name":"b"})), "Asha").unwrap();
        assert_eq!(group(&r, "b"), None);
        assert!(r.history().iter().all(|h| h["action"] == "changed") && r.history().len() == 3);
        assert_eq!(r.move_api("nope", "x").unwrap_err().code, "NOT_FOUND");
    }

    #[test]
    fn several_stores_are_kept_and_only_read() {
        let r = registry("stores");
        let api = r.create(&obj(json!({"name":"many","sql":"SELECT 1","stores":["c1"," c2 ","c1",""]}))).unwrap();
        let id = str_of(&api, "id");
        assert_eq!(r.find("many").unwrap().stores, ["c1", "c2"]);
        r.update(id, &obj(json!({"description":"d"})), "Asha").unwrap();
        assert_eq!(r.find("many").unwrap().stores.len(), 2);
        assert_eq!(r.update(id, &obj(json!({"sql":"DELETE FROM X"})), "Asha").unwrap_err().code, "VALIDATION");
        r.update(id, &obj(json!({"stores":[],"sql":"DELETE FROM X"})), "Asha").unwrap();
        assert!(r.find("many").unwrap().stores.is_empty());
    }

    #[test]
    fn new_apis_are_closed_to_the_main_key() {
        let r = registry("keys");
        r.import(&[json!({"id":"old","name":"old","sql":"SELECT 1"}), json!({"id":"shut","name":"shut","sql":"SELECT 1","mainKey":false})], "Asha").unwrap();
        let new = id_of(&r.create(&obj(json!({"name":"new","sql":"SELECT 1"}))).unwrap());
        let open = |n: &str| r.find(n).unwrap().main_key;
        assert_eq!((open("old"), open("shut"), open("new")), (true, false, false));
        assert_eq!(r.find("old").unwrap().id, "old");
        // Saving or restoring an API does not open or close it.
        r.update(&new, &obj(json!({"sql":"SELECT 2","mainKey":true})), "Asha").unwrap();
        r.restore(r.history()[0]["id"].as_str().unwrap(), "Asha").unwrap();
        assert!(!open("new"));
        r.set_main_key(&[new]).unwrap();
        assert_eq!((open("old"), open("shut"), open("new")), (false, false, true));
    }

    fn id_of(api: &Json) -> String {
        str_of(api, "id").to_string()
    }

    #[test]
    fn request_types_are_checked_and_sorted() {
        let r = registry("methods");
        r.create(&obj(json!({"name":"only","sql":"x","methods":["delete","POST","post"]}))).unwrap();
        assert_eq!(r.find("only").unwrap().methods, ["POST", "DELETE"]);
        assert_eq!(r.create(&obj(json!({"name":"x","sql":"x","methods":["FETCH"]}))).unwrap_err().code, "VALIDATION");
    }

    #[test]
    fn three_versions_of_each_api_are_kept_with_who_changed_them() {
        let r = registry("versions");
        let (a, b) = (make(&r, "a", None), make(&r, "b", None));
        r.update(&b, &obj(json!({"sql":"SELECT 'b'"})), "Ravi").unwrap();
        for n in 1..=5 {
            r.update(&a, &obj(json!({"sql":format!("SELECT {n}")})), "Asha").unwrap();
        }
        let of = |id: &str| r.history().into_iter().filter(|h| h["api"]["id"] == id).collect::<Vec<_>>();
        assert_eq!(of(&a).iter().map(|h| h["api"]["sql"].as_str().unwrap().to_string()).collect::<Vec<_>>(), ["SELECT 4", "SELECT 3", "SELECT 2"]);
        assert_eq!((of(&b).len(), &of(&b)[0]["by"], &of(&a)[0]["by"]), (1, &json!("Ravi"), &json!("Asha")));
        // The oldest one can still be brought back, although it leaves the list by that.
        r.restore(of(&a)[2]["id"].as_str().unwrap(), "Ravi").unwrap();
        assert_eq!((r.find("a").unwrap().sql.as_str(), of(&a).len()), ("SELECT 2", 3));
    }

    #[test]
    fn all_stores_stands_alone_and_only_reads() {
        let r = registry("all-stores");
        assert!(!r.follows_all_stores());
        let id = id_of(&r.create(&obj(json!({"name":"every","sql":"SELECT 1","stores":["c1","*"]}))).unwrap());
        assert_eq!(r.find("every").unwrap().stores, [ALL_STORES]);
        assert!(r.follows_all_stores());
        assert_eq!(r.update(&id, &obj(json!({"sql":"DELETE FROM X"})), "Asha").unwrap_err().code, "VALIDATION");
    }
}
