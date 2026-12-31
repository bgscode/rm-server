//! The API key, the admin sign-in cookie, and the pause after too many wrong keys.
use crate::connections::now_ms;
use crate::options::User;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

/// Shown in the history for whoever signs in with the admin password or the main key.
pub const ADMIN: &str = "Admin";
const COOKIE: &str = "rm_admin";
const SESSION_MS: u64 = 24 * 60 * 60 * 1000;
const FAIL_LIMIT: u32 = 5;
const BLOCK_MS: u64 = 30 * 60 * 1000;
/// A rejected caller is noted at most this often, so a bot cannot flood the log.
const NOTE_EVERY_MS: u64 = 10_000;

pub struct Auth {
    key: String,
    /// Hash of the admin password. While there is none, the main API key signs in.
    password: Mutex<Option<String>>,
    users: Mutex<Vec<User>>,
    lockouts: Mutex<HashMap<String, (u32, u64)>>,
    noted: Mutex<HashMap<String, u64>>,
}

/// Who is using the admin screens.
#[derive(Clone, Debug, PartialEq)]
pub struct Who {
    /// None: the admin
    pub id: Option<String>,
    pub name: String,
}

impl Who {
    pub fn admin() -> Who {
        Who { id: None, name: ADMIN.into() }
    }
    pub fn is_admin(&self) -> bool {
        self.id.is_none()
    }
}

pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

pub struct Lock {
    /// Seconds left; None when not blocked
    pub blocked: Option<u64>,
    pub attempts_left: u32,
}

/// Compare without revealing, through timing, how much of the key was right.
fn same(a: &str, b: &str) -> bool {
    let hash = |s: &str| Sha256::digest(s.as_bytes());
    hash(a).iter().zip(hash(b)).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(not(test))]
const ROUNDS: u32 = 100_000;
#[cfg(test)]
const ROUNDS: u32 = 10;

/// PBKDF2 with HMAC-SHA256: slow on purpose, so a stolen hash is hard to guess from.
fn stretch(password: &str, salt: &str, rounds: u32) -> String {
    let mac = Hmac::<Sha256>::new_from_slice(password.as_bytes()).expect("any key length works");
    let step = |data: &[u8]| {
        let mut m = mac.clone();
        m.update(data);
        m.finalize().into_bytes()
    };
    let mut last = step(&[salt.as_bytes(), &[0, 0, 0, 1]].concat());
    let mut out = last;
    for _ in 1..rounds {
        last = step(&last);
        out.iter_mut().zip(last).for_each(|(o, l)| *o ^= l);
    }
    hex::encode(out)
}

pub fn hash_password(password: &str) -> String {
    let salt = uuid::Uuid::new_v4().simple().to_string();
    format!("pbkdf2${ROUNDS}${salt}${}", stretch(password, &salt, ROUNDS))
}

fn password_matches(given: &str, hash: &str) -> bool {
    let parts: Vec<&str> = hash.split('$').collect();
    let ["pbkdf2", rounds, salt, wanted] = parts[..] else { return false };
    rounds.parse().is_ok_and(|n| same(&stretch(given, salt, n), wanted))
}

impl Auth {
    pub fn new(key: &str, password: Option<String>) -> Auth {
        Auth { key: key.trim().into(), password: Mutex::new(password), users: Mutex::default(), lockouts: Mutex::default(), noted: Mutex::default() }
    }

    pub fn configured(&self) -> bool {
        !self.key.is_empty()
    }

    pub fn key_matches(&self, given: &str) -> bool {
        self.configured() && same(given, &self.key)
    }

