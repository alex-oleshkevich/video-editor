use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;
use editor_core::{FrameRate, Project, VideoId};
use editor_render::{Compositor, Output};

use crate::audio::{AudioRun, Clock, warm_up_output};
use crate::frames::{FrameMaker, PreviewFrame, preview_frame};

/// 200 ms of picture at 30 frames per second hide a slow frame at a cut.
const FRAMES_AHEAD: usize = 6;
const FRAMES_BEFORE_START: usize = 3;
const FULL_QUEUE_WAIT: Duration = Duration::from_millis(5);
/// Made before a project is open, for the first preview to take.
static WARM_COMPOSITOR: Mutex<Option<JoinHandle<Result<Compositor>>>> = Mutex::new(None);

pub fn warm_up_preview() {
    let task = thread::Builder::new()
        .name("preview-warm-up".into())
        .spawn(|| {
            tracing::debug!(target: "startup", "preview warm-up started");
            let compositor = Compositor::new_for_preview();
            match &compositor {
                Ok(_) => tracing::debug!(target: "startup", "preview warm-up complete"),
                Err(error) => {
                    tracing::debug!(target: "startup", %error, "preview warm-up unavailable")
                }
            }
            compositor
        });
    *lock(&WARM_COMPOSITOR) = task.ok();
}

fn preview_compositor() -> Result<Compositor> {
    let warm = lock(&WARM_COMPOSITOR).take();
    match warm.map(JoinHandle::join) {
        Some(Ok(Ok(compositor))) => Ok(compositor),
        _ => Compositor::new_for_preview(),
    }
}

enum Command {
    SetProject(Arc<Project>, VideoId),
    SetSize(u32, u32),
    Seek(i64),
    Play(i64),
    Pause(i64),
    /// Whether the sound stays off from the next start of playback.
    SetMuted(bool),
}

/// Marks an error of the renderer, apart from one of a source file.
#[derive(Debug)]
pub(crate) struct DrawFailure;

impl std::fmt::Display for DrawFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("the picture cannot be drawn")
    }
}

/// The preview: frames are made on a thread of its own, the window only takes ready ones.
pub struct Player {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    sent: u64,
}

pub enum PlayerFailure {
    Start,
    /// The renderer failed; the files are not at fault.
    Draw,
    Frame(i64),
}

#[derive(Default)]
struct Shared {
    frames: Mutex<VecDeque<PreviewFrame>>,
    run: Mutex<Option<Run>>,
    failure: Mutex<Option<PlayerFailure>>,
    done: AtomicU64,
}

struct Run {
    clock: Clock,
    from_frame: i64,
    frame_rate: FrameRate,
}

impl Player {
    pub fn new(folder: PathBuf, project: Arc<Project>, video_id: VideoId) -> Result<Self> {
        let (commands, incoming) = channel();
        let shared = Arc::new(Shared::default());
        warm_up_output();

        std::thread::Builder::new().name("preview".into()).spawn({
            let shared = shared.clone();
            move || match preview_compositor() {
                Ok(compositor) => {
                    let maker = FrameMaker::with_compositor(
                        folder.clone(),
                        project.clone(),
                        video_id,
                        compositor,
                    );
                    Worker::new(folder, project, video_id, maker, shared).run(&incoming)
                }
                Err(error) => {
                    shared.fail(&error, PlayerFailure::Start);
                    shared.done.store(u64::MAX, Ordering::Release);
                }
            }
        })?;

        Ok(Self {
            commands,
            shared,
            sent: 0,
        })
    }

    pub fn set_project(&mut self, project: Arc<Project>, video_id: VideoId) {
        self.send(Command::SetProject(project, video_id));
    }

    pub fn set_size(&mut self, width: u32, height: u32) {
        self.send(Command::SetSize(width, height));
    }

    pub fn seek(&mut self, frame: i64) {
        self.send(Command::Seek(frame));
    }

    pub fn play(&mut self, from_frame: i64) {
        self.send(Command::Play(from_frame));
    }

    pub fn pause(&mut self, at_frame: i64) {
        self.send(Command::Pause(at_frame));
    }

