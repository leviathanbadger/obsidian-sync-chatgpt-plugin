//! A single writer per vault. Update the replay window and its file baseline
//! together, including when retrying a save whose response was lost.
use super::{CacheError, KeyPrefix, ResultCache, Uuid, cmd};
use std::collections::HashMap;

pub struct JournalStore {
    cache: ResultCache,
    key: String,
    previous: String,
    owner: String,
}

impl ResultCache {
    pub fn open_journal(
        &self,
        vault: &str,
    ) -> Result<(JournalStore, HashMap<String, Vec<u8>>), CacheError> {
        let digest = KeyPrefix::new(&[b"journal"]).key(vault.as_bytes());
        let key = format!(
            "obsidian:journal:v1:{}",
            digest.0.rsplit(':').next().unwrap()
        );
        let mut fields: HashMap<String, Vec<u8>> =
            cmd("HGETALL").arg(&key).query(&mut self.connect()?)?;
        let previous = match fields.remove("owner") {
            Some(raw) => String::from_utf8(raw).map_err(|_| CacheError::Invalid)?,
            None if fields.is_empty() => String::new(),
            None => return Err(CacheError::Invalid),
        };
        Ok((
            JournalStore {
                cache: self.clone(),
                key,
                previous,
                owner: Uuid::new_v4().to_string(),
            },
            fields,
        ))
    }
}

impl JournalStore {
    /// Empty values remove fields. On a full rescan discard obsolete files.
    pub fn save(&mut self, reset: bool, fields: &[(String, Vec<u8>)]) -> Result<(), CacheError> {
        const SAVE: &str = r#"
local current = redis.call('HGET', KEYS[1], 'owner') or ''
if current ~= ARGV[1] and current ~= ARGV[2] then return 0 end
redis.call('HSET', KEYS[1], 'owner', ARGV[2])
if ARGV[3] == '1' then
    for _, field in ipairs(redis.call('HKEYS', KEYS[1])) do
        if string.sub(field, 1, 5) == 'file:' then redis.call('HDEL', KEYS[1], field) end
    end
end
for i=4,#ARGV,2 do
    if ARGV[i+1] == '' then redis.call('HDEL', KEYS[1], ARGV[i])
    else redis.call('HSET', KEYS[1], ARGV[i], ARGV[i+1]) end
end
return 1
"#;
        let mut command = cmd("EVAL");
        command
            .arg(SAVE)
            .arg(1)
            .arg(&self.key)
            .arg(&self.previous)
            .arg(&self.owner)
            .arg(u8::from(reset));
        for (key, value) in fields {
            if key == "owner" {
                return Err(CacheError::Invalid);
            }
            command.arg(key).arg(value);
        }
        if !command.query::<bool>(&mut self.cache.connect()?)? {
            return Err(CacheError::Busy);
        }
        self.previous = std::mem::replace(&mut self.owner, Uuid::new_v4().to_string());
        Ok(())
    }
}
