//! Choices made in the admin screens, kept in options.json: the admin password, app keys, store checks, alerts, backup.
//! Passwords and app keys are kept as hashes. Bot tokens and mail passwords have to stay readable, so the file is private.
use crate::auth::{same_name, ADMIN};
use crate::connections::now_ms;
use crate::errors::ApiError;
use crate::log;
use crate::registry::{store_ids, write_private};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// Never matches anything. Used when the file is damaged, so the main key does not open the admin screens again.
const LOCKED: &str = "locked";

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

/// Someone who signs in with their own name and password.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub hash: String,
    pub created_at: u64,
}

impl User {
    pub fn public(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "createdAt": self.created_at })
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
    pub telegram: Telegram,
    pub whatsapp: Whatsapp,
    pub email: Email,
}
impl Default for Alerts {
    fn default() -> Self {
        Alerts { stores: true, apis: true, telegram: Default::default(), whatsapp: Default::default(), email: Default::default() }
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
    /// None: the main API key signs in, as in earlier versions
    pub admin_password: Option<String>,
    /// People besides the admin
    pub users: Vec<User>,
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

fn no_user() -> ApiError {
    ApiError::not_found("This person is no longer in the list")
}

fn key_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        return Err(ApiError::invalid("Give the key a name of up to 60 letters, such as the app that will use it"));
    }
    Ok(name.into())
}

fn user_name(name: &str) -> Result<String, ApiError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 40 {
        return Err(ApiError::invalid("Give a name of up to 40 letters"));
    }
    if same_name(&name, ADMIN) {
        return Err(ApiError::invalid("This name is taken by the admin password. Choose another one"));
    }
    Ok(name)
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
            log!("options.json is damaged: app keys are off and nobody can sign in. Use “Reset admin password” in the tray menu");
            Data { admin_password: Some(LOCKED.into()), ..Default::default() }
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

    pub fn find_key(&self, given: &str) -> Option<AppKey> {
        let hash = hash_key(given);
        self.get().keys.iter().find(|k| k.hash == hash).cloned()
    }

    /// The new key and its text, which is shown once and not kept.
    pub fn add_key(&self, name: &str, apis: &Value) -> Result<(AppKey, String), ApiError> {
        self.change(|d| {
            let name = key_name(name)?;
            if d.keys.iter().any(|k| k.name.eq_ignore_ascii_case(&name)) {
                return Err(ApiError::conflict(format!("There is already a key named {name}")));
            }
            let (hash, tail, text) = new_secret();
            let key = AppKey { id: uuid::Uuid::new_v4().to_string(), name, hash, tail, enabled: true, apis: store_ids(apis), created_at: now_ms() };
            d.keys.push(key.clone());
            Ok((key, text))
        })
    }

    fn with_key<T>(&self, id: &str, work: impl FnOnce(&mut AppKey) -> Result<T, ApiError>) -> Result<T, ApiError> {
        self.change(|d| work(d.keys.iter_mut().find(|k| k.id == id).ok_or_else(|| ApiError::not_found("This key no longer exists"))?))
    }

    pub fn edit_key(&self, id: &str, sent: &Value) -> Result<AppKey, ApiError> {
        self.with_key(id, |k| {
            if let Some(name) = sent["name"].as_str() {
                k.name = key_name(name)?;
            }
            if let Some(on) = sent["enabled"].as_bool() {
                k.enabled = on;
            }
            if sent["apis"].is_array() {
                k.apis = store_ids(&sent["apis"]);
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

    pub fn add_user(&self, name: &str, hash: String) -> Result<User, ApiError> {
        self.change(|d| {
            let name = user_name(name)?;
            if d.users.iter().any(|u| same_name(&u.name, &name)) {
                return Err(ApiError::conflict(format!("There is already someone named {name}")));
            }
            let user = User { id: uuid::Uuid::new_v4().simple().to_string(), name, hash, created_at: now_ms() };
            d.users.push(user.clone());
            Ok(user)
        })
    }

    pub fn set_user_password(&self, id: &str, hash: String) -> Result<(), ApiError> {
        self.change(|d| {
            d.users.iter_mut().find(|u| u.id == id).ok_or_else(no_user)?.hash = hash;
            Ok(())
        })
    }

    pub fn remove_user(&self, id: &str) -> Result<(), ApiError> {
        self.change(|d| {
            let before = d.users.len();
            d.users.retain(|u| u.id != id);
            if d.users.len() == before { Err(no_user()) } else { Ok(()) }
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
        assert!(o.add_key("billing", &json!([])).is_err());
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
    fn people_have_different_names_and_can_be_removed() {
        let file = file();
        let o = Options::open(file.clone());
        let asha = o.add_user(" Asha  Rao ", "h1".into()).unwrap();
        assert_eq!(asha.name, "Asha Rao");
        for bad in ["asha rao", "ADMIN", " ", &"x".repeat(41)] {
            assert!(o.add_user(bad, "h".into()).is_err());
        }
        o.set_user_password(&asha.id, "h2".into()).unwrap();
        assert_eq!(Options::open(file).get().users[0].hash, "h2");
        assert!(!asha.public().to_string().contains("h1"));
        o.remove_user(&asha.id).unwrap();
        assert!(o.get().users.is_empty() && o.remove_user(&asha.id).is_err());
    }

    #[test]
    fn a_damaged_file_locks_instead_of_opening() {
        let file = file();
        std::fs::write(&file, "{oops").unwrap();
        assert_eq!(Options::open(file).get().admin_password.as_deref(), Some(LOCKED));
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