    pub fn set_muted(&mut self, is_muted: bool) {
        self.send(Command::SetMuted(is_muted));
    }

    /// The position on the timeline in microseconds, or `None` until playback has started.
    pub fn position_micros(&self) -> Option<i64> {
        let run = lock(&self.shared.run);
        run.as_ref()
            .map(|run| run.frame_rate.frames_to_micros(run.from_frame) + run.clock.micros())
    }

    /// The newest ready frame that is not after `frame`, and how many frames were passed over.
    pub fn take_frame(&self, frame: i64) -> Option<(PreviewFrame, usize)> {
        let mut frames = lock(&self.shared.frames);
        let due = frames
            .iter()
            .take_while(|ready| ready.frame <= frame)
            .count();

        let newest = frames.drain(..due).next_back()?;
        Some((newest, due - 1))
    }

    /// True while a command waits for its picture.
    pub fn is_busy(&self) -> bool {
        self.shared.done.load(Ordering::Acquire) < self.sent
    }

    pub fn take_failure(&self) -> Option<PlayerFailure> {
        lock(&self.shared.failure).take()
    }

    fn send(&mut self, command: Command) {
        self.sent += 1;
        // A send fails only after the thread has stopped with an error, which the window shows.
        let _ = self.commands.send(command);
    }
}

impl Shared {
    fn fail(&self, error: &anyhow::Error, failure: PlayerFailure) {
        tracing::warn!(error = format!("{error:#}"), "preview failed");
        lock(&self.frames).clear();
        *lock(&self.failure) = Some(failure);
    }
}

struct Worker {
    folder: PathBuf,
    project: Arc<Project>,
    video_id: VideoId,
    maker: FrameMaker,
    shared: Arc<Shared>,
    size: Option<(u32, u32)>,
    state: State,
    received: u64,
    is_muted: bool,
}

enum State {
    Paused {
        frame: i64,
        is_drawn: bool,
    },
    Playing {
        next_frame: i64,
        from_frame: i64,
        end: i64,
        sound: Sound,
    },
}

enum Sound {
    NotStarted,
    Playing { _run: AudioRun },
    Missing,
}

