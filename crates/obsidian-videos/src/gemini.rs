//! Gemini Developer API. No configurable hosts, redirects, tools or note context.
use super::{Attempt, ReferenceMode, Settings, analysis::valid_text};
use obsidian_markdown::VideoId;
use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use std::{error::Error, io, time::Duration};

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
    let mut video = json!({
        "fileData": {"fileUri":uri, "mimeType":"video/mp4"},
        "mediaProcessing": settings.reference_mode.api_value(),
    });
    // Clipping is a static-only option. AUTO and AGENTIC receive the full
    // recording after the same metadata duration and daily budget checks.
    if settings.reference_mode == ReferenceMode::Static {
        video["videoMetadata"] = json!({"endOffset":format!("{seconds}s")});
    }
    Ok(json!({
        "contents":[{"role":"user","parts":[
            video,
            {"text":settings.prompt}
        ]}],
        "generationConfig":{"maxOutputTokens":settings.max_output_tokens,"candidateCount":1}
    }))
}

// Only retry known transient transport failures. A generic connect error can
// also mean a certificate, policy or configuration problem.
fn transport_error(error: reqwest::Error) -> &'static str {
    if error.is_timeout() || transient_io(&error) {
        "transient_network_error"
    } else {
        "transport_error"
    }
}

fn transient_io(mut source: &(dyn Error + 'static)) -> bool {
    use io::ErrorKind::*;
    loop {
        if let Some(error) = source.downcast_ref::<io::Error>() {
            return matches!(
                error.kind(),
                TimedOut
                    | ConnectionReset
                    | ConnectionRefused
                    | ConnectionAborted
                    | NetworkUnreachable
                    | HostUnreachable
                    | NetworkDown
                    | BrokenPipe
                    | Interrupted
                    | UnexpectedEof
            );
        }
        let Some(cause) = source.source() else {
            return false;
        };
        source = cause;
    }
}

fn check_status(status: u16) -> Result<(), &'static str> {
    match status {
        200 => Ok(()),
        403 => Err("permission_denied"),
        401 | 429 => Err("authorization_or_quota"),
        400 | 404 => Err("invalid_request"),
        _ => Err("provider_error"),
    }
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
        .map_err(transport_error)?;
    check_status(response.status().as_u16())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if bytes.len() + chunk.len() > 128 * 1024 {
            return Err("invalid_response");
        }
        bytes.extend_from_slice(&chunk);
    }
    decode(&bytes, attempt)
}

fn decode(bytes: &[u8], attempt: &mut Attempt) -> Result<String, &'static str> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| "invalid_response")?;
    if body["error"]["status"] == "PERMISSION_DENIED"
        || matches!(body["error"]["code"].as_u64(), Some(7 | 403))
    {
        return Err("permission_denied");
    }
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
    async fn sends_only_prompt_and_public_video_part() {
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
                 "mediaProcessing":"AUTO"},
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
    fn permission_denials_and_provider_responses_are_not_network_failures() {
        assert_eq!(check_status(403), Err("permission_denied"));
        for status in [400, 401, 404, 408, 429, 500, 502, 503, 504] {
            assert_ne!(check_status(status).unwrap_err(), "transient_network_error");
        }
        for error in [
            json!({"code": 7}),
            json!({"code": 403}),
            json!({"status": "PERMISSION_DENIED"}),
        ] {
            assert_eq!(
                decode(
                    json!({"error":error}).to_string().as_bytes(),
                    &mut Attempt::default()
                ),
                Err("permission_denied")
            );
        }
        use std::io::ErrorKind::*;
        for kind in [
            PermissionDenied,
            InvalidInput,
            InvalidData,
            Unsupported,
            Other,
        ] {
            assert!(!transient_io(&io::Error::from(kind)));
        }
        for kind in [
            TimedOut,
            ConnectionRefused,
            ConnectionReset,
            BrokenPipe,
            NetworkUnreachable,
        ] {
            assert!(transient_io(&io::Error::from(kind)));
        }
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
            assert_eq!(parts[0]["fileData"]["mimeType"], "video/mp4");
            assert_eq!(parts[0]["mediaProcessing"], mode.to_ascii_uppercase());
            if mode == "static" {
                assert_eq!(parts[0]["videoMetadata"]["endOffset"], "60s");
            } else {
                assert!(parts[0].get("videoMetadata").is_none());
            }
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
