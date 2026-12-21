use super::analysis::{Source, Sources};
use super::discovery::bound;
use obsidian_search::{Filters, WatchedIndex};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchNotes {
    /// Include a separate page of untrusted agent comments. Follow next_offset with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    /// Exact configured vault name. Omit to search all vaults.
    pub vault: Option<String>,
    /// Maximum number of results, defaults to 10.
    #[schemars(range(min = 1, max = 50))]
    limit: Option<usize>,
    /// Maximum characters per snippet, default 240. The combined response is capped at 256 KiB.
    #[schemars(range(min = 1, max = 2048))]
    excerpt_length: Option<usize>,
    #[serde(flatten)]
    criteria: Criteria,
}

#[derive(Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Criteria {
    /// A question or keywords with up to 24 distinct terms. Omit for filter-only results in path order.
    #[schemars(length(min = 1, max = 512))]
    query: Option<String>,
    /// Restrict query, literal phrase and exclusions to this source. note_text includes filenames. Requires query or phrase.
    source: Option<obsidian_search::Origin>,
    /// Exact vault-relative folder and its descendants.
    folder: Option<String>,
    /// Require all these tags. Leading # is optional. Case-insensitive.
    #[schemars(length(max = 16))]
    tags: Option<Vec<String>>,
    /// Include slash-delimited descendants for required and excluded tags. Default true.
    include_subtags: Option<bool>,
    /// Require exact, typed YAML values for all supplied top-level property names.
    properties: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// Require these top-level properties, even if their value is null.
    #[schemars(length(max = 16))]
    has_properties: Option<Vec<String>>,
    /// Inclusive modified time, RFC 3339 with UTC offset or Z.
    since: Option<String>,
    /// Exclusive modified time, RFC 3339 with UTC offset or Z.
    before: Option<String>,
    /// Exact case-sensitive substring of source text or one image description.
    #[schemars(length(min = 1, max = 512))]
    phrase: Option<String>,
    /// Reject any of these case-sensitive literal substrings in text or captions.
    #[schemars(length(max = 16))]
    exclude: Option<Vec<String>>,
    /// Reject any of these tags.
    #[schemars(length(max = 16))]
    exclude_tags: Option<Vec<String>>,
    /// Reject these vault-relative folders and their descendants.
    #[schemars(length(max = 16))]
    exclude_folders: Option<Vec<String>>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct SearchResults {
    results: Vec<Match>,
    /// True only if the response budget removed hits. Retry with shorter excerpts.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Match {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<super::comments::CommentPage>,
    /// Get the untrusted source comment with get_comment when the matching passage comes from a comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_id: Option<String>,
    /// Exact owner and source of this snippet. Use comment_version to pin a get_comment read.
    #[serde(rename = "match")]
    provenance: obsidian_search::Provenance,
    /// Returned with include_comments when the matching comment is outside the preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    matching_comment: Option<obsidian_search::comments::Comment>,
    comment_count: usize,
    vault: String,
    path: String,
    /// Indexed revision to pass with line to read_section.
    revision: String,
    /// Relative relevance for this query, highest first.
    score: f64,
    matched_terms: Vec<String>,
    /// Highlight ranges in snippet, as [start, end) in zero-based Unicode code points.
    snippet_ranges: Vec<[usize; 2]>,
    /// Filename matches as [start, end) in zero-based Unicode code points of the full path.
    path_ranges: Vec<[usize; 2]>,
    /// One-based line of the matching passage, null for title or metadata-only hits.
    line: Option<usize>,
    /// Use with the note path and revision for get_image_description or read_image.
    image_index: Option<usize>,
    /// Present for video metadata and AI video analysis hits. Pass to get_video_metadata with the note path and revision.
    video_index: Option<usize>,
    snippet: String,
}

