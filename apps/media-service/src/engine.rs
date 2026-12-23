use base64::{Engine as _, prelude::BASE64_STANDARD};
use media_client::{Input, Operation, Report, Request};
use obsidian_cache::{
    ResultCache,
    budget::{Limits, Meter, Rates},
};
use obsidian_images::{Analyzer, Moderator, Picture};
use obsidian_markdown::VideoId;
use obsidian_vaults::write_policy::{MediaReview, Moderation};
use obsidian_videos::{Attempt, Fetcher};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub limits: Limits,
    pub profiles: BTreeMap<String, Profile>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Profile {
    cache_namespace: Option<String>,
    image: Option<obsidian_images::Settings>,
    #[serde(default)]
    youtube: bool,
    video: Option<obsidian_videos::Settings>,
    #[serde(default)]
    moderation: Moderation,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    rates: Rates,
    invalidate_image_cache: Option<bool>,
}

pub struct Engine {
    scope: String,
    images: Option<Analyzer>,
    videos: Option<Fetcher>,
    screening: Moderation,
    moderator: Option<Moderator>,
    pub meter: Meter,
}
pub type Engines = BTreeMap<String, Engine>;

pub fn build(config: &[u8], cache: &ResultCache) -> Result<Engines, &'static str> {
    let cfg: Config = yaml_serde::from_slice(config).map_err(|_| "Invalid media configuration")?;
    let mut all = Engines::new();
    let mut namespaces = BTreeSet::new();
    for (name, p) in cfg.profiles {
        let scope = p.cache_namespace.unwrap_or_else(|| name.clone());
        if name == "global"
            || !valid_profile(&name)
            || scope.trim().is_empty()
            || !namespaces.insert(scope.clone())
            || p.video.is_some() && !p.youtube
            || !p.moderation.valid(MediaReview {
                videos: p.video.is_some(),
                ..Default::default()
            })
        {
            return Err("Invalid media profile, namespace or moderation settings");
        }
        let meter = Meter::new(cache.clone(), &scope, cfg.limits, p.limits, p.rates);
        let openai = std::path::PathBuf::from("/keys/openai/apiKey");
        let mut images = None;
        if let Some(options) = p.image {
            let mut a = Analyzer::new(
                BTreeMap::from([(scope.clone(), options)]),
                openai.clone(),
                p.invalidate_image_cache.unwrap_or(true),
            )?;
            a.meter = Some(meter.clone());
            images = Some(a);
        }
        let mut videos = None;
        if p.youtube {
            let mut f = Fetcher::new("/keys/youtube/apiKey".into())?;
            f.meter = Some(meter.clone());
            if let Some(options) = p.video {
                let mut a = obsidian_videos::Analyzer::new(
                    BTreeMap::from([(scope.clone(), options)]),
                    "/keys/gemini/apiKey".into(),
                )?;
                a.meter = Some(meter.clone());
                f.analyzer = Some(a);
            }
            videos = Some(f);
        }
        let mut moderator = None;
        if p.moderation.enabled {
            let mut m = Moderator::new(&scope, p.moderation.clone(), openai)?;
            m.meter = Some(meter.clone());
            moderator = Some(m);
        }
        all.insert(
            name,
            Engine {
                scope,
                images,
                videos,
                moderator,
                screening: p.moderation,
                meter,
            },
        );
    }
    Ok(all)
}

