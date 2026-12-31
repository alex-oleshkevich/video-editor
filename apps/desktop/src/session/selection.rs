use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use anyhow::Context as _;
use editor_core::{
    Caption, CaptionId, CaptionStyle, Clip, ClipId, ColorAdjustment, DEFAULT_MUSIC_VOLUME, Dropped,
    Edge, Effect, EffectId, EffectKind, EffectLayer, Item, Landing, LandsOn, Media, MediaId,
    MediaKind, MusicClip, MusicId, Operation, Over, Platform, Pointed, Refused, Split, TextLook,
    Title, TitleId, TitleStyle, TrackKind, Transition, TransitionKind, Video, VideoId, media_path,
    split_screen,
};
use editor_media::meme_volume;
use gpui::{App, AppContext, Context, Window};

use super::{CaptionSelection, Session, copy_into_project, read_screen, refused_text};
use crate::editor::LibraryFile;
use crate::language::tr;

/// The middle of the frame, where a new title goes unless it is put elsewhere.
pub const TITLE_CENTER: (i32, i32) = (500, 500);

/// The phrase takes this style and drops its own look, so that it looks as the style does.
pub fn phrase_in_style(video: &Video, caption: Caption, style: CaptionStyle) -> Operation {
    Operation::UpdateCaption {
        video_id: video.video_id,
        caption: Caption {
            style: (style != video.caption_style).then_some(style),
            look: None,
            ..caption
        },
    }
}

/// A sound on the timeline as a hand puts it there.
pub fn new_music(
    media_id: MediaId,
    source_start: i64,
    (start, duration, track): (i64, i64, u32),
) -> MusicClip {
    MusicClip {
        music_id: MusicId::new(),
        media_id,
        start,
        duration,
        source_start,
        volume_percent: DEFAULT_MUSIC_VOLUME,
        fade_in: 0,
        fade_out: 0,
        track,
        is_ducked: true,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    }
}

pub const DEFAULT_STRENGTH: u32 = 70;
const DEFAULT_TRANSITION_MILLIS: i64 = 400;

pub fn new_layer((start, end): (i64, i64), kind: Option<EffectKind>) -> EffectLayer {
    EffectLayer {
        effect_id: EffectId::new(),
        start,
        duration: end - start,
        kind,
        strength_percent: DEFAULT_STRENGTH,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    }
}

/// A title of this style where `landing` says, with its middle at `center`.
pub fn new_title(style: TitleStyle, landing: Landing) -> Title {
    let (center_x, center_y) = landing.center.unwrap_or(TITLE_CENTER);

    let text = if style == TitleStyle::Step {
        tr("Subtitle\nText", "Подзаголовок\nТекст")
    } else {
        tr("Text", "Текст")
    };

    Title {
        title_id: TitleId::new(),
        start: landing.start,
        duration: landing.duration,
        text: text.into(),
        style,
        center_x,
        center_y,
        scale_percent: 100,
        look: TextLook::default(),
        track: landing.row().1,
        animation: Default::default(),
    }
}

/// A file on its way into the video.
pub struct FileDropped {
    path: PathBuf,
    /// The name of a file of the library, and whether it was made.
    library: Option<(String, bool)>,
    /// A meme of the library comes in with its sound under the voice, as with a click.
    is_meme: bool,
    /// `None` for a file from outside, which is known once read.
    shown: Option<Shown>,
}

impl FileDropped {
    pub fn outside(path: PathBuf) -> Self {
        Self {
            path,
            library: None,
            is_meme: false,
            shown: None,
        }
    }

    pub fn from_library(file: &LibraryFile, shown: Shown) -> Self {
        Self {
            path: file.path.clone(),
            library: Some((file.name.clone(), file.is_generated)),
            is_meme: file.is_meme,
            shown: Some(shown),
        }
    }
}

/// The green screen of a file, when it was read, and the volume of a meme.
type Measured = (Option<bool>, Option<u32>);

/// What the release showed of a file. Only to compare with: the place is asked again.
#[derive(Clone, Copy)]
pub struct Shown {
    pub(super) dropped: Dropped,
    landing: Landing,
    /// Where the aim of the drop was.
    frame: i64,
    format: Format,
}

type Format = (u32, u32, Option<Platform>);

