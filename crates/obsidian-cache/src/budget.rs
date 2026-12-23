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
        const RESERVE: &str = r#"
local now=tonumber(redis.call('TIME')[1])
local field=ARGV[1]
for i,k in ipairs(KEYS) do
  if tonumber(redis.call('HGET',k,field) or '0') >= tonumber(ARGV[3+i]) or
     tonumber(redis.call('HGET',k,'video_seconds') or '0') + tonumber(ARGV[2]) > tonumber(ARGV[5+i]) or
     tonumber(redis.call('HGET',k,'estimated_micros') or '0') + tonumber(ARGV[3]) > tonumber(ARGV[7+i]) then return 0 end
end
for _,k in ipairs(KEYS) do
  redis.call('HINCRBY',k,field,1)
  redis.call('HINCRBY',k,'video_seconds',ARGV[2])
  redis.call('HINCRBY',k,'estimated_micros',ARGV[3])
  redis.call('EXPIREAT',k,now+86400-now%86400)
end
return 1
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
        let ok = cmd("EVAL")
            .arg(RESERVE)
            .arg(2)
            .arg(GLOBAL)
            .arg(&self.scope)
            .arg(field)
            .arg(seconds)
            .arg(cost)
            .arg(a)
            .arg(b)
            .arg(g.video_seconds)
            .arg(p.video_seconds)
            .arg(g.estimated_micros)
            .arg(p.estimated_micros)
            .query::<i32>(&mut conn)
            .map_err(|_| "cache_unavailable")?;
        if ok == 1 { Ok(()) } else { Err("daily_limit") }
    }
}
