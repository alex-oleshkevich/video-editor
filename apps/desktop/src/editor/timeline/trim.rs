use std::sync::Arc;

use editor_core::{
    Clip, ClipId, Edge, MediaKind, Operation, OperationError, PlacedClip, Project, VideoId,
    trimmed_clip,
};
use gpui::{AppContext as _, Context, Task, Window};

use super::{DRAG_START, Drag, TimelineView};
use crate::session::Session;

/// A handle of a clip being dragged. The project does not change until it is let go.
pub(super) struct Trim {
    video_id: VideoId,
    clip_id: ClipId,
    edge: Edge,
    from_x: f32,
    /// The project that was grabbed. Once another edit replaces it, the drag does nothing.
    grabbed: Arc<Project>,
    /// How far the pointer asks the edge to go, `None` until it leaves its place.
    wanted: Option<i64>,
    /// How far core lets it go, as last answered. The edge is drawn there.
    by: Option<i64>,
    /// The `wanted` that core was last asked about.
    asked: Option<i64>,
    answer: Option<Task<()>>,
}

impl Trim {
    fn is_stale(&self, session: &Session) -> bool {
        self.video_id != session.video_id() || !Arc::ptr_eq(&self.grabbed, session.project())
    }

    /// The clip as it is drawn while its handle is held, with where it starts.
    pub(super) fn drawn(&self, session: &Session) -> Option<(i64, Clip)> {
        if self.is_stale(session) {
            return None;
        }
        let by = self.by?;
        let video = session.video();
        let placed = video.placed_clip(self.clip_id)?;
        let media = session.project().media(placed.clip.media_id)?;
        let clip = trimmed_clip(video, media, placed.clip, self.edge, by)?;
        let start = match self.edge {
            Edge::Start => placed.start + by,
            Edge::End => placed.start,
        };

        Some((start, clip))
    }
}

/// The clip where it is drawn: where it lies, or where its handle holds it.
pub(super) fn as_drawn<'a>(
    placed: PlacedClip<'a>,
    trimmed: Option<&'a (i64, Clip)>,
) -> PlacedClip<'a> {
    match trimmed {
        Some((start, clip)) if clip.clip_id == placed.clip.clip_id => PlacedClip {
            start: *start,
            clip,
            ..placed
        },
        _ => placed,
    }
}

impl TimelineView {
    pub(super) fn start_trim(
        &mut self,
        clip_id: ClipId,
        edge: Edge,
        from_x: f32,
        cx: &mut Context<Self>,
    ) {
        // The trim that is on its way changes the project: one grabbed now would do nothing.
        if self.released.is_some() {
            return;
        }
        // A picture of a source file would lie over the frame at the edge.
        self.session
            .update(cx, |session, cx| session.close_source_preview(cx));

        let session = self.session.read(cx);
        self.drag = Some(Drag::Trim(Trim {
            video_id: session.video_id(),
            clip_id,
            edge,
            from_x,
            grabbed: session.project().clone(),
            wanted: None,
            by: None,
            asked: None,
            answer: None,
        }));
    }

    pub(super) fn drag_trim(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Trim(trim)) = &self.drag else {
            return;
        };
        let (clip_id, edge, moved) = (trim.clip_id, trim.edge, x - trim.from_x);
        let session = self.session.read(cx);
        if trim.is_stale(session) {
            return;
        }
        let video = session.video();
        let Some(placed) = video.placed_clip(clip_id) else {
            return;
        };
        let scale = self.scale(video);
        let by = scale.frames_in(moved);
        // Snapping waits for a real move, or a click would nudge the cut.
        let by = if moved.abs() < DRAG_START {
            by
        } else {
            self.snapped_trim(placed.start, placed.end(), edge, by, &scale, cx)
        };

