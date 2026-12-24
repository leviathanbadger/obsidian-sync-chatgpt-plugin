//! One small, replaceable proof per writer-created header. No note contents,
//! paths or markers are added to the replica. Missing proof preserves YAML.
use super::*;
use crate::workspace::Plan;
use obsidian_fs::{open_file, open_root};
use std::io::{self, Read};

fn stamp_name(vault: &str, path: &str) -> String {
    let hash = content_revision(&format!("{vault}\0{path}"));
    format!("frontmatter-v1-{}.stamp", &hash[7..])
}

fn proof(identity: &Identity, revision: &str) -> String {
    content_revision(&serde_json::to_string(&(identity, revision)).expect("identity and revision"))
}

impl Config {
    pub(crate) fn owns_frontmatter(&self, path: &str, identity: &Identity, revision: &str) -> bool {
        let Ok(root) = open_root(&self.state) else {
            return false;
        };
        let Ok((file, _)) = open_file(&root, &stamp_name(&self.vault, path)) else {
            return false;
        };
        let expected = proof(identity, revision);
        let mut saved = String::new();
        file.take(expected.len() as u64 + 1)
            .read_to_string(&mut saved)
            .is_ok()
            && saved == expected
    }

    pub(super) fn remember_frontmatter(&self, path: &str, plan: &Plan) -> io::Result<()> {
        let stamp = self.state.join(stamp_name(&self.vault, path));
        if !plan.writer_frontmatter {
            return match std::fs::remove_file(stamp) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
        }
        let mut temp = NamedTempFile::new_in(&self.state)?;
        let token = proof(&plan.identities[path], &plan.preview.after_revision);
        temp.write_all(token.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist(stamp)?;
        Ok(())
    }
}
