use std::sync::Arc;

use editor_core::{Clip, ClipId, Edge, Operation, PlacedClip, Project, VideoId};
use gpui::{AppContext as _, Context, Task, Window};

use super::{DRAG_START, Drag, TimelineView};
use crate::session::Session;

/// A handle of a clip being dragged. The project does not change until it is let go.
pub(super) struct Trim {
    clip_id: ClipId,
    edge: Edge,
    from_x: f32,
    /// How far the pointer asks the edge to go, `None` until it leaves its place.
    wanted: Option<i64>,
    /// The least and the most core takes, `None` until the background has asked it.
    limits: Option<(i64, i64)>,
    /// The delta the preview was last asked to show.
    previewed: Option<i64>,
    preview: Option<Task<()>>,
    _limits_read: Task<()>,
}

impl Trim {
    /// How far the edge is drawn: it stays until core said how far it may go.
    fn by(&self) -> Option<i64> {
        let wanted = self.wanted?;

        Some(
            self.limits
                .map_or(0, |(least, most)| wanted.clamp(least, most)),
        )
    }

    /// The clip as it is drawn while its handle is held, with where it starts.
    pub(super) fn drawn(&self, session: &Session) -> Option<(i64, Clip)> {
        let by = self.by()?;
        let video = session.video();
        let placed = video.placed_clip(self.clip_id)?;
        let mut clip = placed.clip.clone();
        let start = match self.edge {
            Edge::Start => {
                let time_base = session.project().media(clip.media_id)?.time_base;
                clip.source_start = clip.source_ticks_at(by, video.frame_rate, time_base);
                clip.duration -= by;
                placed.start + by
            }
            Edge::End => {
                clip.duration += by;
                placed.start
            }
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let (project, video_id) = (session.project().clone(), session.video_id());
        let found = cx.background_spawn(async move { limits(&project, video_id, clip_id, edge) });
        let limits_read = cx.spawn_in(window, async move |timeline, cx| {
            let limits = found.await;
            let _ = timeline.update_in(cx, |timeline, window, cx| {
                if let Some(Drag::Trim(trim)) = &mut timeline.drag {
                    trim.limits = Some(limits);
                    timeline.preview_trim(window, cx);
                    cx.notify();
                }
            });
        });

        self.drag = Some(Drag::Trim(Trim {
            clip_id,
            edge,
            from_x,
            wanted: None,
            limits: None,
            previewed: None,
            preview: None,
            _limits_read: limits_read,
        }));
    }

    pub(super) fn drag_trim(&mut self, x: f32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Trim(trim)) = &self.drag else {
            return;
        };
        let (clip_id, edge, moved) = (trim.clip_id, trim.edge, x - trim.from_x);
        let video = self.session.read(cx).video();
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

    /// Shows the frame at the edge as it would be. One is made at a time: the newest delta wins.
    fn preview_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Trim(trim)) = &mut self.drag else {
            return;
        };
        let Some(by) = trim.by() else {
            return;
        };
        if trim.preview.is_some() || trim.previewed == Some(by) {
            return;
        }
        trim.previewed = Some(by);

        let (clip_id, edge) = (trim.clip_id, trim.edge);
        let session = self.session.read(cx);
        let (project, video_id) = (session.project().clone(), session.video_id());
        let made = cx.background_spawn(async move {
            let mut trimmed = Project::clone(&project);
            let operation = Operation::TrimClip {
                video_id,
                clip_id,
                edge,
                by,
            };
            operation.apply(&mut trimmed).ok()?;
            let frame = edge_frame(trimmed.video(video_id)?.placed_clip(clip_id)?, edge);

            Some((Arc::new(trimmed), frame))
        });
        trim.preview = Some(cx.spawn_in(window, async move |timeline, cx| {
            let made = made.await;
            let _ = timeline.update_in(cx, |timeline, window, cx| {
                let Some(Drag::Trim(trim)) = &mut timeline.drag else {
                    return;
                };
                trim.preview = None;
                if let Some((project, frame)) = made {
                    let playback = timeline.session.read(cx).playback.clone();
                    playback.update(cx, |playback, cx| {
                        playback.draw_held(project, video_id, frame, window, cx);
                    });
                }
                timeline.preview_trim(window, cx);
            });
        }));
    }

    pub(super) fn end_trim(&mut self, trim: Trim, window: &mut Window, cx: &mut Context<Self>) {
        // A click on a handle changes nothing.
        let Some(wanted) = trim.wanted else {
            return;
        };
        // Where nothing can move, core is asked for what the pointer asked, so that it says why.
        let by = trim.by().filter(|by| *by != 0).unwrap_or(wanted);
        let Trim { clip_id, edge, .. } = trim;
        let session = self.session.read(cx);
        let (playback, video_id) = (session.playback.clone(), session.video_id());
        let before = session.project().clone();

        // The player still has what was held, and a refused trim does not give it the project.
        playback.update(cx, |playback, cx| {
            playback.set_project(before.clone(), video_id, window, cx);
        });
        if by == 0 {
            return;
        }
        let operation = Operation::TrimClip {
            video_id,
            clip_id,
            edge,
            by,
        };
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));

        let session = self.session.read(cx);
        if Arc::ptr_eq(&before, session.project()) {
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

/// The least and the most core takes for this trim, found by asking it. What it takes is one
/// range around zero.
fn limits(project: &Project, video_id: VideoId, clip_id: ClipId, edge: Edge) -> (i64, i64) {
    let is_taken = |by| {
        let operation = Operation::TrimClip {
            video_id,
            clip_id,
            edge,
            by,
        };
        operation.apply(&mut project.clone()).is_ok()
    };

    (furthest(-1, is_taken), furthest(1, is_taken))
}

/// The delta furthest from zero toward `step` that passes: doubled until refused, then halved in.
fn furthest(step: i64, is_taken: impl Fn(i64) -> bool) -> i64 {
    let (mut taken, mut refused) = (0, step);
    while is_taken(refused) {
        (taken, refused) = (refused, refused * 2);
    }
    while (refused - taken).abs() > 1 {
        let middle = taken + (refused - taken) / 2;
        if is_taken(middle) {
            taken = middle;
        } else {
            refused = middle;
        }
    }

    taken
}
