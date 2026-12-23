//! Atomic UTC day reservations shared by all media workers. Count attempts
//! only after a cache miss. A failed or ambiguous call is never refunded.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Rates {
    pub image: u32,
    pub video: u32,
    pub video_second: u32,
    pub moderation: u32,
    pub classifier: u32,
    pub metadata: u32,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Limits {
    pub images: u32,
    pub videos: u32,
    pub video_seconds: u32,
    pub moderation: u32,
    pub classifiers: u32,
    pub metadata: u32,
    pub estimated_micros: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            images: 200,
            videos: 60,
            video_seconds: 21600,
            moderation: 500,
            classifiers: 100,
            metadata: 1000,
            estimated_micros: u32::MAX,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Call {
    Image,
    Video(u32),
    Moderation,
    Classifier,
    Metadata,
}

#[derive(Clone)]
pub struct Meter {
    cache: ResultCache,
    scope: String,
    pub global: Limits,
    pub limits: Limits,
    pub rates: Rates,
}
const GLOBAL: &str = "media:usage:global";
impl Meter {
    pub fn new(
        cache: ResultCache,
        scope: &str,
        global: Limits,
        limits: Limits,
        rates: Rates,
    ) -> Self {
        Self {
            cache,
            scope: format!("media:usage:{}", CacheKey::new(scope, "media", "v1", b"").0),
            global,
            limits,
            rates,
        }
    }

    pub fn usage(
        &self,
        global: bool,
    ) -> Result<std::collections::BTreeMap<String, u64>, CacheError> {
        Ok(cmd("HGETALL")
            .arg(if global { GLOBAL } else { &self.scope })
            .query(&mut self.cache.connect()?)?)
    }

    pub fn reserve(&self, call: Call) -> Result<(), &'static str> {
        match self.reserve_inner(call, None)? {
            Some(DailyLimit::Units(_)) => Err("daily_duration_limit"),
            Some(DailyLimit::Attempts(_)) => Err("daily_limit"),
            None => Ok(()),
        }
    }

    /// Preserve the per-source counters used before service extraction.
    /// A rejection at any level must leave all other levels unchanged.
    pub fn reserve_video(
        &self,
        seconds: u32,
        legacy: &CacheKey,
        attempts: u32,
        units: u32,
    ) -> Result<Option<DailyLimit>, &'static str> {
        self.reserve_inner(Call::Video(seconds), Some((legacy, attempts, units)))
    }

    fn reserve_inner(
        &self,
        call: Call,
        legacy: Option<(&CacheKey, u32, u32)>,
    ) -> Result<Option<DailyLimit>, &'static str> {
        const RESERVE: &str = r#"
local now=tonumber(redis.call('TIME')[1])
local field=ARGV[1]
local wait=86400-now%86400
for i=1,2 do
  local k=KEYS[i]
  if tonumber(ARGV[2])>0 and tonumber(redis.call('HGET',k,'video_seconds') or '0') + tonumber(ARGV[2]) > tonumber(ARGV[5+i]) then return -wait end
  if tonumber(redis.call('HGET',k,field) or '0') >= tonumber(ARGV[3+i]) or
     tonumber(redis.call('HGET',k,'estimated_micros') or '0') + tonumber(ARGV[3]) > tonumber(ARGV[7+i]) then return wait end
end
if #KEYS==4 then
  local n=tonumber(redis.call('GET',KEYS[3]) or '0')
  local total=tonumber(redis.call('GET',KEYS[4]) or '0')+tonumber(ARGV[2])
  if n>=tonumber(ARGV[10]) then return wait end
  if total>tonumber(ARGV[11]) then return -wait end
  redis.call('MSET',KEYS[3],n+1,KEYS[4],total)
  redis.call('EXPIREAT',KEYS[3],now+wait)
  redis.call('EXPIREAT',KEYS[4],now+wait)
end
for i=1,2 do
  local k=KEYS[i]
  redis.call('HINCRBY',k,field,1)
  redis.call('HINCRBY',k,'video_seconds',ARGV[2])
  redis.call('HINCRBY',k,'estimated_micros',ARGV[3])
  redis.call('EXPIREAT',k,now+86400-now%86400)
end
return 0
"#;
        let (g, p, r) = (self.global, self.limits, self.rates);
        let (field, seconds, cost, a, b) = match call {
            Call::Image => ("images", 0, r.image, g.images, p.images),
            Call::Video(s) => ("videos", s, r.video, g.videos, p.videos),
            Call::Metadata => ("metadata", 0, r.metadata, g.metadata, p.metadata),
            Call::Classifier => ("classifiers", 0, r.classifier, g.classifiers, p.classifiers),
            Call::Moderation => ("moderation", 0, r.moderation, g.moderation, p.moderation),
        };
        let cost = u64::from(cost) + u64::from(seconds) * u64::from(r.video_second);
        let mut conn = self.cache.connect().map_err(|_| "cache_unavailable")?;
        let mut command = cmd("EVAL");
        command
            .arg(RESERVE)
            .arg(if legacy.is_some() { 4 } else { 2 })
            .arg(GLOBAL)
            .arg(&self.scope);
        if let Some((key, _, _)) = legacy {
            command
                .arg(format!("daily:{}", key.0))
                .arg(format!("daily-units:{}", key.0));
        }
        command
            .arg(field)
            .arg(seconds)
            .arg(cost)
            .arg(a)
            .arg(b)
            .arg(g.video_seconds)
            .arg(p.video_seconds)
            .arg(g.estimated_micros)
            .arg(p.estimated_micros);
        if let Some((_, attempts, units)) = legacy {
            command.arg(attempts).arg(units);
        }
        let wait = command
            .query::<i64>(&mut conn)
            .map_err(|_| "cache_unavailable")?;
        let delay = Duration::from_secs(wait.unsigned_abs());
        Ok(match wait {
            0 => None,
            1.. => Some(DailyLimit::Attempts(delay)),
            _ => Some(DailyLimit::Units(delay)),
        })
    }
}
