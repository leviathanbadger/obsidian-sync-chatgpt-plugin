use obsidian_vaults::Vault;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

pub(super) const MAX_FILES: usize = 16;
pub(super) const MAX_BATCH_BYTES: usize = 1024 * 1024;
pub(super) const BATCH_FULL: &str = "Batch exceeds 1 MiB. Retry this file separately.";

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadFile {
    pub vault: String,
    /// Vault-relative file path, including the extension.
    pub path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadDailyNote {
    pub vault: String,
    /// Calendar date in YYYY-MM-DD format.
    pub date: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct FileContent {
    pub path: String,
    pub content: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadFiles {
    pub vault: String,
    /// Vault-relative file paths including extensions, in the desired order.
    #[schemars(length(min = 1, max = 16))]
    paths: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Batch {
    files: Vec<FileResult>,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(untagged)]
enum FileResult {
    Success(FileContent),
    Failure { path: String, error: String },
}

impl ReadFiles {
    pub fn run(self, vault: &Vault) -> Result<Batch, String> {
        if !(1..=MAX_FILES).contains(&self.paths.len()) {
            return Err("Expected between 1 and 16 paths".into());
        }
        let mut remaining = MAX_BATCH_BYTES;
        let files = self
            .paths
            .into_iter()
            .map(|path| match vault.read_file(&path) {
                Ok(content) if content.len() <= remaining => {
                    remaining -= content.len();
                    FileResult::Success(FileContent { path, content })
                }
                Ok(_) => FileResult::Failure {
                    path,
                    error: BATCH_FULL.into(),
                },
                Err(error) => FileResult::Failure {
                    path,
                    error: error.to_string(),
                },
            })
            .collect();
        Ok(Batch { files })
    }
}
