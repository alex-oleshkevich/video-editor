use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context as _, Result, ensure};
use editor_core::{
    Finding, Measured, Operation, PlatformRules, PlatformTable, Problem, Project, ReviewText,
    ShownText, TrackKind, Video, VideoId, review, slow_fast_captions, speech_scraps,
};
use editor_engine::{Bounds, TitleRuler, caption_layer, opening_speech, speech};
use editor_media::{AudioMixer, SAMPLE_RATE, balance, loudness};

use crate::language::tr;

const MICROS_PER_SECOND: i64 = 1_000_000;
const FULL_PERCENT: i64 = 100;
const FRAME_UNITS: i64 = 1000;

/// The check before export. It reads the disk and decodes all the sound: not for the UI thread.
pub fn check(
    folder: &Path,
    project: &Arc<Project>,
    video_id: VideoId,
    platforms: &PlatformTable,
) -> Result<Vec<Finding>> {
    let video = project.video(video_id).context("the video is gone")?;
    ensure!(video.duration() > 0, "the video is empty");

    let micros = video.frame_rate.frames_to_micros(video.duration());
    let pairs = micros.saturating_mul(i64::from(SAMPLE_RATE)) / MICROS_PER_SECOND;
    let mut mixer = AudioMixer::new(folder, project.clone(), video_id)?;
    let (first_word, unknown_speech_at) = opening_speech(folder, project, video);
    let loudness = loudness(&mut mixer, pairs, &AtomicBool::new(false))?;
    let balance = balance(folder, project, video_id, loudness)?;
    let measured = Measured {
        first_word,
        unknown_speech_at,
        texts: shown_texts(video),
        loudness,
        music_under_voice_db: balance.music_under_voice_db,
        end_under_lu: balance.end_under_lu,
        scraps: speech_scraps(project, video, &speech(folder, project, video).words),
    };

    let mut findings = review(video, &measured, platforms);
    if let Some(at) = first_generated(project, video) {
        findings.insert(
            0,
            Finding {
                at,
                problem: Problem::GeneratedMedia,
            },
        );
        findings.sort_by_key(|finding| finding.at);
    }
    Ok(findings)
}

/// A finding with the one edit that solves it, where there is a safe one.
pub struct Remark {
    pub finding: Finding,
    pub fix: Option<Operation>,
}

/// The check for the export dialog, against every platform: the dialog shows what concerns the
/// ticked ones. Not for the UI thread.
pub fn remarks(
    folder: &Path,
    project: &Arc<Project>,
    video_id: VideoId,
    platforms: &PlatformTable,
) -> Result<Vec<Remark>> {
    let mut unbound = Project::clone(project);
    for video in &mut unbound.videos {
        video.platform = None;
    }
    let findings = check(folder, &Arc::new(unbound), video_id, platforms)?;
    let video = project.video(video_id).context("the video is gone")?;
    let texts = shown_texts(video);

    Ok(findings
        .into_iter()
        .map(|finding| {
            let fix = match finding.problem {
                Problem::FastCaption { caption_id, .. } => {
                    let operations = slow_fast_captions(video, Some(caption_id));
                    (!operations.is_empty()).then_some(Operation::Batch { operations })
                }
                _ => clear_of_buttons(video, &finding, &texts),
            };
            Remark { finding, fix }
        })
        .collect())
}