        let Some(Drag::Trim(trim)) = &mut self.drag else {
            return;
        };
        if trim.wanted == Some(by) || trim.wanted.is_none() && by == 0 {
            return;
        }
        trim.wanted = Some(by);
        self.preview_trim(window, cx);
        cx.notify();
    }

    /// Asks core how far the edge goes and shows the frame there. One question runs at a time:
    /// the newest pointer wins.
    fn preview_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Trim(trim)) = &mut self.drag else {
            return;
        };
        let Some(wanted) = trim.wanted else {
            return;
        };
        if trim.answer.is_some() || trim.asked == Some(wanted) {
            return;
        }
        trim.asked = Some(wanted);

        let (video_id, clip_id, edge) = (trim.video_id, trim.clip_id, trim.edge);
        let grabbed = trim.grabbed.clone();
        let found = cx.background_spawn(async move {
            let (by, trimmed) = accepted(&grabbed, video_id, clip_id, edge, wanted);
            let frame = edge_frame(trimmed.video(video_id)?.placed_clip(clip_id)?, edge);

            Some((by, Arc::new(trimmed), frame))
        });
        trim.answer = Some(cx.spawn_in(window, async move |timeline, cx| {
            let found = found.await;
            let _ = timeline.update_in(cx, |timeline, window, cx| {
                if let Some(trim) = timeline.released.take() {
                    let by = found.map_or(0, |(by, _, _)| by);
                    timeline.apply_trim(&trim, (wanted, by), window, cx);
                    cx.notify();
                    return;
                }

                let session = timeline.session.read(cx);
                let playback = session.playback.clone();
                let Some(Drag::Trim(trim)) = &mut timeline.drag else {
                    return;
                };
                trim.answer = None;
                if trim.is_stale(session) {
                    return;
                }
                if let Some((by, project, frame)) = found {
                    trim.by = Some(by);
                    playback.update(cx, |playback, cx| {
                        playback.draw_held(project, video_id, frame, window, cx);
                    });
                    cx.notify();
                }
                timeline.preview_trim(window, cx);
            });
        }));
    }

    /// Lets go of a held handle without a trim, as when the timeline is hidden under it.
    pub fn cancel_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.drag, Some(Drag::Trim(_))) {
            self.drag = None;
            self.show_project(window, cx);
            cx.notify();
        }
    }

    /// The player may still have what was held.
    fn show_project(&self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let (playback, video_id) = (session.playback.clone(), session.video_id());
        let project = session.project().clone();
        playback.update(cx, |playback, cx| {
            playback.set_project(project, video_id, window, cx);
        });
    }

    pub(super) fn end_trim(&mut self, mut trim: Trim, window: &mut Window, cx: &mut Context<Self>) {
        // A click on a handle changes nothing, and an edit made meanwhile wins over the drag.
        let Some(wanted) = trim.wanted else {
            return;
        };
        if trim.is_stale(self.session.read(cx)) {
            return;
        }
        if wanted == 0 {
            self.show_project(window, cx);
            return;
        }
        // The last answer stands only for what it was asked: the pointer may be ahead of it.
        if trim.asked == Some(wanted) {
            if trim.answer.is_some() {
                self.released = Some(trim);
                return;
            }
            if let Some(by) = trim.by {
                self.apply_trim(&trim, (wanted, by), window, cx);
                return;
            }
        }

        let (grabbed, video_id, clip_id, edge) =
            (trim.grabbed.clone(), trim.video_id, trim.clip_id, trim.edge);
        let found = cx
            .background_spawn(async move { accepted(&grabbed, video_id, clip_id, edge, wanted).0 });
        // It takes the place of the question in flight, whose answer nobody draws any more.
        trim.answer = Some(cx.spawn_in(window, async move |timeline, cx| {
            let by = found.await;
            let _ = timeline.update_in(cx, |timeline, window, cx| {
                if let Some(trim) = timeline.released.take() {
                    timeline.apply_trim(&trim, (wanted, by), window, cx);
                    cx.notify();
                }
            });
        }));
        self.released = Some(trim);
    }

    fn apply_trim(
        &mut self,
        trim: &Trim,
        (wanted, by): (i64, i64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if trim.is_stale(self.session.read(cx)) {
            return;
        }
        self.show_project(window, cx);
        let (clip_id, edge) = (trim.clip_id, trim.edge);
        // Where nothing can move, core is asked for what the pointer asked, so that it says why.
        let operation = Operation::TrimClip {
            video_id: trim.video_id,
            clip_id,
            edge,
            by: if by == 0 { wanted } else { by },
        };
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));

        let session = self.session.read(cx);
        if Arc::ptr_eq(&trim.grabbed, session.project()) {
            return;
        }
        let playback = session.playback.clone();
        if let Some(placed) = session.video().placed_clip(clip_id) {
            let frame = edge_frame(placed, edge);
            playback.update(cx, |playback, cx| playback.seek(frame, window, cx));
        }
    }
}