    fn password(&self) -> Option<String> {
        self.password.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn has_password(&self) -> bool {
        self.password().is_some()
    }

    /// Everyone who was signed in has to sign in again.
    pub fn set_password(&self, hash: Option<String>) {
        *self.password.lock().unwrap_or_else(|e| e.into_inner()) = hash;
    }

    pub fn set_users(&self, users: Vec<User>) {
        *self.users.lock().unwrap_or_else(|e| e.into_inner()) = users;
    }

    pub fn has_users(&self) -> bool {
        !self.users.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    fn user(&self, found: impl Fn(&User) -> bool) -> Option<User> {
        self.users.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|u| found(u)).cloned()
    }

    /// Whoever this name and password belong to. No name means the admin.
    pub fn sign_in(&self, name: &str, given: &str) -> Option<Who> {
        if name.trim().is_empty() || same_name(name, ADMIN) {
            return self.admin_matches(given).then(Who::admin);
        }
        let user = self.user(|u| same_name(&u.name, name))?;
        password_matches(given, &user.hash).then_some(Who { id: Some(user.id), name: user.name })
    }

    /// Whether this is the password of the person who is signed in.
    pub fn own_password(&self, who: &Who, given: &str) -> bool {
        match &who.id {
            None => self.admin_matches(given),
            Some(id) => self.user(|u| u.id == *id).is_some_and(|u| password_matches(given, &u.hash)),
        }
    }

    /// Whether this opens the admin screens as the admin.
    pub fn admin_matches(&self, given: &str) -> bool {
        match self.password() {
            // Slow on purpose, so other requests must not wait behind it.
            Some(hash) => tokio::task::block_in_place(|| password_matches(given, &hash)),
            None => self.key_matches(given),
        }
    }

    /// `own` is the person's password hash: with a new password, or without the person, old sessions end.
    fn sign(&self, payload: &str, own: &str) -> String {
        // With a password set, knowing the main key is not enough to make a session.
        let secret = Sha256::digest(format!("{}{}{own}", self.key, self.password().unwrap_or_default()).as_bytes());
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).expect("any key length works");
        mac.update(payload.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// (Set-Cookie value, expiry)
    pub fn start_session(&self, who: &Who, secure: bool) -> (String, u64) {
        let exp = now_ms() + SESSION_MS;
        let mut payload = format!("{exp}.{}", uuid::Uuid::new_v4().simple());
        let mut own = String::new();
        if let Some(id) = &who.id {
            payload.push_str(&format!(".{id}"));
            own = self.user(|u| u.id == *id).map_or(String::new(), |u| u.hash);
        }
        let token = format!("{payload}.{}", self.sign(&payload, &own));
        (cookie(&token, SESSION_MS / 1000, secure), exp)
    }

    pub fn end_session(secure: bool) -> String {
        cookie("", 0, secure)
    }

    /// Expiry of a valid session cookie, and whose it is.
    pub fn session(&self, cookies: &str) -> Option<(u64, Who)> {
        let token = cookies.split(';').filter_map(|p| p.split_once('=')).find(|(k, _)| k.trim() == COOKIE)?.1.trim();
        let (payload, signature) = token.rsplit_once('.')?;
        let (exp, rest) = payload.split_once('.')?;
        let exp: u64 = exp.parse().ok()?;
        let (who, own) = match rest.split_once('.') {
            None => (Who::admin(), String::new()),
            Some((_, id)) => {
                let user = self.user(|u| u.id == id)?;
                (Who { id: Some(user.id), name: user.name }, user.hash)
            }
        };
        (self.configured() && same(signature, &self.sign(payload, &own)) && exp > now_ms()).then_some((exp, who))
    }

    pub fn lock_state(&self, ip: &str) -> Lock {
        let all = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        let (fails, until) = all.get(ip).copied().unwrap_or_default();
        let left = until.saturating_sub(now_ms());
        Lock {
            blocked: (left > 0).then(|| left.div_ceil(1000)),
            attempts_left: if left > 0 { 0 } else { FAIL_LIMIT - fails.min(FAIL_LIMIT) },
        }
    }

    pub fn failed(&self, ip: &str) -> Lock {
        {
            let mut all = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
            if all.len() > 10_000 {
                all.clear();
            }
            let row = all.entry(ip.into()).or_default();
            row.0 += 1;
            if row.0 >= FAIL_LIMIT {
                *row = (0, now_ms() + BLOCK_MS);
            }
        }
        self.lock_state(ip)
    }

    pub fn succeeded(&self, ip: &str) {
        self.lockouts.lock().unwrap_or_else(|e| e.into_inner()).remove(ip);
    }

    pub fn should_note(&self, ip: &str) -> bool {
        let mut noted = self.noted.lock().unwrap_or_else(|e| e.into_inner());
        if noted.len() > 5000 {
            noted.clear();
        }
        let now = now_ms();
        if noted.get(ip).is_some_and(|t| now - t < NOTE_EVERY_MS) {
            return false;
        }
        noted.insert(ip.into(), now);
        true
    }
}

fn cookie(value: &str, max_age: u64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/admin; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_cannot_be_forged_and_guessing_is_blocked() {
        let auth = Auth::new(" secret ", None);
        assert!(auth.key_matches("secret") && !auth.key_matches("Secret") && !Auth::new("", None).key_matches(""));
        let (set, exp) = auth.start_session(&Who::admin(), false);
        let token = set.split(';').next().unwrap().to_string();
        assert_eq!(auth.session(&format!("a=b; {token}")), Some((exp, Who::admin())));
        assert_eq!(auth.session(&token.replacen(&exp.to_string(), &(exp + 1).to_string(), 1)), None);
        assert_eq!(Auth::new("other", None).session(&token), None);
        assert_eq!(auth.session("rm_admin=x"), None);

        // RFC 7914 test vector, first block
        assert!(stretch("passwd", "salt", 1).starts_with("55ac046e56e3089fec1691c22544b605"));
        assert!(auth.admin_matches("secret"));
        auth.set_password(Some(hash_password("open sesame")));
        assert!(auth.admin_matches("open sesame") && !auth.admin_matches("secret") && auth.key_matches("secret"));
        assert_eq!(auth.session(&token), None);
        auth.set_password(Some("locked".into()));
        assert!(!auth.admin_matches("locked") && !auth.admin_matches("secret"));

        for left in (1..5).rev() {
            assert_eq!(auth.failed("1").attempts_left, left);
        }
        assert!(auth.failed("1").blocked.is_some());
        assert!(auth.lock_state("2").blocked.is_none());
        auth.succeeded("1");
        assert_eq!(auth.lock_state("1").attempts_left, 5);
    }

    #[test]
    fn people_sign_in_with_their_own_name_and_password() {
        let auth = Auth::new("main key", Some(hash_password("admin pass")));
        let user = |hash: &str| User { id: "u1".into(), name: "Asha".into(), hash: hash.into(), created_at: 0 };
        auth.set_users(vec![user(&hash_password("asha pass"))]);
        let asha = auth.sign_in(" asha ", "asha pass").unwrap();
        assert_eq!((asha.name.as_str(), asha.is_admin()), ("Asha", false));
        assert!(auth.sign_in("", "admin pass").unwrap().is_admin() && auth.sign_in("ADMIN", "admin pass").unwrap().is_admin());
        for (name, given) in [("", "asha pass"), ("Asha", "admin pass"), ("Asha", "main key"), ("Ravi", "asha pass"), ("", "main key")] {
            assert_eq!(auth.sign_in(name, given), None);
        }
        assert!(auth.own_password(&asha, "asha pass") && !auth.own_password(&asha, "admin pass"));

        let token = |who: &Who| auth.start_session(who, false).0.split(';').next().unwrap().to_string();
        let mine = token(&asha);
        assert_eq!(auth.session(&mine).unwrap().1, asha);
        // Cutting the person out of the cookie does not make it the admin's.
        let mut parts: Vec<&str> = mine.split('.').collect();
        parts.remove(2);
        assert_eq!(auth.session(&parts.join(".")), None);
        // A new password, or being removed, ends the sessions.
        auth.set_users(vec![user(&hash_password("asha pass"))]);
        assert_eq!(auth.session(&mine), None);
        let mine = token(&asha);
        auth.set_users(vec![]);
        assert_eq!(auth.session(&mine), None);
    }
}
