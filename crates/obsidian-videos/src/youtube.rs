//! YouTube Data API v3. Only canonical IDs reach the fixed videos.list endpoint.
use super::Metadata;
use reqwest::header::HeaderValue;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const ENDPOINT: &str = "https://youtube.googleapis.com/youtube/v3/videos";
const FIELDS: &str = "items(id,snippet(title,description,channelTitle,channelId,publishedAt,tags,liveBroadcastContent),contentDetails(duration),status(privacyStatus))";
pub(super) const MAX_IDS: usize = 50;
const MAX_BYTES_PER_ID: usize = 64 * 1024;

pub(super) struct Client {
    key: super::ApiKeyFile,
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
    paused: Option<Instant>,
}

impl Client {
    pub(super) fn new(key: PathBuf) -> Result<Self, &'static str> {
        Ok(Self {
            key: super::ApiKeyFile::new(key, 1024),
            runtime: tokio::runtime::Handle::try_current()
                .map_err(|_| "Video metadata requires Tokio")?,
            http: obsidian_http::client()?
                .no_proxy()
                .https_only(true)
                .timeout(Duration::from_secs(12))
                .build()
                .map_err(|_| "Cannot initialize YouTube client")?,
            paused: None,
        })
    }

    pub(super) fn key_rotated(&mut self) -> bool {
        if !self.key.rotated() {
            return false;
        }
        self.paused = None;
        true
    }

    pub(super) fn fetch(
        &mut self,
        ids: &[&str],
        requested: &mut bool,
        meter: Option<&obsidian_cache::budget::Meter>,
    ) -> Result<BTreeMap<String, Metadata>, &'static str> {
        if self.paused.is_some_and(|until| until > Instant::now()) {
            return Err("provider_paused");
        }
        let secret = super::read_key(&mut self.key)?;
        if let Some(m) = meter {
            m.reserve(obsidian_cache::budget::Call::Metadata)?;
        }
        *requested = true;
        let result = self
            .runtime
            .block_on(request(&self.http, ENDPOINT, ids, secret));
        if let Err(error) = result {
            let seconds = if error == "authorization_or_quota" {
                self.key.watch();
                900
            } else {
                30
            };
            self.paused = Some(Instant::now() + Duration::from_secs(seconds));
        }
        result
    }
}

async fn request(
    http: &reqwest::Client,
    endpoint: &str,
    ids: &[&str],
    key: HeaderValue,
) -> Result<BTreeMap<String, Metadata>, &'static str> {
    if !(1..=MAX_IDS).contains(&ids.len()) || ids.iter().any(|id| id.is_empty() || id.contains(','))
    {
        return Err("invalid_batch");
    }
    let mut response = http
        .get(endpoint)
        .header("x-goog-api-key", key)
        .query(&[
            ("id", ids.join(",").as_str()),
            ("part", "snippet,contentDetails,status"),
            ("fields", FIELDS),
        ])
        .send()
        .await
        .map_err(|_| "transport_error")?;
    match response.status().as_u16() {
        200 => (),
        400 | 401 | 403 | 429 => return Err("authorization_or_quota"),
        _ => return Err("provider_error"),
    }
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| "transport_error")? {
        if data.len() + bytes.len() > MAX_BYTES_PER_ID * ids.len() {
            return Err("invalid_response");
        }
        data.extend_from_slice(&bytes);
    }
    decode(ids, &data)
}

