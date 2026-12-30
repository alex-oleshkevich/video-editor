use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::Arc;

use editor_agent::AlreadyOnBeat;
use editor_core::{Edge, Item, MediaId, MusicClip, Operation, TimeBase, TrackKind, Video, VideoId};
use gpui::{App, AppContext, Context, Subscription, Window};

use super::pointing::SNAP_REACH;
use super::{Scale, TimelineView};
use crate::session::Session;
use crate::{cut, language::Language, language::tr};

#[derive(Default)]
pub(super) struct BeatMarks {
    by_media: HashMap<MediaId, Arc<[i64]>>,
    is_reading: bool,
    /// A cut that was asked for while the beats were being read.
    waiting_cut: Option<Subscription>,
}

#[derive(Clone, Copy)]
pub(in crate::editor) enum CutBy {
    Scenes,
    Beats,
}

impl TimelineView {
    pub(super) fn read_beats(&mut self, cx: &mut Context<Self>) {
        if self.beats.is_reading {
            return;
        }
        let session = self.session.read(cx);
        let project = session.project().clone();
        let video = session.video();
        let mut missing: Vec<_> = video
            .music
            .iter()
            .filter(|music| !music.is_voice && !self.beats.by_media.contains_key(&music.media_id))
            .map(|music| (music.media_id, music.music_id))
            .collect();
        missing.sort_unstable_by_key(|&(media_id, _)| media_id);
        missing.dedup_by_key(|(media_id, _)| *media_id);
        if missing.is_empty() {
            return;
        }
        self.beats.is_reading = true;
        let folder = session.folder().to_owned();
        let video_id = video.video_id;
        cx.spawn(async move |timeline, cx| {
            let found = cx
                .background_spawn(async move {
                    missing
                        .into_iter()
                        .map(|(media_id, music_id)| {
                            let mut times = cut::beats(&folder, &project, video_id, music_id)
                                .unwrap_or_default();
                            times.sort_unstable();
                            times.dedup();
                            (media_id, Arc::from(times))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = timeline.update(cx, |timeline, cx| {
                timeline.beats.by_media.extend(found);
                timeline.beats.is_reading = false;
                timeline.read_beats(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn beats_in(
        &self,
        music: &MusicClip,
        video: &Video,
        time_base: TimeBase,
        visible: RangeInclusive<i64>,
    ) -> impl Iterator<Item = i64> + '_ {
        let rate = video.frame_rate;
        let origin = time_base.ticks_to_micros(music.source_start);
        let start = music.start;
        let limit = start + music.duration - 1;
        let first = (*visible.start()).max(start);
        let last = (*visible.end()).min(limit);
        let times = self
            .beats
            .by_media
            .get(&music.media_id)
            .map_or(&[][..], Arc::as_ref);
        let frame = move |time| start + rate.nearest_frame(time - origin);
        let after = times.partition_point(|&time| time < origin || frame(time) < first);
        let before = times
            .partition_point(|&time| frame(time) <= last)
            .max(after);
        times[after..before].iter().copied().map(frame)
    }

    /// How far each beat within reach is from the frame, without the music that is being moved.
    pub(super) fn beats_near<'a>(
        &'a self,
        session: &'a Session,
        frame: i64,
        reach: i64,
        moved: &'a [Item],
    ) -> impl Iterator<Item = i64> + 'a {
        let video = session.video();
        video
            .music
            .iter()
            .filter(|music| !moved.contains(&Item::Music(music.music_id)))
            .flat_map(move |music| {
                let time_base = session
                    .project()
                    .media(music.media_id)
                    .map_or(TimeBase::MICROS, |media| media.time_base);
                self.beats_in(music, video, time_base, (frame - reach)..=(frame + reach))
                    .map(move |beat| beat - frame)
            })
    }

    /// A trim moves the cut after the clip: forward with its end, backward with its start.
    pub(super) fn snapped_trim(
        &self,
        start: i64,
        cut: i64,
        edge: Edge,
        by: i64,
        scale: &Scale,
        cx: &App,
    ) -> i64 {
        if !self.is_snapping {
            return by;
        }
        // `grabbed` is the edge under the pointer: the start of the clip, or the cut after it.
        let (grabbed, toward) = match edge {
            Edge::Start => (start, -1),
            Edge::End => (cut, 1),
        };
        let reach = scale.frames_in(SNAP_REACH);
        let session = self.session.read(cx);
        let to_playhead = session.playback.read(cx).frame() - (grabbed + by);
        self.beats_near(session, cut + toward * by, reach, &[])
            .map(|off| toward * off)
            .chain([to_playhead])
            .filter(|off| off.abs() <= reach)
            .min_by_key(|off| off.abs())
            .map_or(by, |off| by + off)
    }

    pub(in crate::editor) fn cut_by(
        &mut self,
        by: CutBy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.clone();
        let current = session.read(cx);
        let video = current.video();
        let folder = current.folder().to_owned();
        let project = current.project().clone();
        let video_id = video.video_id;
        let has_captions = !video.captions.is_empty();
        let music = current.selected_music().or_else(|| {
            video
                .music
                .iter()
                .filter(|music| !music.is_voice)
                .find(|music| !video.tracks.get(TrackKind::Music, music.track).is_silent())
        });
        let beat_source = music.and_then(|music| {
            let times = self.beats.by_media.get(&music.media_id)?.clone();
            (!times.is_empty()).then_some((music.music_id, times))
        });
        if matches!(by, CutBy::Beats) && beat_source.is_none() {
            let message = if music.is_some() && self.beats.is_reading {
                self.cut_when_read(video_id, window, cx);
                finding_beats()
            } else {
                tr(
                    "No beats found to cut to. Add music with a clear beat",
                    "Бит не найден. Добавьте музыку с ясным ритмом",
                )
            };
            session.update(cx, |session, cx| {
                session.message = Some(message.to_owned());
                cx.notify();
            });
            return;
        }
        if matches!(by, CutBy::Scenes) {
            session.update(cx, |session, cx| {
                session.message = Some(tr("Looking for scenes…", "Ищем сцены…").to_owned());
                cx.notify();
            });
        }
        cx.spawn_in(window, async move |_, cx| {
            let source = project.clone();
            let cut = cx
                .background_spawn(async move {
                    match (by, beat_source) {
                        (CutBy::Scenes, _) => cut::scenes(&folder, &source, video_id),
                        (CutBy::Beats, Some((music_id, times))) => {
                            cut::timeline_beat_cut(&folder, &source, video_id, music_id, &times)
                        }
                        (CutBy::Beats, None) => Ok(None),
                    }
                })
                .await;
            let _ = session.update_in(cx, |session, window, cx| {
                if session.video_id() != video_id || !Arc::ptr_eq(&project, session.project()) {
                    return;
                }
                session.message = None;
                let is_on_beat = cut.as_ref().is_err_and(|error| error.is::<AlreadyOnBeat>());
                if let Ok(Some(operation)) = cut {
                    let moved = match &operation {
                        Operation::CutRanges { ranges, .. } => Some(ranges.len()),
                        _ => None,
                    };
                    session.apply(operation, window, cx);
                    // A refused edit has its own message.
                    if let Some(moved) = moved
                        && session.message.is_none()
                    {
                        session.done_message = Some(match Language::current() {
                            Language::English => format!("Cuts moved to the beat: {moved}"),
                            Language::Russian => format!("Склеек подвинуто под бит: {moved}"),
                        });
                        cx.notify();
                    }
                    return;
                }
                session.message = Some(
                    match (by, has_captions) {
                        (CutBy::Scenes, false) => tr(
                            "Nothing to cut: the picture does not change between phrases. Make captions first, so that speech is known",
                            "Резать нечего: в паузах кадр не меняется. Сначала сделайте субтитры, чтобы знать, где речь",
                        ),
                        (CutBy::Scenes, true) => tr(
                            "Nothing to cut: the picture does not change between phrases",
                            "Резать нечего: в паузах между фразами кадр не меняется",
                        ),
                        (CutBy::Beats, _) if is_on_beat => tr(
                            "The cuts are already on the beat",
                            "Склейки уже стоят на битах",
                        ),
                        (CutBy::Beats, false) => tr(
                            "No clip can end on a beat outside words. Speech needs captions first",
                            "Клипы нельзя подрезать под бит вне слов. Для речи нужны субтитры",
                        ),
                        (CutBy::Beats, true) => tr(
                            "No beat after the last word of any clip. Split the clip in a pause",
                            "После последнего слова клипа нет бита. Разрежьте клип в паузе",
                        ),
                    }
                    .to_owned(),
                );
                cx.notify();
            });
        })
        .detach();
    }
}

impl TimelineView {
    fn cut_when_read(&mut self, video_id: VideoId, window: &mut Window, cx: &mut Context<Self>) {
        let timeline = cx.entity();
        let read = cx.observe_in(&timeline, window, move |timeline, _, window, cx| {
            let is_same_video = timeline.session.read(cx).video_id() == video_id;
            if is_same_video && timeline.beats.is_reading {
                return;
            }
            timeline.beats.waiting_cut = None;
            timeline.session.update(cx, |session, cx| {
                if session.message.as_deref() == Some(finding_beats()) {
                    session.message = None;
                    cx.notify();
                }
            });
            if is_same_video {
                timeline.cut_by(CutBy::Beats, window, cx);
            }
        });
        self.beats.waiting_cut = Some(read);
    }
}

fn finding_beats() -> &'static str {
    tr("Finding beats…", "Ищем бит…")
}