fn valid_profile(name: &str) -> bool {
    (1..=96).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub fn valid(op: Operation, request: &Request) -> bool {
    if request.max_wait_seconds > 30 || !valid_profile(&request.profile) {
        return false;
    }
    if request.moderate
        && !matches!(
            op,
            Operation::Image | Operation::Video | Operation::Moderate
        )
    {
        return false;
    }
    match (&request.input, op) {
        (Input::Text { text }, Operation::Moderate) => {
            !text.trim().is_empty() && text.len() <= 16384
        }
        (
            Input::Image { base64, mime },
            Operation::Image | Operation::Inspect | Operation::Moderate,
        ) => {
            matches!(
                mime.as_str(),
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ) && !base64.is_empty()
                && base64.len() <= 11_184_812
        }
        (Input::Url { url }, Operation::Image) => {
            !request.moderate
                && url.len() <= 8192
                && url::Url::parse(url).is_ok_and(|u| {
                    matches!(u.scheme(), "http" | "https")
                        && u.username().is_empty()
                        && u.password().is_none()
                        && obsidian_images::Source::Remote(url.clone())
                            .can_analyze(&Default::default())
                })
        }
        (
            Input::Youtube { ids },
            Operation::Video | Operation::Metadata | Operation::CachedMetadata,
        ) => {
            (1..=if op == Operation::Video { 1 } else { 50 }).contains(&ids.len())
                && ids.iter().enumerate().all(|(i, id)| {
                    id.len() == 11
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                        && !ids[..i].contains(id)
                })
        }
        _ => false,
    }
}

impl Engine {
    pub fn capabilities(&self) -> Value {
        json!({"images":self.images.is_some(),"youtube":self.videos.is_some(),"video":self.videos.as_ref().is_some_and(|f|f.analyzer.is_some()),"moderation":self.moderator.is_some(),"limits":self.meter.limits,"rates":self.meter.rates})
    }
    pub fn process(&mut self, op: Operation, r: Request) -> Report {
        let mut report = Report::default();
        let screening = r.moderate || op == Operation::Moderate;
        if screening {
            report.screening = Some(self.screening.fingerprint());
        }
        let result = match r.input {
            Input::Youtube { ids } => self.youtube(op, ids, &mut report, screening),
            Input::Text { text } => {
                report.categories = self
                    .moderator
                    .as_mut()
                    .filter(|_| self.screening.inserted_text)
                    .and_then(|m| m.text(&text));
                Ok(())
            }
            Input::Image { mime, base64 } => {
                let Some(image) = BASE64_STANDARD
                    .decode(base64)
                    .ok()
                    .and_then(|b| Picture::validated(&mime, b))
                else {
                    return Report::error("invalid_image");
                };
                report.image = image.metadata().ok().map(|m| json!(m));
                if screening {
                    report.categories = self
                        .moderator
                        .as_mut()
                        .filter(|_| self.screening.images)
                        .and_then(|m| m.image(&image));
                }
                if op == Operation::Image {
                    self.image(&mut report, |a, s, t| a.describe_picture(s, &image, t))
                } else {
                    Ok(())
                }
            }
            Input::Url { url } => self.image(&mut report, |a, s, t| a.describe_url(s, &url, t)),
        };
        report.reason = result.err();
        if screening && report.categories.is_none() && report.reason.is_none() {
            report.reason = Some("moderation_unavailable".into());
        }
        report
    }

    fn image(
        &mut self,
        out: &mut Report,
        run: impl FnOnce(&mut Analyzer, &str, &mut obsidian_images::Activity) -> Result<String, String>,
    ) -> Result<(), String> {
        let a = self.images.as_mut().ok_or("disabled")?;
        a.key_rotated();
        let mut activity = obsidian_images::Activity::default();
        let result = run(a, &self.scope, &mut activity);
        out.requested = activity.provider_attempts > 0;
        out.cache_hits = activity.cache_hits;
        out.description = Some(result?);
        Ok(())
    }

    fn youtube(
        &mut self,
        op: Operation,
        ids: Vec<String>,
        out: &mut Report,
        screen: bool,
    ) -> Result<(), String> {
        let f = self.videos.as_mut().ok_or("disabled")?;
        f.key_rotated();
        if op == Operation::CachedMetadata {
            for id in ids {
                if let Some(value) = f.cached(&self.scope, &VideoId::Youtube(id.clone())) {
                    out.videos.insert(id, value?.map(|v| json!(v)));
                    out.cache_hits += 1;
                }
            }
            return Ok(());
        }
        let batch = f.fetch_batch(&self.scope, ids.into_iter().map(VideoId::Youtube).collect());
        if op == Operation::Metadata {
            out.requested = batch.requested;
            out.cache_hits = batch.cache_hits;
            for (id, item) in batch.results {
                match item {
                    Ok(value) => {
                        out.videos.insert(id.id().into(), value.map(|v| json!(v)));
                    }
                    Err(reason) => out.reason = Some(reason.into()),
                }
            }
            return out.reason.take().map_or(Ok(()), Err);
        }
        let a = f.analyzer.as_mut().ok_or("disabled")?;
        a.key_rotated();
        let (id, item) = batch
            .results
            .into_iter()
            .next()
            .ok_or("metadata_unavailable")?;
        let limit = a
            .settings(&self.scope)
            .ok_or("disabled")?
            .max_duration_seconds;
        let seconds = item?.ok_or("video_unavailable")?.eligible_seconds(limit)?;
        out.seconds = Some(seconds);
        let mut activity = Attempt::default();
        let result = a.analyze(&self.scope, &id, seconds, &mut activity);
        out.requested = activity.requested;
        out.cache_hits = u64::from(activity.cache_hit);
        out.tokens = activity.tokens;
        out.retry_after = activity.retry_after.map(|d| d.as_secs().max(1));
        let description = result?;
        if screen && self.screening.video_descriptions {
            out.categories = self.moderator.as_mut().and_then(|m| m.text(&description));
        }
        out.description = Some(description);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(input: Input) -> Request {
        Request {
            profile: "gallery".into(),
            priority: Default::default(),
            input,
            max_wait_seconds: 0,
            moderate: false,
        }
    }
    #[test]
    fn limits_remote_inputs_and_disallows_provider_overrides() {
        for url in [
            "http://127.0.0.1/x",
            "https://10.0.0.1/test",
            "file:///tmp/test",
            "https://name:pass@images.example.org/",
        ] {
            assert!(!valid(
                Operation::Image,
                &req(Input::Url { url: url.into() })
            ));
        }
        let mut public = req(Input::Url {
            url: "https://images.example.org/demo.png".into(),
        });
        assert!(valid(Operation::Image, &public));
        assert!(!valid(Operation::Inspect, &public));
        public.moderate = true;
        assert!(!valid(Operation::Image, &public));
        let mut arbitrary = json!(public);
        arbitrary["model"] = json!("override");
        assert!(serde_json::from_value::<Request>(arbitrary).is_err());
    }

    #[test]
    fn metadata_batch_is_distinct_and_bounded() {
        let ids = |n| {
            req(Input::Youtube {
                ids: (0..n).map(|i| format!("{i:011}")).collect(),
            })
        };
        assert!(valid(Operation::Metadata, &ids(50)));
        assert!(!valid(Operation::Metadata, &ids(51)));
        assert!(!valid(Operation::Video, &ids(2)));
        assert!(!valid(
            Operation::CachedMetadata,
            &req(Input::Youtube {
                ids: vec!["12345678901".into(); 2]
            })
        ));
    }
}
