//! API keys, per-key limits and usage log, stored in SQLite.
//!
//! A key is `llx-` + 43 base62 characters (256 bits). Only its SHA-256 and a
//! short display prefix are stored; the full key is returned once at creation.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const KEY_PREFIX: &str = "llx-";
const KEY_LEN: usize = 43;
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// Usage rows older than this are removed at startup.
const USAGE_RETENTION_DAYS: i64 = 180;
const DAY_MS: i64 = 24 * 3600 * 1000;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn hash(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

/// Uniform base62 secret from the OS CSPRNG (rejection sampling, no modulo bias).
fn generate_secret() -> String {
    let mut out = String::with_capacity(KEY_PREFIX.len() + KEY_LEN);
    out.push_str(KEY_PREFIX);
    let mut buf = [0u8; 64];
    while out.len() < KEY_PREFIX.len() + KEY_LEN {
        getrandom::fill(&mut buf).expect("OS random generator");
        for &b in &buf {
            if b < 248 && out.len() < KEY_PREFIX.len() + KEY_LEN {
                out.push(BASE62[(b % 62) as usize] as char);
            }
        }
    }
    out
}

/// Limits and metadata editable after creation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KeyParams {
    pub name: String,
    /// Expiry, Unix ms. None: never.
    pub expires_at: Option<i64>,
    /// Max requests per minute. None: unlimited.
    pub rpm: Option<u32>,
    /// Max tokens (prompt + completion) over a sliding 24 h window. None: unlimited.
    pub daily_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct KeyInfo {
    pub id: i64,
    /// Display hint such as `llx-AbCd1234…`; never the full key.
    pub prefix: String,
    #[serde(flatten)]
    pub params: KeyParams,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub requests_24h: u64,
    pub tokens_24h: u64,
    pub requests_total: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CreatedKey {
    pub key: KeyInfo,
    /// The full key, shown once.
    pub secret: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AuthKey {
    pub id: i64,
    pub name: String,
    pub rpm: Option<u32>,
    pub daily_tokens: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub enum AuthError {
    Invalid,
    Revoked,
    Expired,
}

#[derive(Debug, PartialEq)]
pub enum LimitError {
    Rpm { retry_after_s: u64 },
    DailyTokens,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct UsageRecord {
    pub ts: i64,
    pub key_id: Option<i64>,
    pub endpoint: String,
    pub status: u16,
    pub stream: bool,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    /// Time spent waiting in the queue.
    pub wait_ms: u64,
    /// Total time from arrival to end of response.
    pub duration_ms: u64,
    pub client: String,
    /// Context size of the model at that time.
    pub ctx: Option<u32>,
    /// Old tool results shortened to fit the context.
    pub trimmed: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageRow {
    pub id: i64,
    pub key_name: Option<String>,
    pub key_prefix: Option<String>,
    #[serde(flatten)]
    pub record: UsageRecord,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UsageQuery {
    pub key_id: Option<i64>,
    /// Rows with id < before (pagination, newest first).
    pub before: Option<i64>,
    pub limit: Option<u32>,
}

pub struct KeyStore {
    db: Mutex<Connection>,
    windows: Mutex<HashMap<i64, VecDeque<Instant>>>,
}

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE keys (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    prefix TEXT NOT NULL,
    hash BLOB NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    rpm INTEGER,
    daily_tokens INTEGER,
    last_used_at INTEGER
);
CREATE TABLE usage (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    key_id INTEGER REFERENCES keys(id) ON DELETE SET NULL,
    endpoint TEXT NOT NULL,
    status INTEGER NOT NULL,
    stream INTEGER NOT NULL,
    prompt_tokens INTEGER,
    completion_tokens INTEGER,
    wait_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    client TEXT NOT NULL
);
CREATE INDEX usage_ts ON usage(ts);
CREATE INDEX usage_key_ts ON usage(key_id, ts);
"#, r#"
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
"#, r#"
CREATE TABLE bench (
    id INTEGER PRIMARY KEY,
    ts INTEGER NOT NULL,
    profile_id TEXT NOT NULL,
    profile_name TEXT NOT NULL,
    model TEXT NOT NULL,
    args TEXT NOT NULL,
    runs INTEGER NOT NULL,
    prompt_tokens INTEGER,
    gen_tokens INTEGER,
    load_s REAL,
    prompt_tps REAL,
    gen_tps REAL,
    gen_tps_min REAL,
    gen_tps_max REAL,
    ttft_ms REAL,
    ram_peak_mb INTEGER,
    vram_peak_mb INTEGER,
    error TEXT
);
"#, r#"
ALTER TABLE usage ADD COLUMN ctx INTEGER;
ALTER TABLE usage ADD COLUMN trimmed INTEGER NOT NULL DEFAULT 0;
"#];

impl KeyStore {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let version = conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? as usize;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            conn.execute_batch(sql)?;
            conn.pragma_update(None, "user_version", (i + 1) as i64)?;
        }
        conn.execute("DELETE FROM usage WHERE ts < ?1", [now_ms() - USAGE_RETENTION_DAYS * DAY_MS])?;
        Ok(Self { db: Mutex::new(conn), windows: Mutex::new(HashMap::new()) })
    }

    fn check_params(p: &KeyParams) -> Result<(), String> {
        if p.name.trim().is_empty() {
            return Err("Donnez un nom à la clé.".into());
        }
        if p.name.chars().count() > 100 {
            return Err("Nom trop long (100 caractères max).".into());
        }
        if p.rpm == Some(0) || p.daily_tokens == Some(0) {
            return Err("Une limite à 0 bloquerait la clé : laissez vide pour « illimité ».".into());
        }
        Ok(())
    }

    pub fn create(&self, mut params: KeyParams) -> Result<CreatedKey, String> {
        params.name = params.name.trim().to_string();
        Self::check_params(&params)?;
        if params.expires_at.is_some_and(|e| e <= now_ms()) {
            return Err("La date d'expiration est déjà passée.".into());
        }
        let secret = generate_secret();
        let prefix = format!("{}…", &secret[..KEY_PREFIX.len() + 8]);
        let id = {
            let db = self.db.lock().unwrap();
            db.execute(
                "INSERT INTO keys (name, prefix, hash, created_at, expires_at, rpm, daily_tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    params.name,
                    prefix,
                    hash(&secret),
                    now_ms(),
                    params.expires_at,
                    params.rpm,
                    params.daily_tokens.map(|t| t as i64)
                ],
            )
            .map_err(|e| e.to_string())?;
            db.last_insert_rowid()
        };
        let key = self.get(id)?.ok_or("clé introuvable")?;
        Ok(CreatedKey { key, secret })
    }

    pub fn update(&self, id: i64, mut params: KeyParams) -> Result<KeyInfo, String> {
        params.name = params.name.trim().to_string();
        Self::check_params(&params)?;
        let n = self
            .db
            .lock()
            .unwrap()
            .execute(
                "UPDATE keys SET name = ?2, expires_at = ?3, rpm = ?4, daily_tokens = ?5 WHERE id = ?1",
                params![id, params.name, params.expires_at, params.rpm, params.daily_tokens.map(|t| t as i64)],
            )
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("Clé introuvable.".into());
        }
        self.windows.lock().unwrap().remove(&id);
        self.get(id)?.ok_or_else(|| "Clé introuvable.".into())
    }

    pub fn revoke(&self, id: i64) -> Result<(), String> {
        self.db
            .lock()
            .unwrap()
            .execute("UPDATE keys SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL", params![id, now_ms()])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Delete a revoked or expired key; its usage rows stay (key shown as deleted).
    pub fn delete(&self, id: i64) -> Result<(), String> {
        let n = self
            .db
            .lock()
            .unwrap()
            .execute(
                "DELETE FROM keys WHERE id = ?1 AND (revoked_at IS NOT NULL OR expires_at <= ?2)",
                params![id, now_ms()],
            )
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("Révoquez la clé avant de la supprimer.".into());
        }
        Ok(())
    }

    const SELECT_KEYS: &str = "
        SELECT k.id, k.name, k.prefix, k.created_at, k.expires_at, k.revoked_at, k.rpm, k.daily_tokens,
               k.last_used_at,
               (SELECT COUNT(*) FROM usage u WHERE u.key_id = k.id AND u.ts >= ?1),
               (SELECT COALESCE(SUM(COALESCE(u.prompt_tokens,0) + COALESCE(u.completion_tokens,0)),0)
                  FROM usage u WHERE u.key_id = k.id AND u.ts >= ?1),
               (SELECT COUNT(*) FROM usage u WHERE u.key_id = k.id)
        FROM keys k";

    fn row_to_key(r: &rusqlite::Row) -> rusqlite::Result<KeyInfo> {
        Ok(KeyInfo {
            id: r.get(0)?,
            params: KeyParams {
                name: r.get(1)?,
                expires_at: r.get(4)?,
                rpm: r.get(6)?,
                daily_tokens: r.get::<_, Option<i64>>(7)?.map(|t| t as u64),
            },
            prefix: r.get(2)?,
            created_at: r.get(3)?,
            revoked_at: r.get(5)?,
            last_used_at: r.get(8)?,
            requests_24h: r.get::<_, i64>(9)? as u64,
            tokens_24h: r.get::<_, i64>(10)? as u64,
            requests_total: r.get::<_, i64>(11)? as u64,
        })
    }

    pub fn get(&self, id: i64) -> Result<Option<KeyInfo>, String> {
        let db = self.db.lock().unwrap();
        db.query_row(&format!("{} WHERE k.id = ?2", Self::SELECT_KEYS), params![now_ms() - DAY_MS, id], Self::row_to_key)
            .optional()
            .map_err(|e| e.to_string())
    }

    pub fn list(&self) -> Result<Vec<KeyInfo>, String> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare(&format!("{} ORDER BY k.id DESC", Self::SELECT_KEYS)).map_err(|e| e.to_string())?;
        let rows = st.query_map([now_ms() - DAY_MS], Self::row_to_key).map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }

    pub fn count_active(&self) -> u64 {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM keys WHERE revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?1)",
                [now_ms()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0) as u64
    }

    /// Look up a presented key. Lookup is by SHA-256, so no secret is compared byte by byte.
    pub fn authenticate(&self, secret: &str) -> Result<AuthKey, AuthError> {
        if !secret.starts_with(KEY_PREFIX) || secret.len() != KEY_PREFIX.len() + KEY_LEN {
            return Err(AuthError::Invalid);
        }
        let db = self.db.lock().unwrap();
        let row = db
            .query_row(
                "SELECT id, name, expires_at, revoked_at, rpm, daily_tokens FROM keys WHERE hash = ?1",
                [hash(secret)],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<u32>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten();
        let Some((id, name, expires_at, revoked_at, rpm, daily)) = row else {
            return Err(AuthError::Invalid);
        };
        if revoked_at.is_some() {
            return Err(AuthError::Revoked);
        }
        let now = now_ms();
        if expires_at.is_some_and(|e| e <= now) {
            return Err(AuthError::Expired);
        }
        let _ = db.execute("UPDATE keys SET last_used_at = ?2 WHERE id = ?1", params![id, now]);
        Ok(AuthKey { id, name, rpm, daily_tokens: daily.map(|t| t as u64) })
    }

    /// Count one request against the key's limits (call once per accepted request).
    pub fn check_limits(&self, key: &AuthKey) -> Result<(), LimitError> {
        self.check_limits_at(key, Instant::now())
    }

    fn check_limits_at(&self, key: &AuthKey, now: Instant) -> Result<(), LimitError> {
        if let Some(max) = key.daily_tokens {
            let used: i64 = self
                .db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT COALESCE(SUM(COALESCE(prompt_tokens,0) + COALESCE(completion_tokens,0)),0)
                     FROM usage WHERE key_id = ?1 AND ts >= ?2",
                    params![key.id, now_ms() - DAY_MS],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if used as u64 >= max {
                return Err(LimitError::DailyTokens);
            }
        }
        if let Some(rpm) = key.rpm {
            let minute = Duration::from_secs(60);
            let mut w = self.windows.lock().unwrap();
            let q = w.entry(key.id).or_default();
            while q.front().is_some_and(|t| now.duration_since(*t) >= minute) {
                q.pop_front();
            }
            if q.len() >= rpm as usize {
                let wait = minute.saturating_sub(now.duration_since(*q.front().unwrap()));
                return Err(LimitError::Rpm { retry_after_s: wait.as_secs().max(1) });
            }
            q.push_back(now);
        }
        Ok(())
    }

    /// The shared SQLite connection (benchmark results live in the same file).
    pub fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap()
    }

    /// Small key/value settings stored next to the keys (e.g. admin password hash).
    pub fn meta_get(&self, key: &str) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<(), String> {
        self.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [key, value],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    pub fn log(&self, r: &UsageRecord) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT INTO usage (ts, key_id, endpoint, status, stream, prompt_tokens, completion_tokens,
                                wait_ms, duration_ms, client, ctx, trimmed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                r.ts,
                r.key_id,
                r.endpoint,
                r.status,
                r.stream,
                r.prompt_tokens.map(|t| t as i64),
                r.completion_tokens.map(|t| t as i64),
                r.wait_ms as i64,
                r.duration_ms as i64,
                r.client,
                r.ctx,
                r.trimmed as i64
            ],
        );
    }

    /// `(tokens used, context size)` of the latest request with known figures.
    pub fn last_context(&self) -> Option<(u64, u32)> {
        self.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT prompt_tokens + COALESCE(completion_tokens, 0), ctx FROM usage
                 WHERE ctx IS NOT NULL AND prompt_tokens IS NOT NULL ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn usage(&self, q: &UsageQuery) -> Result<Vec<UsageRow>, String> {
        let limit = q.limit.unwrap_or(100).min(1000);
        let db = self.db.lock().unwrap();
        let mut st = db
            .prepare(
                "SELECT u.id, k.name, k.prefix, u.ts, u.key_id, u.endpoint, u.status, u.stream, u.prompt_tokens,
                        u.completion_tokens, u.wait_ms, u.duration_ms, u.client, u.ctx, u.trimmed
                 FROM usage u LEFT JOIN keys k ON k.id = u.key_id
                 WHERE (?1 IS NULL OR u.key_id = ?1) AND (?2 IS NULL OR u.id < ?2)
                 ORDER BY u.id DESC LIMIT ?3",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![q.key_id, q.before, limit], |r| {
                Ok(UsageRow {
                    id: r.get(0)?,
                    key_name: r.get(1)?,
                    key_prefix: r.get(2)?,
                    record: UsageRecord {
                        ts: r.get(3)?,
                        key_id: r.get(4)?,
                        endpoint: r.get(5)?,
                        status: r.get(6)?,
                        stream: r.get(7)?,
                        prompt_tokens: r.get::<_, Option<i64>>(8)?.map(|t| t as u64),
                        completion_tokens: r.get::<_, Option<i64>>(9)?.map(|t| t as u64),
                        wait_ms: r.get::<_, i64>(10)? as u64,
                        duration_ms: r.get::<_, i64>(11)? as u64,
                        client: r.get(12)?,
                        ctx: r.get(13)?,
                        trimmed: r.get::<_, i64>(14)? as u64,
                    },
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(name: &str) -> KeyParams {
        KeyParams { name: name.into(), ..Default::default() }
    }

    #[test]
    fn secrets_are_well_formed_and_unique() {
        let a = generate_secret();
        let b = generate_secret();
        assert_ne!(a, b);
        assert_eq!(a.len(), 4 + 43);
        assert!(a.starts_with("llx-"));
        assert!(a[4..].bytes().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn create_stores_only_hash_and_authenticates() {
        let s = KeyStore::in_memory();
        let c = s.create(params("  laptop ")).unwrap();
        assert_eq!(c.key.params.name, "laptop");
        assert!(c.key.prefix.starts_with(&c.secret[..12]));
        assert!(!c.key.prefix.contains(&c.secret[12..]));
        // the secret itself is nowhere in the database
        let n: i64 = s
            .db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM keys WHERE name = ?1 OR prefix = ?1", [&c.secret], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);

        let k = s.authenticate(&c.secret).unwrap();
        assert_eq!(k.id, c.key.id);
        assert!(s.get(k.id).unwrap().unwrap().last_used_at.is_some());

        let mut wrong = c.secret.clone();
        // Always a different last character: the random key may already end with 'x'.
        let last = wrong.pop();
        wrong.push(if last == Some('x') { 'y' } else { 'x' });
        assert_eq!(s.authenticate(&wrong), Err(AuthError::Invalid));
        assert_eq!(s.authenticate("sk-whatever"), Err(AuthError::Invalid));
    }

    #[test]
    fn revoke_expire_delete() {
        let s = KeyStore::in_memory();
        let c = s.create(params("a")).unwrap();
        assert!(s.delete(c.key.id).is_err(), "active key cannot be deleted");
        s.revoke(c.key.id).unwrap();
        assert_eq!(s.authenticate(&c.secret), Err(AuthError::Revoked));
        assert_eq!(s.count_active(), 0);
        s.delete(c.key.id).unwrap();
        assert!(s.list().unwrap().is_empty());

        let e = s.create(KeyParams { expires_at: Some(now_ms() + 50), ..params("b") }).unwrap();
        assert!(s.authenticate(&e.secret).is_ok());
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(s.authenticate(&e.secret), Err(AuthError::Expired));

        assert!(s.create(KeyParams { expires_at: Some(now_ms() - 1), ..params("c") }).is_err());
        assert!(s.create(params(" ")).is_err());
        assert!(s.create(KeyParams { rpm: Some(0), ..params("d") }).is_err());
    }

    #[test]
    fn rpm_sliding_window() {
        let s = KeyStore::in_memory();
        let c = s.create(KeyParams { rpm: Some(2), ..params("a") }).unwrap();
        let k = s.authenticate(&c.secret).unwrap();
        let t0 = Instant::now();
        assert!(s.check_limits_at(&k, t0).is_ok());
        assert!(s.check_limits_at(&k, t0 + Duration::from_secs(10)).is_ok());
        assert_eq!(
            s.check_limits_at(&k, t0 + Duration::from_secs(20)),
            Err(LimitError::Rpm { retry_after_s: 40 })
        );
        // first request leaves the window after 60 s
        assert!(s.check_limits_at(&k, t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn daily_tokens_and_usage_log() {
        let s = KeyStore::in_memory();
        let c = s.create(KeyParams { daily_tokens: Some(100), ..params("a") }).unwrap();
        let k = s.authenticate(&c.secret).unwrap();
        let rec = |p, comp| UsageRecord {
            ts: now_ms(),
            key_id: Some(k.id),
            endpoint: "/v1/chat/completions".into(),
            status: 200,
            prompt_tokens: Some(p),
            completion_tokens: Some(comp),
            ..Default::default()
        };
        s.log(&rec(30, 40));
        assert!(s.check_limits(&k).is_ok());
        s.log(&rec(10, 20));
        assert_eq!(s.check_limits(&k), Err(LimitError::DailyTokens));
        // old usage does not count
        s.log(&UsageRecord { ts: now_ms() - 2 * DAY_MS, ..rec(1, 1) });

        let info = s.get(k.id).unwrap().unwrap();
        assert_eq!((info.requests_24h, info.tokens_24h, info.requests_total), (2, 100, 3));

        let rows = s.usage(&UsageQuery { limit: Some(2), ..Default::default() }).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key_name.as_deref(), Some("a"));
        let older = s.usage(&UsageQuery { before: Some(rows[1].id), ..Default::default() }).unwrap();
        assert_eq!(older.len(), 1);

        // deleted key: usage rows remain, without name
        s.revoke(k.id).unwrap();
        s.delete(k.id).unwrap();
        let rows = s.usage(&UsageQuery::default()).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].key_name.is_none() && rows[0].record.key_id.is_none());
    }

    #[test]
    fn reopens_existing_database() {
        let dir = std::env::temp_dir().join(format!("llmix-keys-{}", std::process::id()));
        let path = dir.join("llmix.db");
        let secret = KeyStore::open(&path).unwrap().create(params("a")).unwrap().secret;
        let s = KeyStore::open(&path).unwrap();
        assert!(s.authenticate(&secret).is_ok());
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }
}
