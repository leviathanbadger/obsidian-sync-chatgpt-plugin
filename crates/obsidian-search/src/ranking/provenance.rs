use crate::index::{Document, Passage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(inline)]
pub enum Origin {
    NoteText,
    CommentText,
    NoteMediaAnalysis,
    CommentMediaAnalysis,
    NoteVideoMetadata,
    CommentVideoMetadata,
}

#[derive(Debug, Serialize, JsonSchema)]
#[schemars(inline)]
pub struct Provenance {
    pub origin: Origin,
    pub comment_id: Option<String>,
    pub comment_version: Option<String>,
    pub media_kind: Option<&'static str>,
    /// Zero-based within this kind and this owner, never across comments.
    pub media_index: Option<usize>,
    /// For comment media pass this to get_comment as analysis_offset.
    pub analysis_offset: Option<usize>,
}

impl Document {
    fn origin(&self, base: usize, passage: Passage, comment: bool) -> Origin {
        use Origin::*;
        match passage {
            Passage::Comment(_) => CommentText,
            Passage::Video(i) if base == self.metadata.video_slot_start(self.text.len(), i) => {
                if comment {
                    CommentVideoMetadata
                } else {
                    NoteVideoMetadata
                }
            }
            _ if comment => CommentMediaAnalysis,
            _ => NoteMediaAnalysis,
        }
    }

    pub(crate) fn allows(&self, offset: usize, source: Option<Origin>) -> bool {
        let Some(source) = source else { return true };
        if offset <= self.text.len() {
            return source == Origin::NoteText;
        }
        self.metadata
            .passage_at(self.text.len(), offset)
            .is_some_and(|(base, p, _)| {
                self.origin(base, p, self.metadata.comment_at(p).is_some()) == source
            })
    }

    pub(super) fn provenance(&self, offset: usize) -> Provenance {
        let passage = self.metadata.passage_at(self.text.len(), offset);
        let comment = passage.and_then(|(_, p, _)| self.metadata.comment_at(p));
        let (media_kind, index) = match passage {
            Some((_, Passage::Image(i), _)) => (Some("image"), Some(i)),
            Some((_, Passage::Video(i), _)) => (Some("video"), Some(i)),
            _ => (None, None),
        };
        Provenance {
            origin: passage.map_or(Origin::NoteText, |(base, p, _)| {
                self.origin(base, p, comment.is_some())
            }),
            comment_id: comment.map(|(c, _)| c.id.clone()),
            comment_version: comment.map(|(c, _)| c.version.clone()),
            media_kind,
            media_index: comment.map_or(index, |(_, i)| i),
            analysis_offset: comment.and_then(|(c, i)| {
                i.map(|i| {
                    i + if media_kind == Some("video") {
                        c.images.len()
                    } else {
                        0
                    }
                })
            }),
        }
    }
}
