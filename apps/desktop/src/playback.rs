use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use editor_core::{FrameRate, MediaId, Project, VideoId};
use editor_engine::{FileSound, Player, PlayerFailure};
use gpui::{Context, RenderImage, Task, Window};

use crate::files::render_image;

/// A voice being recorded over the picture, which then plays without sound.
pub struct Dubbing {
    pub since: Instant,
    /// The playback row asked to end it; the recorder does.
    pub is_stop_asked: bool,
}

/// What changes on every frame of playback. It is apart from the session, so playing redraws only
/// the picture, the clock and the playhead.
pub struct Playback {
    player: Player,
    micros: i64,
    frame_rate: FrameRate,
    duration: i64,
    is_playing: bool,
    is_ticking: bool,
    picture: Option<Arc<RenderImage>>,
    size: (u32, u32),
    pub skipped_frames: usize,
    pub failure: Option<PlayerFailure>,
    pub missing_overlay: Option<MediaId>,
    pub dubbing: Option<Dubbing>,
    /// The frame shown in place of the playhead's, of a project that only a drag holds.
    held_frame: Option<i64>,
    pub(crate) seek_revision: u64,
}

impl Playback {
    pub fn new(folder: PathBuf, project: Arc<Project>, video_id: VideoId) -> Result<Self> {
        let video = project.video(video_id);
        let frame_rate = video.map_or(FrameRate::THIRTY, |video| video.frame_rate);
        let duration = video.map_or(0, |video| video.duration());

        Ok(Self {
            player: Player::new(folder, project, video_id)?,
            micros: 0,
            frame_rate,
            duration,
            is_playing: false,
            is_ticking: false,
            picture: None,
            size: (0, 0),
            skipped_frames: 0,
            failure: None,
            missing_overlay: None,
            dubbing: None,
            held_frame: None,
            seek_revision: 0,
        })
    }

    pub fn micros(&self) -> i64 {
        self.micros
    }

    pub fn frame(&self) -> i64 {
        self.frame_rate.micros_to_frames(self.micros)
    }

    pub fn duration_micros(&self) -> i64 {
        self.frame_rate.frames_to_micros(self.duration)
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    pub fn picture(&self) -> Option<Arc<RenderImage>> {
        self.picture.clone()
    }

    pub fn set_size(&mut self, size: (u32, u32), window: &mut Window, cx: &mut Context<Self>) {
        if self.size == size {
            return;
        }

        self.size = size;
        self.player.set_size(size.0, size.1);
        self.start_ticking(window, cx);
    }

    pub fn set_project(
        &mut self,
        project: Arc<Project>,
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(video) = project.video(video_id) {
            self.frame_rate = video.frame_rate;
            self.duration = video.duration();
        }
        self.player.set_project(project, video_id);
        self.seek(self.frame(), window, cx);
    }

    /// Draws what is only held over the video. Unlike `set_project`, a playing video goes on.
    pub fn draw_project(
        &mut self,
        project: Arc<Project>,
        video_id: VideoId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.player.set_project(project, video_id);
        self.start_ticking(window, cx);
        cx.notify();
    }

    /// Draws a frame of what a drag holds. The playhead stays, and a seek ends it.
    pub fn draw_held(
        &mut self,
        project: Arc<Project>,
        video_id: VideoId,
        frame: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.held_frame = Some(frame);
        self.player.set_project(project, video_id);
        self.player.seek(frame);
        self.start_ticking(window, cx);
    }

    /// Goes to a frame and stops there.
    pub fn seek(&mut self, frame: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.seek_revision += 1;
        let frame = frame.clamp(0, (self.duration - 1).max(0));

        self.move_to(frame);
        self.is_playing = false;
        self.held_frame = None;
        self.player.seek(frame);
        self.start_ticking(window, cx);
        cx.notify();
    }

    /// Half a frame in, so rounding never shows the frame before.
    fn move_to(&mut self, frame: i64) {
        self.micros = (self.frame_rate.frames_to_micros(frame)
            + self.frame_rate.frames_to_micros(frame + 1))
            / 2;
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_playing {
            self.pause(window, cx);
            return;
        }
        if self.duration == 0 {
            return;
        }

        let from_frame = if self.frame() >= self.duration - 1 {
            0
        } else {
            self.frame()
        };
        self.play_from(from_frame, window, cx);
    }

    /// Plays on from the playhead without sound, so the speaker is not heard by the microphone.
    pub fn start_dubbing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dubbing = Some(Dubbing {
            since: Instant::now(),
            is_stop_asked: false,
        });
        self.player.set_muted(true);
        if self.frame() < self.duration - 1 {
            self.play_from(self.frame(), window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn stop_dubbing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dubbing = None;
        self.player.set_muted(false);
        if self.is_playing {
            self.pause(window, cx);
        } else {
            cx.notify();
        }
    }

    fn play_from(&mut self, from_frame: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.seek_revision += 1;
        self.micros = self.frame_rate.frames_to_micros(from_frame);
        self.is_playing = true;
        self.held_frame = None;
        self.player.play(from_frame);
        self.start_ticking(window, cx);
        cx.notify();
    }

    fn pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_playing = false;
        self.player.pause(self.frame());
        self.start_ticking(window, cx);
        cx.notify();
    }

    fn start_ticking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_ticking {
            return;
        }

        self.is_ticking = true;
        cx.on_next_frame(window, Self::tick);
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_playing
            && let Some(micros) = self.player.position_micros()
        {
            self.micros = micros;
            if self.frame() >= self.duration {
                self.seek(self.duration - 1, window, cx);
            }
            cx.notify();
        }

        let shown = self.held_frame.unwrap_or_else(|| self.frame());
        if let Some((ready, passed_over)) = self.player.take_frame(shown) {
            self.skipped_frames += passed_over;
            if let Some(old) = self.picture.take() {
                cx.drop_image(old, Some(window));
            }
            self.picture = render_image(ready.width, ready.height, ready.bgra);
            self.failure = None;
            self.missing_overlay = ready.missing_overlay;
            cx.notify();
        }
        if let Some(failure) = self.player.take_failure() {
            if let PlayerFailure::Frame(frame) = failure
                && self.is_playing
            {
                self.move_to(frame);
            }
            self.failure = Some(failure);
            self.is_playing = false;
            cx.notify();
        }

        self.is_ticking = self.is_playing || self.player.is_busy();
        if self.is_ticking {
            cx.on_next_frame(window, Self::tick);
        }
    }
}

/// The one sound that the person listens to before using it.
#[derive(Default)]
pub struct Listening(Option<(PathBuf, FileSound, Task<()>)>);

impl Listening {
    pub fn is_playing(&self, path: &Path) -> bool {
        self.0.as_ref().is_some_and(|(playing, ..)| playing == path)
    }

    /// Starts `path`, or stops it when it is the one that plays. It stops by itself at its end.
    pub fn toggle<V: 'static>(
        &mut self,
        path: PathBuf,
        micros: i64,
        listening: fn(&mut V) -> &mut Listening,
        cx: &mut Context<V>,
    ) {
        cx.notify();
        if self.is_playing(&path) {
            self.0 = None;
            return;
        }

        let length = Duration::from_micros(micros.max(0) as u64);
        let ended = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(length).await;
            let _ = view.update(cx, |view, cx| {
                listening(view).0 = None;
                cx.notify();
            });
        });
        match FileSound::play(path.clone()) {
            Ok(sound) => self.0 = Some((path, sound, ended)),
            Err(error) => tracing::warn!(%error, "cannot play a sound"),
        }
    }
}
