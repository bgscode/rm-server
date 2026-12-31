//! The key from the setup, the admin sign-in cookie, and the pause after too many wrong keys.
use crate::connections::now_ms;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;

const COOKIE: &str = "rm_admin";
const SESSION_MS: u64 = 24 * 60 * 60 * 1000;
const NAME_LETTERS: usize = 40;
const FAIL_LIMIT: u32 = 5;
const BLOCK_MS: u64 = 30 * 60 * 1000;
/// A rejected caller is noted at most this often, so a bot cannot flood the log.
const NOTE_EVERY_MS: u64 = 10_000;

pub struct Auth {
    key: String,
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

impl Auth {
    pub fn new(key: &str) -> Auth {
        Auth { key: key.trim().into(), lockouts: Mutex::default(), noted: Mutex::default() }
    }

    pub fn configured(&self) -> bool {
        !self.key.is_empty()
    }

    pub fn key_matches(&self, given: &str) -> bool {
        self.configured() && same(given, &self.key)
    }

    fn sign(&self, payload: &str) -> String {
        let secret = Sha256::digest(self.key.as_bytes());
        let mut mac = Hmac::<Sha256>::new_from_slice(&secret).expect("any key length works");
        mac.update(payload.as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// (Set-Cookie value, expiry). The name is what the person typed, and is shown in the history.
    pub fn start_session(&self, name: &str, secure: bool) -> (String, u64) {
        let exp = now_ms() + SESSION_MS;
        let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_LETTERS).collect();
        let payload = format!("{exp}.{}.{}", uuid::Uuid::new_v4().simple(), hex::encode(name));
        let token = format!("{payload}.{}", self.sign(&payload));
        (cookie(&token, SESSION_MS / 1000, secure), exp)
    }

    pub fn end_session(secure: bool) -> String {
        cookie("", 0, secure)
    }

    /// Expiry of a valid session cookie, and the name in it.
    pub fn session(&self, cookies: &str) -> Option<(u64, String)> {
        let token = cookies.split(';').filter_map(|p| p.split_once('=')).find(|(k, _)| k.trim() == COOKIE)?.1.trim();
        let (payload, signature) = token.rsplit_once('.')?;
        let mut parts = payload.split('.');
        let exp: u64 = parts.next()?.parse().ok()?;
        // Cookies from before there were names have two parts.
        let name = parts.nth(1).and_then(|n| hex::decode(n).ok()).and_then(|n| String::from_utf8(n).ok()).unwrap_or_default();
        (self.configured() && same(signature, &self.sign(payload)) && exp > now_ms()).then_some((exp, name))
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
        let auth = Auth::new(" secret ");
        assert!(auth.key_matches("secret") && !auth.key_matches("Secret") && !Auth::new("").key_matches(""));
        let (set, exp) = auth.start_session("  Asha  राव ", false);
        let token = set.split(';').next().unwrap().to_string();
        assert_eq!(auth.session(&format!("a=b; {token}")), Some((exp, "Asha राव".into())));
        assert_eq!(auth.session(&token.replacen(&exp.to_string(), &(exp + 1).to_string(), 1)), None);
        assert_eq!(auth.session(&token.replacen(&hex::encode("Asha राव"), &hex::encode("Ravi"), 1)), None);
        assert_eq!(Auth::new("other").session(&token), None);
        assert_eq!(auth.session("rm_admin=x"), None);
        let nameless = auth.start_session("", false).0;
        assert_eq!(auth.session(nameless.split(';').next().unwrap()).unwrap().1, "");

        for left in (1..5).rev() {
            assert_eq!(auth.failed("1").attempts_left, left);
        }
        assert!(auth.failed("1").blocked.is_some());
        assert!(auth.lock_state("2").blocked.is_none());
        auth.succeeded("1");
        assert_eq!(auth.lock_state("1").attempts_left, 5);
    }
}