impl Criteria {
    fn prepare(self) -> Result<(Option<String>, Filters), String> {
        let filters = Filters {
            source: self.source,
            folder: self.folder,
            tags: self.tags.unwrap_or_default(),
            include_subtags: self.include_subtags,
            properties: self.properties.unwrap_or_default(),
            has_properties: self.has_properties.unwrap_or_default(),
            since: bound(self.since.as_deref())?,
            before: bound(self.before.as_deref())?,
            phrase: self.phrase,
            exclude: self.exclude.unwrap_or_default(),
            exclude_tags: self.exclude_tags.unwrap_or_default(),
            exclude_folders: self.exclude_folders.unwrap_or_default(),
        };
        Ok((self.query, filters))
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SnapshotRequest {
    pub vault: String,
    /// Same matching criteria as search_notes, without display options.
    search: Criteria,
    /// A previous complete snapshot for the same search.
    if_snapshot: Option<String>,
}

impl SnapshotRequest {
    pub fn run(self, index: &WatchedIndex) -> Result<obsidian_search::SearchSnapshot, String> {
        let selector = serde_json::to_string(&self.search).map_err(|_| "Cannot encode search")?;
        let (query, filters) = self.search.prepare()?;
        let mut page = index.search_snapshot(
            &self.vault,
            query.as_deref(),
            filters,
            &selector,
            self.if_snapshot.as_deref(),
        )?;
        if super::excerpt::limit_rows(&mut page, |r| &mut r.matches)? {
            page.matches.clear();
            page.overflow = true;
        }
        Ok(page)
    }
}

impl SearchNotes {
    pub fn run(self, search: &WatchedIndex) -> Result<SearchResults, String> {
        let (query, filters) = self.criteria.prepare()?;
        let hits = search.search_with_excerpt(
            query.as_deref(),
            self.vault.as_deref(),
            self.limit.unwrap_or(10),
            filters,
            self.excerpt_length,
        )?;
        let results = hits
            .into_iter()
            .map(|hit| {
                let comments = super::comments::include(
                    search,
                    &hit.file.vault,
                    &hit.file.path,
                    self.include_comments,
                )?;
                let mut matching_comment = None;
                if let (Some(page), Some(id)) = (&comments, &hit.comment_id) {
                    let matched = if let Some(c) = page.comments.iter().find(|c| &c.id == id) {
                        c
                    } else {
                        let (c, _) = search.read_comment(&hit.file.vault, id, None)?;
                        matching_comment.insert(c)
                    };
                    if Some(&matched.version) != hit.provenance.comment_version.as_ref() {
                        return Err(
                            "Comment changed during the read. Refresh before retrying.".into()
                        );
                    }
                }
                Ok(Match {
                    comments,
                    matching_comment,
                    provenance: hit.provenance,
                    comment_id: hit.comment_id,
                    comment_count: hit.comment_count,
                    vault: hit.file.vault,
                    path: hit.file.path,
                    revision: hit.revision,
                    score: (hit.score * 1000.0).round() / 1000.0,
                    matched_terms: hit.matched_terms,
                    snippet_ranges: hit.snippet_ranges,
                    path_ranges: hit.path_ranges,
                    line: hit.line,
                    image_index: hit.image_index,
                    video_index: hit.video_index,
                    snippet: hit.snippet,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut response = SearchResults {
            results,
            truncated: false,
        };
        response.truncated = super::excerpt::limit_rows(&mut response, |r| &mut r.results)?;
        Ok(response)
    }
}

impl Sources for SearchResults {
    const LIMIT_EXCERPTS: bool = true;
    fn sources(&self, _: &str) -> Vec<Source> {
        self.results
            .iter()
            .map(|hit| Source::new(&hit.vault, &hit.path, &hit.revision, &hit.comments))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::Vaults;
    use serde_json::json;
    use std::{fs, sync::Arc};

    #[test]
    fn snapshot_compares_all_matches_and_binds_the_filter() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Example");
        fs::create_dir_all(folder.join(".obsidian")).unwrap();
        for i in 0..60 {
            fs::write(folder.join(format!("{i:02}.md")), "children #idea").unwrap();
        }
        let vaults = Vaults::new(vec!["Example".into()])
            .unwrap()
            .mount(root.path())
            .unwrap();
        let index = WatchedIndex::start(Arc::new(vaults)).unwrap();
        let snapshot = |tag: &str, previous: Option<&str>| {
            let req: SnapshotRequest = serde_json::from_value(json!({
                "vault":"Example","search":{"query":"child","tags":[tag]},"if_snapshot":previous
            }))
            .unwrap();
            req.run(&index).unwrap()
        };
        let all = snapshot("idea", None);
        assert_eq!(all.matches.len(), 60);
        assert!(!all.overflow && !all.unchanged);
        let same = snapshot("idea", Some(&all.snapshot));
        assert!(same.unchanged && same.matches.is_empty());
        let other = snapshot("done", Some(&all.snapshot));
        assert!(!other.unchanged && other.matches.is_empty());
        let query: SearchNotes = serde_json::from_value(json!({
            "vault":"Example","query":"child","tags":["idea"],"include_analysis":true,"limit":50
        }))
        .unwrap();
        assert!(query.analysis.include_analysis);
        assert_eq!(query.run(&index).unwrap().results.len(), 50);
    }

    #[test]
    fn search_serializes_highlights_relative_to_the_returned_fields() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("Example/.obsidian")).unwrap();
        fs::write(
            root.path().join("Example/Children.md"),
            "👋 Child and children",
        )
        .unwrap();
        let vaults = Vaults::new(vec!["Example".into()])
            .unwrap()
            .mount(root.path())
            .unwrap();
        let index = WatchedIndex::start(Arc::new(vaults)).unwrap();
        let query: SearchNotes = serde_json::from_value(json!({"query":"child"})).unwrap();
        let result = serde_json::to_value(query.run(&index).unwrap()).unwrap();
        let hit = &result["results"][0];
        assert_eq!(hit["snippet_ranges"], json!([[2, 7], [12, 20]]));
        assert_eq!(hit["path_ranges"], json!([[0, 8]]));
    }
}