fn format_of(video: &Video) -> Format {
    (video.width, video.height, video.platform)
}

impl Shown {
    /// Whether `landing`, with the aim now at `aimed`, is what was shown. The app chose the track.
    pub(super) fn is_still(&self, landing: Landing, aimed: i64, video: &Video) -> bool {
        let on = match (landing.on, self.landing.on) {
            (LandsOn::Track(kind, _), LandsOn::Track(_, track)) => LandsOn::Track(kind, track),
            (on, _) => on,
        };
        let moved_back = Landing {
            on,
            start: landing.start - (aimed - self.frame),
            ..landing
        };

        moved_back == self.landing && format_of(video) == self.format
    }
}

/// A row of the video track joins at a cut, everything else at a moment.
fn is_on_video_row(over: Over, is_sound: bool) -> bool {
    !is_sound
        && matches!(
            over,
            Over::Timeline {
                is_above_main: false,
                ..
            }
        )
}

/// Where a drop was aimed, kept over a wait as a clip: an edit moves frames.
#[derive(Clone, Copy)]
pub(super) struct Aim {
    video_id: VideoId,
    at: AimedAt,
}

#[derive(Clone, Copy)]
enum AimedAt {
    /// A cut of the video track: trimming this clip does not move it.
    Before(ClipId),
    /// So far into this clip, with the footage and speed it had.
    Inside {
        clip_id: ClipId,
        media_id: MediaId,
        offset: i64,
        source_start: i64,
        speed_percent: u32,
    },
    /// The video had no moment. Holds only while it has none.
    Empty,
    /// After the last cut.
    End,
}

pub(super) fn place_changed() -> String {
    tr(
        "The place changed while the file was copied. It is in Media",
        "Пока файл копировался, место изменилось. Файл в «Медиа»",
    )
    .to_owned()
}

impl Session {
    /// The moment of a clip that `frame` is. The last frame stands for the end.
    pub(super) fn aim_at(&self, frame: i64) -> Aim {
        let video = self.video();
        let frame = frame.min(video.duration() - 1);
        let at = video
            .clip_at(frame)
            .map_or(AimedAt::Empty, |placed| AimedAt::Inside {
                clip_id: placed.clip.clip_id,
                media_id: placed.clip.media_id,
                offset: frame - placed.start,
                source_start: placed.clip.source_start,
                speed_percent: placed.clip.speed_percent,
            });

        Aim {
            video_id: video.video_id,
            at,
        }
    }

    /// The cut of the video track that a drop at `frame` joins it at.
    fn aim_before(&self, frame: i64) -> Aim {
        let video = self.video();
        let after = video.clips.get(video.cut_near(frame));
        let at = after.map_or(AimedAt::End, |clip| AimedAt::Before(clip.clip_id));

        Aim {
            video_id: video.video_id,
            at,
        }
    }

    /// The frame of it now. `None`: another video, or the clip is gone, cut before the place, or
    /// shows another part there.
    pub(super) fn aimed_at(&self, aim: Aim) -> Option<i64> {
        if self.video_id != aim.video_id {
            return None;
        }

        let video = self.video();
        match aim.at {
            AimedAt::Before(clip_id) => video.placed_clip(clip_id).map(|placed| placed.start),
            AimedAt::Inside {
                clip_id,
                media_id,
                offset,
                source_start,
                speed_percent,
            } => video
                .placed_clip(clip_id)
                .filter(|placed| {
                    let clip = placed.clip;
                    offset < clip.duration
                        && (clip.media_id, clip.source_start, clip.speed_percent)
                            == (media_id, source_start, speed_percent)
                })
                .map(|placed| placed.start + offset),
            AimedAt::Empty => (video.duration() == 0).then_some(0),
            AimedAt::End => Some(video.duration()),
        }
    }

    pub fn shown(&self, dropped: Dropped, landing: Landing, pointed: Pointed) -> Shown {
        // A sticker let go on the video's row is at a moment, not at a cut.
        let aim = if matches!(landing.on, LandsOn::Track(TrackKind::Main, _)) {
            self.aim_before(pointed.frame)
        } else {
            self.aim_at(pointed.frame)
        };

        Shown {
            dropped,
            landing,
            frame: self.aimed_at(aim).unwrap_or(pointed.frame),
            format: format_of(self.video()),
        }
    }

