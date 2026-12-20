use super::{FileId, Structure, WatchedIndex};
use crate::comments::{Analysis, Kind, Media, MediaStatus};
use obsidian_markdown::Lines;

impl WatchedIndex {
    /// Count references in the selection but only resolve the requested page.
    /// Keep original note indices even for sections and disabled providers.
    pub fn note_media(
        &self,
        file: &FileId,
        revision: &str,
        note: &Structure,
        selection: Option<Lines>,
        offset: usize,
    ) -> Result<(usize, Vec<Analysis>), &'static str> {
        let selected = |line: usize| selection.is_none_or(|s| (s.start..=s.end).contains(&line));
        let images = note
            .images
            .iter()
            .enumerate()
            .filter(|(_, image)| selected(image.lines.start))
            .map(|(i, _)| (i, None));
        let videos = note
            .videos
            .iter()
            .enumerate()
            .filter(|(_, video)| selected(video.lines.start))
            .map(|(i, video)| (i, Some(&video.id)));
        let refs = images.chain(videos);
        let total = refs.clone().count();
        if total <= offset {
            return Ok((total, vec![]));
        }
        let state = self.state.read().map_err(|_| "Search index unavailable")?;
        let indexed = state
            .index
            .docs
            .get(file)
            .is_some_and(|doc| doc.metadata.revision == revision);
        let mut media = Media::new(Some(0));
        for (i, video) in refs.skip(offset).take(crate::comments::ANALYSIS_PAGE_SIZE) {
            if let Some(id) = video {
                let (status, text, reason) = if !indexed && state.video_options(&file.vault).0 {
                    (MediaStatus::NotIndexed, None, None)
                } else {
                    state.media_video(file, i, id)
                };
                media.record(Kind::Video, i, status, text, reason);
            } else {
                let (status, text) = state.image_description(file, revision, i)?;
                media.image(i, status, text);
            }
        }
        let mut items = media.analysis.unwrap_or_default();
        for item in &mut items {
            item.set_line(note);
        }
        Ok((total, items))
    }
}
