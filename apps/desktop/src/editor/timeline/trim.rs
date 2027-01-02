use std::sync::Arc;

use editor_core::{
    Clip, ClipId, Edge, MediaKind, Operation, OperationError, PlacedClip, PreparedEdit, Project,
    TrackKind, VideoId, trimmed_clip,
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
    checked: Option<(i64, Box<PreparedEdit>)>,
    /// The `wanted` that core was last asked about.
    asked: Option<i64>,
    request: Option<Arc<()>>,
    answer: Option<Task<()>>,
    released_at: Option<u64>,
}

impl Trim {
    fn is_stale(&self, session: &Session) -> bool {
        self.video_id != session.video_id() || !Arc::ptr_eq(&self.grabbed, session.project())
    }

    pub(super) fn owns(&self, request: &Arc<()>) -> bool {
        self.request
            .as_ref()
            .is_some_and(|own| Arc::ptr_eq(own, request))
    }

    /// The clip as it is drawn while its handle is held, with where it starts.
    pub(super) fn drawn(&self, session: &Session) -> Option<(i64, Clip)> {
        if self.is_stale(session) {
            return None;
        }
        let by = self.checked.as_ref()?.0;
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
            checked: None,
            asked: None,
            request: None,
            answer: None,
            released_at: None,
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
        Self::ask_trim(trim, wanted, window, cx);
    }

    fn ask_trim(trim: &mut Trim, wanted: i64, window: &mut Window, cx: &mut Context<Self>) {
        trim.asked = Some(wanted);
        let request = Arc::new(());
        trim.request = Some(request.clone());

        let (video_id, clip_id, edge) = (trim.video_id, trim.clip_id, trim.edge);
        let grabbed = trim.grabbed.clone();
        let found =
            cx.background_spawn(async move { accepted(grabbed, video_id, clip_id, edge, wanted) });
        trim.answer = Some(cx.spawn_in(window, async move |timeline, cx| {
            let (by, edit) = found.await;
            let _ = timeline.update_in(cx, |timeline, window, cx| {
                let session = timeline.session.read(cx);
                if timeline
                    .released
                    .as_ref()
                    .is_some_and(|trim| trim.owns(&request))
                {
                    if let Some(trim) = timeline.released.take()
                        && session
                            .pending_trim
                            .as_ref()
                            .is_some_and(|pending| Arc::ptr_eq(pending, &request))
                    {
                        timeline.apply_trim(&trim, edit, window, cx);
                    }
                    cx.notify();
                    return;
                }

                let playback = session.playback.clone();
                let Some(Drag::Trim(trim)) = &mut timeline.drag else {
                    return;
                };
                if !trim.owns(&request) || trim.is_stale(session) {
                    return;
                }
                trim.answer = None;
                let project = if by == 0 {
                    &trim.grabbed
                } else {
                    edit.result().unwrap_or(&trim.grabbed)
                };
                if let Some(placed) = project
                    .video(video_id)
                    .and_then(|video| video.placed_clip(clip_id))
                {
                    let frame = edge_frame(placed, edge);
                    playback.update(cx, |playback, cx| {
                        playback.draw_held(project.clone(), video_id, frame, window, cx);
                    });
                }
                trim.checked = Some((by, Box::new(edit)));
                cx.notify();
                timeline.preview_trim(window, cx);
            });
        }));
    }

    /// Lets go of a held handle without a trim, as when the timeline is hidden under it.
    pub fn cancel_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_released = self.released.take().is_some();
        if was_released {
            self.session.update(cx, |session, cx| {
                session.pending_trim = None;
                cx.notify();
            });
        }
        if was_released || matches!(self.drag, Some(Drag::Trim(_))) {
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
        if trim.asked == Some(wanted)
            && trim.answer.is_none()
            && let Some((_, edit)) = trim.checked.take()
        {
            self.apply_trim(&trim, *edit, window, cx);
            return;
        }
        if trim.asked != Some(wanted) || trim.answer.is_none() {
            Self::ask_trim(&mut trim, wanted, window, cx);
        }
        if trim.checked.take().is_some() {
            self.show_project(window, cx);
        }
        trim.released_at = Some(self.session.read(cx).playback.read(cx).seek_revision);
        let request = trim.request.clone();
        self.released = Some(trim);
        self.session.update(cx, |session, cx| {
            session.pending_trim = request;
            cx.notify();
        });
    }

    fn apply_trim(
        &mut self,
        trim: &Trim,
        edit: PreparedEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            session.pending_trim = None;
            cx.notify();
        });
        if trim.is_stale(self.session.read(cx)) {
            return;
        }
        // Committing resets playback, so check for a later seek before the commit.
        let playback = self.session.read(cx).playback.clone();
        let moved = trim
            .released_at
            .is_some_and(|revision| revision != playback.read(cx).seek_revision);
        let (clip_id, edge) = (trim.clip_id, trim.edge);
        self.session
            .update(cx, |session, cx| session.commit_trim(edit, window, cx));

        if moved {
            return;
        }
        let session = self.session.read(cx);
        if Arc::ptr_eq(&trim.grabbed, session.project()) {
            self.show_project(window, cx);
            return;
        }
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
    project: Arc<Project>,
    video_id: VideoId,
    clip_id: ClipId,
    edge: Edge,
    wanted: i64,
) -> (i64, PreparedEdit) {
    let prepare = |by| {
        PreparedEdit::new(
            project.clone(),
            Operation::TrimClip {
                video_id,
                clip_id,
                edge,
                by,
            },
        )
    };
    // When no candidate passes, the requested edit supplies core's refusal.
    let untrimmed = || (0, prepare(wanted));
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
        (by, prepare(by))
    };
    let captions_are_ordered = !video.tracks.captions.is_locked
        || video.music.is_empty()
        || !video
            .captions
            .iter()
            .any(|caption| caption.anchor_music_id.is_some());
    let locks_are_ordered = captions_are_ordered
        && (video.music.is_empty() || !video.tracks.music.iter().any(|track| track.is_locked))
        && (!video.tracks.effects.is_locked || video.effects.is_empty());
    // Core reports changed captions before overlays, effects, text and music.
    let past_lock_limit = |edit: &PreparedEdit| match edit.result() {
        Err(OperationError::LockedTrack(TrackKind::Captions, 0)) => captions_are_ordered,
        Err(OperationError::LockedTrack(..)) => locks_are_ordered,
        _ => false,
    };

    let mut candidates = (1..=reach).filter(fits).rev();
    while let Some(frames) = candidates.next() {
        let found = applied(frames);
        if found.1.result().is_ok() {
            return found;
        }
        if past_lock_limit(&found.1) {
            if !locks_are_ordered
                && let Some(shortest) = candidates.clone().next_back()
                && past_lock_limit(&applied(shortest).1)
            {
                return untrimmed();
            }
            let shorter: Vec<_> = candidates.rev().collect();
            let count = shorter.partition_point(|&frames| !past_lock_limit(&applied(frames).1));
            return shorter[..count]
                .iter()
                .rev()
                .map(|&frames| applied(frames))
                .find(|(_, edit)| edit.result().is_ok())
                .unwrap_or_else(untrimmed);
        }
    }

    untrimmed()
}
