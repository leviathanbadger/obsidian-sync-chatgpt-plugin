use super::analysis::{Source, Sources};
use obsidian_search::WatchedIndex;
use obsidian_vaults::{FileId, Vault};
use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::note::Note;
use obsidian_markdown::catalog::{BlockPage, Description, Kind, ListBlocks};

pub fn blocks(
    request: ListBlocks,
    vault: &Vault,
    search: &WatchedIndex,
) -> Result<BlockPage, String> {
    let file = FileId {
        vault: request.vault.clone(),
        path: request.path.clone(),
    };
    let note = Note::read(vault, search, file, request.revision.clone())?;
    request
        .page(&note.structure, &note.text, note.revision)
        .map_err(String::from)
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetOutline {
    /// comment_count is always returned for notes. Set true to preview untrusted comments. Continue with list_comments.
    #[serde(default)]
    pub include_comments: bool,
    #[serde(flatten)]
    pub analysis: super::analysis::Options,
    /// Append structural entries after videos. Native IDs stay in blocks.
    #[serde(default)]
    include_blocks: bool,
    pub vault: String,
    /// Vault-relative file path.
    path: String,
    /// Reject the read if the file has changed since this revision.
    revision: Option<String>,
    /// Use next_offset from the previous page. Defaults to zero.
    offset: Option<usize>,
    /// Combined entries per page, default 100.
    #[schemars(range(min = 1, max = 200))]
    limit: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Outline {
    #[serde(flatten)]
    pub comments: super::comments::NoteComments,
    vault: String,
    path: String,
    revision: String,
    line_count: usize,
    /// Entries are paged in groups, headings, blocks, images, then videos.
    headings: Vec<Heading>,
    blocks: Vec<Block>,
    document_blocks: Vec<Description>,
    images: Vec<Image>,
    /// Video links and embeds in source order, even when metadata lookup is disabled.
    videos: Vec<Video>,
    next_offset: Option<usize>,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Heading {
    block_ref: String,
    content_hash: String,
    level: u8,
    title: String,
    /// Starting line of the parent heading, or null for a root.
    parent_line: Option<usize>,
    start_line: usize,
    /// Last line before the next heading, excluding subsections. May equal start_line.
    direct_end_line: usize,
    /// Checkboxes in this section including subtasks, excluding subsections.
    direct_task_count: usize,
    /// Last line of the section, including its descendants.
    end_line: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Block {
    block_id: String,
    start_line: usize,
    end_line: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Image {
    /// Zero-based index for get_image_description or read_image, independent of pagination.
    image_index: usize,
    /// Literal destination. Inline image payloads are omitted.
    target: String,
    syntax: String,
    start_line: usize,
    end_line: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
struct Video {
    /// Zero-based index for get_video_metadata, independent of image indices.
    video_index: usize,
    provider: &'static str,
    video_id: String,
    start_line: usize,
    end_line: usize,
}

impl GetOutline {
    pub fn run(self, vault: &Vault, search: &WatchedIndex) -> Result<Outline, String> {
        let limit = self.limit.unwrap_or(100);
        if !(1..=200).contains(&limit) {
            return Err("Use an outline limit between 1 and 200.".into());
        }
        let file = FileId {
            vault: self.vault.clone(),
            path: self.path.clone(),
        };
        let note = Note::read(vault, search, file, self.revision)?;
        let doc = note.structure;
        let offset = self.offset.unwrap_or(0);
        let video_start = doc.headings.len() + doc.blocks.len() + doc.images.len();
        let catalog = doc.catalog(&note.text, &self.vault, &self.path, &note.revision);
        let block_start = video_start + doc.videos.len();
        let total = block_start
            + if self.include_blocks {
                catalog.entries.len()
            } else {
                0
            };
        if offset > total {
            return Err("Offset exceeds the outline length.".into());
        }
        let end = (offset + limit).min(total);
        let mut page = Outline {
            comments: super::comments::include(
                search,
                &self.vault,
                &self.path,
                self.include_comments,
            )?,
            vault: self.vault,
            path: self.path,
            revision: note.revision,
            line_count: doc.line_count(),
            headings: Vec::new(),
            blocks: Vec::new(),
            document_blocks: Vec::new(),
            images: Vec::new(),
            videos: Vec::new(),
            next_offset: (end < total).then_some(end),
        };
        // Many embeds can share one reference definition. Bound the expanded
        // destinations per response while preserving the global image index.
        let mut remaining = 256 * 1024usize;
        for i in offset..end {
            if let Some(h) = doc.headings.get(i) {
                let direct = doc.direct_section(i);
                let span = catalog.get(Kind::Section, h.lines.start).unwrap();
                page.headings.push(Heading {
                    block_ref: catalog.reference(Kind::Section, h.lines.start),
                    content_hash: catalog.hash(span),
                    direct_end_line: direct.end,
                    direct_task_count: doc.tasks_in(direct).len(),
                    level: h.level,
                    title: h.title.clone(),
                    parent_line: h.parent.map(|p| doc.headings[p].lines.start),
                    start_line: h.lines.start,
                    end_line: h.lines.end,
                });
            } else if let Some(b) = doc.blocks.get(i - doc.headings.len()) {
                page.blocks.push(Block {
                    block_id: b.id.clone(),
                    start_line: b.lines.start,
                    end_line: b.lines.end,
                });
            } else if i >= block_start {
                page.document_blocks
                    .push(catalog.describe(catalog.entries[i - block_start]));
            } else if i >= video_start {
                let video_index = i - video_start;
                let video = &doc.videos[video_index];
                page.videos.push(Video {
                    video_index,
                    provider: video.id.provider(),
                    video_id: video.id.id().to_owned(),
                    start_line: video.lines.start,
                    end_line: video.lines.end,
                });
            } else {
                let image_index = i - doc.headings.len() - doc.blocks.len();
                let image = &doc.images[image_index];
                let target = if image
                    .target
                    .get(..5)
                    .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
                {
                    "data:[omitted]"
                } else {
                    image.target.as_ref()
                };
                if target.len() > remaining && i > offset {
                    page.next_offset = Some(i);
                    break;
                }
                remaining = remaining.saturating_sub(target.len());
                page.images.push(Image {
                    image_index,
                    target: target.to_owned(),
                    syntax: if image.wiki { "wiki" } else { "markdown" }.into(),
                    start_line: image.lines.start,
                    end_line: image.lines.end,
                });
            }
        }
        Ok(page)
    }
}

impl Sources for Outline {
    fn sources(&self, vault: &str) -> Vec<Source> {
        vec![Source::new(
            vault,
            &self.path,
            &self.revision,
            &self.comments,
        )]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{section::ReadSection, tasks::ListTasks};
    use obsidian_vaults::Vaults;
    use serde_json::{from_value, json, to_value};
    use std::{fs, sync::Arc};

    #[test]
    fn task_list_discovery_agrees_with_index_and_precise_reads() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Example");
        fs::create_dir_all(folder.join(".obsidian")).unwrap();
        let path = folder.join("Plan.md");
        fs::write(
            &path,
            "## Tasks\nFirst\n\n- [ ] One\n\nLater\n\n- [ ] Two\n\t- [ ] Child\n- [ ] Three\n",
        )
        .unwrap();
        let vaults = Arc::new(
            Vaults::new(vec!["Example".into()])
                .unwrap()
                .mount(root.path())
                .unwrap(),
        );
        let search = WatchedIndex::start(vaults.clone()).unwrap();
        let vault = vaults.get("Example").unwrap();
        let input = json!({"vault":"Example","path":"Plan.md","include_blocks":true});
        let outline = from_value::<GetOutline>(input)
            .unwrap()
            .run(vault, &search)
            .unwrap();
        let page = blocks(
            from_value(
                json!({"vault":"Example","path":"Plan.md","kind":"list","offset":1,"limit":1}),
            )
            .unwrap(),
            vault,
            &search,
        )
        .unwrap();
        assert_eq!(page.next_offset, Some(2));
        let list = &page.blocks[0];
        assert_eq!(
            list.parent_ref.as_ref(),
            Some(&outline.headings[0].block_ref)
        );
        assert!(
            outline
                .document_blocks
                .iter()
                .any(|b| b.block_ref == list.block_ref)
        );
        let filtered = json!({"vault":"Example","path":"Plan.md","revision":page.revision,"list_ref":list.block_ref});
        let result = to_value(
            from_value::<ListTasks>(filtered)
                .unwrap()
                .run(&search)
                .unwrap(),
        )
        .unwrap();
        let tasks = result["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[0]["line"], 8);
        assert_eq!(tasks[1]["line"], 10);
        let read = || {
            from_value::<ReadSection>(
                json!({"vault":"Example","path":"Plan.md","block_ref":tasks[0]["block_ref"]}),
            )
            .unwrap()
            .run(vault, &search)
        };
        assert_eq!(
            to_value(read().unwrap()).unwrap()["content"],
            "- [ ] Two\n\t- [ ] Child\n"
        );
        fs::write(path, "Changed\n").unwrap();
        assert!(read().is_err());
    }
}