/// Moves a covered title, or all captions, just inside what the platforms leave free. None when
/// the text is too large to fit there.
fn clear_of_buttons(video: &Video, finding: &Finding, texts: &[ShownText]) -> Option<Operation> {
    let (id, covering) = match &finding.problem {
        Problem::TitleCovered {
            title_id,
            platforms,
        } => (ReviewText::Title(*title_id), platforms),
        Problem::CaptionsCovered {
            caption_id,
            platforms,
        } => (ReviewText::Caption(*caption_id), platforms),
        _ => return None,
    };
    let text = texts
        .iter()
        .find(|text| text.id == id && text.at == finding.at)?;
    let (width, height) = (i64::from(video.width), i64::from(video.height));
    let widest = |side: i64, percent: fn(&PlatformRules) -> u32| {
        let percent = covering.iter().map(|(_, rules)| percent(rules)).max();
        side * i64::from(percent.unwrap_or_default()) / FULL_PERCENT
    };
    let shift = |from: i64, to: i64, low: i64, high: i64| {
        (to - from <= high - low).then(|| (low - from).max(0) + (high - to).min(0))
    };
    let dx = shift(
        text.left,
        text.right,
        widest(width, |rules| rules.left_percent),
        width - widest(width, |rules| rules.right_percent),
    )?;
    // All captions share one height, so one fix has to clear the tallest of them.
    let (top, bottom) = match id {
        ReviewText::Title(_) => (text.top, text.bottom),
        ReviewText::Caption(_) => texts
            .iter()
            .filter(|other| matches!(other.id, ReviewText::Caption(_)))
            .fold((text.top, text.bottom), |(top, bottom), other| {
                (top.min(other.top), bottom.max(other.bottom))
            }),
    };
    let dy = shift(
        top,
        bottom,
        widest(height, |rules| rules.top_percent),
        height - widest(height, |rules| rules.bottom_percent),
    )?;
    // One unit more than the shift, so rounding cannot leave the text a pixel over the edge.
    let units = |delta: i64, side: i64| (delta * FRAME_UNITS / side + delta.signum()) as i32;

    match id {
        ReviewText::Title(title_id) => {
            let mut title = video
                .titles
                .iter()
                .find(|title| title.title_id == title_id)?
                .clone();
            title.center_x += units(dx, width);
            title.center_y += units(dy, height);
            Some(Operation::UpdateTitle {
                video_id: video.video_id,
                title,
            })
        }
        // Captions have one height for all of them and always sit in the middle across.
        ReviewText::Caption(_) if dx == 0 => {
            let center = video
                .caption_center_y
                .unwrap_or_else(|| ((top + bottom) / 2 * FRAME_UNITS / height) as i32);
            Some(Operation::SetCaptionSettings {
                video_id: video.video_id,
                words_per_line: video.words_per_line,
                center_y: Some(center + units(dy, height)),
                key_look: video.caption_key_look.clone(),
            })
        }
        ReviewText::Caption(_) => None,
    }
}

/// What a finding says, the same in the chat and in the export dialog.
pub fn label(problem: &Problem) -> &'static str {
    match problem {
        Problem::GeneratedMedia => tr(
            "Turn on the platform's AI label when publishing",
            "Включите отметку об ИИ при публикации на площадке",
        ),
        Problem::SlowStart {
            speech_unknown: true,
            ..
        }
        | Problem::StillStart {
            speech_unknown: true,
            ..
        } => tr(
            "Slow start · speech unknown",
            "Затянутое начало · речь не проверена",
        ),
        Problem::SlowStart { .. } | Problem::StillStart { .. } => {
            tr("Slow start", "Затянутое начало")
        }
        Problem::TitleCovered { .. } => {
            tr("Title under platform buttons", "Титр под кнопками площадки")
        }
        Problem::CaptionsCovered { .. } => tr(
            "Caption under platform buttons",
            "Субтитр под кнопками площадки",
        ),
        Problem::StickerPlaceTaken { .. } => tr(
            "Text where a poll or a link goes",
            "Текст на месте опроса или ссылки",
        ),
        Problem::FastCaption { .. } => {
            tr("Caption is too fast to read", "Субтитр не успеть прочитать")
        }
        Problem::Quiet { .. } => tr("Sound is too quiet", "Слишком тихий звук"),
        Problem::Loud { .. } => tr("Sound is too loud", "Слишком громкий звук"),
        Problem::UnheardMusic { .. } => tr(
            "Music is too quiet to hear under speech",
            "Музыку не слышно под речью",
        ),
        Problem::QuietEnd => tr("The end is almost silent", "Конец ролика почти без звука"),
        Problem::SpeechScrap { .. } => tr(
            "A scrap of speech between cuts",
            "Обрывок фразы между склейками",
        ),
        Problem::TooLong { .. } => tr(
            "Video exceeds the platform limit",
            "Ролик длиннее лимита площадки",
        ),
        Problem::MusicPastEnd { .. } => tr(
            "Music is past the end of the video",
            "Музыка за концом ролика",
        ),
    }
}

pub fn first_generated(project: &Project, video: &Video) -> Option<i64> {
    let generated = |media_id| {
        project
            .media(media_id)
            .is_some_and(|media| media.is_generated)
    };
    let clips = video.placed_clips().filter_map(|placed| {
        (!video.tracks.main.is_hidden && generated(placed.clip.media_id)).then_some(placed.start)
    });
    let overlays = video.overlays.iter().filter_map(|overlay| {
        (!video.tracks.overlays.is_hidden && generated(overlay.media_id)).then_some(overlay.start)
    });
    let music = video.music.iter().filter_map(|music| {
        let track = video.tracks.get(TrackKind::Music, music.track);
        (!track.is_muted && generated(music.media_id)).then_some(music.start)
    });
    clips
        .chain(overlays)
        .chain(music)
        .min()
        .or_else(|| video.cover_media_id.filter(|id| generated(*id)).map(|_| 0))
}

