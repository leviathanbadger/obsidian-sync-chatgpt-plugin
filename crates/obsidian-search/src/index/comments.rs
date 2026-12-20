use super::{FileId, Index, Metadata, Passage, Structure};
use crate::comments::{Capabilities, Comment};
use obsidian_markdown::{Image, Video};

/// Search-only passages. Never insert comment text into note Markdown, links,
/// tasks, fingerprints, dates, properties, sync revisions or source offsets.
pub(crate) struct Page {
    pub id: String,
    pub version: String,
    pub text: String,
    pub images: Vec<Image>,
    pub videos: Vec<Video>,
}

impl Page {
    fn new(c: &Comment, options: &Capabilities) -> Self {
        let parsed = Structure::parse(&c.body);
        let mut text = format!("{}\n{}\n", c.title, c.source);
        for (_, part) in Metadata::parts(&c.body, parsed.data_urls.iter()) {
            text.push_str(part);
            text.push(' ');
        }
        Self {
            id: c.id.clone(),
            version: c.version.clone(),
            text,
            images: if options.image_analysis {
                parsed.images
            } else {
                vec![]
            },
            videos: if options.video_metadata {
                parsed.videos
            } else {
                vec![]
            },
        }
    }
}

impl Metadata {
    pub(crate) fn comment_at(&self, passage: Passage) -> Option<(&Page, Option<usize>)> {
        let note = self.structure.as_ref()?;
        let (mut i, image) = match passage {
            Passage::Comment(i) => return self.comments.get(i).map(|p| (p, None)),
            Passage::Image(i) => (i.checked_sub(note.images.len())?, true),
            Passage::Video(i) => (i.checked_sub(note.videos.len())?, false),
        };
        for page in &self.comments {
            let count = if image {
                page.images.len()
            } else {
                page.videos.len()
            };
            if i < count {
                return Some((page, Some(i)));
            }
            i -= count;
        }
        None
    }
}

impl Index {
    pub(crate) fn attach_comments(
        &mut self,
        file: &FileId,
        comments: &[&Comment],
        options: &Capabilities,
    ) -> bool {
        let Some(doc) = self.docs.get(file) else {
            return false;
        };
        let Some(note) = doc.metadata.structure.as_ref() else {
            return false;
        };
        if doc
            .metadata
            .comments
            .iter()
            .map(|p| &p.version)
            .eq(comments.iter().map(|c| &c.version))
        {
            return false;
        }
        // Changing comment media counts moves virtual passage offsets. Reindex
        // just this note and retain only its own stable enrichment slots.
        let mut metadata = Metadata {
            revision: doc.metadata.revision.clone(),
            modified: doc.metadata.modified,
            fingerprint: doc.metadata.fingerprint.clone(),
            structure: doc.metadata.structure.clone(),
            comments: comments.iter().map(|c| Page::new(c, options)).collect(),
            ..Default::default()
        };
        for (&i, text) in doc.metadata.captions.range(..note.images.len()) {
            metadata.captions.insert(i, text.clone());
        }
        for (&i, text) in doc.metadata.video_text.range(..note.videos.len()) {
            metadata.video_text.insert(i, text.clone());
            if let Some(&at) = doc.metadata.video_analysis_start.get(&i) {
                metadata.video_analysis_start.insert(i, at);
            }
        }
        self.insert_prepared(file.clone(), doc.text.clone(), metadata);
        true
    }
}
