//! Admin password (Argon2id), sessions and login throttling.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use sha2::{Digest, Sha256};

use crate::keys::KeyStore;

const PASSWORD_META: &str = "admin_password";
pub const MIN_PASSWORD_LEN: usize = 10;
/// A session ends after this long, even when in use.
const SESSION_MAX: Duration = Duration::from_secs(12 * 3600);
/// ... or after this long without any request.
const SESSION_IDLE: Duration = Duration::from_secs(2 * 3600);
/// Failed logins allowed per client before delays start.
const FREE_FAILURES: u32 = 5;
const MAX_LOCK: Duration = Duration::from_secs(15 * 60);

struct Session {
    created: Instant,
    last: Instant,
}

struct Failures {
    count: u32,
    until: Option<Instant>,
}

#[derive(Debug, PartialEq)]
pub enum LoginError {
    NotConfigured,
    Wrong,
    Throttled { retry_after_s: u64 },
}

pub struct AdminAuth {
    store: Arc<KeyStore>,
    sessions: Mutex<HashMap<[u8; 32], Session>>,
    failures: Mutex<HashMap<IpAddr, Failures>>,
    /// Argon2 uses ~19 MiB per check: bound concurrent checks.
    verify_gate: Mutex<()>,
}

fn token_id(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn check_strength(password: &str) -> Result<(), String> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(format!("Mot de passe trop court : {MIN_PASSWORD_LEN} caractères minimum."));
    }
    if password.len() > 1024 {
        return Err("Mot de passe trop long.".into());
    }
    Ok(())
}

impl AdminAuth {
    pub fn new(store: Arc<KeyStore>) -> Self {
        Self {
            store,
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(HashMap::new()),
            verify_gate: Mutex::new(()),
        }
    }

    pub fn configured(&self) -> bool {
        self.store.meta_get(PASSWORD_META).is_some()
    }

    /// Set the password from the desktop window (the machine owner). Ends all web sessions.
    pub fn set_password(&self, password: &str) -> Result<(), String> {
        check_strength(password)?;
        let hash = Argon2::default().hash_password(password.as_bytes()).map_err(|e| e.to_string())?.to_string();
        self.store.meta_set(PASSWORD_META, &hash)?;
        self.sessions.lock().unwrap().clear();
        Ok(())
    }

    fn verify(&self, password: &str) -> bool {
        let Some(stored) = self.store.meta_get(PASSWORD_META) else { return false };
        let Ok(parsed) = PasswordHash::new(&stored) else { return false };
        let _gate = self.verify_gate.lock().unwrap();
        Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()
    }

    /// Change from the web admin: requires the current password. Ends all sessions.
    pub fn change_password(&self, ip: IpAddr, current: &str, new: &str) -> Result<(), String> {
        match self.login(ip, current) {
            Ok(token) => self.logout(&token),
            Err(LoginError::Throttled { retry_after_s }) => {
                return Err(format!("Trop d'essais : réessayez dans {retry_after_s} s."));
            }
            Err(_) => return Err("Mot de passe actuel incorrect.".into()),
        }
        self.set_password(new)
    }

    /// Check the password and open a session. Returns the session token (cookie value).
    pub fn login(&self, ip: IpAddr, password: &str) -> Result<String, LoginError> {
        self.login_at(ip, password, Instant::now())
    }

