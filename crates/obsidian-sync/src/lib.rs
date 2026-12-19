//! Only sanitized local observations cross the Sync client boundary.
mod export;
pub use export::{export_leaf, export_revision};

use std::{
    io::{self, Read},
    path::Path,
    sync::Arc,
};

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use jiff::Timestamp;
use serde::Deserialize;

const MAX_BYTES: u64 = 4096;
const MAX_AGE_NANOS: i128 = 120_000_000_000;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Headless,
    Desktop,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Synced,
    Syncing,
    Paused,
    Offline,
    Error,
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    vault: String,
    source: Source,
    state: State,
    observed_at: String,
    last_success_at: Option<String>,
    export_revision: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Observation {
    pub source: Option<&'static str>,
    pub state: &'static str,
    pub observed_at: Option<Timestamp>,
    pub last_success_at: Option<Timestamp>,
    pub export_revision: Option<String>,
}

impl Observation {
    fn unavailable(state: &'static str) -> Self {
        Self {
            source: None,
            state,
            observed_at: None,
            last_success_at: None,
            export_revision: None,
        }
    }
}

impl Snapshot {
    fn validate(self, vault: &str, now: Timestamp) -> Option<Observation> {
        if self.version != 1 || self.vault != vault {
            return None;
        }
        let observed = self.observed_at.parse::<Timestamp>().ok()?;
        let success = self
            .last_success_at
            .map(|t| t.parse::<Timestamp>())
            .transpose()
            .ok()?;
        if observed > now || success.is_some_and(|time| time > observed) {
            return None;
        }
        // Compare exact ages. Rounding both timestamps to seconds could reject
        // a still-fresh worker report almost a second before the sidecar does.
        let fresh = |time: Timestamp| now.as_nanosecond() - time.as_nanosecond() < MAX_AGE_NANOS;
        let state = if !fresh(observed) {
            "stale"
        } else {
            match self.state {
                State::Synced => "synced",
                State::Syncing => "syncing",
                State::Paused => "paused",
                State::Offline => "offline",
                State::Error => "error",
                State::Unknown => "unknown",
            }
        };
        // A fresh attempt cannot extend the life of an older successful pull.
        let export_revision = self.export_revision.filter(|digest| {
            matches!(self.source, Source::Headless)
                && matches!(state, "synced" | "syncing")
                && success.is_some_and(fresh)
                && digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        });
        Some(Observation {
            export_revision,
            source: Some(match self.source {
                Source::Headless => "headless",
                Source::Desktop => "desktop",
            }),
            state,
            observed_at: Some(observed),
            last_success_at: success,
        })
    }
}

/// The host controls this optional read-only directory. Never run a Sync client
/// in response to an MCP call or read the client's authentication material.
#[derive(Clone, Default)]
pub struct StatusReader(Option<Arc<Dir>>);

impl StatusReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let root = Dir::open_ambient_dir(parent, cap_std::ambient_authority())?;
        match root.open_dir_nofollow(name) {
            Ok(dir) => Ok(Self(Some(Arc::new(dir)))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn observe(&self, vault: &str) -> Observation {
        let Some(dir) = self.0.as_ref() else {
            return Observation::unavailable("unconfigured");
        };
        if vault.is_empty() || vault.starts_with('.') || vault.contains(['/', '\\', ':', '\0']) {
            return Observation::unavailable("unknown");
        }
        match read_snapshot(dir, vault) {
            Ok(snapshot) => snapshot
                .validate(vault, Timestamp::now())
                .unwrap_or_else(|| Observation::unavailable("unknown")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Observation::unavailable("unconfigured")
            }
            Err(_) => Observation::unavailable("unknown"),
        }
    }
}

fn read_snapshot(dir: &Dir, vault: &str) -> io::Result<Snapshot> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_fs_ext::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir.open_with(format!("{vault}.json"), &options)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_and_observation_expire_at_their_own_exact_deadlines() {
        let report = |now: &str| {
            Snapshot {
                version: 1,
                vault: "Example".into(),
                source: Source::Headless,
                state: State::Syncing,
                observed_at: "2026-01-01T00:00:01.900Z".into(),
                last_success_at: Some("2026-01-01T00:00:00.900Z".into()),
                export_revision: Some("a".repeat(64)),
            }
            .validate("Example", now.parse().unwrap())
            .unwrap()
        };
        assert!(report("2026-01-01T00:02:00.899Z").export_revision.is_some());
        assert!(report("2026-01-01T00:02:00.900Z").export_revision.is_none());
        assert_eq!(report("2026-01-01T00:02:01.899Z").state, "syncing");
        assert_eq!(report("2026-01-01T00:02:01.900Z").state, "stale");
    }
}