    /// The operation of a held or dropped effect, so that the drop gives what was drawn. `None`
    /// when there is nothing to change.
    pub fn effect_edit(&self, kind: EffectKind, landing: Landing) -> Option<Operation> {
        let video = self.video();
        let video_id = video.video_id;

        match landing.on {
            LandsOn::Clip(clip_id) => {
                let clip = video.placed_clip(clip_id)?.clip;
                let strength_percent = clip
                    .effect
                    .map_or(DEFAULT_STRENGTH, |effect| effect.strength_percent);
                let effect = Some(Effect {
                    kind,
                    strength_percent,
                });
                (clip.effect != effect).then_some(Operation::SetClipEffect {
                    video_id,
                    clip_id,
                    effect,
                })
            }
            LandsOn::Track(TrackKind::Effects, _) => {
                let span = (landing.start, landing.start + landing.duration);
                Some(Operation::AddEffectLayer {
                    video_id,
                    layer: new_layer(span, Some(kind)),
                })
            }
            // An effect lands on nothing else.
            LandsOn::Track(
                TrackKind::Main
                | TrackKind::Overlays
                | TrackKind::Music
                | TrackKind::Text
                | TrackKind::Captions,
                _,
            )
            | LandsOn::CutAfter(_) => None,
        }
    }

    /// Sets the effect of the clip, or adds the layer. It never takes an effect away.
    pub fn drop_effect(
        &mut self,
        kind: EffectKind,
        landing: Landing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(operation) = self.effect_edit(kind, landing) else {
            return;
        };
        self.selecting_added_layer(operation, cx, |session, operation, cx| {
            session.apply(operation, window, cx);
        });
    }

