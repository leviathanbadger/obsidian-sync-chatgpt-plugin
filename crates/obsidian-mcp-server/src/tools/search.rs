use obsidian_search::WatchedIndex;
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchNotes {
    /// A question or keywords, with up to 24 distinct search terms.
    #[schemars(length(min = 1, max = 512))]
    query: String,
    /// Exact configured vault name. Omit to search all vaults.
    pub vault: Option<String>,
    /// Maximum number of results, defaults to 10.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct SearchResults {
    results: Vec<Match>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Match {
    vault: String,
    path: String,
    /// Indexed revision to pass with line to read_section.
    revision: String,
    /// Relative relevance for this query, highest first.
    score: f64,
    matched_terms: Vec<String>,
    /// One-based line of the matching passage, null for title-only hits.
    line: Option<usize>,
    /// Present for an AI-generated image snippet. Use with read_image and the note path.
    image_index: Option<usize>,
    snippet: String,
}

impl SearchNotes {
    pub fn run(self, search: &WatchedIndex) -> Result<SearchResults, String> {
        let hits = search.search(&self.query, self.vault.as_deref(), self.limit.unwrap_or(10))?;
        let results = hits
            .into_iter()
            .map(|hit| Match {
                vault: hit.file.vault,
                path: hit.file.path,
                revision: hit.revision,
                score: (hit.score * 1000.0).round() / 1000.0,
                matched_terms: hit.matched_terms,
                line: hit.line,
                image_index: hit.image_index,
                snippet: hit.snippet,
            })
            .collect();
        Ok(SearchResults { results })
    }
}
