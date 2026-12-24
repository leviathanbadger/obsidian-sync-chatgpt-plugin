//! Persistent memoization of bounded results for local indexing workers.
pub mod budget;
mod comments;
mod journal;
pub use journal::JournalStore;
mod key;
mod stats;
#[cfg(test)]
mod tests;

use std::time::Duration;

pub use key::{CacheKey, KeyPrefix};
use redis::{Client, Connection, cmd};
pub use stats::RedisStats;
use thiserror::Error;
use uuid::Uuid;

const TIMEOUT: Duration = Duration::from_secs(2);
const MAX_BYTES: usize = 64 * 1024;
const LEASE_SECONDS: u64 = 600;

// Publish or release only the caller's own reservation. A late worker
// cannot overwrite a result from a newer attempt after its lease expires.
const FINISH: &str = r#"
if redis.call('GETRANGE', KEYS[1], 0, #ARGV[1]) ~= ARGV[1] then return 0 end
if ARGV[2] == '' then
    redis.call('DEL', KEYS[1])
elseif tonumber(ARGV[3]) > 0 then
    redis.call('SET', KEYS[1], ARGV[2], 'EX', ARGV[3])
else
    redis.call('SET', KEYS[1], ARGV[2])
end
return 1
"#;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CacheError {
    #[error("No result cache configured")]
    Disabled,
    #[error("Cache unavailable")]
    Unavailable,
    #[error("Another worker owns this calculation")]
    Busy,
    #[error("Result missing, invalid or too large")]
    Invalid,
    #[error("Cache reservation expired")]
    Expired,
}

impl From<redis::RedisError> for CacheError {
    fn from(_: redis::RedisError) -> Self {
        // Redis errors can contain command arguments and response text.
        Self::Unavailable
    }
}

#[derive(Clone)]
pub struct ResultCache(Client);

/// A miss can be computed only after acquiring its own expiring lease.
pub enum Entry {
    Cached(String),
    Reserved(Reservation),
}

/// Publish once, or release with None if the computation failed.
#[must_use]
pub struct Reservation {
    cache: ResultCache,
    key: String,
    owner: String,
}

/// Which limit would be exceeded and the time until the next UTC day.
#[derive(Debug, PartialEq, Eq)]
pub enum DailyLimit {
    Attempts(Duration),
    Units(Duration),
}

