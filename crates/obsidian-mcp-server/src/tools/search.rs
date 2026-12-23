use super::analysis::{Source, Sources};
use super::discovery::bound;
use super::page::Page;
use obsidian_search::{Filters, SearchOrder, SearchWindow, WatchedIndex};
use obsidian_vaults::MountedVaults;
use rmcp::schemars;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchNotes {
    /// Pass next_cursor with identical vault, criteria and sort. Restart if the index changes.
    #[schemars(length(max = 40))]
    cursor: Option<String>,
    /// Default relevance. modified_desc uses file modification time. daily_date_desc uses the configured daily note layout, newest first with other notes last.
    #[serde(default)]
    sort: Sort,
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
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

#[derive(Clone, Copy, Default, Deserialize, Hash, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Sort {
    #[default]
    Relevance,
    ModifiedDesc,
    DailyDateDesc,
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
    /// All matching notes before applying the page or byte limit.
    total_matches: usize,
    /// Follow next_cursor whenever this is true, even on a short page.
    has_more: bool,
    /// Pass as cursor on the next request. Null on the last page.
    next_cursor: Option<String>,
    /// True only if the response budget shortened this page. Continue with next_cursor.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    truncated: bool,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Match {
    #[serde(flatten)]
    pub comments: super::comments::NoteComments,
    /// Get the untrusted source comment with get_comment when the matching passage comes from a comment.
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_id: Option<String>,
    /// Exact owner and source of this snippet. Use comment_version to pin a get_comment read.
    #[serde(rename = "match")]
    provenance: obsidian_search::Provenance,
    /// Returned with include_comments when the matching comment is outside the preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    matching_comment: Option<obsidian_search::comments::Comment>,
    vault: String,
    path: String,
    /// Indexed revision to pass with line to read_section.
    revision: String,
    /// Calendar date for a matching configured daily path when sorting by daily_date_desc.
    #[serde(skip_serializing_if = "Option::is_none")]
    daily_date: Option<String>,
    /// Indexed file modification time when sorting by modified_desc.
    #[serde(skip_serializing_if = "Option::is_none")]
    modified_at: Option<String>,
    /// Relative relevance for this query, highest first by default.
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
    pub fn run(
        self,
        search: &WatchedIndex,
        vaults: &MountedVaults,
    ) -> Result<SearchResults, String> {
        let names = vaults
            .keys()
            .filter(|name| self.vault.as_ref().is_none_or(|v| v == *name))
            .map(String::as_str);
        let mut layouts = BTreeMap::new();
        let order = match self.sort {
            Sort::Relevance => SearchOrder::Relevance,
            Sort::ModifiedDesc => SearchOrder::ModifiedDesc,
            Sort::DailyDateDesc => {
                for name in names.clone() {
                    let layout = vaults[name].daily_notes().map_err(|e| e.to_string())?;
                    layout
                        .path(jiff::civil::Date::constant(2000, 1, 1))
                        .map_err(|e| e.to_string())?;
                    layouts.insert(name, layout);
                }
                SearchOrder::DailyDateDesc(&layouts)
            }
        };
        let selector = serde_json::to_string(&self.criteria).map_err(|_| "Cannot encode search")?;
        let page = Page::start_many(
            search,
            names,
            ("search", &self.vault, selector, self.sort, &layouts),
            self.cursor.as_deref(),
        )?;
        let (query, filters) = self.criteria.prepare()?;
        let (hits, total_matches) = search.search_page(
            query.as_deref(),
            self.vault.as_deref(),
            filters,
            SearchWindow {
                offset: page.offset,
                limit: self.limit.unwrap_or(10),
                excerpt_length: self.excerpt_length,
                order,
            },
        )?;
        let results = hits
            .into_iter()
            .map(|hit| {
                let comments = super::comments::NoteComments::indexed(
                    search,
                    &hit.file.vault,
                    &hit.file.path,
                    self.include_comments,
                    hit.comment_count,
                )?;
                let mut matching_comment = None;
                if let (Some(page), Some(id)) = (&comments.page, &hit.comment_id) {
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
                    vault: hit.file.vault,
                    path: hit.file.path,
                    revision: hit.revision,
                    daily_date: hit.daily_date.map(|d| d.to_string()),
                    modified_at: hit.modified.map(super::status::timestamp).transpose()?,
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
            total_matches,
            has_more: false,
            next_cursor: None,
            truncated: false,
        };
        response.truncated = super::excerpt::limit_rows(&mut response, |r| &mut r.results)?;
        // A large excerpt or comment can shorten a page. Advance only by
        // the number actually delivered so no match is skipped.
        response.has_more = page.offset + response.results.len() < total_matches;
        response.next_cursor = page.finish(response.results.len(), response.has_more)?;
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
        let vaults = Arc::new(vaults);
        let index = WatchedIndex::start(vaults.clone()).unwrap();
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
        assert_eq!(query.run(&index, &vaults).unwrap().results.len(), 50);
    }

    #[test]
    fn phrase_pages_cover_all_hits_and_sort_by_calendar_or_edits() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Example");
        fs::create_dir_all(folder.join(".obsidian")).unwrap();
        let settings = folder.join(".obsidian/daily-notes.json");
        fs::write(&settings, r#"{"folder":"Journal","format":"DD-MM-YYYY"}"#).unwrap();
        let journal = folder.join("Journal");
        fs::create_dir(&journal).unwrap();
        use std::time::{Duration, UNIX_EPOCH};
        for month in 1..=2 {
            for day in 1..=28 {
                let path = journal.join(format!("{day:02}-{month:02}-2024.md"));
                fs::write(&path, "read library book").unwrap();
                fs::File::options()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(
                        UNIX_EPOCH + Duration::from_secs(1_700_000_000 - month * 100 - day),
                    )
                    .unwrap();
            }
        }
        let vaults = Arc::new(
            Vaults::new(vec!["Example".into()])
                .unwrap()
                .mount(root.path())
                .unwrap(),
        );
        let index = WatchedIndex::start(vaults.clone()).unwrap();
        let run = |args: serde_json::Value| {
            serde_json::from_value::<SearchNotes>(args)
                .unwrap()
                .run(&index, &vaults)
        };
        let mut args = json!({"vault":"Example","folder":"Journal","phrase":"library book","source":"note_text","limit":50});
        let first = run(args.clone()).unwrap();
        assert_eq!(
            (
                first.results.len(),
                first.total_matches,
                first.has_more,
                first.truncated
            ),
            (50, 56, true, false)
        );
        args["cursor"] = json!(first.next_cursor.unwrap());
        let last = run(args.clone()).unwrap();
        assert_eq!(
            (last.results.len(), last.has_more, last.next_cursor),
            (6, false, None)
        );
        assert!(
            first
                .results
                .iter()
                .chain(&last.results)
                .map(|m| &m.path)
                .is_sorted()
        );
        assert_eq!(last.results.last().unwrap().path, "Journal/28-02-2024.md");
        for (key, value) in [
            ("cursor", "invalid"),
            ("phrase", "library"),
            ("sort", "modified_desc"),
        ] {
            let mut changed = args.clone();
            changed[key] = json!(value);
            assert!(run(changed).is_err());
        }
        args["cursor"] = json!(null);
        args["limit"] = json!(1);
        args["sort"] = json!("modified_desc");
        let recent = run(args.clone()).unwrap();
        assert_eq!(recent.results[0].path, "Journal/01-01-2024.md");
        assert!(recent.results[0].modified_at.is_some());
        args["sort"] = json!("daily_date_desc");
        let latest = run(args.clone()).unwrap();
        assert_eq!(latest.results[0].daily_date.as_deref(), Some("2024-02-28"));
        args["cursor"] = json!(latest.next_cursor.unwrap());
        args["limit"] = json!(2);
        assert_eq!(
            run(args.clone()).unwrap().results[0].path,
            "Journal/27-02-2024.md"
        );
        fs::write(settings, r#"{"folder":"Journal","format":"YYYY-MM-DD"}"#).unwrap();
        assert!(run(args).is_err());
    }

    #[test]
    fn cross_vault_ties_use_vault_and_path_and_scope_cursor_to_all_generations() {
        let root = tempfile::tempdir().unwrap();
        for name in ["First", "Second"] {
            let folder = root.path().join(name);
            fs::create_dir_all(folder.join(".obsidian")).unwrap();
            for path in ["2024-02-29.md", "2023-02-29.md"] {
                fs::write(folder.join(path), "match").unwrap();
            }
        }
        let vaults = Arc::new(
            Vaults::new(vec!["First".into(), "Second".into()])
                .unwrap()
                .mount(root.path())
                .unwrap(),
        );
        let index = WatchedIndex::start(vaults.clone()).unwrap();
        let run = |args: serde_json::Value| {
            serde_json::from_value::<SearchNotes>(args)
                .unwrap()
                .run(&index, &vaults)
        };
        let mut args = json!({"phrase":"match","sort":"daily_date_desc","limit":1});
        let mut hits = vec![];
        let first = run(args.clone()).unwrap();
        assert_eq!(first.total_matches, 4);
        for _ in 0..4 {
            let page = run(args.clone()).unwrap();
            args["cursor"] = json!(page.next_cursor);
            let hit = page.results.into_iter().next().unwrap();
            hits.push((hit.vault, hit.daily_date));
        }
        assert!(args["cursor"].is_null());
        assert_eq!(
            hits,
            vec![
                ("First".into(), Some("2024-02-29".into())),
                ("Second".into(), Some("2024-02-29".into())),
                ("First".into(), None),
                ("Second".into(), None)
            ]
        );
        args["cursor"] = json!(first.next_cursor);
        let mut scoped = args.clone();
        scoped["vault"] = json!("First");
        assert!(run(scoped.clone()).is_err());
        scoped["cursor"] = json!(null);
        scoped["cursor"] = json!(run(scoped.clone()).unwrap().next_cursor);
        let before = index.generation("Second").unwrap();
        fs::write(root.path().join("Second/New.md"), "match").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while index.generation("Second").unwrap() == before {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(run(args).is_err());
        assert!(run(scoped).is_ok());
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
        let vaults = Arc::new(vaults);
        let index = WatchedIndex::start(vaults.clone()).unwrap();
        let query: SearchNotes = serde_json::from_value(json!({"query":"child"})).unwrap();
        let result = serde_json::to_value(query.run(&index, &vaults).unwrap()).unwrap();
        let hit = &result["results"][0];
        assert_eq!(hit["snippet_ranges"], json!([[2, 7], [12, 20]]));
        assert_eq!(hit["path_ranges"], json!([[0, 8]]));
    }
}