    fn login_at(&self, ip: IpAddr, password: &str, now: Instant) -> Result<String, LoginError> {
        if !self.configured() {
            return Err(LoginError::NotConfigured);
        }
        {
            let f = self.failures.lock().unwrap();
            if let Some(until) = f.get(&ip).and_then(|x| x.until)
                && until > now
            {
                return Err(LoginError::Throttled { retry_after_s: (until - now).as_secs().max(1) });
            }
        }
        if !self.verify(password) {
            let mut f = self.failures.lock().unwrap();
            let e = f.entry(ip).or_insert(Failures { count: 0, until: None });
            e.count += 1;
            if e.count >= FREE_FAILURES {
                let secs = 1u64 << (e.count - FREE_FAILURES).min(10);
                e.until = Some(now + Duration::from_secs(secs).min(MAX_LOCK));
            }
            return Err(LoginError::Wrong);
        }
        self.failures.lock().unwrap().remove(&ip);

        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).expect("OS random generator");
        let token = hex::encode(raw);
        let mut s = self.sessions.lock().unwrap();
        s.retain(|_, v| now.duration_since(v.created) < SESSION_MAX && now.duration_since(v.last) < SESSION_IDLE);
        s.insert(token_id(&token), Session { created: now, last: now });
        Ok(token)
    }

    /// True when the token is a live session (and extends its idle timeout).
    pub fn check(&self, token: &str) -> bool {
        self.check_at(token, Instant::now())
    }

    fn check_at(&self, token: &str, now: Instant) -> bool {
        let mut s = self.sessions.lock().unwrap();
        let id = token_id(token);
        match s.get_mut(&id) {
            Some(v)
                if now.duration_since(v.created) < SESSION_MAX && now.duration_since(v.last) < SESSION_IDLE =>
            {
                v.last = now;
                true
            }
            Some(_) => {
                s.remove(&id);
                false
            }
            None => false,
        }
    }

    pub fn logout(&self, token: &str) {
        self.sessions.lock().unwrap().remove(&token_id(token));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> AdminAuth {
        AdminAuth::new(Arc::new(KeyStore::in_memory()))
    }
    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    #[test]
    fn password_lifecycle() {
        let a = auth();
        assert!(!a.configured());
        assert_eq!(a.login(IP, "whatever-123"), Err(LoginError::NotConfigured));
        assert!(a.set_password("court").is_err());
        a.set_password("correct horse battery").unwrap();
        assert!(a.configured());
        // stored as an Argon2id PHC string, never in clear
        let stored = a.store.meta_get(PASSWORD_META).unwrap();
        assert!(stored.starts_with("$argon2id$"));
        assert!(!stored.contains("correct horse"));

        let t = a.login(IP, "correct horse battery").unwrap();
        assert_eq!(t.len(), 64);
        assert!(a.check(&t));
        assert!(!a.check("forged"));
        a.logout(&t);
        assert!(!a.check(&t));

        let t = a.login(IP, "correct horse battery").unwrap();
        assert!(a.change_password(IP, "wrong", "new password here").is_err());
        a.change_password(IP, "correct horse battery", "new password here").unwrap();
        assert!(!a.check(&t), "sessions end on password change");
        assert_eq!(a.login(IP, "correct horse battery"), Err(LoginError::Wrong));
        assert!(a.login(IP, "new password here").is_ok());
    }

    #[test]
    fn failed_logins_are_throttled_per_client() {
        let a = auth();
        a.set_password("correct horse battery").unwrap();
        let t0 = Instant::now();
        for _ in 0..FREE_FAILURES {
            assert_eq!(a.login_at(IP, "nope", t0), Err(LoginError::Wrong));
        }
        // locked now, even with the right password
        assert_eq!(a.login_at(IP, "correct horse battery", t0), Err(LoginError::Throttled { retry_after_s: 1 }));
        // another client is not affected
        let other: IpAddr = "192.168.1.9".parse().unwrap();
        assert!(a.login_at(other, "correct horse battery", t0).is_ok());
        // delay doubles with each further failure
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(a.login_at(IP, "nope", t1), Err(LoginError::Wrong));
        assert_eq!(
            a.login_at(IP, "correct horse battery", t1),
            Err(LoginError::Throttled { retry_after_s: 2 })
        );
        // success after the delay resets the counter
        assert!(a.login_at(IP, "correct horse battery", t1 + Duration::from_secs(3)).is_ok());
        assert_eq!(a.login_at(IP, "nope", t1 + Duration::from_secs(3)), Err(LoginError::Wrong));
    }

    #[test]
    fn sessions_expire_when_idle() {
        let a = auth();
        a.set_password("correct horse battery").unwrap();
        let t0 = Instant::now();
        let t = a.login_at(IP, "correct horse battery", t0).unwrap();
        assert!(a.check_at(&t, t0 + Duration::from_secs(3600)));
        assert!(a.check_at(&t, t0 + Duration::from_secs(2 * 3600 + 60)), "idle timer was refreshed");
        assert!(!a.check_at(&t, t0 + Duration::from_secs(5 * 3600)));
    }
}