impl Worker {
    fn new(
        folder: PathBuf,
        project: Arc<Project>,
        video_id: VideoId,
        maker: FrameMaker,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            folder,
            project,
            video_id,
            maker,
            shared,
            size: None,
            state: State::Paused {
                frame: 0,
                is_drawn: false,
            },
            received: 0,
            is_muted: false,
        }
    }

    fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let first = match self.idle_time() {
                None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(wait) => commands.recv_timeout(wait),
            };
            match first {
                Ok(command) => self.receive(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            // Only the newest position matters while a person drags the playhead.
            while let Ok(command) = commands.try_recv() {
                self.receive(command);
            }

            if let Err(error) = self.step() {
                let frame = self.current_frame();
                let failure = if error.is::<DrawFailure>() {
                    PlayerFailure::Draw
                } else {
                    PlayerFailure::Frame(frame)
                };
                self.shared.fail(&error, failure);
                self.state = State::Paused {
                    frame,
                    is_drawn: true,
                };
            }
            if self.is_settled() {
                self.shared.done.store(self.received, Ordering::Release);
            }
        }
    }

    /// `None` means there is nothing to do until the next command.
    fn idle_time(&self) -> Option<Duration> {
        match self.state {
            State::Paused { .. } => None,
            State::Playing {
                next_frame, end, ..
            } if next_frame >= end => None,
            State::Playing { .. } if lock(&self.shared.frames).len() >= FRAMES_AHEAD => {
                Some(FULL_QUEUE_WAIT)
            }
            State::Playing { .. } => Some(Duration::ZERO),
        }
    }

    fn is_settled(&self) -> bool {
        match &self.state {
            State::Paused { is_drawn, .. } => *is_drawn || self.size.is_none(),
            State::Playing { sound, .. } => !matches!(sound, Sound::NotStarted),
        }
    }

    fn current_frame(&self) -> i64 {
        match self.state {
            State::Paused { frame, .. } => frame,
            State::Playing { next_frame, .. } => next_frame,
        }
    }

    fn receive(&mut self, command: Command) {
        self.received += 1;

        match command {
            Command::SetProject(project, video_id) => {
                self.maker.set_project(project.clone(), video_id);
                self.project = project;
                self.video_id = video_id;
                // A playing video goes on with the new project: a seek is what stops it.
                if !matches!(self.state, State::Playing { .. }) {
                    self.show(self.current_frame());
                }
            }
            Command::SetSize(width, height) => {
                self.size = Some((width, height));
                if let State::Paused { is_drawn, .. } = &mut self.state {
                    *is_drawn = false;
                }
            }
            Command::Seek(frame) | Command::Pause(frame) => self.show(frame),
            Command::SetMuted(is_muted) => self.is_muted = is_muted,
            Command::Play(from_frame) => {
                let end = self.maker.video().map_or(0, |video| video.duration());
                *lock(&self.shared.run) = None;
                lock(&self.shared.frames).clear();
                self.state = State::Playing {
                    next_frame: from_frame,
                    from_frame,
                    end,
                    sound: Sound::NotStarted,
                };
            }
        }
    }

    fn show(&mut self, frame: i64) {
        *lock(&self.shared.run) = None;
        self.state = State::Paused {
            frame,
            is_drawn: false,
        };
    }

    fn step(&mut self) -> Result<()> {
        let Some((width, height)) = self.size else {
            return Ok(());
        };

        match self.state {
            State::Paused { is_drawn: true, .. } => Ok(()),
            State::Paused { frame, .. } => {
                let ready = self.make(frame, width, height)?;

                let mut frames = lock(&self.shared.frames);
                frames.clear();
                frames.push_back(ready);
                drop(frames);

                self.state = State::Paused {
                    frame,
                    is_drawn: true,
                };
                Ok(())
            }
            State::Playing { .. } => self.play_ahead(width, height),
        }
    }

    fn play_ahead(&mut self, width: u32, height: u32) -> Result<()> {
        let State::Playing {
            next_frame,
            from_frame,
            end,
            ..
        } = self.state
        else {
            return Ok(());
        };

        // A broken clip stops playback when it is reached, not while the one before it plays.
        self.maker.prepare_ahead(next_frame.min(end - 1));
        if next_frame < end && lock(&self.shared.frames).len() < FRAMES_AHEAD {
            let ready = self.make(next_frame, width, height)?;
            lock(&self.shared.frames).push_back(ready);

            if let State::Playing { next_frame, .. } = &mut self.state {
                *next_frame += 1;
            }
        }

        let made = self.current_frame() - from_frame;
        let is_enough = made >= FRAMES_BEFORE_START as i64 || self.current_frame() >= end;
        if let State::Playing { sound, .. } = &mut self.state
            && matches!(sound, Sound::NotStarted)
            && is_enough
        {
            let run = (!self.is_muted).then(|| {
                AudioRun::start(
                    self.folder.clone(),
                    self.project.clone(),
                    self.video_id,
                    from_frame,
                )
            });
            let clock = match run {
                Some(Ok(run)) => {
                    let clock = run.clock.clone();
                    *sound = Sound::Playing { _run: run };
                    clock
                }
                Some(Err(error)) => {
                    tracing::warn!(error = format!("{error:#}"), "playing without sound");
                    *sound = Sound::Missing;
                    Clock::start_now()
                }
                None => {
                    *sound = Sound::Missing;
                    Clock::start_now()
                }
            };

            *lock(&self.shared.run) = Some(Run {
                clock,
                from_frame,
                frame_rate: self.maker.video()?.frame_rate,
            });
        }

        Ok(())
    }

    fn make(&mut self, frame: i64, width: u32, height: u32) -> Result<PreviewFrame> {
        let rendered = self.maker.make(frame, width, height, Output::Bgra8)?;
        Ok(PreviewFrame {
            missing_overlay: self.maker.missing_overlay,
            ..preview_frame(frame, rendered)?
        })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
