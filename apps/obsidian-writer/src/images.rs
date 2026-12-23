//! Resolve new embeds locally on every plan (including the final save).
//! No URL client, attachment search or ambient access to caller-supplied paths.
use crate::workspace::Config;
use base64::prelude::*;
use obsidian_edits::Result;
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
    pub digests: BTreeMap<String, [u8; 32]>,
}

impl Verifier {
    pub fn check(&mut self, cfg: &Config, note: &str, target: &str) -> Result<()> {
        if !self.seen.insert(target.into()) {
            return Ok(());
        }
        if self.seen.len() > 8 {
            return Err("At most eight distinct new images per batch");
        }
        if let Some(data) = target.strip_prefix("data:") {
            if target.len() > 16 * 1024 {
                return Err(INVALID);
            }
            let (mime, raw) = data.split_once(";base64,").ok_or(INVALID)?;
            let bytes = BASE64_STANDARD.decode(raw).map_err(|_| INVALID)?;
            obsidian_raster::decode(mime, &bytes).map_err(|_| INVALID)?;
            return Ok(());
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
            obsidian_raster::decode(image_type(candidate).ok_or(INVALID)?, &bytes)
                .map_err(|_| INVALID)?;
            // A different, still valid picture must not inherit an approval.
            self.digests
                .insert(candidate.into(), Sha256::digest(&bytes).into());
            return Ok(());
        }
        Err(INVALID)
    }
}
