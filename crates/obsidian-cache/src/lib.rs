//! Persistent memoization of bounded results for local indexing workers.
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

impl ResultCache {
    /// No fallback to a network listener or an unguarded paid computation.
    pub fn configured() -> Result<Self, CacheError> {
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
        let mut connection = self.connect()?;
        // Reads still work at the noeviction memory limit, even when Redis
        // refuses all writes. Make a reservation only on a miss.
        if let Some(value) = lookup(&mut connection, key)? {
            return Ok(value);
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
            return lookup(&mut connection, key)?.ok_or(CacheError::Busy);
        }
        drop(connection);
        let result = compute().filter(|s| valid(s));
        let encoded = result
            .as_ref()
            .map(|s| format!("ready:{s}"))
            .unwrap_or_default();
        let published: bool = cmd("EVAL")
            .arg(FINISH)
            .arg(1)
            .arg(&key.0)
            .arg(owner)
            .arg(encoded)
            .arg(seconds.map_or(0, |s| s.get()))
            .query(&mut self.connect()?)?;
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
