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
// Only a definite rejection before acceptance is safe to retry as a new job.
// A lost response, expired ticket or failed poll may follow a paid dispatch.
fn rejection(status: u16) -> &'static str {
    match status {
        429 => "queue_full",
        400 | 413 | 415 | 422 => "invalid_request",
        401 | 403 => "permission_denied",
        _ => "submission_uncertain",
    }
}

// An interrupted response body has the same ambiguity as lost headers.
async fn read_job(call: reqwest::RequestBuilder, polling: bool) -> Result<Job, &'static str> {
    let interrupted = if polling {
        "poll_failed"
    } else {
        "submission_uncertain"
    };
    let mut response = call.send().await.map_err(|err| {
        if !polling && err.is_connect() {
            "service_unavailable"
        } else {
            interrupted
        }
    })?;
    if !response.status().is_success() {
        return Err(match (polling, response.status().as_u16()) {
            (false, status) => rejection(status),
            (true, 408 | 429 | 500..=599) => "poll_failed",
            _ => "submission_uncertain",
        });
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| interrupted)? {
        if bytes.len() + chunk.len() > 6 * 1024 * 1024 {
            return Err("invalid_response");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid_response")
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
        let submission = self
            .http
            .post(format!("{base}/{}", operation.route()))
            .header("content-type", "application/json")
            .body(body);
        self.runtime.block_on(async {
            let mut submission = Some(submission);
            let mut ticket = None::<String>;
            for _ in 0..12 {
                let call = match (submission.take(), &ticket) {
                    (Some(post), None) => post,
                    (None, Some(id)) => self
                        .http
                        .get(format!("{base}/jobs/{id}?max_wait_seconds=25")),
                    _ => break,
                };
                let job = match read_job(call, ticket.is_some()).await {
                    Ok(job) => job,
                    Err("poll_failed") => {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    Err(reason) => return Report::error(reason),
                };
                if ticket.as_ref().is_some_and(|id| *id != job.id)
                    || job.id.len() != 36
                    || !job.id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
                {
                    return Report::error("invalid_response");
                }
                match (job.status.as_str(), job.result) {
                    ("ready", Some(result)) if result.reason.is_none() => return result,
                    ("cancelled" | "failed", Some(result)) if result.reason.is_some() => {
                        return result;
                    }
                    ("running" | "queued", None) => ticket = Some(job.id),
                    _ => return Report::error("invalid_response"),
                }
            }
            Report::error("submission_uncertain")
        })
    }
}

#[test]
fn only_a_full_queue_requests_resubmission() {
    assert_eq!(rejection(429), "queue_full");
    for status in [400, 413, 415, 422] {
        assert_eq!(rejection(status), "invalid_request");
    }
    for status in [408, 500, 502, 504] {
        assert_eq!(rejection(status), "submission_uncertain");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    const ID: &str = "00000000-0000-4000-8000-000000000001";

    // A missing body simulates a disconnect after sending successful headers.
    async fn simulate(replies: &[Option<&str>]) -> Report {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(Service {
            endpoint: format!("http://{}", listener.local_addr().unwrap()),
            profiles: BTreeMap::from([("fixture".into(), "fixture".into())]),
        })
        .unwrap();
        let run = tokio::task::spawn_blocking(move || {
            client.run(
                "fixture",
                Operation::Moderate,
                Input::Text {
                    text: "sample".into(),
                },
                Priority::Interactive,
                true,
            )
        });
        for (i, reply) in replies.iter().enumerate() {
            let (socket, _) = tokio::time::timeout(Duration::from_secs(8), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut stream = BufReader::new(socket);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            if i == 0 {
                assert!(line.starts_with("POST /v1/moderate "));
            } else {
                assert!(line.starts_with(&format!("GET /v1/jobs/{ID}?max_wait_seconds=25 ")));
            }
            let mut length = 0;
            loop {
                line.clear();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.strip_prefix("content-length: ") {
                    length = n.trim().parse().unwrap();
                }
            }
            stream.read_exact(&mut vec![0; length]).await.unwrap();
            let body = reply.unwrap_or("");
            let size = reply.map_or(50, str::len);
            stream.write_all(format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n{body}").as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        drop(listener);
        run.await.unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn interrupted_poll_reuses_the_ticket_but_a_lost_submission_stops() {
        let pending = format!(r#"{{"id":"{ID}","status":"running"}}"#);
        let done = format!(r#"{{"id":"{ID}","status":"ready","result":{{"description":"ok"}}}}"#);
        assert_eq!(
            simulate(&[Some(&pending), None, Some(&done)])
                .await
                .description
                .as_deref(),
            Some("ok")
        );
        assert_eq!(
            simulate(&[None]).await.reason.as_deref(),
            Some("submission_uncertain")
        );
        assert_eq!(
            simulate(&[Some(&done.replace("ready", "failed"))])
                .await
                .reason
                .as_deref(),
            Some("invalid_response")
        );
    }
}
