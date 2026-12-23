use super::analysis::{Source, Sources};
use obsidian_vaults::{Vault, content_revision};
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
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Vault-relative file path, including the extension.
    pub path: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadDailyNote {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    pub vault: String,
    /// Calendar date in YYYY-MM-DD format.
    pub date: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct FileContent {
    #[serde(flatten)]
    comments: super::comments::NoteComments,
    path: String,
    content: String,
    /// SHA-256 revision of the exact UTF-8 content returned, excluding comments and analysis.
    revision: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadFiles {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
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
    pub fn run(
        self,
        vault: &Vault,
        index: &obsidian_search::WatchedIndex,
    ) -> Result<Batch, String> {
        if !(1..=MAX_FILES).contains(&self.paths.len()) {
            return Err("Expected between 1 and 16 paths".into());
        }
        let mut budget = BatchBudget::new();
        let files = self
            .paths
            .into_iter()
            .map(|path| {
                Ok(match vault.read_file(&path) {
                    Ok(content) if budget.reserve(content.len()) => {
                        let comments = super::comments::include(
                            index,
                            &self.vault,
                            &path,
                            self.include_comments,
                        )?;
                        FileResult::Success(FileContent::new(path, content, comments))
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
            })
            .collect::<Result<Vec<_>, String>>()?;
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

impl FileContent {
    pub(crate) fn new(
        path: String,
        content: String,
        comments: super::comments::NoteComments,
    ) -> Self {
        Self {
            revision: content_revision(&content),
            path,
            content,
            comments,
        }
    }

    fn source(&self, vault: &str) -> Source {
        Source::new(vault, &self.path, &self.revision, &self.comments)
    }
}

impl Sources for FileContent {
    fn sources(&self, vault: &str) -> Vec<Source> {
        vec![self.source(vault)]
    }
}

impl Sources for Batch {
    fn sources(&self, vault: &str) -> Vec<Source> {
        self.files
            .iter()
            .filter_map(|result| match result {
                FileResult::Success(file) => Some(file.source(vault)),
                FileResult::Failure { .. } => None,
            })
            .collect()
    }
}
