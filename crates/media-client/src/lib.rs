//! Shared wire types and synchronous adapter for blocking worker threads.
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Background,
    #[default]
    Normal,
    Interactive,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Image,
    Inspect,
    Metadata,
    CachedMetadata,
    Video,
    Moderate,
}

impl Operation {
    pub fn route(self) -> &'static str {
        match self {
            Self::Image => "images/analyze",
            Self::Inspect => "images/metadata",
            Self::CachedMetadata => "videos/metadata/cached",
            Self::Metadata => "videos/metadata",
            Self::Video => "videos/analyze",
            Self::Moderate => "moderate",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Image { mime: String, base64: String },
    Url { url: String },
    Youtube { ids: Vec<String> },
    Text { text: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub profile: String,
    #[serde(default)]
    pub priority: Priority,
    #[serde(default)]
    pub max_wait_seconds: u32,
    #[serde(default)]
    pub moderate: bool,
    pub input: Input,
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Report {
    pub description: Option<String>,
    pub reason: Option<String>,
    pub image: Option<serde_json::Value>,
    pub videos: BTreeMap<String, Option<serde_json::Value>>,
    pub categories: Option<BTreeSet<String>>,
    pub screening: Option<String>,
    pub requested: bool,
    pub cache_hits: u64,
    pub tokens: u64,
    pub retry_after: Option<u64>,
    pub seconds: Option<u32>,
}

impl Report {
    pub fn error(code: &str) -> Self {
        Self {
            reason: Some(code.into()),
            ..Default::default()
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Job {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Report>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Service {
    pub endpoint: String,
    pub profiles: BTreeMap<String, String>,
}

#[derive(Clone)]
pub struct Client {
    service: Service,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
}
impl Client {
    pub fn new(service: Service) -> Result<Self, &'static str> {
        let url = url::Url::parse(&service.endpoint).map_err(|_| "Invalid media endpoint")?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || url.path() != "/"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Expected media service origin");
        }
        let http = obsidian_http::client()?
            .no_proxy()
            .timeout(Duration::from_secs(40))
            .build()
            .map_err(|_| "Invalid media transport")?;
        Ok(Self {
            service,
            http,
            runtime: tokio::runtime::Handle::try_current().map_err(|_| "Missing media runtime")?,
        })
    }

    /// Never replay a POST on an ambiguous transport failure. Poll by opaque job ID.
    pub fn run(
        &self,
        scope: &str,
        operation: Operation,
        input: Input,
        priority: Priority,
        moderate: bool,
    ) -> Report {
        let Some(profile) = self.service.profiles.get(scope) else {
            return Report::error("missing_profile");
        };
        let base = format!("{}/v1", self.service.endpoint.trim_end_matches('/'));
        let request = Request {
            profile: profile.clone(),
            input,
            priority,
            moderate,
            max_wait_seconds: 25,
        };
        let Ok(body) = serde_json::to_vec(&request) else {
            return Report::error("invalid_request");
        };
        let mut call = self
            .http
            .post(format!("{base}/{}", operation.route()))
            .header("content-type", "application/json")
            .body(body);
        self.runtime.block_on(async {
            for _ in 0..12 {
                let Ok(mut response) = call.send().await else {
                    return Report::error("service_unavailable");
                };
                if !response.status().is_success() {
                    return Report::error(if response.status().as_u16() == 429 {
                        "queue_full"
                    } else {
                        "service_unavailable"
                    });
                }
                let mut bytes = Vec::new();
                loop {
                    match response.chunk().await {
                        Ok(Some(chunk)) if bytes.len() + chunk.len() <= 6 * 1024 * 1024 => {
                            bytes.extend_from_slice(&chunk)
                        }
                        Ok(None) => break,
                        _ => return Report::error("invalid_response"),
                    }
                }
                let Ok(job) = serde_json::from_slice::<Job>(&bytes) else {
                    return Report::error("invalid_response");
                };
                if let Some(result) = job.result {
                    return result;
                }
                if !matches!(job.status.as_str(), "running" | "queued")
                    || job.id.len() != 36
                    || !job.id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
                {
                    return Report::error("service_unavailable");
                }
                call = self
                    .http
                    .get(format!("{base}/jobs/{}?max_wait_seconds=25", job.id));
            }
            Report::error("service_unavailable")
        })
    }
}
