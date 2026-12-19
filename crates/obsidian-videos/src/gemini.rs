//! Gemini Developer API. No configurable hosts, redirects, tools or note context.
use super::{Attempt, Settings, analysis::valid_text};
use obsidian_markdown::VideoId;
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) struct Client {
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Result<Self, &'static str> {
        Ok(Self {
            runtime: tokio::runtime::Handle::try_current()
                .map_err(|_| "Video analysis requires Tokio")?,
            http: obsidian_http::client()?
                .no_proxy()
                .https_only(true)
                .timeout(Duration::from_secs(120))
                .build()
                .map_err(|_| "Cannot initialize Gemini client")?,
        })
    }

    pub fn generate(
        &self,
        settings: &Settings,
        id: &VideoId,
        seconds: u32,
        key: HeaderValue,
        attempt: &mut Attempt,
    ) -> Result<String, &'static str> {
        let endpoint = format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{}:generateContent",
            settings.model
        );
        let body = payload(settings, id, seconds)?;
        self.runtime
            .block_on(request(&self.http, &endpoint, key, body, attempt))
    }
}

fn payload(settings: &Settings, id: &VideoId, seconds: u32) -> Result<Value, &'static str> {
    let uri = match id {
        VideoId::Youtube(id)
            if id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
        {
            format!("https://www.youtube.com/watch?v={id}")
        }
        _ => return Err("invalid_video"),
    };
    Ok(json!({
        "contents":[{"role":"user","parts":[
            {"fileData":{"fileUri":uri, "mimeType":"video/mp4"},
             "mediaProcessing":settings.reference_mode.api_value(),
             "videoMetadata":{"endOffset":format!("{seconds}s")}},
            {"text":settings.prompt}
        ]}],
        "generationConfig":{"maxOutputTokens":settings.max_output_tokens,"candidateCount":1}
    }))
}

async fn request(
    http: &reqwest::Client,
    endpoint: &str,
    key: HeaderValue,
    body: Value,
    attempt: &mut Attempt,
) -> Result<String, &'static str> {
    let mut response = http
        .post(endpoint)
        .header("x-goog-api-key", key)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| "transport_error")?;
    match response.status().as_u16() {
        200 => (),
        401 | 403 | 429 => return Err("authorization_or_quota"),
        400 | 404 => return Err("invalid_request"),
        _ => return Err("provider_error"),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "transport_error")? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err("invalid_response");
        }
        bytes.extend_from_slice(&chunk);
    }
    decode(&bytes, attempt)
}

fn decode(bytes: &[u8], attempt: &mut Attempt) -> Result<String, &'static str> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| "invalid_response")?;
    attempt.tokens = body["usageMetadata"]["totalTokenCount"]
        .as_u64()
        .unwrap_or_default();
    let candidate = &body["candidates"][0];
    match candidate["finishReason"].as_str() {
        Some("STOP") => (),
        Some("MAX_TOKENS") => return Err("truncated"),
        _ => return Err("no_analysis"),
    }
    let parts = candidate["content"]["parts"]
        .as_array()
        .ok_or("invalid_response")?;
    let text = parts
        .iter()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    valid_text(&text)
        .then(|| text.trim().into())
        .ok_or("invalid_response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    #[tokio::test]
    async fn sends_only_prompt_and_bounded_public_url() {
        let settings: Settings =
            serde_json::from_str(r#"{"provider":"gemini","prompt":"Describe"}"#).unwrap();
        assert!(payload(&settings, &VideoId::Youtube("bad?x".into()), 120).is_err());
        let body = payload(&settings, &VideoId::Youtube("aBc_1234-XY".into()), 120).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "http://{}/v1beta/models/{}:generateContent",
            listener.local_addr().unwrap(),
            settings.model
        );
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&stream);
            let mut lines = reader.by_ref().lines().map_while(Result::ok);
            assert_eq!(
                lines.next().unwrap(),
                "POST /v1beta/models/gemini-3.8-flash:generateContent HTTP/1.1"
            );
            let headers = lines.take_while(|s| !s.is_empty()).collect::<Vec<_>>();
            assert!(headers.iter().any(|s| s == "x-goog-api-key: dummy"));
            let len = headers
                .iter()
                .find_map(|s| s.strip_prefix("content-length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut bytes = vec![0; len];
            reader.read_exact(&mut bytes).unwrap();
            let payload: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                payload["contents"][0]["parts"],
                json!([
                {"fileData":{"fileUri":"https://www.youtube.com/watch?v=aBc_1234-XY","mimeType":"video/mp4"},
                 "mediaProcessing":"AUTO","videoMetadata":{"endOffset":"120s"}},
                {"text":"Describe"}])
            );
            assert_eq!(payload["generationConfig"]["maxOutputTokens"], 8192);
            assert!(payload.get("tools").is_none());
            let reply=json!({"usageMetadata":{"totalTokenCount":99},"candidates":[{"finishReason":"STOP","content":{"parts":[{"thought":true,"text":"hidden"},{"text":"Coral reef"}]}}]}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        });
        let mut attempt = Attempt::default();
        let http = obsidian_http::client().unwrap().no_proxy().build().unwrap();
        let result = request(
            &http,
            &endpoint,
            HeaderValue::from_static("dummy"),
            body,
            &mut attempt,
        )
        .await;
        thread.join().unwrap();
        assert_eq!(result.unwrap(), "Coral reef");
        assert_eq!(attempt.tokens, 99);
    }

    #[test]
    fn reference_mode_applies_to_the_video_part_only() {
        for mode in ["auto", "static", "agentic", "unknown"] {
            let result = serde_json::from_value::<Settings>(json!({
                "provider":"gemini", "referenceMode":mode, "maxOutputTokens":2048
            }));
            if mode == "unknown" {
                assert!(result.is_err());
                continue;
            }
            let body = payload(
                &result.unwrap(),
                &VideoId::Youtube("aBc_1234-XY".into()),
                60,
            )
            .unwrap();
            let parts = &body["contents"][0]["parts"];
            assert_eq!(parts[0]["mediaProcessing"], mode.to_ascii_uppercase());
            assert!(parts[1].get("mediaProcessing").is_none());
            assert_eq!(body["generationConfig"]["maxOutputTokens"], 2048);
        }
    }

    #[test]
    fn does_not_publish_partial_or_blocked_content() {
        for (reason, text) in [
            ("MAX_TOKENS", "partial"),
            ("SAFETY", "blocked"),
            ("STOP", ""),
            ("STOP", &"a".repeat(16385)),
        ] {
            let body =
                json!({"candidates":[{"finishReason":reason,"content":{"parts":[{"text":text}]}}]});
            assert!(decode(body.to_string().as_bytes(), &mut Attempt::default()).is_err());
        }
    }
}