/// The first frame of the clip, or its last one: its end is outside of it.
fn edge_frame(placed: PlacedClip, edge: Edge) -> i64 {
    match edge {
        Edge::Start => placed.start,
        Edge::End => placed.end() - 1,
    }
}

/// The trim core takes that is nearest to `wanted`, with the project it makes. Rounding of
/// source ticks can leave holes in both the clip and project checks.
fn accepted(
    project: &Project,
    video_id: VideoId,
    clip_id: ClipId,
    edge: Edge,
    wanted: i64,
) -> (i64, Project) {
    let untrimmed = || (0, project.clone());
    let Some(video) = project.video(video_id) else {
        return untrimmed();
    };
    let Some(placed) = video.placed_clip(clip_id) else {
        return untrimmed();
    };
    let clip = placed.clip;
    let Some(media) = project.media(clip.media_id) else {
        return untrimmed();
    };

    // No edge moves further than the clip or its source is long. A still picture has no end.
    let reach = if media.kind == MediaKind::Image || clip.is_frozen {
        wanted.abs()
    } else {
        let source = media
            .time_base
            .frames_covering(media.duration, video.frame_rate)
            * 100
            / i64::from(clip.speed_percent);
        wanted.abs().min(clip.duration.max(source))
    };
    let step = wanted.signum();
    let fits = |frames: &i64| trimmed_clip(video, media, clip, edge, step * frames).is_some();
    let applied = |frames: i64| {
        let by = step * frames;
        let operation = Operation::TrimClip {
            video_id,
            clip_id,
            edge,
            by,
        };
        let mut trimmed = project.clone();
        operation.apply(&mut trimmed).map(|()| (by, trimmed))
    };
    let locks_are_ordered = || {
        let sound_can_move_locks = !video.music.is_empty()
            && (video.tracks.music.iter().any(|track| track.is_locked)
                || video.tracks.captions.is_locked
                    && video
                        .captions
                        .iter()
                        .any(|caption| caption.anchor_music_id.is_some()));
        !sound_can_move_locks && (!video.tracks.effects.is_locked || video.effects.is_empty())
    };

    let mut candidates = (1..=reach).filter(fits).rev();
    while let Some(frames) = candidates.next() {
        match applied(frames) {
            Ok(found) => return found,
            Err(OperationError::LockedTrack(..)) if locks_are_ordered() => {
                // Picture spans stay put, move away from their original position, or get cut.
                // Sound retiming and effect keyframes can change that, so only skip this case.
                let shorter: Vec<_> = candidates.rev().collect();
                let count = shorter.partition_point(|&frames| {
                    !matches!(applied(frames), Err(OperationError::LockedTrack(..)))
                });
                return shorter[..count]
                    .iter()
                    .rev()
                    .find_map(|&frames| applied(frames).ok())
                    .unwrap_or_else(untrimmed);
            }
            Err(_) => {}
        }
    }

    untrimmed()
}