#[derive(Deserialize)]
struct Response {
    items: Vec<Item>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    id: String,
    snippet: Snippet,
    content_details: Details,
    status: Option<Status>,
}
#[derive(Deserialize)]
struct Status {
    #[serde(rename = "privacyStatus")]
    privacy: Option<String>,
}
#[derive(Deserialize)]
struct Details {
    duration: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snippet {
    live_broadcast_content: Option<String>,
    title: String,
    description: String,
    channel_title: String,
    channel_id: String,
    published_at: String,
    #[serde(default)]
    tags: Vec<String>,
}

fn decode(ids: &[&str], data: &[u8]) -> Result<BTreeMap<String, Metadata>, &'static str> {
    let response: Response = serde_json::from_slice(data).map_err(|_| "invalid_response")?;
    // YouTube omits inaccessible videos and may reorder the remaining items.
    let mut videos = BTreeMap::new();
    for item in response.items {
        if !ids.contains(&item.id.as_str()) || videos.contains_key(&item.id) {
            return Err("invalid_response");
        }
        let s = item.snippet;
        videos.insert(
            item.id,
            Metadata {
                public_recording: Some(
                    item.status.and_then(|s| s.privacy).as_deref() == Some("public")
                        && s.live_broadcast_content.as_deref() == Some("none"),
                ),
                title: s.title,
                description: s.description,
                channel: s.channel_title,
                channel_id: s.channel_id,
                published_at: s.published_at,
                tags: s.tags,
                duration: item.content_details.duration,
            },
        );
    }
    Ok(videos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    const VIDEO: &str = r#"{"items":[{"id":"aBc_1234-XY","status":{"privacyStatus":"public"},"snippet":{"liveBroadcastContent":"none","title":"Ocean","description":"A reef","publishedAt":"2024-01-02T03:04:05Z","channelId":"channel","channelTitle":"Diving","tags":["fish"]},"contentDetails":{"duration":"PT1M2S"}}]}"#;

    #[tokio::test]
    async fn sends_only_id_and_field_selection_and_handles_provider_errors() {
        let http = obsidian_http::client().unwrap().no_proxy().build().unwrap();
        for (status, body, expected) in [
            (200, VIDEO, None),
            (200, "bad", Some("invalid_response")),
            (
                403,
                "private provider error",
                Some("authorization_or_quota"),
            ),
            (302, "", Some("provider_error")),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!(
                "http://{}/youtube/v3/videos",
                listener.local_addr().unwrap()
            );
            let thread = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let line = lines.next().unwrap();
                assert!(line.starts_with(
                    "GET /youtube/v3/videos?id=aBc_1234-XY%2Cmissing1234&part=snippet%2CcontentDetails%2Cstatus&fields="
                ));
                assert!(!line.contains("dummy"));
                assert!(
                    lines
                        .take_while(|line| !line.is_empty())
                        .any(|s| s == "x-goog-api-key: dummy")
                );
                write!(stream,"HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            });
            let result = request(
                &http,
                &endpoint,
                &["aBc_1234-XY", "missing1234"],
                HeaderValue::from_static("dummy"),
            )
            .await;
            thread.join().unwrap();
            if let Some(error) = expected {
                assert_eq!(result.unwrap_err(), error);
            } else {
                let videos = result.unwrap();
                assert_eq!(videos.len(), 1);
                let data = &videos["aBc_1234-XY"];
                assert_eq!(data.searchable_text(), "Ocean\nDiving\nA reef\nfish");
                assert_eq!(data.public_recording, Some(true));
                assert_eq!(data.duration.as_deref(), Some("PT1M2S"));
            }
        }
    }

    #[test]
    fn distinguishes_absent_videos_from_mismatched_and_malformed_payloads() {
        assert!(decode(&["other"], br#"{"items":[]}"#).unwrap().is_empty());
        assert!(decode(&["other"], VIDEO.as_bytes()).is_err());
        assert!(decode(&["other"], b"{}").is_err());
    }

    #[test]
    fn maps_reordered_items_by_id_and_rejects_duplicates() {
        let mut body: serde_json::Value = serde_json::from_str(VIDEO).unwrap();
        let first = body["items"][0].clone();
        let mut second = first.clone();
        second["id"] = "second12345".into();
        second["snippet"]["title"] = "Mountains".into();
        let ids = ["aBc_1234-XY", "missing1234", "second12345"];
        body["items"] = serde_json::json!([second, first]);
        let videos = decode(&ids, &serde_json::to_vec(&body).unwrap()).unwrap();
        assert_eq!(videos[ids[0]].title, "Ocean");
        assert!(!videos.contains_key(ids[1]));
        assert_eq!(videos[ids[2]].title, "Mountains");
        body["items"] = serde_json::json!([first, first]);
        assert!(decode(&ids, &serde_json::to_vec(&body).unwrap()).is_err());
    }

    #[tokio::test]
    async fn rejects_invalid_batches_before_sending() {
        let http = obsidian_http::client().unwrap().no_proxy().build().unwrap();
        for ids in [vec![], vec!["id"; 51], vec!["a,b"]] {
            assert_eq!(
                request(&http, "unused", &ids, HeaderValue::from_static("dummy"))
                    .await
                    .unwrap_err(),
                "invalid_batch"
            );
        }
    }
}
