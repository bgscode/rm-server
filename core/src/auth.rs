//! The API key, the admin sign-in cookie, and the pause after too many wrong keys.
use crate::connections::now_ms;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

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
    lockouts: Mutex<HashMap<String, (u32, u64)>>,
    noted: Mutex<HashMap<String, u64>>,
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
        Auth { key: key.trim().into(), password: Mutex::new(password), lockouts: Mutex::default(), noted: Mutex::default() }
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

    /// Whether this opens the admin screens.
    pub fn admin_matches(&self, given: &str) -> bool {
        match self.password() {
            // Slow on purpose, so other requests must not wait behind it.
            Some(hash) => tokio::task::block_in_place(|| password_matches(given, &hash)),
            None => self.key_matches(given),
        }
    }

    fn sign(&self, payload: &str) -> String {
        // With a password set, knowing the main key is not enough to make a session.
        let secret = Sha256::digest(format!("{}{}", self.key, self.password().unwrap_or_default()).as_bytes());
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).expect("any key length works");
        mac.update(payload.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// (Set-Cookie value, expiry)
    pub fn start_session(&self, secure: bool) -> (String, u64) {
        let exp = now_ms() + SESSION_MS;
        let payload = format!("{exp}.{}", uuid::Uuid::new_v4().simple());
        let token = format!("{payload}.{}", self.sign(&payload));
        (cookie(&token, SESSION_MS / 1000, secure), exp)
    }

    pub fn end_session(secure: bool) -> String {
        cookie("", 0, secure)
    }

    /// Expiry of a valid session cookie.
    pub fn session(&self, cookies: &str) -> Option<u64> {
        let token = cookies.split(';').filter_map(|p| p.split_once('=')).find(|(k, _)| k.trim() == COOKIE)?.1.trim();
        let (payload, signature) = token.rsplit_once('.')?;
        let exp: u64 = payload.split_once('.')?.0.parse().ok()?;
        (self.configured() && same(signature, &self.sign(payload)) && exp > now_ms()).then_some(exp)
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
        let (set, exp) = auth.start_session(false);
        let token = set.split(';').next().unwrap().to_string();
        assert_eq!(auth.session(&format!("a=b; {token}")), Some(exp));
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
}
