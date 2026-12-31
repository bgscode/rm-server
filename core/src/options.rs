//! Choices made in the admin screens, kept in options.json: app keys, store checks, alerts, backup.
//! App keys are kept as hashes. Bot tokens and mail passwords have to stay readable, so the file is private.
use crate::connections::now_ms;
use crate::errors::ApiError;
use crate::log;
use crate::registry::{store_ids, write_private};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// A key for one app: it runs the chosen APIs and nothing else.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppKey {
    pub id: String,
    pub name: String,
    pub hash: String,
    /// The last letters, to tell keys apart
    pub tail: String,
    pub enabled: bool,
    pub apis: Vec<String>,
    pub created_at: u64,
}

impl AppKey {
    pub fn public(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "tail": self.tail, "enabled": self.enabled, "apis": self.apis, "createdAt": self.created_at })
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Checks {
    pub enabled: bool,
    pub minutes: u64,
    /// Connection ids. Only these are checked, and only these cause alerts.
    pub stores: Vec<String>,
}
impl Default for Checks {
    fn default() -> Self {
        Checks { enabled: false, minutes: 10, stores: vec![] }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Telegram {
    pub enabled: bool,
    pub token: String,
    pub chat: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Whatsapp {
    pub enabled: bool,
    pub token: String,
    pub phone_id: String,
    pub to: String,
    pub template: String,
    pub language: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Email {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub to: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Alerts {
    /// Tell about stores that go offline
    pub stores: bool,
    /// Tell about APIs that keep failing
    pub apis: bool,
    /// No messages at night: what is still wrong is told in the morning
    pub day_only: bool,
    /// Hours of this computer's clock, 0 to 23
    pub day_from: u32,
    pub day_to: u32,
    pub telegram: Telegram,
    pub whatsapp: Whatsapp,
    pub email: Email,
}
impl Default for Alerts {
    fn default() -> Self {
        Alerts { stores: true, apis: true, day_only: true, day_from: 9, day_to: 21, telegram: Default::default(), whatsapp: Default::default(), email: Default::default() }
    }
}

impl Alerts {
    /// What the screen may see: whether a secret is there, never the secret.
    pub fn public(&self) -> Value {
        let mut v = json!(self);
        for (channel, secret) in [("telegram", "token"), ("whatsapp", "token"), ("email", "password")] {
            v[channel][secret] = json!("");
            v[channel]["saved"] = json!(!self.secret(channel).is_empty());
        }
        v
    }

    /// Whether messages may go out in this hour. The same hour twice means the whole day.
    pub fn awake(&self, hour: u32) -> bool {
        let (from, to) = (self.day_from, self.day_to);
        !self.day_only || from == to || if from < to { (from..to).contains(&hour) } else { hour >= from || hour < to }
    }

    fn secret(&self, channel: &str) -> &str {
        match channel {
            "telegram" => &self.telegram.token,
            "whatsapp" => &self.whatsapp.token,
            _ => &self.email.password,
        }
    }

    /// The form as sent. A secret left empty keeps the saved one.
    pub fn merged(&self, sent: &Value) -> Result<Alerts, ApiError> {
        let mut next: Alerts = serde_json::from_value(sent.clone()).map_err(|e| ApiError::invalid(format!("These settings are not valid: {e}")))?;
        let trim = |s: &mut String| *s = s.trim().to_string();
        let (t, w, e) = (&mut next.telegram, &mut next.whatsapp, &mut next.email);
        for s in [&mut t.token, &mut t.chat, &mut w.token, &mut w.phone_id, &mut w.to, &mut w.template, &mut w.language, &mut e.host, &mut e.user, &mut e.password, &mut e.to] {
            trim(s);
        }
        for (new, old) in [(&mut t.token, &self.telegram.token), (&mut w.token, &self.whatsapp.token), (&mut e.password, &self.email.password)] {
            if new.is_empty() {
                new.clone_from(old);
            }
        }
        let need = |on: bool, channel: &str, fields: &[(&str, &str)]| match fields.iter().find(|(_, v)| on && v.is_empty()) {
            Some((label, _)) => Err(ApiError::invalid(format!("{channel}: fill in {label}, or switch {channel} off"))),
            None => Ok(()),
        };
        need(t.enabled, "Telegram", &[("the bot token", &t.token), ("the chat ID", &t.chat)])?;
        need(w.enabled, "WhatsApp", &[("the access token", &w.token), ("the phone number ID", &w.phone_id), ("the numbers to send to", &w.to), ("the template name", &w.template), ("the template language", &w.language)])?;
        need(e.enabled, "Email", &[("the mail server", &e.host), ("the sender address", &e.user), ("the password", &e.password), ("the addresses to send to", &e.to)])?;
        if e.enabled && e.port == 0 {
            return Err(ApiError::invalid("Email: the port must be from 1 to 65535"));
        }
        if next.day_from > 23 || next.day_to > 23 {
            return Err(ApiError::invalid("The hours for messages must be from 0 to 23"));
        }
        // Both end up inside a web address.
        if !t.token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-')) {
            return Err(ApiError::invalid("Telegram: this does not look like a bot token"));
        }
        if !w.phone_id.chars().all(|c| c.is_ascii_digit()) {
            return Err(ApiError::invalid("WhatsApp: the phone number ID has digits only. It is not the phone number itself"));
        }
        Ok(next)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Backup {
    pub enabled: bool,
    /// A second place, such as a Google Drive folder. Empty: only the data folder.
    pub folder: String,
}
impl Default for Backup {
    fn default() -> Self {
        Backup { enabled: true, folder: String::new() }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Data {
    pub keys: Vec<AppKey>,
    pub checks: Checks,
    pub alerts: Alerts,
    pub backup: Backup,
}

pub struct Options {
    file: PathBuf,
    data: Mutex<Arc<Data>>,
}

fn hash_key(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

fn new_secret() -> (String, String, String) {
    let random = || uuid::Uuid::new_v4().simple().to_string();
    let key = format!("rm_{}{}", random(), &random()[..8]);
    (hash_key(&key), key[key.len() - 4..].to_string(), key)
}

fn key_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::invalid("Give the key a name of up to 60 letters, such as the person or app that will use it"));
    }
    Ok(name.into())
}

impl Options {
    pub fn open(file: PathBuf) -> Options {
        let read = |f: &PathBuf| serde_json::from_str::<Data>(&std::fs::read_to_string(f).ok()?).ok();
        let backup = PathBuf::from(format!("{}.bak", file.display()));
        let data = if !file.exists() && !backup.exists() {
            Data::default()
        } else if let Some(d) = read(&file).or_else(|| read(&backup)) {
            d
        } else {
            log!("options.json is damaged, and so is its copy: app keys, alerts and the backup folder have to be set again");
            Data::default()
        };
        Options { file, data: Mutex::new(Arc::new(data)) }
    }

    fn lock(&self) -> MutexGuard<'_, Arc<Data>> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Arc<Data> {
        self.lock().clone()
    }

    /// Change and save. When it cannot be saved, nothing changes.
    pub fn change<T>(&self, work: impl FnOnce(&mut Data) -> Result<T, ApiError>) -> Result<T, ApiError> {
        let mut now = self.lock();
        let mut next = (**now).clone();
        let out = work(&mut next)?;
        let failed = |e: std::io::Error| ApiError::new(500, "INTERNAL_ERROR", "Could not save the settings").detail(e.to_string());
        let text = serde_json::to_string_pretty(&next).unwrap_or_default();
        write_private(&self.file, &text).map_err(failed)?;
        let _ = write_private(&PathBuf::from(format!("{}.bak", self.file.display())), &text);
        *now = Arc::new(next);
        Ok(out)
    }

    /// Such an API runs with its own keys only, switched-off ones included, so switching one off never opens the API to others.
    pub fn has_own_keys(&self, api: &str) -> bool {
        self.get().keys.iter().any(|k| k.apis.iter().any(|a| a == api))
    }

    pub fn find_key(&self, given: &str) -> Option<AppKey> {
        let hash = hash_key(given);
        self.get().keys.iter().find(|k| k.hash == hash).cloned()
    }

    /// The new key and its text, which is shown once and not kept.
    pub fn add_key(&self, name: &str, apis: &Value) -> Result<(AppKey, String), ApiError> {
        self.change(|d| {
            let name = key_name(name)?;
            let apis = store_ids(apis);
            if apis.is_empty() {
                return Err(ApiError::invalid("A key needs an API"));
            }
            if d.keys.iter().any(|k| k.name.to_lowercase() == name.to_lowercase() && k.apis.iter().any(|a| apis.contains(a))) {
                return Err(ApiError::conflict(format!("One of these APIs already has a key named {name}")));
            }
            let (hash, tail, text) = new_secret();
            let key = AppKey { id: uuid::Uuid::new_v4().to_string(), name, hash, tail, enabled: true, apis, created_at: now_ms() };
            d.keys.push(key.clone());
            Ok((key, text))
        })
    }

    /// Names for the keys of an API that is about to be made.
    pub fn new_key_names(sent: &Value) -> Result<Vec<String>, ApiError> {
        let mut names: Vec<String> = vec![];
        for name in sent.as_array().into_iter().flatten() {
            let name = key_name(name.as_str().unwrap_or(""))?;
            if names.iter().any(|n| n.to_lowercase() == name.to_lowercase()) {
                return Err(ApiError::conflict(format!("Two keys are named {name}")));
            }
            names.push(name);
        }
        Ok(names)
    }

    fn with_key<T>(&self, id: &str, work: impl FnOnce(&mut AppKey) -> Result<T, ApiError>) -> Result<T, ApiError> {
        self.change(|d| work(d.keys.iter_mut().find(|k| k.id == id).ok_or_else(|| ApiError::not_found("This key no longer exists"))?))
    }

    pub fn edit_key(&self, id: &str, sent: &Value) -> Result<AppKey, ApiError> {
        let others: Vec<AppKey> = self.get().keys.iter().filter(|k| k.id != id).cloned().collect();
        self.with_key(id, |k| {
            let before = k.clone();
            if let Some(name) = sent["name"].as_str() {
                k.name = key_name(name)?;
            }
            if let Some(on) = sent["enabled"].as_bool() {
                k.enabled = on;
            }
            if sent["apis"].is_array() {
                k.apis = store_ids(&sent["apis"]);
            }
            // Only what is new can clash, so an older clash never blocks taking an API away.
            let renamed = k.name.to_lowercase() != before.name.to_lowercase();
            let clash = |a: &String| (renamed || !before.apis.contains(a)) && others.iter().any(|o| o.name.to_lowercase() == k.name.to_lowercase() && o.apis.contains(a));
            if k.apis.iter().any(clash) {
                return Err(ApiError::conflict(format!("One of these APIs already has a key named {}", k.name)));
            }
            Ok(k.clone())
        })
    }

    /// Same name and APIs, new text. The old text stops working.
    pub fn renew_key(&self, id: &str) -> Result<(AppKey, String), ApiError> {
        self.with_key(id, |k| {
            let (hash, tail, text) = new_secret();
            (k.hash, k.tail) = (hash, tail);
            Ok((k.clone(), text))
        })
    }

    pub fn remove_key(&self, id: &str) -> Result<(), ApiError> {
        self.with_key(id, |_| Ok(()))?;
        self.change(|d| {
            d.keys.retain(|k| k.id != id);
            Ok(())
        })
    }

    /// Keys from a backup that are not here. Those that are here stay as they are.
    pub fn import_keys(&self, list: &Value) -> Result<usize, ApiError> {
        let sent: Vec<AppKey> = list.as_array().into_iter().flatten().filter_map(|k| serde_json::from_value(k.clone()).ok()).collect();
        let good = |k: &AppKey| !k.id.is_empty() && !k.name.is_empty() && k.hash.len() == 64 && k.hash.chars().all(|c| c.is_ascii_hexdigit());
        let here = self.get();
        let fresh: Vec<AppKey> = sent.into_iter().filter(|k| good(k) && !here.keys.iter().any(|h| h.id == k.id || h.hash == k.hash)).collect();
        let added = fresh.len();
        if added > 0 {
            self.change(|d| {
                d.keys.extend(fresh);
                Ok(())
            })?;
        }
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rm-options-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("options.json")
    }

    #[test]
    fn keys_are_kept_as_hashes_and_can_be_changed_and_removed() {
        let file = file();
        let o = Options::open(file.clone());
        let (key, text) = o.add_key(" Billing ", &json!(["a", "a", "b"])).unwrap();
        assert!(o.add_key("billing", &json!(["b"])).is_err() && o.add_key("None", &json!([])).is_err());
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(!saved.contains(&text) && saved.contains(&key.hash));
        let o = Options::open(file);
        assert_eq!(o.find_key(&text).unwrap().apis, ["a", "b"]);
        assert!(!o.edit_key(&key.id, &json!({ "enabled": false })).unwrap().enabled);
        let (_, newer) = o.renew_key(&key.id).unwrap();
        assert!(o.find_key(&text).is_none() && o.find_key(&newer).is_some());
        let copy = json!(o.get().keys);
        assert_eq!(o.import_keys(&copy).unwrap(), 0);
        o.remove_key(&key.id).unwrap();
        assert!(o.find_key(&newer).is_none() && o.remove_key(&key.id).is_err());
        assert_eq!((o.import_keys(&copy).unwrap(), o.find_key(&newer).is_some()), (1, true));
    }

    #[test]
    fn a_key_can_get_more_apis_but_not_the_name_of_another_there() {
        let o = Options::open(file());
        let (key, text) = o.add_key("Billing", &json!(["a"])).unwrap();
        o.add_key("Asha", &json!(["b"])).unwrap();
        assert_eq!(o.edit_key(&key.id, &json!({ "apis": ["a", "b", "c"] })).unwrap().apis.len(), 3);
        assert!(o.edit_key(&key.id, &json!({ "name": "asha" })).is_err());
        assert!(o.edit_key(&key.id, &json!({ "name": "asha", "apis": ["a"] })).is_ok());
        assert!(o.edit_key(&key.id, &json!({ "apis": ["a", "b"] })).is_err());
        assert_eq!(o.find_key(&text).unwrap().apis, ["a"]);
    }

    #[test]
    fn a_damaged_file_comes_back_from_its_copy() {
        let file = file();
        let key = Options::open(file.clone()).add_key("App", &json!(["a"])).unwrap().0;
        std::fs::write(&file, "{oops").unwrap();
        assert_eq!(Options::open(file).get().keys[0].id, key.id);
    }

    #[test]
    fn an_api_with_own_keys_is_closed_to_the_setup_key() {
        let o = Options::open(file());
        assert!(!o.has_own_keys("a"));
        let (key, _) = o.add_key("Asha", &json!(["a"])).unwrap();
        // The same name is fine for another API.
        assert!(o.add_key("asha", &json!(["a"])).is_err() && o.add_key("Asha", &json!(["b"])).is_ok());
        o.edit_key(&key.id, &json!({ "enabled": false })).unwrap();
        assert!(o.has_own_keys("a"));
        o.remove_key(&key.id).unwrap();
        assert!(!o.has_own_keys("a"));
    }

    #[test]
    fn messages_wait_for_the_day() {
        let at = |day_only, day_from, day_to| Alerts { day_only, day_from, day_to, ..Default::default() };
        let hours = |a: Alerts| (0..24).filter(|h| a.awake(*h)).collect::<Vec<_>>();
        assert_eq!(hours(at(true, 9, 21)), (9..21).collect::<Vec<_>>());
        assert_eq!(hours(at(true, 22, 2)), [0, 1, 22, 23]);
        assert!(hours(at(false, 9, 21)).len() == 24 && hours(at(true, 8, 8)).len() == 24);
        // Settings saved before this existed
        assert!(!serde_json::from_str::<Alerts>("{}").unwrap().awake(2));
        assert!(Alerts::default().merged(&json!({ "dayFrom": 24 })).is_err());
    }

    #[test]
    fn secrets_stay_when_left_empty_and_are_never_shown() {
        let old = Alerts { telegram: Telegram { enabled: true, token: "1:abc".into(), chat: "5".into() }, ..Default::default() };
        let next = old.merged(&json!({ "telegram": { "enabled": true, "token": "", "chat": " 6 " } })).unwrap();
        assert_eq!((next.telegram.token.as_str(), next.telegram.chat.as_str()), ("1:abc", "6"));
        assert!(!next.public().to_string().contains("1:abc"));
        assert!(old.merged(&json!({ "email": { "enabled": true } })).is_err());
        assert!(old.merged(&json!({ "telegram": { "token": "x/../y" } })).is_err());
    }
}
