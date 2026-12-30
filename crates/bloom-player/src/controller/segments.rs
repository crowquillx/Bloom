//! Intros, credits and chapters.
//!
//! A file's segments are on its own clock, the chapters on the title's.

use std::sync::Arc;

use bloom_models::{Chapter, MediaSegment};
use bloom_policy::segments::AutoSkip;

use super::Controller;
use super::position::{PartPosition, TitlePosition};
use crate::state::{PlaybackChapter, PlaybackState};

/// So soon after a chapter began, Back means the one before.
const JUST_NOW_MS: i64 = 3000;

impl Controller {
    /// Asks for the parts of the active file that can be skipped.
    pub fn request_segments(&mut self) {
        let Some(part) = self.part() else { return };
        let (item, source) = (part.item_id.clone(), part.source.id.clone());
        let (queue, subject) = (self.queue.clone(), self.active_part());
        let call = move |api: &dyn crate::api::PlaybackApi| api.media_segments(&item, &source, &|early| {
            queue.post(move |c| if c.still_plays(subject) { c.set_segments(early); });
        });
        self.ask_about(subject, call, |c, segments| match segments {
            Ok(segments) => c.set_segments(segments),
            Err(error) => log::info!(target: "bloom.playback", "No media segments: {}", error.user_message),
        });
    }

    fn auto_skip(&self) -> AutoSkip {
        // Only while it plays: a paused seek into an intro stays there.
        let allowed = !matches!(self.state(), PlaybackState::Paused | PlaybackState::Idle | PlaybackState::Error);
        AutoSkip { intro: allowed && self.config.auto_skip_intro(), outro: allowed && self.config.auto_skip_outro() }
    }

    /// Where the viewer is in the part's file. On the way to a resume point that is there already:
    /// an intro at the beginning of the file has nothing to do with it.
    fn place_in_part(&self) -> i64 { self.play.as_ref().map_or(0, |play| self.place().moved(-play.part_offset()).ms()) }

    fn set_segments(&mut self, segments: Vec<MediaSegment>) {
        let (position, auto) = (self.place_in_part(), self.auto_skip());
        let Some(play) = &mut self.play else { return };
        // An intro at the very start is skipped even when the answer took a moment.
        let end = play.skip.set_segments(&segments, position, auto);
        let offset = play.part().map_or(0, |part| part.offset_ms);
        let in_title = |segment: MediaSegment| MediaSegment { start_ms: segment.start_ms + offset, end_ms: segment.end_ms + offset, ..segment };
        play.segments = Arc::new(segments.into_iter().map(in_title).collect());
        self.skip_to(end);
    }

    pub fn update_skip_segments(&mut self) {
        let (position, auto) = (self.place_in_part(), self.auto_skip());
        let end = self.play.as_mut().and_then(|play| play.skip.set_position(position, auto));
        self.skip_to(end);
    }

    /// To where a range of the file ends, which is never in another part.
    fn skip_to(&mut self, end_ms: Option<i64>) { if let Some(end) = end_ms { self.seek_in_part(PartPosition::from_ms(end)); } }

    pub fn skip_intro(&mut self) { self.skip_to(self.play.as_ref().and_then(|play| play.skip.intro_end(play.at.ms()))); }
    pub fn skip_outro(&mut self) { self.skip_to(self.play.as_ref().and_then(|play| play.skip.outro_end(play.at.ms()))); }
    pub fn skip_active_segment(&mut self) { self.skip_to(self.play.as_ref().and_then(|play| play.skip.active_end(play.at.ms()))); }

    // --- Chapters ---

    pub fn request_chapters(&mut self) {
        let Some(play) = &self.play else { return };
        let item = play.item_id.clone();
        self.ask_about(self.title(), move |api| api.chapters(&item), |c, chapters| if let Ok(chapters) = chapters { c.set_chapters(chapters); });
    }

    fn set_chapters(&mut self, chapters: Vec<Chapter>) {
        let Some(play) = &mut self.play else { return };
        let chapters = chapters.into_iter().enumerate();
        play.chapters = Arc::new(
            chapters.map(|(index, chapter)| PlaybackChapter { index, name: chapter.name, start_ms: chapter.start_ms, thumbnail: chapter.artwork }).collect(),
        );
    }

    pub fn chapter_index(&self) -> Option<usize> {
        let play = self.play.as_ref()?;
        let position = play.position().ms();
        play.chapters.iter().take_while(|chapter| chapter.start_ms <= position).count().checked_sub(1)
    }

    pub fn seek_to_chapter(&mut self, index: usize) {
        let start = self.play.as_ref().and_then(|play| play.chapters.get(index)).map(|chapter| chapter.start_ms);
        if let Some(start) = start { self.seek(TitlePosition::from_ms(start)); }
    }

    /// Through the chapters the page shows, as a stream the server makes has none of its own. Back
    /// goes to the start of the chapter first, unless that was just now.
    pub fn change_chapter(&mut self, step: i32) {
        if !self.is_watching() { return; }
        let Some(play) = self.play.as_ref().filter(|play| !play.chapters.is_empty()) else { return self.mpv.command(&["add", "chapter", &step.to_string()]) };
        let position = self.bound_for().ms();
        let starts = || play.chapters.iter().map(|chapter| chapter.start_ms);
        let to = if step > 0 { starts().find(|&start| start > position) } else { Some(starts().take_while(|&start| start + JUST_NOW_MS <= position).last().unwrap_or(0)) };
        if let Some(start) = to { self.seek(TitlePosition::from_ms(start)); }
    }
}
