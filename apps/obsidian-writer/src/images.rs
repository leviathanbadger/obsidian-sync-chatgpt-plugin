//! Resolve new embeds locally on every plan (including the final save).
//! No URL client, attachment search or ambient access to caller-supplied paths.
use crate::{
    media::{Manifest, Subject},
    workspace::Config,
};
use base64::prelude::*;
use obsidian_edits::{Media, Result};
use obsidian_vaults::{LinkPath, MAX_IMAGE_BYTES, image_type};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{ErrorKind, Read},
};

const INVALID: &str = "Missing, inaccessible or invalid raster image. Use an exact vault path or base64 image data URI";
#[derive(Default)]
pub struct Verifier {
    seen: BTreeSet<String>,
    videos: BTreeSet<String>,
    pub digests: BTreeMap<String, [u8; 32]>,
    pub review: Manifest,
}

impl Verifier {
    pub fn check(&mut self, cfg: &Config, note: &str, item: &Media) -> Result<()> {
        let target = match item {
            Media::Youtube { id, embedded } => {
                if !cfg.media_review.videos {
                    return if *embedded {
                        Err("YouTube embeds require video review")
                    } else {
                        Ok(())
                    };
                }
                self.videos.insert(id.clone());
                if self.videos.len() > obsidian_review::LIMIT {
                    return Err("At most eight distinct reviewed videos per batch");
                }
                self.review.insert(
                    Subject::Youtube {
                        video_id: id.clone(),
                        embedded: *embedded,
                    },
                    None,
                );
                return Ok(());
            }
            Media::Image(target) => target,
        };
        if !self.seen.insert(target.clone()) {
            return Ok(());
        }
        if self.seen.len() > obsidian_review::LIMIT {
            return Err("At most eight distinct new images per batch");
        }
        let raster = Raster::load(cfg, note, target)?;
        if let Some(path) = &raster.path {
            self.digests.insert(path.clone(), raster.digest);
        }
        if cfg.media_review.images {
            self.review.insert(raster.subject(), Some(target.clone()));
        }
        Ok(())
    }
}

pub struct Raster {
    path: Option<String>,
    digest: [u8; 32],
    pub mime: String,
    pub bytes: Vec<u8>,
}

impl Raster {
    pub fn subject(&self) -> Subject {
        let sha256 = self.digest.iter().map(|b| format!("{b:02x}")).collect();
        match &self.path {
            Some(path) => Subject::VaultImage {
                path: path.clone(),
                sha256,
            },
            None => Subject::InlineImage { sha256 },
        }
    }
    fn checked(path: Option<String>, mime: &str, bytes: Vec<u8>) -> Result<Self> {
        obsidian_raster::decode(mime, &bytes).map_err(|_| INVALID)?;
        Ok(Self {
            path,
            digest: Sha256::digest(&bytes).into(),
            mime: mime.into(),
            bytes,
        })
    }
    pub fn load(cfg: &Config, note: &str, target: &str) -> Result<Self> {
        if let Some(data) = target.strip_prefix("data:") {
            if target.len() > 16 * 1024 {
                return Err(INVALID);
            }
            let (mime, raw) = data.split_once(";base64,").ok_or(INVALID)?;
            return Self::checked(
                None,
                mime,
                BASE64_STANDARD.decode(raw).map_err(|_| INVALID)?,
            );
        }
        let decoded = target.replace("%20", " ");
        let path = LinkPath::resolve(Some(note), &decoded).ok_or(INVALID)?;
        for candidate in path.candidates() {
            if !cfg.image_allowed(candidate)? {
                return Err(INVALID);
            }
            let name = candidate.rsplit('/').next().ok_or(INVALID)?;
            let opened = Config::open_parent(&cfg.root, candidate)
                .and_then(|dir| obsidian_fs::open_file(&dir, name));
            let (file, meta) = match opened {
                Ok(pair) => pair,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(_) => return Err(INVALID),
            };
            if meta.len() > MAX_IMAGE_BYTES {
                return Err(INVALID);
            }
            let mut bytes = Vec::new();
            file.take(MAX_IMAGE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| INVALID)?;
            if bytes.len() as u64 != meta.len() {
                return Err(INVALID);
            }
            return Self::checked(
                Some(candidate.into()),
                image_type(candidate).ok_or(INVALID)?,
                bytes,
            );
        }
        Err(INVALID)
    }
}