impl ResultCache {
    /// Only for tests/redis_cache.py's disposable loopback instance.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_instance() -> Self {
        let port: u16 = std::env::var("TEST_REDIS_PORT").unwrap().parse().unwrap();
        Self(Client::open(format!("redis://127.0.0.1:{port}")).unwrap())
    }

    /// Use the authenticated Helm Service when configured, otherwise the explicit local socket.
    pub fn configured() -> Result<Self, CacheError> {
        if let Ok(host) = std::env::var("OBSIDIAN_CACHE_HOST") {
            let password = std::fs::read_to_string("/run/redis-auth/password")
                .map_err(|_| CacheError::Unavailable)?;
            if host.is_empty()
                || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || password.len() != 64
                || !password.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                return Err(CacheError::Invalid);
            }
            return Ok(Self(Client::open(format!(
                "redis://:{password}@{host}:6379/"
            ))?));
        }
        let path = std::env::var("OBSIDIAN_CACHE_SOCKET").map_err(|_| CacheError::Disabled)?;
        if !path.starts_with('/') || path.contains(['?', '#']) {
            return Err(CacheError::Unavailable);
        }
        Ok(Self(Client::open(format!("redis+unix://{path}"))?))
    }

    fn connect(&self) -> Result<Connection, CacheError> {
        let connection = self.0.get_connection_with_timeout(TIMEOUT)?;
        connection.set_read_timeout(Some(TIMEOUT))?;
        connection.set_write_timeout(Some(TIMEOUT))?;
        Ok(connection)
    }

    /// Reserve both an attempt and its cost, or neither. Even without a
    /// cost limit, track units so a mid-day settings change preserves usage.
    /// Errors and timeouts do not refund a reservation.
    pub fn spend_daily(
        &self,
        key: &CacheKey,
        max_attempts: u32,
        units: u32,
        max_units: Option<u32>,
    ) -> Result<Option<DailyLimit>, CacheError> {
        const SPEND: &str = r#"
local now = tonumber(redis.call('TIME')[1])
local wait = 86400 - now % 86400
local count = tonumber(redis.call('GET', KEYS[1]) or '0')
local spent = tonumber(redis.call('GET', KEYS[2]) or '0')
local total = spent + tonumber(ARGV[2])
if count >= tonumber(ARGV[1]) then return wait end
if ARGV[3] ~= '' and total > tonumber(ARGV[3]) then return -wait end
redis.call('MSET', KEYS[1], count + 1, KEYS[2], total)
redis.call('EXPIREAT', KEYS[1], now + wait)
redis.call('EXPIREAT', KEYS[2], now + wait)
return 0
"#;
        let wait: i64 = cmd("EVAL")
            .arg(SPEND)
            .arg(2)
            .arg(format!("daily:{}", key.0))
            .arg(format!("daily-units:{}", key.0))
            .arg(max_attempts)
            .arg(units)
            .arg(max_units.map(|v| v.to_string()).unwrap_or_default())
            .query(&mut self.connect()?)?;
        let reset = Duration::from_secs(wait.unsigned_abs());
        Ok(match wait {
            0 => None,
            1.. => Some(DailyLimit::Attempts(reset)),
            _ => Some(DailyLimit::Units(reset)),
        })
    }

    pub fn healthy(&self) -> bool {
        self.connect().is_ok_and(|mut connection| {
            cmd("PING")
                .query::<String>(&mut connection)
                .is_ok_and(|value| value == "PONG")
        })
    }

    /// Run on a blocking worker, outside the index lock. The computation must
    /// finish within ten minutes. Return None on failure. Only successes persist.
    pub fn get_or_compute(
        &self,
        key: &CacheKey,
        compute: impl FnOnce() -> Option<String>,
    ) -> Result<String, CacheError> {
        self.get_or_compute_with_ttl(key, None, compute)
    }

    /// Expiration is applied atomically on publication. Cache hits never extend it.
    pub fn get_or_compute_with_ttl(
        &self,
        key: &CacheKey,
        seconds: Option<std::num::NonZeroU64>,
        compute: impl FnOnce() -> Option<String>,
    ) -> Result<String, CacheError> {
        match self.reserve(key)? {
            Entry::Cached(value) => Ok(value),
            Entry::Reserved(lease) => lease.finish(compute(), seconds),
        }
    }

    /// Read without holding a lease during a batching window.
    pub fn get(&self, key: &CacheKey) -> Result<Option<String>, CacheError> {
        lookup(&mut self.connect()?, key)
    }

    /// Recheck the result and acquire a lease immediately before computing.
    pub fn reserve(&self, key: &CacheKey) -> Result<Entry, CacheError> {
        let mut connection = self.connect()?;
        // Reads still work at the noeviction memory limit, even when Redis
        // refuses all writes. Make a reservation only on a miss.
        if let Some(value) = lookup(&mut connection, key)? {
            return Ok(Entry::Cached(value));
        }
        let owner = format!("pending:{}", Uuid::new_v4());
        // Never ask SET to return the previous, potentially unbounded value.
        let acquired: Option<String> = cmd("SET")
            .arg(&key.0)
            .arg(&owner)
            .arg("NX")
            .arg("EX")
            .arg(LEASE_SECONDS)
            .query(&mut connection)?;
        if acquired.as_deref() != Some("OK") {
            // A competing writer won. An empty or expired entry does not
            // grant ownership and must never start a paid computation.
            return lookup(&mut connection, key)?
                .map(Entry::Cached)
                .ok_or(CacheError::Busy);
        }
        Ok(Entry::Reserved(Reservation {
            cache: self.clone(),
            key: key.0.clone(),
            owner,
        }))
    }
}

impl Reservation {
    pub fn finish(
        self,
        result: Option<String>,
        seconds: Option<std::num::NonZeroU64>,
    ) -> Result<String, CacheError> {
        let result = result.filter(|s| valid(s));
        let encoded = result
            .as_ref()
            .map(|s| format!("ready:{s}"))
            .unwrap_or_default();
        let published: bool = cmd("EVAL")
            .arg(FINISH)
            .arg(1)
            .arg(self.key)
            .arg(self.owner)
            .arg(encoded)
            .arg(seconds.map_or(0, |s| s.get()))
            .query(&mut self.cache.connect()?)?;
        if !published {
            return Err(CacheError::Expired);
        }
        result.ok_or(CacheError::Invalid)
    }
}

fn lookup(connection: &mut Connection, key: &CacheKey) -> Result<Option<String>, CacheError> {
    const LIMIT: usize = MAX_BYTES + "ready:".len();
    // Inclusive end fetches one extra byte to distinguish an oversized value
    // from an exact fit. Check bytes before interpreting the UTF-8 payload.
    let bytes: Vec<u8> = cmd("GETRANGE")
        .arg(&key.0)
        .arg(0)
        .arg(LIMIT)
        .query(connection)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > LIMIT {
        return Err(CacheError::Invalid);
    }
    decode(std::str::from_utf8(&bytes).map_err(|_| CacheError::Invalid)?).map(Some)
}

fn decode(value: &str) -> Result<String, CacheError> {
    if value.starts_with("pending:") {
        return Err(CacheError::Busy);
    }
    value
        .strip_prefix("ready:")
        .filter(|s| valid(s))
        .map(str::to_owned)
        .ok_or(CacheError::Invalid)
}

fn valid(value: &str) -> bool {
    value.len() <= MAX_BYTES && !value.trim().is_empty()
}
