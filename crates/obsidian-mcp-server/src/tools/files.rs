use obsidian_vaults::Vault;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

pub(super) const MAX_FILES: usize = 16;
pub(super) struct BatchBudget(usize);

impl BatchBudget {
    pub fn new() -> Self {
        Self(1024 * 1024)
    }

    /// A rejected file leaves room for later, smaller files.
    pub fn reserve(&mut self, bytes: usize) -> bool {
        let Some(left) = self.0.checked_sub(bytes) else {
            return false;
        };
        self.0 = left;
        true
    }
}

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
        let mut budget = BatchBudget::new();
        let files = self
            .paths
            .into_iter()
            .map(|path| match vault.read_file(&path) {
                Ok(content) if budget.reserve(content.len()) => {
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

#[test]
fn a_rejected_file_does_not_consume_the_rest_of_the_batch() {
    let mut budget = BatchBudget::new();
    assert!(budget.reserve(1024 * 1024 - 3));
    assert!(!budget.reserve(4));
    assert!(budget.reserve(3));
    assert!(!budget.reserve(1));
    assert!(budget.reserve(0));
}
