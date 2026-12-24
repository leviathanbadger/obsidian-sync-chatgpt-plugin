//! Separate origin policies for vault embeds and explicit public image staging.
mod staging;
pub use staging::fetch_attachment;
mod cache;
mod policy;
pub use policy::RemoteOrigin;

use crate::Picture;
use obsidian_vaults::MAX_IMAGE_BYTES;
use reqwest::header::{ACCEPT, CONTENT_ENCODING, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::IpAddr, path::Path, time::Duration};
use tokio::runtime::Handle;
use url::Url;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Failure {
    Denied,
    Network,
    Timeout,
    Status(u16),
    Invalid,
    TooLarge,
    Cache,
    Busy,
}

impl Failure {
    fn message(self) -> String {
        match self {
            Self::Denied => "Remote image destination is not permitted for this vault.",
            Self::Network => "Remote image request failed.",
            Self::Timeout => "Remote image request timed out.",
            Self::Status(code) => {
                return format!(
                    "Remote image server returned HTTP {code}. Redirects are disabled."
                );
            }
            Self::Invalid => {
                "Expected a valid PNG, JPEG, GIF or WebP image within the preview decode limits."
            }
            Self::TooLarge => "Remote image exceeds 8 MiB.",
            Self::Cache => "Remote image cache unavailable.",
            Self::Busy => "Remote image fetch busy. Retry shortly.",
        }
        .into()
    }
}

pub struct RemoteImages {
    policy: policy::Policy,
    cache: cache::Cache,
}

impl crate::Source {
    /// Locally pinned hosts must never be submitted to a hosted provider.
    pub fn can_analyze(&self, private_hosts: &std::collections::BTreeSet<String>) -> bool {
        match self {
            Self::Remote(raw) => {
                Url::parse(raw).is_ok_and(|url| policy::shareable(&url, private_hosts))
            }
            _ => true,
        }
    }
}

impl RemoteImages {
    pub fn private_hosts(&self) -> &std::collections::BTreeSet<String> {
        &self.policy.private_hosts
    }

    pub fn new(
        config: BTreeMap<String, Vec<RemoteOrigin>>,
        dir: &Path,
    ) -> Result<Self, &'static str> {
        let policy = policy::Policy::new(config)?;
        let cache = cache::Cache::open(dir)
            .map_err(|_| "Remote images require a writable, dedicated cache volume")?;
        Ok(Self { policy, cache })
    }

    /// Called only on a blocking worker after reopening the referring note.
    pub fn fetch(&self, vault: &str, raw: &str) -> Result<Picture, String> {
        let mut url = Url::parse(raw).map_err(|_| Failure::Denied.message())?;
        url.set_fragment(None);
        let pin = self
            .policy
            .authorize(vault, &url)
            .map_err(Failure::message)?;
        let name = cache::key(vault, url.as_str(), pin);
        self.cache
            .get(&name, || verified_download(url, pin))
            .map_err(Failure::message)
    }
}

/// One vault only. A proposal must be reviewed against freshly downloaded
/// bytes, never an earlier explicit read of the same URL.
pub struct ReviewFetcher {
    policy: policy::Policy,
    routes: BTreeMap<String, String>,
    vault: String,
}

impl ReviewFetcher {
    pub fn new(vault: &str, entries: Vec<RemoteOrigin>) -> Result<Self, &'static str> {
        let routes = entries
            .iter()
            .map(|r| (r.origin.trim_end_matches('/').to_owned(), r.fingerprint()))
            .collect();
        let policy = policy::Policy::new(BTreeMap::from([(vault.to_owned(), entries)]))?;
        Ok(Self {
            policy,
            routes,
            vault: vault.into(),
        })
    }

    pub fn fetch(&self, raw: &str, expected: &str) -> Option<Picture> {
        let origin = obsidian_vaults::write_policy::remote_image_origin(raw)?;
        if self.routes.get(&origin)? != expected {
            return None;
        }
        let url = Url::parse(raw).ok()?;
        let pin = self.policy.authorize(&self.vault, &url).ok()?;
        let picture = verified_download(url, pin).ok()?;
        (obsidian_vaults::image_type(raw)? == picture.mime).then_some(picture)
    }
}

fn verified_download(url: Url, pin: Option<IpAddr>) -> Result<Picture, Failure> {
    fetch(url, pin, false)
}

fn fetch(url: Url, pin: Option<IpAddr>, staging: bool) -> Result<Picture, Failure> {
    let runtime = Handle::try_current().map_err(|_| Failure::Network)?;
    let _quiet = tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
    let picture = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), download(url, pin, staging))
            .await
            .map_err(|_| Failure::Timeout)?
    })?;
    crate::preview::validate_download(&picture)?;
    Ok(picture)
}

async fn download(url: Url, pin: Option<IpAddr>, staging: bool) -> Result<Picture, Failure> {
    let addresses = policy::resolve(&url, pin).await?;
    let host = url.host_str().ok_or(Failure::Denied)?;
    // A fresh client avoids stale pooled sockets and implicit second lookups.
    // Preserve the DNS name for Host, SNI and certificate verification.
    let client = obsidian_http::client()
        .map_err(|_| Failure::Network)?
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .http1_only()
        .connect_timeout(Duration::from_secs(4))
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| Failure::Network)?;
    let mut response = client
        .get(url)
        .header(ACCEPT, "image/png, image/jpeg, image/webp, image/gif")
        .send()
        .await
        .map_err(|_| Failure::Network)?;
    if !response
        .remote_addr()
        .is_some_and(|peer| addresses.contains(&peer))
    {
        return Err(Failure::Denied);
    }
    if response.status() != reqwest::StatusCode::OK {
        return Err(Failure::Status(response.status().as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_IMAGE_BYTES)
    {
        return Err(Failure::TooLarge);
    }
    let headers = response.headers();
    if headers.contains_key(CONTENT_ENCODING) || headers.get_all(CONTENT_TYPE).iter().count() != 1 {
        return Err(Failure::Invalid);
    }
    let mime = headers[CONTENT_TYPE]
        .to_str()
        .map_err(|_| Failure::Invalid)?
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let binary = staging && mime == "application/octet-stream";
    if !binary
        && !matches!(
            mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        )
    {
        return Err(Failure::Invalid);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Network)? {
        if bytes.len() + chunk.len() > MAX_IMAGE_BYTES as usize {
            return Err(Failure::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    if binary {
        Picture::from_bytes(bytes)
    } else {
        Picture::checked(&mime, bytes)
    }
    .ok_or(Failure::Invalid)
}
