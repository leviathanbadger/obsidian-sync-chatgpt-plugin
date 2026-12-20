//! Durable, non-expiring snapshots. Deliberately separate from memoization
//! and its leases. Never overwrite a newer snapshot after an ambiguous timeout.
use super::{CacheError, KeyPrefix, ResultCache, cmd};

const LIMIT: usize = 8 * 1024 * 1024;

fn key(vault: &str) -> String {
    let digest = KeyPrefix::new(&[b"comments"]).key(vault.as_bytes());
    format!(
        "obsidian:comments:v1:{}",
        digest.0.rsplit(':').next().unwrap()
    )
}

impl ResultCache {
    pub fn load_comments(&self, vault: &str) -> Result<String, CacheError> {
        let raw: String = cmd("GETRANGE")
            .arg(key(vault))
            .arg(0)
            .arg(LIMIT)
            .query(&mut self.connect()?)?;
        if raw.len() > LIMIT {
            return Err(CacheError::Invalid);
        }
        Ok(raw)
    }

    pub fn save_comments(&self, vault: &str, previous: &str, data: &str) -> Result<(), CacheError> {
        if data.len() > LIMIT {
            return Err(CacheError::Invalid);
        }
        const SAVE: &str = r#"
local current = redis.call('GET', KEYS[1]) or ''
if current == ARGV[2] then return 1 end
if current ~= ARGV[1] then return 0 end
redis.call('SET', KEYS[1], ARGV[2])
return 1
"#;
        let saved: bool = cmd("EVAL")
            .arg(SAVE)
            .arg(1)
            .arg(key(vault))
            .arg(previous)
            .arg(data)
            .query(&mut self.connect()?)?;
        if !saved {
            return Err(CacheError::Busy);
        }
        Ok(())
    }
}
