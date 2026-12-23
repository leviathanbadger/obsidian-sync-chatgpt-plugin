use async_openai::{
    Client,
    config::{OPENAI_API_BASE, OpenAIConfig},
    error::{ApiErrorResponse, OpenAIError, WrappedError},
    middleware::ReqwestService,
    types::chat::{CreateChatCompletionRequest, FinishReason},
};
use std::{error::Error, time::Duration};
use tokio::runtime::Handle;
use tower::ServiceExt;

const MAX_RESPONSE: usize = 128 * 1024;

pub(super) struct ChatClient {
    runtime: Handle,
    http: reqwest::Client,
    base: String,
}

impl ChatClient {
    pub(super) fn new() -> Result<Self, &'static str> {
        let http = obsidian_http::client()?
            .timeout(Duration::from_secs(45))
            .build()
            .map_err(|_| "Cannot initialize OpenAI transport")?;
        Ok(Self {
            runtime: Handle::try_current()
                .map_err(|_| "Image analysis requires a Tokio runtime")?,
            http,
            base: OPENAI_API_BASE.to_owned(),
        })
    }

    #[cfg(test)]
    pub(super) fn loopback(port: u16) -> Self {
        Self {
            base: format!("http://127.0.0.1:{port}/v1"),
            ..Self::new().unwrap()
        }
    }

    // The SDK's typed image input uses a bare string. The API expects a
    // nested image_url.url object, so use the SDK's custom request type.
    pub(super) fn moderate(
        &self,
        key: String,
        request: serde_json::Value,
    ) -> Option<serde_json::Value> {
        let _guard = tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
        let config = OpenAIConfig::new()
            .with_api_base(&self.base)
            .with_org_id("")
            .with_project_id("")
            .with_api_key(key);
        let service = ReqwestService::new(self.http.clone()).and_then(bounded_response);
        let client = Client::build(self.http.clone(), config).with_http_service(service);
        self.runtime
            .block_on(client.moderations().create_byot(request))
            .ok()
    }

    // Only called on the blocking image worker. The reader drives Tokio's I/O.
    pub(super) fn complete(
        &self,
        key: String,
        request: CreateChatCompletionRequest,
    ) -> Result<String, String> {
        // The SDK traces raw bodies on deserialization failures.
        let _guard = tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
        // Reuse the connection pool across Secret rotations. Override SDK
        // environment defaults so only the mounted key and fixed host are used.
        let config = OpenAIConfig::new()
            .with_api_base(&self.base)
            .with_org_id("")
            .with_project_id("")
            .with_api_key(key);
        // Use the SDK's single-attempt service. The image queue owns retries.
        let service = ReqwestService::new(self.http.clone()).and_then(bounded_response);
        let client = Client::build(self.http.clone(), config).with_http_service(service);
        let response = self
            .runtime
            .block_on(client.chat().create(request))
            .map_err(safe_error)?;
        let choice = response.choices.first().ok_or("invalid_response")?;
        if choice.finish_reason != Some(FinishReason::Stop) || choice.message.refusal.is_some() {
            return Err("incomplete_or_refused".into());
        }
        let text = choice
            .message
            .content
            .as_deref()
            .ok_or("invalid_response")?
            .trim();
        if !super::valid_caption(text) {
            return Err("invalid_response".into());
        }
        Ok(text.into())
    }
}

// The SDK buffers the entire body. Enforce the limit even without Content-Length.
async fn bounded_response(
    mut response: reqwest::Response,
) -> Result<reqwest::Response, OpenAIError> {
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_RESPONSE - body.len() {
            if status.is_success() {
                return Err(OpenAIError::InvalidArgument("oversized response".into()));
            }
            body.clear();
            break;
        }
        body.extend_from_slice(&chunk);
    }
    // Preserve the HTTP status for cooldowns even on non-JSON error pages.
    if !status.is_success() {
        let api_error = serde_json::from_slice::<WrappedError>(&body)
            .map(|wrapped| wrapped.error)
            .unwrap_or_default();
        return Err(OpenAIError::ApiError(ApiErrorResponse {
            status_code: status,
            api_error,
        }));
    }
    Ok(http::Response::new(body).into())
}

// Never forward SDK diagnostics, which may contain private URLs or credentials.
fn safe_error(error: OpenAIError) -> String {
    match error {
        OpenAIError::ApiError(response) => {
            let status = response.status_code.as_u16();
            if status == 429
                && let Some(code) = response.api_error.code
                && matches!(
                    code.as_str(),
                    "credit_balance_exhausted" | "insufficient_quota" | "rate_limit_exceeded"
                )
            {
                return code;
            }
            format!("http_{status}")
        }
        OpenAIError::Reqwest(error) if error.is_timeout() => "timeout".into(),
        OpenAIError::Reqwest(error) if error.is_connect() => connect_error(&error).into(),
        OpenAIError::Reqwest(_) => "transport".into(),
        _ => "invalid_response".into(),
    }
}

fn connect_error(error: &reqwest::Error) -> &'static str {
    let mut cause = error.source();
    while let Some(err) = cause {
        if err.is::<rustls::Error>()
            || err
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::get_ref)
                .is_some_and(|e| e.is::<rustls::Error>())
        {
            return "tls";
        }
        if err.to_string().starts_with("dns error") {
            return "dns";
        }
        cause = err.source();
    }
    "transport"
}
