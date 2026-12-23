//! Private one-request-per-connection protocol. The mounted socket selects
//! the vault. Remote URLs require independent origin and route validation by the reviewer.
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const SOCKET: &str = "/run/obsidian-review/media.sock";
pub const LIMIT: usize = 8;
pub const MAX_TEXT: usize = 16 * 1024;
const MAX_REQUEST: usize = 12 * 1024 * 1024;
const MAX_RESPONSE: usize = LIMIT * (6 * MAX_TEXT + 128);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    Text { text: String },
    RemoteImage { url: String, route_hash: String },
    Image { mime: String, base64: String },
    Youtube { ids: Vec<String> },
}

#[derive(Serialize, Deserialize, schemars::JsonSchema, PartialEq, Debug, Clone)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Ready {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        moderation: Option<std::collections::BTreeSet<String>>,
        description: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<obsidian_raster::ImageMetadata>,
    },
    Warning {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<obsidian_raster::ImageMetadata>,
    },
}

impl Outcome {
    pub fn metadata(&self) -> Option<&obsidian_raster::ImageMetadata> {
        match self {
            Self::Ready { metadata, .. } | Self::Warning { metadata, .. } => metadata.as_ref(),
            Self::Pending => None,
        }
    }
    pub fn warning(reason: &str) -> Self {
        Self::Warning {
            reason: reason.into(),
            metadata: None,
        }
    }
    pub fn valid(&self) -> bool {
        if let Some(m) = self.metadata()
            && !(m.width > 0
                && m.height > 0
                && u64::from(m.width) * u64::from(m.height) <= 24_000_000
                && (1..=8 * 1024 * 1024).contains(&m.size_bytes)
                && m.sha256.len() == 64
                && m.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && matches!(m.format.as_str(), "png" | "jpeg" | "gif" | "webp")
                && m.mime_type == format!("image/{}", m.format))
        {
            return false;
        }
        match self {
            Self::Ready { description, .. } => {
                !description.trim().is_empty()
                    && description.len() <= MAX_TEXT
                    && !description.contains('\0')
            }
            Self::Warning { reason, .. } => {
                !reason.is_empty()
                    && reason.len() <= 64
                    && reason
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            }
            Self::Pending => false,
        }
    }
}

fn read<T: serde::de::DeserializeOwned>(mut stream: impl Read, max: usize) -> io::Result<T> {
    let mut header = [0; 4];
    stream.read_exact(&mut header)?;
    let n = u32::from_be_bytes(header) as usize;
    if n > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; n];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}

fn write(mut stream: impl Write, value: &impl Serialize, max: usize) -> io::Result<()> {
    let data = serde_json::to_vec(value)?;
    if data.len() > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&(data.len() as u32).to_be_bytes())?;
    stream.write_all(&data)
}

pub fn serve(
    mut stream: impl Read + Write,
    process: impl FnOnce(Request) -> Vec<Outcome>,
) -> io::Result<()> {
    let request = read(&mut stream, MAX_REQUEST)?;
    write(stream, &process(request), MAX_RESPONSE)
}

#[cfg(unix)]
pub fn send(request: Request) -> io::Result<Vec<Outcome>> {
    use std::{os::unix::net::UnixStream, time::Duration};
    let mut stream = UnixStream::connect(SOCKET)?;
    let n = match &request {
        Request::Image { .. } | Request::RemoteImage { .. } | Request::Text { .. } => 1,
        Request::Youtube { ids } => ids.len(),
    };
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    stream.set_read_timeout(Some(Duration::from_secs(30 + 240 * n as u64)))?;
    write(&mut stream, &request, MAX_REQUEST)?;
    read(stream, MAX_RESPONSE)
}

#[cfg(not(unix))]
pub fn send(_: Request) -> io::Result<Vec<Outcome>> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_are_bounded_and_cannot_supply_an_endpoint() {
        let mut buf = Vec::new();
        write(
            &mut buf,
            &Request::Youtube {
                ids: vec!["example0001".into()],
            },
            MAX_REQUEST,
        )
        .unwrap();
        assert!(matches!(
            read::<Request>(&buf[..], MAX_REQUEST),
            Ok(Request::Youtube { .. })
        ));
        assert!(read::<Request>(&u32::MAX.to_be_bytes()[..], MAX_REQUEST).is_err());
        assert!(
            serde_json::from_str::<Request>(
                r#"{"Youtube":{"ids":[],"url":"https://example.invalid"}}"#
            )
            .is_err()
        );
        assert!(!Outcome::Pending.valid());
        assert!(!Outcome::warning("sensitive response").valid());
        assert!(
            !Outcome::Ready {
                moderation: None,
                metadata: None,
                description: String::new()
            }
            .valid()
        );
    }
}
