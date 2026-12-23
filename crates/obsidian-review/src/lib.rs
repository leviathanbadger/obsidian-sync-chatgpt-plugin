//! Local approval inputs and validated media evidence.
use serde::{Deserialize, Serialize};
pub const LIMIT: usize = 8;
pub const MAX_TEXT: usize = 16 * 1024;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_evidence() {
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
