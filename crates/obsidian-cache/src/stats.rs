use super::{CacheError, ResultCache, cmd};

/// Only numeric server-wide statistics leave the socket boundary.
#[derive(Debug)]
pub struct RedisStats {
    pub memory: u64,
    pub max_memory: u64,
    pub clients: u64,
    pub keys: u64,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub commands: u64,
    pub aof_write_ok: bool,
}

impl ResultCache {
    pub fn stats(&self) -> Result<RedisStats, CacheError> {
        let mut connection = self.connect()?;
        let info: String = cmd("INFO")
            .arg(&["memory", "stats", "clients", "persistence"][..])
            .query(&mut connection)?;
        RedisStats::parse(&info, cmd("DBSIZE").query(&mut connection)?)
    }
}

impl RedisStats {
    fn parse(info: &str, keys: u64) -> Result<Self, CacheError> {
        let field = |key: &str| {
            info.lines()
                .filter_map(|line| line.split_once(':'))
                .find_map(|(name, value)| (name == key).then_some(value))
                .ok_or(CacheError::Invalid)
        };
        let number = |key| field(key)?.parse::<u64>().map_err(|_| CacheError::Invalid);
        Ok(Self {
            keys,
            clients: number("connected_clients")?,
            memory: number("used_memory")?,
            max_memory: number("maxmemory")?,
            commands: number("total_commands_processed")?,
            hits: number("keyspace_hits")?,
            misses: number("keyspace_misses")?,
            evictions: number("evicted_keys")?,
            aof_write_ok: field("aof_last_write_status")? == "ok",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_or_invalid_stats_are_not_reported_as_zero() {
        let info = "# Stats\r\n\
                    used_memory:250\r\n\
                    maxmemory:1000\r\n\
                    connected_clients:2\r\n\
                    keyspace_hits:5\r\n\
                    keyspace_misses:4\r\n\
                    evicted_keys:3\r\n\
                    total_commands_processed:99\r\n\
                    aof_last_write_status:err\r\n";
        let data = RedisStats::parse(info, 42).unwrap();
        assert_eq!((data.memory, data.keys, data.hits), (250, 42, 5));
        assert!(!data.aof_write_ok);
        assert!(RedisStats::parse("", 0).is_err());
        assert!(RedisStats::parse(&info.replace("250", "invalid"), 0).is_err());
    }
}