    /// Runs an edit and selects the effect layer that it adds. A refused one leaves the selection
    /// as it was.
    pub fn selecting_added_layer(
        &mut self,
        operation: Operation,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Self, Operation, &mut Context<Self>),
    ) {
        let added = match &operation {
            Operation::AddEffectLayer { layer, .. } => Some(layer.effect_id),
            _ => None,
        };
        run(self, operation, cx);

        let layers = &self.video().effects;
        if let Some(effect_id) = added
            && layers.iter().any(|layer| layer.effect_id == effect_id)
        {
            self.select_effect(effect_id, cx);
        }
    }

    /// Sets the kind on the cut after the clip and shows it. Length and sound of one that is
    /// there stay.
    pub fn set_transition(
        &mut self,
        clip_id: ClipId,
        kind: TransitionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let Some(placed) = video.placed_clip(clip_id) else {
            return;
        };
        let cut = placed.end();
        let transition = match placed.clip.transition {
            Some(transition) => Transition { kind, ..transition },
            None => Transition {
                kind,
                duration: video
                    .frame_rate
                    .nearest_frame(DEFAULT_TRANSITION_MILLIS * 1000)
                    .max(1),
                sound: None,
            },
        };
        let operation = Operation::SetClipTransition {
            video_id: video.video_id,
            clip_id,
            transition: Some(transition),
        };
        self.apply(operation, window, cx);
        self.playback
            .update(cx, |playback, cx| playback.seek(cut, window, cx));
    }

    /// Adds a title where `landing` says and selects it. `false` when the edit was refused.
    pub fn add_title(
        &mut self,
        style: TitleStyle,
        landing: Landing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let title = new_title(style, landing);
        let title_id = title.title_id;
        let video_id = self.video_id;
        self.apply(Operation::AddTitle { video_id, title }, window, cx);
        let is_added = self
            .video()
            .titles
            .iter()
            .any(|title| title.title_id == title_id);
        if is_added {
            self.select_title(title_id, cx);
        }

        is_added
    }

    /// Gives one phrase this style. With no phrase the whole track takes it.
    pub fn set_caption_style(
        &mut self,
        style: CaptionStyle,
        phrase: Option<CaptionId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (operation, selection) = match phrase {
            Some(phrase) => {
                let mut captions = video.captions.iter();
                // Gone since the style was picked up, so nothing else may take it.
                let Some(caption) = captions.find(|caption| caption.caption_id == phrase) else {
                    return;
                };
                let operation = phrase_in_style(video, caption.clone(), style);
                (operation, CaptionSelection::Phrase(phrase))
            }
            None => (
                Operation::SetCaptionStyle {
                    video_id,
                    style,
                    look: TextLook::default(),
                },
                CaptionSelection::Track,
            ),
        };
        self.apply(operation, window, cx);
        self.select_captions(selection, cx);
    }

    /// What a drop over the picture points at: the playhead, and the place in the frame.
    pub fn pointed_over_picture(&self, center: (i32, i32), cx: &App) -> Pointed {
        Pointed {
            frame: self.playback.read(cx).frame(),
            over: Over::Picture {
                center: Some(center),
            },
            is_following: false,
        }
    }

    /// Where what is held over the picture goes.
    pub fn landing_over_picture(
        &self,
        dropped: Dropped,
        center: (i32, i32),
        cx: &App,
    ) -> Result<Landing, Refused> {
        let pointed = self.pointed_over_picture(center, cx);

        self.project().landing(self.video(), dropped, pointed)
    }

    /// A title that the person types right away, over the picture.
    pub fn add_title_to_type(
        &mut self,
        style: TitleStyle,
        center: (i32, i32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(landing) = self.landing_over_picture(Dropped::Title, center, cx) else {
            return;
        };
        let playhead = self.playback.read(cx).frame();
        if !self.add_title(style, landing, window, cx) {
            return;
        }
        // The person types on the picture, so the playhead has to rest on the title.
        let end = self.video().duration();
        self.playback.update(cx, |playback, cx| {
            playback.seek(playhead.clamp(landing.start, end - 1), window, cx);
        });
        self.is_typing_requested = true;
    }

    /// Everything selected: the one the properties show, then the others.
    pub fn picked(&self) -> Vec<Item> {
        let primary = self
            .selected_clip
            .map(Item::Clip)
            .or(self.selected_overlay.map(Item::Overlay))
            .or(self.selected_title.map(Item::Title))
            .or(self.selected_music.map(Item::Music))
            .or(self.selected_effect.map(Item::Effect))
            .or(match self.selected_captions {
                Some(CaptionSelection::Phrase(caption_id)) => Some(Item::Caption(caption_id)),
                _ => None,
            });

        primary
            .into_iter()
            .chain(self.also.iter().copied())
            .collect()
    }

    pub fn picked_clips(&self) -> Vec<ClipId> {
        self.picked()
            .into_iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => Some(clip_id),
                _ => None,
            })
            .collect()
    }

    pub fn select_item(&mut self, item: Item, cx: &mut Context<Self>) {
        match item {
            Item::Clip(clip_id) => self.select(Some(clip_id), cx),
            Item::Overlay(overlay_id) => self.select_overlay(overlay_id, cx),
            Item::Title(title_id) => self.select_title(title_id, cx),
            Item::Caption(caption_id) => {
                self.select_captions(CaptionSelection::Phrase(caption_id), cx)
            }
            Item::Music(music_id) => self.select_music(music_id, cx),
            Item::Effect(effect_id) => self.select_effect(effect_id, cx),
        }
    }

    pub fn pick(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        if items == self.picked() {
            return;
        }
        match items.split_first() {
            Some((first, rest)) => {
                self.select_item(*first, cx);
                self.also = rest.to_vec();
            }
            None => self.select(None, cx),
        }
        cx.notify();
    }

    /// A Shift or Ctrl click adds to the selection, or takes out of it.
    pub fn toggle_pick(&mut self, item: Item, cx: &mut Context<Self>) {
        let mut items = self.picked();
        match items.iter().position(|picked| *picked == item) {
            Some(at) => {
                items.remove(at);
            }
            None => items.push(item),
        }
        self.pick(items, cx);
    }

    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.picked();
        if !items.is_empty() {
            let operation = self.video().remove(&items);
            self.apply(operation, window, cx);
        }
    }

    /// Turns the sound of the selected clips off, or back on when all of them are silent.
    pub fn has_copied(&self) -> bool {
        !self.copied.is_empty()
    }

    pub fn pick_all(&mut self, cx: &mut Context<Self>) {
        let items = self.video().items();
        self.pick(items, cx);
    }

    fn split_operation(&self, split: Split) -> Option<Operation> {
        let pair = self.picked_clips().try_into().ok()?;

        split_screen(self.project(), self.video_id, pair, split).ok()
    }

    pub fn can_split_screen(&self) -> bool {
        self.split_operation(Split::Stacked).is_some()
    }

    pub fn split_screen(&mut self, split: Split, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.split_operation(split) else {
            return;
        };
        // The later of the two becomes an overlay, which has no color or effects of its own.
        let picked = self.picked();
        let is_look_dropped = self
            .video()
            .clips
            .iter()
            .rev()
            .find(|clip| picked.contains(&Item::Clip(clip.clip_id)))
            .is_some_and(|clip| {
                clip.color != ColorAdjustment::default()
                    || clip.filter.is_some()
                    || clip.effect.is_some()
            });

        self.apply(operation, window, cx);
        if is_look_dropped {
            self.message = Some(
                tr(
                    "The second clip’s color and effects did not carry over. Undo brings them back",
                    "Цвет и эффекты второго клипа не перенеслись. «Отменить» вернёт их",
                )
                .to_owned(),
            );
        }
    }

    pub fn mute_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let video = self.video();
        let clips: Vec<&Clip> = self
            .picked()
            .into_iter()
            .filter_map(|item| match item {
                Item::Clip(clip_id) => video.placed_clip(clip_id).map(|placed| placed.clip),
                _ => None,
            })
            .collect();
        if clips.is_empty() {
            return;
        }

        let is_muted = clips.iter().any(|clip| !clip.is_muted);
        let operations = clips
            .iter()
            .map(|clip| Operation::SetClipMuted {
                video_id: video.video_id,
                clip_id: clip.clip_id,
                is_muted,
            })
            .collect();
        self.apply(Operation::Batch { operations }, window, cx);
    }

    pub fn copy_selected(&mut self) {
        let copied = self.video().copy(&self.picked());
        if !copied.is_empty() {
            self.copied = copied;
        }
    }

    pub fn cut_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy_selected();
        self.delete_selected(window, cx);
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copied.is_empty() {
            return;
        }
        let at = self.playback.read(cx).frame();
        self.paste_at(at, window, cx);
    }

    pub fn duplicate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((operation, added)) = self.video().duplicate(&self.picked()) {
            self.apply_paste(operation, added, window, cx);
        }
    }

    fn paste_at(&mut self, at: i64, window: &mut Window, cx: &mut Context<Self>) {
        let (operation, added) = self.video().paste(&self.copied, at);
        self.apply_paste(operation, added, window, cx);
    }

    fn apply_paste(
        &mut self,
        operation: Operation,
        added: Vec<Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply(operation, window, cx);
        let video = self.video();
        let added: Vec<Item> = added
            .into_iter()
            .filter(|item| video.span(*item).is_some())
            .collect();
        if !added.is_empty() {
            self.pick(added, cx);
        }
    }

    /// Cuts what is before or after the playhead off the clip under it.
    pub fn trim_to_playhead(&mut self, edge: Edge, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        if let Some(layer) = self.selected_effect() {
            if layer.start < frame && frame < layer.end() {
                let layer = match edge {
                    Edge::Start => layer.with_span(frame, layer.end() - frame, frame - layer.start),
                    Edge::End => layer.with_span(layer.start, frame - layer.start, 0),
                };
                self.apply(
                    Operation::SetEffectLayer {
                        video_id: self.video_id(),
                        layer,
                    },
                    window,
                    cx,
                );
            }
            return;
        }
        let video = self.video();
        let start = video.clip_at(frame).map(|placed| placed.start);
        if let Some(operation) = video.trim_to(frame, edge) {
            self.apply(operation, window, cx);
            // What is left of the clip starts at the old cut, and the playhead goes with it.
            if let (Edge::Start, Some(start)) = (edge, start) {
                self.playback
                    .update(cx, |playback, cx| playback.seek(start, window, cx));
            }
        }
    }

    pub fn toggle_marker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let frame = self.playback.read(cx).frame();
        let video = self.video();
        let mut markers = video.markers.clone();
        match markers.iter().position(|marked| *marked == frame) {
            Some(at) => {
                markers.remove(at);
            }
            None => markers.push(frame),
        }
        let operation = Operation::SetMarkers {
            video_id: video.video_id,
            markers,
        };
        self.apply(operation, window, cx);
    }

    /// Puts a source of the project where the drop at `place` was answered with `landing`.
    pub fn drop_media(
        &mut self,
        media: Media,
        range: Option<Range<i64>>,
        landing: Landing,
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let video_id = video.video_id;
        let (source_start, dropped) = Self::dropped(&media, video.frame_rate, range.as_ref());

        match landing.on {
            LandsOn::Track(TrackKind::Music, track) => {
                let span = (landing.start, landing.duration, track);
                let music = new_music(media.media_id, source_start, span);
                self.apply(Operation::AddMusic { video_id, music }, window, cx);
            }
            LandsOn::Track(TrackKind::Overlays, _) => {
                let dropped = dropped.with_green_screen(self.green_screen(&media.file));
                let shown = self.shown(dropped, landing, place);
                self.add_overlay_at(media, (shown, place), source_start, true, window, cx);
            }
            LandsOn::Track(TrackKind::Main, _) => {
                let before = video.placed_clips();
                let index = before
                    .take_while(|placed| placed.start < landing.start)
                    .count();
                self.add_source_range(&media, index, range.as_ref(), window, cx);
            }
            // No file lands on these.
            LandsOn::Track(TrackKind::Effects | TrackKind::Text | TrackKind::Captions, _)
            | LandsOn::Clip(_)
            | LandsOn::CutAfter(_) => {}
        }
    }

    /// Imports files, then adds them all as one step. A library file keeps its name.
    pub fn drop_files(
        &mut self,
        files_dropped: Vec<FileDropped>,
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder.clone();
        self.message = None;
        let stop = self.start_import(cx);
        let aims = (self.aim_before(place.frame), self.aim_at(place.frame));
        // Only what goes over the video is keyed.
        let is_over_the_video = !matches!(
            place.over,
            Over::Timeline {
                is_above_main: false,
                ..
            }
        );

        cx.spawn_in(window, async move |session, cx| {
            let mut refused = Vec::new();
            let mut files = Vec::new();
            for FileDropped {
                path,
                library,
                is_meme,
                shown,
            } in files_dropped
            {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let folder = folder.clone();
                let file_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (name, is_generated) = match library {
                    Some((name, is_generated)) => (Some(name), is_generated),
                    None => (None, false),
                };
                let original = path.clone();
                let imported =
                    copy_into_project(&session, folder.clone(), path, name, stop.clone(), cx).await;

                match imported {
                    Ok(mut media) => {
                        media.is_generated |= is_generated;
                        // In the sources before the next file is looked up, so two equal files
                        // are copied once.
                        let _ = session.update_in(cx, |session, window, cx| {
                            session.add_source(&media, window, cx)
                        });
                        let is_keyed = is_over_the_video && media.kind != MediaKind::Audio;
                        let known = session.read_with(cx, |session, _| {
                            session
                                .green_screen(&original)
                                .or_else(|| session.green_screen(&media.file))
                        });
                        // On the video row a meme is a scene, which keeps its volume.
                        let meme_sound = (is_meme && is_keyed && media.has_audio)
                            .then(|| media.time_base.ticks_to_micros(media.duration));
                        let volume_percent = match meme_sound {
                            Some(micros) => {
                                let (folder, file) = (folder.clone(), media.file.clone());
                                cx.background_spawn(async move {
                                    let path = media_path(&folder, &file)
                                        .context("the source is outside the project")?;
                                    meme_volume(&path, micros)
                                })
                                .await
                                .inspect_err(|error| {
                                    let error = format!("{error:#}");
                                    tracing::info!(error, "no volume for a meme");
                                })
                                .ok()
                            }
                            None => None,
                        };
                        let has_screen = match known.ok().flatten() {
                            _ if !is_keyed => None,
                            Some(known) => Some(known),
                            None => {
                                let file = media.file.clone();
                                let read = cx
                                    .background_spawn(async move { read_screen(&folder, &file) })
                                    .await;
                                read.inspect_err(|error| {
                                    let error = format!("{error:#}");
                                    tracing::info!(error, "overlay refused");
                                })
                                .ok()
                            }
                        };
                        files.push((media, (has_screen, volume_percent), shown));
                    }
                    Err(error) => {
                        tracing::info!(error = format!("{error:#}"), "import refused");
                        refused.push(file_name);
                    }
                }
            }

            let _ = session.update_in(cx, |session, window, cx| {
                session.place_files(files, refused, aims, place, window, cx);
                session.end_import(cx);
            });
        })
        .detach();
    }

    /// The files join the media and go where they were dropped, all in one step of the history.
    fn place_files(
        &mut self,
        mut files: Vec<(Media, Measured, Option<Shown>)>,
        unread: Vec<String>,
        (cut, moment): (Aim, Aim),
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video_id = self.video_id;
        // Both are asked before a file is placed: each one changes the video.
        let (cut, moment) = (self.aimed_at(cut), self.aimed_at(moment));

        // Music is cut to the length of the video, so sounds go after the pictures.
        files.sort_by_key(|(media, ..)| media.kind == MediaKind::Audio);
        // Joined one by one: at its limit the history does not grow, so steps cannot be counted.
        let mut step = None;
        // Where the last picture and the last sound of the drop end. The first sound starts where
        // the files were dropped, not after the pictures.
        let (mut picture_end, mut sound_end) = (None, None);
        // The pictures of the drop go on the same track as the first of them.
        let mut picture_over = place.over;
        let mut left_out = Vec::new();
        // Said once after the loop: a later edit clears the message of an earlier one.
        let mut reasons = Vec::new();
        for (media, (has_screen, volume_percent), shown) in files {
            let rate = self.video().frame_rate;
            let is_sound = media.kind == MediaKind::Audio;
            let (over, end) = if is_sound {
                (place.over, &mut sound_end)
            } else {
                (picture_over, &mut picture_end)
            };
            let aimed = if is_on_video_row(over, is_sound) {
                cut
            } else {
                moment
            };
            let Some(frame) = end.or(aimed) else {
                reasons.push(place_changed());
                continue;
            };
            let at = Pointed {
                frame,
                over,
                is_following: end.is_some(),
            };
            let dropped = shown.map_or_else(
                || {
                    let (_, dropped) = Self::dropped(&media, rate, None);
                    dropped.with_green_screen(has_screen)
                },
                |shown| shown.dropped,
            );
            let landing = match self.project().landing(self.video(), dropped, at) {
                Ok(landing) => landing,
                Err(Refused::NoRoom) => {
                    left_out.push(media.name);
                    continue;
                }
                Err(refused) => {
                    reasons.push(self.refused_drop(refused));
                    continue;
                }
            };
            if shown.is_some_and(|shown| !shown.is_still(landing, frame, self.video())) {
                reasons.push(place_changed());
                continue;
            }
            let is_placed = if !matches!(landing.on, LandsOn::Track(TrackKind::Overlays, _)) {
                self.join_step(&mut step, video_id, cx, |session, cx| {
                    session.drop_media(media, None, landing, at, window, cx)
                })
            } else if let Some(has_screen) = has_screen {
                self.join_step(&mut step, video_id, cx, |session, cx| {
                    let measured = (has_screen, volume_percent);
                    session.insert_overlay(&media, landing, 0, measured, window, cx)
                })
            } else {
                left_out.push(media.name);
                false
            };
            if !is_placed {
                reasons.extend(self.message.take());
            }
            // The next file of its sort follows this one.
            if is_placed {
                *end = Some(landing.start + landing.duration);
                if matches!(landing.on, LandsOn::Track(TrackKind::Main, _)) {
                    picture_over = Over::Timeline {
                        track: None,
                        is_above_main: false,
                    };
                }
            }
        }

        if !left_out.is_empty() {
            let reason = tr(
                "In Media only, not added to the video",
                "Только в «Медиа», на видео не добавлено",
            );
            reasons.push(format!("{reason}: {}", left_out.join(", ")));
        }
        if !unread.is_empty() {
            reasons.push(refused_text(&unread));
        }
        if !reasons.is_empty() {
            reasons.dedup();
            self.message = Some(reasons.join(". "));
            cx.notify();
        }
        if let Some((_, original)) = step {
            self.warn_captions_off_voice(original, video_id, cx);
        }
    }
}