fn shown_texts(video: &Video) -> Vec<ShownText> {
    let (width, height) = (video.width, video.height);
    let mut ruler = TitleRuler::default();
    let shown = |id, at, bounds: Bounds| ShownText {
        id,
        at,
        left: i64::from(bounds.x),
        top: i64::from(bounds.y),
        right: i64::from(bounds.x) + i64::from(bounds.width),
        bottom: i64::from(bounds.y) + i64::from(bounds.height),
    };

    let mut texts = Vec::new();
    for title in &video.titles {
        if !video.tracks.get(TrackKind::Text, title.track).is_hidden {
            let bounds = ruler.bounds(title, width, height);
            texts.push(shown(
                ReviewText::Title(title.title_id),
                title.start,
                bounds,
            ));
        }
    }
    if !video.tracks.captions.is_hidden {
        for caption in &video.captions {
            let mut offsets = vec![0];
            if caption.words.is_empty() {
                offsets.extend(
                    (1..FULL_PERCENT)
                        .map(|p| (p * caption.duration + FULL_PERCENT - 1) / FULL_PERCENT),
                );
            } else {
                offsets.extend(caption.words.iter().map(|word| word.start));
            }
            offsets.sort_unstable();
            offsets.dedup();
            let frames = offsets
                .into_iter()
                .filter(|&offset| offset < caption.duration)
                .filter_map(|offset| {
                    let at = caption.start + offset;
                    video
                        .caption_at(at)
                        .filter(|active| active.caption_id == caption.caption_id)
                        .and_then(|_| caption_layer(video, at))
                        .map(|layer| (at, layer))
                });
            texts.extend(
                ruler
                    .caption_pages(frames, width, height)
                    .into_iter()
                    .map(|(at, bounds)| shown(ReviewText::Caption(caption.caption_id), at, bounds)),
            );
        }
    }

    texts
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::{Caption, CaptionId, Clip, MediaId, Platform, PlatformChanges, Problem};

    #[test]
    fn review_uses_visible_captions_and_the_first_covered_page() {
        let mut project = Project::new("Review");
        let video = &mut project.videos[0];
        video.platform = Some(Platform::Reels);
        video.words_per_line = Some(1);
        let caption_id = CaptionId::new();
        let duration = video.frame_rate.micros_to_frames(6_000_000);
        video.clips.push(Clip::new(MediaId::new(), 0, duration));
        video.captions.push(Caption {
            caption_id,
            start: 0,
            duration: 120,
            text: "I I exceptionallywide exceptionallywide".into(),
            look: None,
            style: None,
            words: Vec::new(),
            anchor_music_id: None,
        });
        video.tracks.captions.is_hidden = true;
        let mut measured = Measured {
            unknown_speech_at: Some(0),
            ..Measured::default()
        };
        assert!(shown_texts(video).is_empty());
        assert!(matches!(
            review(video, &measured, &PlatformTable::default())[0].problem,
            Problem::StillStart {
                speech_unknown: true,
                ..
            }
        ));

        video.tracks.captions.is_hidden = false;
        measured.texts = shown_texts(video);
        let rules = PlatformChanges {
            top_percent: Some(0),
            bottom_percent: Some(0),
            right_percent: Some(0),
            left_percent: Some(35),
            ..PlatformChanges::default()
        };
        let platforms = PlatformTable([(Platform::Reels, rules)].into());
        let findings = review(video, &measured, &platforms);
        assert!(
            matches!(&findings[0], Finding {at, problem: Problem::CaptionsCovered {caption_id: id, ..}} if *at == measured.texts[1].at && *at > 0 && *id == caption_id)
        );
    }

    // The fix in the export dialog is one edit that solves the remark.
    // GIVEN a caption set under the buttons of Reels
    // WHEN the fix for it is applied and the video is checked again
    // THEN no caption is covered
    #[test]
    fn the_fix_of_a_covered_caption_clears_it() {
        let mut project = Project::new("Fix");
        let video = &mut project.videos[0];
        video.platform = Some(Platform::Reels);
        video.caption_center_y = Some(950);
        let duration = video.frame_rate.micros_to_frames(3_000_000);
        video.clips.push(Clip::new(MediaId::new(), 0, duration));
        video.captions.push(Caption {
            caption_id: CaptionId::new(),
            start: 0,
            duration,
            text: "Down there".into(),
            look: None,
            style: None,
            words: Vec::new(),
            anchor_music_id: None,
        });
        let covered = |video: &Video| {
            let measured = Measured {
                texts: shown_texts(video),
                ..Measured::default()
            };
            review(video, &measured, &PlatformTable::default())
                .into_iter()
                .find(|finding| matches!(finding.problem, Problem::CaptionsCovered { .. }))
        };
        let finding = covered(video).expect("covered");

        let fix = clear_of_buttons(video, &finding, &shown_texts(video)).expect("a fix");
        let Operation::SetCaptionSettings { center_y, .. } = fix else {
            panic!("the captions are moved");
        };
        video.caption_center_y = center_y;

        assert!(covered(video).is_none());
    }
}
