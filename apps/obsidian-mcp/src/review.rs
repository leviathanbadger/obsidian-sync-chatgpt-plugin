//! Isolated reviewer role. Only the caller's vault-specific socket is mounted.
//! It has no access to a replica, journal, Sync credentials or reader cache.
use crate::config::Providers;
use base64::prelude::*;
use obsidian_markdown::VideoId;
use obsidian_review::{LIMIT, Outcome, Request};
use std::{collections::BTreeMap, io};

pub async fn run(vault: String, mut providers: Providers) -> io::Result<()> {
    tokio::task::spawn_blocking(move || listen(|request| process(&vault, &mut providers, request)))
        .await
        .map_err(|_| io::Error::other("Reviewer stopped"))?
}

#[cfg(unix)]
fn listen(mut process: impl FnMut(Request) -> Vec<Outcome>) -> io::Result<()> {
    use obsidian_review::SOCKET;
    use std::{
        fs,
        os::unix::{fs::PermissionsExt, net::UnixListener},
        time::Duration,
    };
    // Dedicated emptyDir. A previous pod-container restart can leave the socket.
    if let Err(e) = fs::remove_file(SOCKET)
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e);
    }
    let listener = UnixListener::bind(SOCKET)?;
    fs::set_permissions(SOCKET, fs::Permissions::from_mode(0o600))?;
    for stream in listener.incoming() {
        let stream = stream?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        // Malformed frames and disconnected clients do not stop the worker.
        let _ = obsidian_review::serve(stream, &mut process);
    }
    Ok(())
}

#[cfg(not(unix))]
fn listen(_: impl FnMut(Request) -> Vec<Outcome>) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn process(vault: &str, providers: &mut Providers, request: Request) -> Vec<Outcome> {
    match request {
        request @ (Request::RemoteImage { .. } | Request::Image { .. }) => {
            let picture = match request {
                Request::RemoteImage { url, route_hash } => providers
                    .review_fetcher
                    .as_ref()
                    .and_then(|fetcher| fetcher.fetch(&url, &route_hash)),
                Request::Image { mime, base64 } => BASE64_STANDARD
                    .decode(base64)
                    .ok()
                    .and_then(|bytes| obsidian_images::Picture::validated(&mime, bytes)),
                _ => unreachable!(),
            };
            let Some(picture) = picture else {
                return vec![Outcome::warning("invalid_image")];
            };
            let metadata = picture.metadata().ok();
            let moderation = if providers.screening.images {
                providers.moderator.as_mut().and_then(|m| m.image(&picture))
            } else {
                None
            };
            let analysis = if let Some(analyzer) = providers.images.as_mut() {
                analyzer.key_rotated();
                analyzer.describe_picture(vault, &picture, &mut Default::default())
            } else if moderation.is_some() {
                Ok("Image moderation only".into())
            } else {
                Err("image_review_unavailable".into())
            };
            vec![match analysis {
                Ok(description) => Outcome::Ready {
                    description,
                    metadata,
                    moderation,
                },
                Err(reason) => Outcome::Warning { reason, metadata },
            }]
        }
        Request::Text { text } => {
            let result = providers
                .moderator
                .as_mut()
                .filter(|_| providers.screening.inserted_text)
                .and_then(|m| m.text(&text));
            vec![match result {
                Some(categories) => Outcome::Ready {
                    description: "Text moderation complete".into(),
                    metadata: None,
                    moderation: Some(categories),
                },
                None => Outcome::warning("moderation_unavailable"),
            }]
        }
        Request::Youtube { ids } => {
            if !valid_ids(&ids) {
                return vec![];
            }
            let Some(fetcher) = providers.videos.as_mut() else {
                return vec![Outcome::warning("video_analysis_disabled"); ids.len()];
            };
            fetcher.key_rotated();
            let ids: Vec<_> = ids.into_iter().map(VideoId::Youtube).collect();
            // Metadata cache hits and network misses can arrive in different order.
            let mut results: BTreeMap<_, _> = fetcher
                .fetch_batch(vault, ids.clone())
                .results
                .into_iter()
                .collect();
            let Some(analyzer) = fetcher.analyzer.as_mut() else {
                return vec![Outcome::warning("video_analysis_disabled"); ids.len()];
            };
            analyzer.key_rotated();
            ids.into_iter()
                .map(|id| {
                    let mut analyze = || {
                        let info = results
                            .remove(&id)
                            .ok_or("metadata_unavailable")??
                            .ok_or("video_unavailable")?;
                        let limit = analyzer
                            .settings(vault)
                            .ok_or("video_analysis_disabled")?
                            .max_duration_seconds;
                        let seconds = info.eligible_seconds(limit)?;
                        analyzer.analyze(vault, &id, seconds, &mut Default::default())
                    };
                    match analyze() {
                        Ok(description) => Outcome::Ready {
                            moderation: providers
                                .moderator
                                .as_mut()
                                .filter(|_| providers.screening.video_descriptions)
                                .and_then(|m| m.text(&description)),
                            description,
                            metadata: None,
                        },
                        Err(reason) => Outcome::warning(reason),
                    }
                })
                .collect()
        }
    }
}

fn valid_ids(ids: &[String]) -> bool {
    (1..=LIMIT).contains(&ids.len())
        && ids.iter().enumerate().all(|(i, id)| {
            id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && !ids[..i].contains(id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_distinct_bounded_video_ids() {
        assert!(valid_ids(&["abc_123-456".into()]));
        for id in [
            "https://youtu.be/abc_123-456",
            "abc?123-456",
            "a",
            "abc/123-456",
        ] {
            assert!(!valid_ids(&[id.into()]));
        }
        assert!(!valid_ids(&vec!["abc_123-456".into(); 2]));
        assert!(!valid_ids(&[]));
    }
}
