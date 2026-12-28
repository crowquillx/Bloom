//! Intros, credits and chapters.

use std::sync::Arc;

use bloom_models::{Chapter, MediaSegment};

use super::Controller;
use crate::state::PlaybackChapter;

impl Controller {
    /// Asks for the parts of the active file that can be skipped.
    pub fn request_segments(&mut self) {
        let (item, attempt) = (self.play.part_item_id().to_owned(), self.attempt);
        let source = self.play.part().map(|part| part.source.id.clone()).unwrap_or_default();
        let (queue, same) = (self.queue.clone(), move |c: &Self, item: &str| c.attempt == attempt && c.play.part_item_id() == item);
        let call = {
            let item = item.clone();
            move |api: &dyn crate::api::PlaybackApi| api.media_segments(&item, &source, &|early| {
                let item = item.clone();
                queue.post(move |c| if same(c, &item) { c.set_segments(early); });
            })
        };
        self.ask(call, move |c, segments| {
            if !same(c, &item) { return; }
            match segments {
                Ok(segments) => c.set_segments(segments),
                Err(error) => log::info!(target: "bloom.playback", "No media segments: {}", error.user_message),
            }
        });
    }

    fn set_segments(&mut self, segments: Vec<MediaSegment>) {
        let (position, auto) = (self.play.position_ms(), self.auto_skip());
        // An intro at the very start is skipped even when the answer took a moment.
        if let Some(end) = self.play.skip.set_segments(&segments, position, auto) { self.seek(end as f64 / 1000.0); }
        self.play.segments = Arc::new(segments);
    }

    pub fn update_skip_segments(&mut self) {
        let (position, auto) = (self.play.position_ms(), self.auto_skip());
        if let Some(end) = self.play.skip.set_position(position, auto) { self.seek(end as f64 / 1000.0); }
    }

    fn skip_to(&mut self, end_ms: Option<i64>) {
        if let Some(end) = end_ms { self.seek(end as f64 / 1000.0); }
    }

    pub fn skip_intro(&mut self) { self.skip_to(self.play.skip.intro_end(self.play.position_ms())); }
    pub fn skip_outro(&mut self) { self.skip_to(self.play.skip.outro_end(self.play.position_ms())); }
    pub fn skip_active_segment(&mut self) { self.skip_to(self.play.skip.active_end(self.play.position_ms())); }

    // --- Chapters ---

    pub fn request_chapters(&mut self) {
        let (item, attempt) = (self.play.item_id.clone(), self.attempt);
        self.ask(move |api| api.chapters(&item), move |c, chapters| {
            if c.attempt == attempt && let Ok(chapters) = chapters { c.set_chapters(chapters); }
        });
    }

    pub fn set_chapters(&mut self, chapters: Vec<Chapter>) {
        let chapters = chapters.into_iter().enumerate();
        self.play.chapters = Arc::new(
            chapters.map(|(index, chapter)| PlaybackChapter { index, name: chapter.name, start_ms: chapter.start_ms, thumbnail: chapter.artwork }).collect(),
        );
    }

    pub fn chapter_index(&self) -> Option<usize> {
        let position = self.play.position_ms();
        self.play.chapters.iter().take_while(|chapter| chapter.start_ms <= position).count().checked_sub(1)
    }

    pub fn seek_to_chapter(&mut self, index: usize) {
        let start = self.play.chapters.get(index).map(|chapter| chapter.start_ms);
        self.skip_to(start);
    }

    pub fn change_chapter(&self, step: i32) {
        if self.state.has_started() { self.command(&["add", "chapter", &step.to_string()]); }
    }
}
