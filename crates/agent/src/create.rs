use anyhow::{Context as _, Result, ensure};
use editor_core::{Media, MediaId, MediaKind, Project};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::edit::MAX_TIME_MS;

const MAX_PROMPT_CHARS: usize = 2_000;
const MAX_VARIANTS: u32 = 3;
const MICROS_PER_MS: i64 = 1_000;

/// What a paid model is asked to make. The agent names no model and no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Creation {
    Video,
    VideoEdit,
    Image,
    Music,
    Sound,
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateRequest {
    #[schemars(description = "What to make, or what to change")]
    pub prompt: String,
    #[schemars(description = "Length of the new file, ms")]
    pub duration_ms: Option<i64>,
    #[schemars(with = "Option<String>", description = "Media to start from")]
    pub from_media_id: Option<MediaId>,
    #[schemars(description = "Start of the range in from_media_id, ms")]
    pub from_ms: Option<i64>,
    #[schemars(description = "End of the range in from_media_id, ms")]
    pub to_ms: Option<i64>,
    #[schemars(description = "Videos to make at once, 1 to 3, paid for together")]
    pub variant_count: Option<u32>,
}

impl CreateRequest {
    /// The checked range of `from_media_id` in this project, in ms of the source.
    pub fn source<'a>(
        &self,
        what: Creation,
        project: &'a Project,
    ) -> Result<Option<(&'a Media, i64, i64)>> {
        self.check(what)?;
        let Some(media_id) = self.from_media_id else {
            return Ok(None);
        };
        let media = project
            .media(media_id)
            .context("there is no such media: get_project lists the media")?;
        ensure!(
            media.kind != MediaKind::Audio,
            "this media has no picture: give a video or a photo"
        );
        let length_ms = media.time_base.ticks_to_micros(media.duration) / MICROS_PER_MS;
        let from_ms = self.from_ms.unwrap_or(0);
        let to_ms = self.to_ms.unwrap_or(length_ms);
        ensure!(
            media.kind == MediaKind::Image || from_ms < to_ms && to_ms <= length_ms,
            "the range must lie in the source, from_ms before to_ms"
        );

        Ok(Some((media, from_ms, to_ms.max(from_ms))))
    }

    pub(crate) fn check(&self, what: Creation) -> Result<()> {
        let length = self.prompt.trim().chars().count();
        ensure!(
            (1..=MAX_PROMPT_CHARS).contains(&length),
            "give a prompt of at most {MAX_PROMPT_CHARS} characters"
        );
        ensure!(
            self.variant_count
                .is_none_or(|count| what == Creation::Video && (1..=MAX_VARIANTS).contains(&count)),
            "variant_count is from 1 to {MAX_VARIANTS} and only for a new video"
        );
        let times = [self.duration_ms, self.from_ms, self.to_ms];
        ensure!(
            times
                .iter()
                .flatten()
                .all(|ms| (0..=MAX_TIME_MS).contains(ms)),
            "a time is negative or over 24 hours: check duration_ms, from_ms and to_ms"
        );
        ensure!(
            self.from_media_id.is_some() || (self.from_ms.is_none() && self.to_ms.is_none()),
            "a range needs from_media_id: give it, or leave out from_ms and to_ms"
        );
        ensure!(
            what != Creation::VideoEdit || self.from_media_id.is_some() && self.to_ms.is_some(),
            "an edit needs from_media_id with from_ms and to_ms"
        );
        ensure!(
            !matches!(what, Creation::Music | Creation::Sound) || self.from_media_id.is_none(),
            "music and sounds are made from words only: leave out from_media_id"
        );

        Ok(())
    }
}
