use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use editor_core::{
    CameraKind, CaptionId, CaptionStyle, Clip, Dropped, Editor, FrameRate, GreenScreen, Keyframe,
    Landing, LandsOn, MediaId, MediaKind, Operation, Overlay, Placement, Pointed, ProgressBar,
    Project, Property, Refused, Target, Title, TrackKind, Video, VideoId, media_path, value_at,
};
use editor_engine::{
    PlayerFailure, TitleRuler, caption_layer, clip_corners, overlay_bounds, overlay_corners,
};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Corners, CursorStyle, Div, DragMoveEvent, Entity,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Render, RenderImage,
    SharedString, Size, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window,
    canvas, div, point, prelude::FluentBuilder, px, size,
};
use gpui_component::menu::ContextMenuExt;

mod in_place;

use super::compare::Compare;
use super::crop;
use super::dragged::{Dragged, REASON_BELOW, REASON_ROOM, TAG_HEIGHT, refusal_tag, show_refused};
use super::effects_panel::effect_name;
use super::menus;
use super::platform_view;
use super::text_panel::sticker_name;
use super::{TogglePlayback, toggle_playback};
use crate::files;
use crate::language::{Language, tr};
use crate::parts::{icon, raised_button};
use crate::playback::Playback;
use crate::session::{
    CaptionSelection, FileDropped, HeldOverVideo, Session, new_title, place_overlay,
};
use crate::settings::Settings;
use crate::theme;

pub const COLOR_PICK_CONTEXT: &str = "ColorPick";
const TOP_MARGIN: Pixels = px(6.0);
const BOTTOM_MARGIN: Pixels = px(2.0);
const SIDE_MARGIN: Pixels = px(24.0);
pub(super) const CORNER_RADIUS: Pixels = px(10.0);
const HINT_WIDTH: f32 = 240.0;
const HINT_PADDING: Pixels = px(8.0);
const PREVIEW_LOADING_DELAY: Duration = Duration::from_millis(200);
const FRAME_PADDING: Pixels = px(6.0);
const ZOOM_LABEL_ROOM: Pixels = px(108.0);
const ZOOM_LABEL_HEIGHT: Pixels = px(20.0);
const HANDLE_SIZE: Pixels = px(8.0);
const HANDLE_REACH: Pixels = px(10.0);
const AIM_RADIUS: Pixels = px(9.0);
const FINE_AIM: f32 = 0.01;
const COARSE_AIM: f32 = 0.1;
const MIN_TITLE_SCALE: f32 = 20.0;
const MIN_OVERLAY_SCALE: f32 = 10.0;
const MAX_SCALE: f32 = 400.0;
const FULL_SCALE: u32 = 100;
const DRAG_START: f64 = 2.0;
const SOURCE_HEIGHT: u32 = 720;
const SOURCE_DIM: f32 = 0.65;
/// The middle of the frame, in thousandths, and how close a thing must come to stick to it.
const MIDDLE: i32 = 500;
const MIDDLE_REACH: i32 = 12;

/// What can be picked up on the picture. A clip and an overlay come with the size of their source and how far into them the playhead is.
#[derive(Clone)]
enum Item {
    Clip(Clip, (u32, u32), i64, FrameRate),
    Title(Title),
    Overlay(Overlay, (u32, u32), i64),
}

impl Item {
    fn center(&self) -> (i32, i32) {
        match self {
            Self::Clip(clip, _, at, _) => (
                clip_value(clip, *at, Property::CenterX),
                clip_value(clip, *at, Property::CenterY),
            ),
            Self::Title(title) => (title.center_x, title.center_y),
            Self::Overlay(overlay, ..) => (overlay.center_x, overlay.center_y),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Clip(clip, ..), Self::Clip(other, ..)) => clip.clip_id == other.clip_id,
            (Self::Title(title), Self::Title(other)) => title.title_id == other.title_id,
            (Self::Overlay(overlay, ..), Self::Overlay(other, ..)) => {
                overlay.overlay_id == other.overlay_id
            }
            _ => false,
        }
    }

    /// The point a resize grows from, where it is drawn: a camera move shifts a clip.
    fn anchor(&self) -> (f32, f32) {
        match self {
            Self::Clip(clip, _, at, frame_rate) => {
                let pose = clip.pose_at(*at, *frame_rate);
                (pose.center_x, pose.center_y)
            }
            _ => {
                let (x, y) = self.center();
                (x as f32, y as f32)
            }
        }
    }

    fn dragged_to(self, (x, y): (i32, i32), (width, height): (u32, u32)) -> Self {
        let Self::Clip(clip, source, at, frame_rate) = &self else {
            return self.moved_to((near_middle(x), near_middle(y)));
        };

        // How far the visible picture reaches to each side of its center, in thousandths.
        let (from_x, from_y) = self.center();
        let placement = clip.placement.unwrap_or_default();
        let corners = clip_corners(clip, &placement, *at, *frame_rate, *source, width, height);
        let reach = |values: [f32; 4], side: u32, from: i32| {
            let low = values.into_iter().fold(f32::MAX, f32::min);
            let high = values.into_iter().fold(f32::MIN, f32::max);
            let thousandths = |value: f32| value / side as f32 * (MIDDLE * 2) as f32 - from as f32;
            (thousandths(low), thousandths(high))
        };
        let across = reach(corners.map(|(x, _)| x), width, from_x);
        let down = reach(corners.map(|(_, y)| y), height, from_y);
        let limits = Property::CenterX.range_for(Target::ClipId(clip.clip_id));

        let to = (snapped(x, across, &limits), snapped(y, down, &limits));
        self.moved_to(to)
    }

    fn moved_to(mut self, (x, y): (i32, i32)) -> Self {
        match &mut self {
            Self::Clip(clip, _, at, _) => {
                set_clip_value(clip, *at, Property::CenterX, x);
                set_clip_value(clip, *at, Property::CenterY, y);
            }
            Self::Title(title) => (title.center_x, title.center_y) = (x, y),
            Self::Overlay(overlay, ..) => (overlay.center_x, overlay.center_y) = (x, y),
        }
        self
    }

    fn resized(mut self, by: f32) -> Self {
        let resize = |percent: &mut u32, smallest: f32| {
            *percent = (*percent as f32 * by).clamp(smallest, MAX_SCALE).round() as u32;
        };
        match &mut self {
            Self::Clip(clip, _, at, _) => {
                let mut scale = clip_value(clip, *at, Property::ScalePercent) as u32;
                resize(&mut scale, MIN_OVERLAY_SCALE);
                set_clip_value(clip, *at, Property::ScalePercent, scale as i32);
            }
            Self::Title(title) => resize(&mut title.scale_percent, MIN_TITLE_SCALE),
            Self::Overlay(overlay, ..) => resize(&mut overlay.scale_percent, MIN_OVERLAY_SCALE),
        }
        self
    }

    fn update(self, video_id: VideoId) -> Operation {
        match self {
            Self::Clip(clip, ..) => {
                let target = Target::ClipId(clip.clip_id);
                let placement = Operation::SetPlacement {
                    video_id,
                    target,
                    placement: clip.placement.unwrap_or_default(),
                };
                let is_keyed = clip.keyframes.iter().any(|key| {
                    matches!(
                        key.property,
                        Property::CenterX | Property::CenterY | Property::ScalePercent
                    )
                });
                if !is_keyed {
                    return placement;
                }

                let keyframes = Operation::SetKeyframes {
                    video_id,
                    target,
                    keyframes: clip.keyframes,
                };
                Operation::Batch {
                    operations: vec![placement, keyframes],
                }
            }
            Self::Title(title) => Operation::UpdateTitle { video_id, title },
            Self::Overlay(overlay, ..) => Operation::UpdateOverlay { video_id, overlay },
        }
    }
}

fn clip_value(clip: &Clip, at: i64, property: Property) -> i32 {
    let placement = clip.placement.unwrap_or_default();
    let still = match property {
        Property::CenterX => placement.center_x.unwrap_or(MIDDLE),
        Property::CenterY => placement.center_y.unwrap_or(MIDDLE),
        _ => placement.scale_percent.unwrap_or(FULL_SCALE) as i32,
    };

    value_at(&clip.keyframes, property, at, still as f32).round() as i32
}

/// An animated value gets a keyframe at the playhead, as its slider in the Motion tab does.
fn set_clip_value(clip: &mut Clip, at: i64, property: Property, value: i32) {
    if value == clip_value(clip, at, property) {
        return;
    }
    if clip.keyframes.iter().any(|key| key.property == property) {
        clip.keyframes
            .retain(|key| key.at != at || key.property != property);
        clip.keyframes.push(Keyframe {
            at,
            property,
            value,
        });
        return;
    }

    let placement = clip.placement.get_or_insert_with(Placement::default);
    match property {
        Property::CenterX => placement.center_x = Some(value),
        Property::CenterY => placement.center_y = Some(value),
        _ => placement.scale_percent = Some(value as u32),
    }
}

struct Drag {
    item: Item,
    from: Point<Pixels>,
    is_resize: bool,
    has_started: bool,
    /// The whole source picture of a dragged clip, shown dimmed around the video frame.
    whole: Option<Arc<RenderImage>>,
    _load: Option<Task<()>>,
}

/// The picture in the middle. It redraws on every video frame, so nothing else lives here.
/// Where the eyedropper points when the keyboard drives it, as parts of the picture.
struct Aim {
    at: Point<f32>,
    focus: FocusHandle,
    back: Option<FocusHandle>,
}

/// `None` for what is not drawn into a project.
fn held_as(dragged: &Dragged) -> Option<Dropped> {
    match dragged {
        Dragged::Title(_) => Some(Dropped::Title),
        Dragged::Sticker(_) => Some(Dropped::Sticker),
        Dragged::Effect(_) => Some(Dropped::Effect),
        Dragged::Media { .. }
        | Dragged::File(_)
        | Dragged::CaptionStyle(_)
        | Dragged::Transition(_) => None,
    }
}

fn appear_at_once(operation: &mut Operation) {
    match operation {
        Operation::AddOverlay { overlay, .. } => {
            if let Some(sticker) = &mut overlay.sticker {
                sticker.appear_frames = 0;
            }
        }
        Operation::Batch { operations } => operations.iter_mut().for_each(appear_at_once),
        _ => {}
    }
}

/// The block on the timeline of something held over the video.
fn block(landing: Landing, words: SharedString) -> HeldOverVideo {
    // Without the place in the frame, a move of the pointer alone does not draw the timeline again.
    let landing = Landing {
        center: None,
        ..landing
    };

    HeldOverVideo::Block(landing, words)
}

/// A picture held over the video, drawn as its thumbnail. Nothing of it is applied by the drop.
#[derive(Clone, PartialEq)]
struct HeldPicture {
    video_id: VideoId,
    dropped: Dropped,
    pointed: Pointed,
    landing: Landing,
    bounds: Bounds<Pixels>,
    /// The frame that cuts it: of the video as the drop leaves it.
    frame: Bounds<Pixels>,
    name: SharedString,
    thumbnail: Option<Arc<RenderImage>>,
}

/// What is held over the video, drawn into a project that only the player gets.
#[derive(Clone)]
struct HeldEdit {
    /// What gets a frame around it. `None` has none, and hides that of the selected item.
    item: Option<Item>,
    landing: Landing,
    base: Arc<Project>,
    video_id: VideoId,
}

pub struct PreviewView {
    session: Entity<Session>,
    playback: Entity<Playback>,
    ruler: TitleRuler,
    /// Where the picture is in the window.
    place: Bounds<Pixels>,
    /// Where the preview itself starts.
    origin: Point<Pixels>,
    area_size: Size<Pixels>,
    drag: Option<Drag>,
    aim: Option<Aim>,
    bar_drag: Option<(ProgressBar, Pixels, bool)>,
    editing: Option<in_place::InPlace>,
    pub(super) compare: Compare,
    pub(super) is_full_screen: bool,
    loading: Option<Task<()>>,
    show_loading: bool,
    /// What is held over the video cannot be let go there.
    is_refusing: bool,
    /// What is dragged over this view, kept to work out again when the video moves on under it.
    held: Option<(Dragged, Point<Pixels>)>,
    held_edit: Option<HeldEdit>,
    held_picture: Option<HeldPicture>,
    held_refusal: Option<(Point<Pixels>, Refused)>,
    _changed: [Subscription; 2],
}

impl PreviewView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let playback = session.read(cx).playback.clone();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.observe(&playback, |_, _, cx| cx.notify()),
            ],
            session,
            playback,
            ruler: TitleRuler::default(),
            place: Bounds::default(),
            origin: Point::default(),
            area_size: Size::default(),
            drag: None,
            aim: None,
            bar_drag: None,
            editing: None,
            compare: Compare::default(),
            is_full_screen: false,
            loading: None,
            show_loading: false,
            is_refusing: false,
            held: None,
            held_edit: None,
            held_picture: None,
            held_refusal: None,
        }
    }

    fn refuse(
        &mut self,
        is_refused: bool,
        reason: Option<(Point<Pixels>, Refused)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        show_refused(is_refused, self.is_refusing, window, cx);
        self.is_refusing = is_refused;
        if self.held_refusal != reason {
            self.held_refusal = reason;
            cx.notify();
        }
    }

    fn hold(
        &mut self,
        dragged: Dragged,
        (position, bounds): (Point<Pixels>, Bounds<Pixels>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.held = bounds.contains(&position).then_some((dragged, position));
        if self.held.is_none() {
            self.put_back(window, cx);
            self.show_picture(None, cx);
            self.set_held_over(None, cx);
            self.refuse(false, None, window, cx);
        }
        self.refresh_held(window, cx);
    }

    /// The crop screen and a picture of a source hide the video, so nothing is dropped on them.
    fn is_covered(&self, cx: &App) -> bool {
        let session = self.session.read(cx);

        crop::is_cropping(session, cx)
            || session.source_picture.is_some()
            || session.screen_pick.is_some()
    }

    pub(super) fn can_take_drop(&self, position: Point<Pixels>, cx: &App) -> bool {
        self.is_over_picture(position) && !self.is_covered(cx)
    }

    /// Shows what the drop would do at this moment.
    fn refresh_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((dragged, position)) = self.held.clone() else {
            return;
        };
        if !self.can_take_drop(position, cx) {
            let is_over = self.is_over_picture(position);
            self.put_back(window, cx);
            self.show_picture(None, cx);
            self.set_held_over(None, cx);
            self.refuse(is_over, None, window, cx);
            return;
        }
        match dragged {
            Dragged::Title(_) | Dragged::Sticker(_) | Dragged::Effect(_) => {
                self.draw_edit(&dragged, position, window, cx);
            }
            Dragged::Transition(_) => {
                self.refuse(true, Some((position, Refused::NoCut)), window, cx);
            }
            Dragged::CaptionStyle(_) => {
                let target = self.visible_phrase(cx);
                let reason = target.err().map(|refused| (position, refused));
                self.refuse(reason.is_some(), reason, window, cx);
                let video_id = self.session.read(cx).video_id();
                let phrase = target.ok();
                let held = phrase.map(|phrase| HeldOverVideo::Phrase(video_id, phrase));
                self.set_held_over(held, cx);
            }
            Dragged::Media { .. } | Dragged::File(_) => {
                let Some(found) = self.picture_at(&dragged, position, cx) else {
                    return;
                };
                let refused = found.as_ref().err();
                let reason = refused.map(|&refused| (position, refused));
                self.refuse(reason.is_some(), reason, window, cx);
                self.show_picture(found.ok(), cx);
            }
        }
    }

    /// Where a dragged picture would be. A sound is refused here, as `landing` says.
    fn picture_at(
        &self,
        dragged: &Dragged,
        position: Point<Pixels>,
        cx: &App,
    ) -> Option<Result<HeldPicture, Refused>> {
        let session = self.session.read(cx);
        let video = session.video();
        let tile = dragged.tile(video.frame_rate)?;
        let dropped = tile
            .dropped
            .with_green_screen(session.green_screen(tile.file));
        let pointed = session.pointed_over_picture(self.picture_point(position), cx);
        let landing = session.project().landing(video, dropped, pointed);

        Some(landing.map(|landing| {
            // The first video can give the frame another shape, which the picture then fills.
            let new_frame = session
                .project()
                .first_video_frame(video, tile.kind, tile.size)
                .filter(|&(width, height)| {
                    matches!(landing.on, LandsOn::Track(TrackKind::Main, _))
                        && u64::from(width) * u64::from(video.height)
                            != u64::from(height) * u64::from(video.width)
                });
            let (bounds, frame) = match new_frame {
                Some((width, height)) => {
                    let area = Bounds::new(self.origin, self.area_size);
                    let frame = fit(area, size(px(width as f32), px(height as f32)));
                    (frame, frame)
                }
                None => (self.held_bounds(video, landing, tile.size, cx), self.place),
            };

            HeldPicture {
                video_id: video.video_id,
                dropped,
                pointed,
                landing,
                bounds,
                frame,
                name: tile.name.to_owned().into(),
                thumbnail: tile.thumbnail.cloned(),
            }
        }))
    }

    /// The box in the window: of a new overlay, or of a first clip, which fills the frame.
    fn held_bounds(
        &self,
        video: &Video,
        landing: Landing,
        (width, height): (u32, u32),
        cx: &App,
    ) -> Bounds<Pixels> {
        let (frame_width, frame_height) = (video.width as f32, video.height as f32);
        let is_overlay = matches!(landing.on, LandsOn::Track(TrackKind::Overlays, _));
        let (left, top, across, down) = if is_overlay {
            let mut overlay = Overlay::new(MediaId::new(), 0, 1, false);
            let platforms = &cx.global::<Settings>().platforms;
            place_overlay(
                &mut overlay,
                video,
                (width, height),
                landing.center,
                platforms,
            );
            let at = overlay_bounds(&overlay, (width, height), video.width, video.height);
            (at.x as f32, at.y as f32, at.width as f32, at.height as f32)
        } else {
            let (width, height) = (width.max(1) as f32, height.max(1) as f32);
            let cover = (frame_width / width).max(frame_height / height);
            let (across, down) = (width * cover, height * cover);
            (
                (frame_width - across) / 2.0,
                (frame_height - down) / 2.0,
                across,
                down,
            )
        };
        let scale = f32::from(self.place.size.width) / frame_width;

        Bounds::new(
            self.place.origin + point(px(left * scale), px(top * scale)),
            size(px(across * scale), px(down * scale)),
        )
    }

    /// Draws the held picture, and its block on the timeline.
    fn show_picture(&mut self, picture: Option<HeldPicture>, cx: &mut Context<Self>) {
        if self.held_picture == picture {
            return;
        }
        let held = picture
            .as_ref()
            .map(|held| block(held.landing, held.name.clone()));
        self.held_picture = picture;
        self.set_held_over(held, cx);
        cx.notify();
    }

    /// Draws what is held under the pointer. Only the player gets a project with it: the project
    /// of the session, which is saved, exported and read by the agent, stays as it is.
    fn draw_edit(
        &mut self,
        dragged: &Dragged,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dropped) = held_as(dragged) else {
            return;
        };
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let center = self.picture_point(position);
        let landing = match session.landing_over_picture(dropped, center, cx) {
            Ok(landing) => landing,
            Err(refused) => {
                self.put_back(window, cx);
                self.refuse(true, Some((position, refused)), window, cx);
                return;
            }
        };
        let base = session.project().clone();
        self.refuse(false, None, window, cx);

        let is_shown = self.held_edit.as_ref().is_some_and(|held| {
            Arc::ptr_eq(&held.base, &base) && held.video_id == video_id && held.landing == landing
        });
        if is_shown {
            return;
        }

        let Some((words, item, project)) = self.with_held(dragged, landing, &base, cx) else {
            // The one before must not stay on the screen.
            self.put_back(window, cx);
            return;
        };
        self.held_edit = Some(HeldEdit {
            item,
            landing,
            base,
            video_id,
        });
        self.set_held_over(Some(block(landing, words)), cx);
        self.playback.update(cx, |playback, cx| {
            playback.draw_project(project, video_id, window, cx);
        });
        cx.notify();
    }

    /// The words on the block, the frame and the project of what is held.
    fn with_held(
        &self,
        dragged: &Dragged,
        landing: Landing,
        base: &Project,
        cx: &App,
    ) -> Option<(SharedString, Option<Item>, Arc<Project>)> {
        let session = self.session.read(cx);
        let video_id = session.video_id();
        let mut editor = Editor::new(base.clone());

        let (words, item) = match dragged {
            Dragged::Title(style) => {
                let title = new_title(*style, landing);
                let operation = Operation::AddTitle {
                    video_id,
                    title: title.clone(),
                };
                editor.apply(operation).ok()?;
                (tr("Text", "Текст").into(), Some(Item::Title(title)))
            }
            Dragged::Sticker(kind) => {
                let platforms = &cx.global::<Settings>().platforms;
                let span = (landing.start, landing.duration);
                let center = landing.center.unzip();
                let (mut operation, mut overlay) =
                    base.add_sticker(video_id, *kind, span, center, platforms)?;
                // Held, it is seen whole: at its first frame it is not there yet.
                appear_at_once(&mut operation);
                if let Some(sticker) = &mut overlay.sticker {
                    sticker.appear_frames = 0;
                }
                editor.apply(operation).ok()?;
                let media = editor.project().media(overlay.media_id)?;
                let size = (media.width, media.height);
                (
                    sticker_name(*kind).into(),
                    Some(Item::Overlay(overlay, size, 0)),
                )
            }
            Dragged::Effect(kind) => {
                // A clip that has it already is seen as it is, and is still marked.
                if let Some(operation) = session.effect_edit(*kind, landing) {
                    editor.apply(operation).ok()?;
                }
                (effect_name(*kind).into(), None)
            }
            Dragged::Media { .. }
            | Dragged::File(_)
            | Dragged::CaptionStyle(_)
            | Dragged::Transition(_) => return None,
        };

        Some((words, item, editor.project().clone()))
    }

    /// Where in the frame `position` is, in thousandths of it.
    fn picture_point(&self, position: Point<Pixels>) -> (i32, i32) {
        let at = position - self.place.origin;
        let along = |at: Pixels, length: Pixels| {
            near_middle((f32::from(at) / f32::from(length).max(1.0) * 1000.0).round() as i32)
        };

        (
            along(at.x, self.place.size.width),
            along(at.y, self.place.size.height),
        )
    }

    /// Once no drag is left: it was dropped elsewhere, or Esc let it go.
    pub(super) fn let_go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.held = None;
        self.held_picture = None;
        self.is_refusing = false;
        self.held_refusal = None;
        if self.held_edit.is_some() {
            cx.defer_in(window, Self::put_back);
        } else if self.session.read(cx).held_over_video.is_some() {
            cx.defer_in(window, |preview, _, cx| preview.set_held_over(None, cx));
        }
    }

    /// Gives the player the project of the session again.
    fn put_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.held_edit.take().is_none() {
            return;
        }
        self.set_held_over(None, cx);
        let session = self.session.read(cx);
        let (project, video_id) = (session.project().clone(), session.video_id());
        self.playback.update(cx, |playback, cx| {
            playback.draw_project(project, video_id, window, cx);
        });
        cx.notify();
    }

    fn set_held_over(&mut self, held: Option<HeldOverVideo>, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            if session.held_over_video != held {
                session.held_over_video = held;
                cx.notify();
            }
        });
    }

    fn drop_dragged(&mut self, dragged: &Dragged, window: &mut Window, cx: &mut Context<Self>) {
        match dragged {
            Dragged::Title(_) | Dragged::Sticker(_) | Dragged::Effect(_) => {
                self.drop_edit(dragged, window, cx);
            }
            Dragged::CaptionStyle(style) => self.drop_caption_style(*style, window, cx),
            Dragged::Media { .. } | Dragged::File(_) => self.drop_picture(dragged, window, cx),
            // Refused over the picture, as was shown.
            Dragged::Transition(_) => {}
        }
    }

    /// Asked again: an edit, a resize or another video may have come since the picture was drawn.
    fn drop_picture(&mut self, dragged: &Dragged, window: &mut Window, cx: &mut Context<Self>) {
        let position = self.held.take().map(|(_, position)| position);
        let shown = self.held_picture.clone();
        let can_take = position.is_some_and(|position| self.can_take_drop(position, cx));
        self.show_picture(None, cx);
        self.refuse(false, None, window, cx);
        let Some((shown, position)) = shown.zip(position).filter(|_| can_take) else {
            return;
        };
        let Some(Ok(now)) = self.picture_at(dragged, position, cx) else {
            return;
        };
        let is_as_shown = now.video_id == shown.video_id
            && now.landing.is_same_place(&shown.landing)
            && now.bounds == shown.bounds;
        if !is_as_shown {
            return;
        }
        self.session.update(cx, |session, cx| match dragged {
            Dragged::Media { media, range, .. } => {
                let (media, range) = (media.clone(), range.clone());
                session.drop_media(media, range, now.landing, now.pointed, window, cx);
            }
            Dragged::File(file) => {
                let shown = session.shown(now.dropped, now.landing, now.pointed);
                let files = vec![FileDropped::from_library(file, shown)];
                session.drop_files(files, now.pointed, window, cx);
            }
            Dragged::Title(_)
            | Dragged::CaptionStyle(_)
            | Dragged::Sticker(_)
            | Dragged::Effect(_)
            | Dragged::Transition(_) => {}
        });
    }

    fn drop_edit(&mut self, dragged: &Dragged, window: &mut Window, cx: &mut Context<Self>) {
        let position = self.held.take().map(|(_, position)| position);
        let Some((held, position)) = self.held_edit.clone().zip(position) else {
            return;
        };
        // Asked again: an edit since the last frame leaves what is held worked out for what is
        // gone.
        let center = self.picture_point(position);
        let session = self.session.read(cx);
        let now = held_as(dragged)
            .and_then(|dropped| session.landing_over_picture(dropped, center, cx).ok())
            .filter(|now| {
                self.can_take_drop(position, cx)
                    && Arc::ptr_eq(&held.base, session.project())
                    && held.video_id == session.video_id()
                    && now.is_same_place(&held.landing)
            });
        self.put_back(window, cx);
        let Some(now) = now else {
            return;
        };
        self.session.update(cx, |session, cx| match dragged {
            Dragged::Title(style) => session.add_title_to_type(*style, center, window, cx),
            Dragged::Sticker(kind) => {
                let place = session.pointed_over_picture(center, cx);
                session.drop_sticker(*kind, now, place, window, cx);
            }
            Dragged::Effect(kind) => session.drop_effect(*kind, now, window, cx),
            Dragged::Media { .. }
            | Dragged::File(_)
            | Dragged::CaptionStyle(_)
            | Dragged::Transition(_) => {}
        });
    }

    pub(super) fn is_over_picture(&self, position: Point<Pixels>) -> bool {
        let held = self.held_picture.as_ref();

        self.place.contains(&position) || held.is_some_and(|held| held.frame.contains(&position))
    }

    /// What a drop at `position` points at. `None` where the video cannot take it.
    pub(super) fn pointed_at(&self, position: Point<Pixels>, cx: &App) -> Option<Pointed> {
        self.can_take_drop(position, cx).then(|| {
            let center = self.picture_point(position);
            self.session.read(cx).pointed_over_picture(center, cx)
        })
    }

    /// The phrase in the frame, which is what a caption style held over the video changes.
    fn visible_phrase(&self, cx: &App) -> Result<CaptionId, Refused> {
        let video = self.session.read(cx).video();
        if video.tracks.captions.is_locked {
            return Err(Refused::Locked(TrackKind::Captions, 0));
        }
        let frame = self.playback.read(cx).frame();
        let phrase = video.caption_at(frame);

        phrase
            .filter(|_| !video.tracks.captions.is_hidden)
            .map(|caption| caption.caption_id)
            .ok_or(Refused::NoPhraseInFrame)
    }

    fn drop_caption_style(
        &mut self,
        style: CaptionStyle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.session.read(cx).held_over_video.clone();
        let position = self.held.take().map(|(_, position)| position);
        self.refuse(false, None, window, cx);
        self.set_held_over(None, cx);
        // Asked again, as the video may have changed since the frame was drawn.
        let can_take = position.is_some_and(|position| self.can_take_drop(position, cx));
        let video_id = self.session.read(cx).video_id();
        let now = self.visible_phrase(cx).ok().filter(|_| can_take);
        // A copy of a video keeps the ids of its phrases, so the video is compared too.
        let is_shown = |phrase| shown == Some(HeldOverVideo::Phrase(video_id, phrase));
        let Some(phrase) = now.filter(|&phrase| is_shown(phrase)) else {
            return;
        };
        self.session.update(cx, |session, cx| {
            session.set_caption_style(style, Some(phrase), window, cx);
        });
    }

    fn refusal_over_video(&self, cx: &App) -> Option<AnyElement> {
        let (position, refused) = self.held_refusal?;
        let at = position - self.origin;
        let reason = self.session.read(cx).refused_drop(refused);
        // `fit` centers the picture, so this is the width of the preview.
        let width = (self.place.center().x - self.origin.x) * 2.0;
        let room = px(REASON_ROOM).min(width);

        let lowest = self.place.bottom() - self.origin.y - px(TAG_HEIGHT);

        Some(
            refusal_tag(refused, reason)
                .left(at.x.min(width - room))
                .top((at.y + px(REASON_BELOW)).min(lowest))
                // A long track name breaks into lines.
                .max_w(room)
                .h_auto()
                .min_h(px(TAG_HEIGHT))
                .whitespace_normal()
                .into_any_element(),
        )
    }

    fn update_loading(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if !waiting {
            self.loading = None;
            self.show_loading = false;
        } else if self.loading.is_none() {
            self.loading = Some(cx.spawn(async move |preview, cx| {
                cx.background_executor().timer(PREVIEW_LOADING_DELAY).await;
                let _ = preview.update(cx, |preview, cx| {
                    preview.show_loading = true;
                    cx.notify();
                });
            }));
        }
    }

    /// The corners of the frame around an item, from the top left, clockwise. An overlay turns.
    fn item_corners(&mut self, item: &Item) -> [Point<Pixels>; 4] {
        let (width, height) = self.place_in_pixels();
        match item {
            Item::Clip(clip, source, frames_in, frame_rate) => {
                let placement = Placement {
                    crop: None,
                    ..clip.placement.unwrap_or_default()
                };
                clip_corners(
                    clip,
                    &placement,
                    *frames_in,
                    *frame_rate,
                    *source,
                    width,
                    height,
                )
                .map(|(x, y)| self.place.origin + point(px(x), px(y)))
            }
            Item::Title(title) => {
                let bounds = self.ruler.bounds(title, width, height);
                let bounds = self.in_window(bounds.x, bounds.y, bounds.width, bounds.height);
                corners(bounds.dilate(FRAME_PADDING))
            }
            Item::Overlay(overlay, source, frames_in) => {
                overlay_corners(overlay, *frames_in, *source, width, height)
                    .map(|(x, y)| self.place.origin + point(px(x), px(y)))
            }
        }
    }

    /// The upright box that holds the frame.
    fn item_box(&mut self, item: &Item) -> Bounds<Pixels> {
        let [first, rest @ ..] = self.item_corners(item);
        let (from, to) = rest.iter().fold((first, first), |(from, to), corner| {
            (
                point(from.x.min(corner.x), from.y.min(corner.y)),
                point(to.x.max(corner.x), to.y.max(corner.y)),
            )
        });

        Bounds::from_corners(from, to)
    }

    /// The caption on screen and its box.
    fn caption_box(&mut self, cx: &Context<Self>) -> Option<(CaptionId, Bounds<Pixels>)> {
        let frame = self.playback.read(cx).frame();
        let video = self.session.read(cx).video();
        let caption_id = video.caption_at(frame)?.caption_id;
        let layer = caption_layer(video, frame)?;
        let (width, height) = self.place_in_pixels();
        let bounds = self.ruler.caption_bounds(&layer, width, height);

        Some((
            caption_id,
            self.in_window(bounds.x, bounds.y, bounds.width, bounds.height),
        ))
    }

    fn place_in_pixels(&self) -> (u32, u32) {
        let side = |length: Pixels| f32::from(length).max(1.0) as u32;
        (side(self.place.size.width), side(self.place.size.height))
    }

    fn in_window(&self, x: i32, y: i32, width: u32, height: u32) -> Bounds<Pixels> {
        Bounds::new(
            self.place.origin + point(px(x as f32), px(y as f32)),
            size(px(width as f32), px(height as f32)),
        )
    }

    /// From the bottom one to the top one.
    fn items_on_screen(&self, cx: &Context<Self>) -> Vec<Item> {
        let frame = self.playback.read(cx).frame();
        let session = self.session.read(cx);
        let video = session.video();
        let is_on = |start: i64, duration: i64| (start..start + duration).contains(&frame);

        let is_covered = self.is_covered(cx);
        let clip = video
            .clip_at(frame)
            .filter(|_| !is_covered && !video.tracks.get(TrackKind::Main, 0).is_hidden)
            .and_then(|placed| {
                let media = session.project().media(placed.clip.media_id)?;
                let size = (media.width, media.height);
                let at = frame - placed.start;
                Some(Item::Clip(placed.clip.clone(), size, at, video.frame_rate))
            });
        let overlays = video
            .overlays
            .iter()
            .filter(|_| !video.tracks.overlays.is_hidden)
            .filter(|overlay| is_on(overlay.start, overlay.duration))
            .filter_map(|overlay| {
                let media = session.project().media(overlay.media_id)?;
                (media.kind != MediaKind::Audio).then(|| {
                    let size = (media.width, media.height);
                    Item::Overlay(overlay.clone(), size, frame - overlay.start)
                })
            });
        let titles = video
            .titles_by_track()
            .into_iter()
            .filter(|title| !video.tracks.get(TrackKind::Text, title.track).is_hidden)
            .filter(|title| is_on(title.start, title.duration))
            .map(|title| Item::Title(title.clone()));

        clip.into_iter().chain(overlays).chain(titles).collect()
    }

    fn selected(&self, cx: &Context<Self>) -> Option<Item> {
        let session = self.session.read(cx);
        let title = session.selected_title().cloned().map(Item::Title);
        // Only its identity is used, so the size of the source is not looked up.
        let overlay = session
            .selected_overlay()
            .map(|overlay| Item::Overlay(overlay.clone(), (0, 0), 0));
        let clip = session.selected_clip().map(|placed| {
            let frame_rate = session.video().frame_rate;
            Item::Clip(placed.clip.clone(), (0, 0), 0, frame_rate)
        });

        title.or(overlay).or(clip)
    }

    /// The clip is not moved where the person only watches.
    fn is_clip_held(&self, cx: &Context<Self>) -> bool {
        self.is_full_screen
            || self.playback.read(cx).is_playing()
            || self.session.read(cx).compare.is_some()
    }

    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picture) = self.drag.take().and_then(|drag| drag.whole) {
            cx.drop_image(picture, Some(window));
        }
    }

    fn selected_caption_box(&mut self, cx: &Context<Self>) -> Option<Bounds<Pixels>> {
        let Some(CaptionSelection::Phrase(selected)) = self.session.read(cx).selected_captions()
        else {
            return None;
        };

        let (caption_id, bounds) = self.caption_box(cx)?;
        (caption_id == selected).then(|| bounds.dilate(FRAME_PADDING))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).screen_pick.is_some() {
            return;
        }
        let was_editing = self.editing.is_some();
        if was_editing && self.press_in_text(event, window, cx) {
            return;
        }
        let session = self.session.read(cx);
        let video = session.video();
        let text_track = video.tracks.get(TrackKind::Text, 0);
        if event.button == MouseButton::Left
            && !text_track.is_hidden
            && !text_track.is_locked
            && !crop::is_cropping(session, cx)
            && !self.playback.read(cx).is_playing()
            && let Some(bar) = video.progress_bar
        {
            let filled = ProgressBar::filled_width(
                self.playback.read(cx).frame(),
                video.duration(),
                f32::from(self.place.size.width).round() as u32,
            );
            let (top, height) =
                bar.vertical_bounds(f32::from(self.place.size.height).round() as u32);
            let hit = Bounds::new(
                self.place.origin + point(px(0.0), px(top as f32)),
                size(px(filled as f32), px(height as f32)),
            );
            if filled > 0 && hit.dilate(HANDLE_REACH).contains(&event.position) {
                self.bar_drag = Some((bar, event.position.y, false));
                cx.notify();
                return;
            }
        }
        let selected = self.selected(cx);
        let items = self.items_on_screen(cx);
        let caption = self
            .caption_box(cx)
            .filter(|(_, bounds)| bounds.dilate(FRAME_PADDING).contains(&event.position));

        let hit = items
            .into_iter()
            .rev()
            .find_map(|item| {
                let is_resize = selected
                    .as_ref()
                    .is_some_and(|selected| selected.is_same(&item))
                    && self.item_corners(&item).into_iter().any(|corner| {
                        Bounds::centered_at(corner, size(HANDLE_REACH * 2.0, HANDLE_REACH * 2.0))
                            .contains(&event.position)
                    });
                let bounds = match item {
                    Item::Clip(..) => self.place,
                    _ => self.item_box(&item),
                };
                (is_resize || bounds.contains(&event.position)).then_some((item, is_resize))
            })
            // A caption is above the clip.
            .filter(|(item, _)| !matches!(item, Item::Clip(..)) || caption.is_none());

        match hit {
            Some((item, is_resize)) => {
                if event.click_count == 2
                    && let Item::Title(title) = &item
                {
                    let target = in_place::Target::Title(title.title_id);
                    window.prevent_default();
                    self.start_editing(target, Some(event.position), window, cx);
                    return;
                }
                self.session.update(cx, |session, cx| match &item {
                    Item::Clip(clip, ..) => session.select(Some(clip.clip_id), cx),
                    Item::Title(title) => session.select_title(title.title_id, cx),
                    Item::Overlay(overlay, ..) => session.select_overlay(overlay.overlay_id, cx),
                });
                // The press that leaves a text only leaves it.
                let is_held =
                    matches!(item, Item::Clip(..)) && (was_editing || self.is_clip_held(cx));
                self.drag = (!is_held).then(|| Drag {
                    item,
                    from: event.position,
                    is_resize,
                    has_started: false,
                    whole: None,
                    _load: None,
                });
                cx.notify();
            }
            None => {
                let has_selection =
                    selected.is_some() || self.session.read(cx).selected_captions().is_some();
                self.session.update(cx, |session, cx| match caption {
                    Some((caption_id, _)) => {
                        session.select_captions(CaptionSelection::Phrase(caption_id), cx);
                    }
                    None if has_selection => session.select(None, cx),
                    None => {}
                });
                if event.click_count == 2
                    && let Some((caption_id, _)) = caption
                {
                    let target = in_place::Target::Caption(caption_id);
                    window.prevent_default();
                    self.start_editing(target, Some(event.position), window, cx);
                }
            }
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        let place = self.place;
        if let Some((bar, from, has_started)) = &mut self.bar_drag {
            let shift = ((event.position.y - *from) / place.size.height * 1000.0).round() as i32;
            let center_y = (bar.center_y + shift).clamp(0, 1000);
            if center_y == bar.center_y && !*has_started {
                return;
            }
            self.session.update(cx, |session, cx| {
                let operation = Operation::SetProgressBar {
                    video_id: session.video_id(),
                    bar: Some(ProgressBar { center_y, ..*bar }),
                };
                if *has_started {
                    session.apply_drag(operation, window, cx);
                } else {
                    session.apply(operation, window, cx);
                }
            });
            *has_started = true;
            return;
        }
        if self.compare.is_splitting {
            self.compare.move_to(event.position.x, place);
            cx.notify();
            return;
        }
        if self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.is_selecting)
        {
            self.drag_in_text(event.position, cx);
            return;
        }
        // The preview is rounded to whole pixels, and an edge that sticks to it leaves a black strip.
        let video = self.session.read(cx).video();
        let frame_size = (video.width, video.height);
        let Some(drag) = &mut self.drag else {
            return;
        };
        if !drag.has_started && (event.position - drag.from).magnitude() < DRAG_START {
            return;
        }

        let item = if drag.is_resize {
            let (x, y) = drag.item.anchor();
            let center = place.origin
                + point(
                    place.size.width * (x / 1000.0),
                    place.size.height * (y / 1000.0),
                );
            let grown =
                (event.position - center).magnitude() / (drag.from - center).magnitude().max(1.0);
            drag.item.clone().resized(grown as f32)
        } else {
            let moved = event.position - drag.from;
            let thousandths = |length: Pixels, side: Pixels| (length / side * 1000.0) as i32;
            let (center_x, center_y) = drag.item.center();
            let to = (
                center_x + thousandths(moved.x, place.size.width),
                center_y + thousandths(moved.y, place.size.height),
            );
            drag.item.clone().dragged_to(to, frame_size)
        };

        let is_first = !drag.has_started;
        drag.has_started = true;
        if is_first {
            drag._load = load_whole(&self.session, &drag.item, cx);
        }
        self.session.update(cx, |session, cx| {
            let operation = item.update(session.video_id());
            if is_first {
                session.apply(operation, window, cx);
            } else {
                session.apply_drag(operation, window, cx);
            }
        });
    }
}

/// Reads the source picture of a dragged clip off the UI thread.
fn load_whole(
    session: &Entity<Session>,
    item: &Item,
    cx: &mut Context<PreviewView>,
) -> Option<Task<()>> {
    let Item::Clip(clip, _, at, frame_rate) = item else {
        return None;
    };
    // `paint_image` cannot turn or mirror a picture: such a clip has its frame only.
    let is_mirrored = clip
        .placement
        .is_some_and(|placement| placement.is_mirrored);
    if is_mirrored || clip.pose_at(*at, *frame_rate).rotation_degrees != 0.0 {
        return None;
    }
    let session = session.read(cx);
    let media = session.project().media(clip.media_id)?;
    let ticks = clip.source_ticks_at(*at, *frame_rate, media.time_base);
    let (folder, file) = (session.folder().to_owned(), media.file.clone());

    Some(cx.spawn(async move |preview, cx| {
        let picture = cx
            .background_spawn(async move {
                files::picture(&media_path(&folder, &file)?, ticks, SOURCE_HEIGHT)
            })
            .await;
        let _ = preview.update(cx, |preview, cx| {
            if let Some(drag) = &mut preview.drag {
                drag.whole = picture;
                cx.notify();
            }
        });
    }))
}

/// Like `near_middle`, and the edges of a clip also stick to the edges of the frame. They go past
/// the edge by less than a thousandth, never short of it, so that no black strip is left.
fn snapped(center: i32, (low, high): (f32, f32), limits: &RangeInclusive<i32>) -> i32 {
    let side = (MIDDLE * 2) as f32;
    let is_close = |edge: f32| edge.abs() <= MIDDLE_REACH as f32;
    let snapped = if (center - MIDDLE).abs() <= MIDDLE_REACH {
        MIDDLE
    } else if is_close(center as f32 + low) {
        (-low).floor() as i32
    } else if is_close(center as f32 + high - side) {
        (side - high).ceil() as i32
    } else {
        center
    };

    snapped.clamp(*limits.start(), *limits.end())
}

fn near_middle(center: i32) -> i32 {
    if (center - MIDDLE).abs() <= MIDDLE_REACH {
        MIDDLE
    } else {
        center.clamp(0, 1000)
    }
}

fn corners(bounds: Bounds<Pixels>) -> [Point<Pixels>; 4] {
    [
        bounds.origin,
        bounds.top_right(),
        bounds.bottom_right(),
        bounds.bottom_left(),
    ]
}

fn paint_item_frame(
    place: Bounds<Pixels>,
    frame: [Point<Pixels>; 4],
    (is_at_middle_x, is_at_middle_y): (bool, bool),
    window: &mut Window,
) {
    let line = |origin, size| gpui::fill(Bounds::new(origin, size), theme::accent());
    if is_at_middle_x {
        let top = point(place.center().x, place.top());
        window.paint_quad(line(top, size(px(1.0), place.size.height)));
    }
    if is_at_middle_y {
        let left = point(place.left(), place.center().y);
        window.paint_quad(line(left, size(place.size.width, px(1.0))));
    }

    let mut border = PathBuilder::stroke(px(1.0));
    border.add_polygon(&frame, true);
    if let Ok(border) = border.build() {
        window.paint_path(border, theme::white());
    }
    for corner in frame {
        let handle = Bounds::centered_at(corner, size(HANDLE_SIZE, HANDLE_SIZE));
        window.paint_quad(gpui::fill(handle, theme::white()).corner_radii(px(2.0)));
    }
}

/// While a button is down the mouse belongs to the dragged thing, also outside of the picture.
fn follow_mouse(preview: &WeakEntity<PreviewView>, window: &mut Window) {
    let moving = preview.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase.capture() {
            let _ = moving.update(cx, |preview, cx| preview.mouse_move(event, window, cx));
        }
    });

    let releasing = preview.clone();
    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
        if phase.capture() {
            let _ = releasing.update(cx, |preview, cx| {
                preview.end_drag(window, cx);
                preview.compare.is_splitting = false;
                cx.notify();
            });
        }
    });
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cx.has_active_drag() && self.held.is_some() {
            cx.defer_in(window, Self::refresh_held);
        }
        let session = self.session.read(cx);
        let source_picture = session.source_picture.clone();
        let screen_pick = session.screen_pick;
        let is_aiming = screen_pick.is_some() && source_picture.is_some();
        let before = session.compare.clone().map(|project| {
            let folder = session.folder().to_owned();
            (folder, project, session.video_id())
        });
        // The eyedropper takes the keyboard while it is open, and gives it back.
        if !is_aiming {
            if let Some(back) = self.aim.take().and_then(|aim| aim.back) {
                window.focus(&back, cx);
            }
        } else if self.aim.is_none() {
            let aim = Aim {
                at: point(0.5, 0.5),
                focus: cx.focus_handle(),
                back: window.focused(cx),
            };
            window.focus(&aim.focus, cx);
            self.aim = Some(aim);
        }
        let compare_parts = match before {
            Some(before) => {
                let frame = self.playback.read(cx).frame();
                let place = self.place;
                self.compare.render_before(before, frame, place, window, cx);
                self.compare.parts(place, self.origin, cx)
            }
            None => {
                self.compare = Compare::default();
                Vec::new()
            }
        };
        let paint_before = (!compare_parts.is_empty()).then(|| self.compare.painter());
        let is_selecting = self
            .editing
            .as_ref()
            .is_some_and(|editing| editing.is_selecting);
        let is_dragging = self.drag.is_some()
            || self.bar_drag.is_some()
            || self.compare.is_splitting
            || is_selecting;
        let marks = self.marks(cx);
        let hidden_input = self.hidden_input(cx);
        let selected = self.selected(cx).and_then(|selected| {
            self.items_on_screen(cx)
                .into_iter()
                .find(|item| item.is_same(&selected))
        });
        let is_held = self.held_edit.is_some();
        let framed = match &self.held_edit {
            Some(held) => held.item.clone(),
            None => selected,
        };
        let is_clip_unframed = self.is_clip_held(cx)
            || self
                .session
                .read(cx)
                .video()
                .tracks
                .get(TrackKind::Main, 0)
                .is_locked;
        let item_frame = framed
            .filter(|_| marks.is_none())
            .filter(|item| !matches!(item, Item::Clip(..)) || !is_clip_unframed)
            .map(|item| {
                let is_moved = is_held || self.drag.as_ref().is_some_and(|drag| !drag.is_resize);
                let (x, y) = item.center();
                let guides = (is_moved && x == MIDDLE, is_moved && y == MIDDLE);
                let is_clip = matches!(item, Item::Clip(..));
                (self.item_corners(&item), guides, is_clip)
            });
        let whole = self.drag.as_ref().and_then(|drag| drag.whole.clone());
        let held_picture = self.held_picture.clone();
        // Without its thumbnail a held picture is a frame with its name.
        let unready = held_picture
            .as_ref()
            .filter(|held| held.thumbnail.is_none())
            .map(|held| {
                let at = held.bounds.origin - self.origin + point(FRAME_PADDING, FRAME_PADDING);
                div()
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(held.bounds.size.width)
                    .h(held.bounds.size.height)
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .text_size(px(11.0))
                    .text_color(theme::white())
                    .child(div().min_w_0().truncate().child(held.name.clone()))
            });
        let caption_frame = self
            .selected_caption_box(cx)
            .filter(|_| marks.is_none() && !is_held);
        let preview = cx.weak_entity();
        let measured = cx.weak_entity();

        let session = self.session.read(cx);
        let video = session.video();
        let video_size = size(px(video.width as f32), px(video.height as f32));
        let is_empty = video.clips.is_empty();
        let is_cropping = crop::is_cropping(session, cx);
        // What has a frame of its own is in the picture, under the platform's interface.
        let is_held_over = (self.held_edit.as_ref()).is_some_and(|held| held.item.is_some())
            || self.held_picture.is_some();
        // A held first video of another shape has other buttons, or none.
        let is_reshaped = (self.held_picture.as_ref()).is_some_and(|held| held.frame != self.place);
        let interface = platform_view::shown_rules(video.active_platform(), is_held_over, cx)
            .filter(|_| !is_cropping && !is_reshaped && video.has_platform_buttons());

        let sticker_place = interface
            .and_then(|rules| platform_view::sticker_place(self.place, rules))
            .map(|bounds| {
                platform_view::sticker_box(
                    bounds,
                    self.origin - point(FRAME_PADDING, FRAME_PADDING),
                )
            });

        let playback = self.playback.read(cx);
        let zoom_end = session.selected_clip().and_then(|placed| {
            let clip = placed.clip;
            let at = playback.frame() - placed.start;
            if is_cropping || playback.is_playing() || !(0..clip.duration).contains(&at) {
                return None;
            }
            let camera = clip.camera.as_ref()?;
            if !matches!(camera.kind, CameraKind::ZoomIn | CameraKind::ZoomOut) {
                return None;
            }

            let current = clip.pose_at(at, video.frame_rate);
            let end = clip.pose_at(clip.duration - 1, video.frame_rate);
            let scale = current.scale_percent / end.scale_percent;
            let center =
                |current, end| (current + (MIDDLE as f32 - end) * scale) / (MIDDLE * 2) as f32;
            Some((
                scale,
                center(current.center_x, end.center_x),
                center(current.center_y, end.center_y),
                camera.kind,
            ))
        });
        let zoom_frame = |place: Bounds<Pixels>, scale, x, y| {
            let center = place.origin + point(place.size.width * x, place.size.height * y);
            Bounds::centered_at(
                center,
                size(place.size.width * scale, place.size.height * scale),
            )
        };
        let zoom_label = zoom_end.map(|(scale, x, y, kind)| {
            let place = self.place;
            let frame = zoom_frame(place, scale, x, y);
            let left = frame
                .left()
                .min(place.right() - ZOOM_LABEL_ROOM)
                .max(self.origin.x);
            let top = frame
                .top()
                .min(place.bottom() - ZOOM_LABEL_HEIGHT)
                .max(self.origin.y);
            let label = if kind == CameraKind::ZoomOut {
                tr("End · wider view", "Конец · шире кадр")
            } else {
                tr("End", "Конец")
            };
            div()
                .absolute()
                .left(left - self.origin.x + FRAME_PADDING)
                .top(top - self.origin.y + FRAME_PADDING)
                .rounded(px(4.0))
                .px_1()
                .text_size(px(11.0))
                .text_color(theme::white())
                .bg(theme::background().opacity(0.8))
                .child(label)
        });
        let picture = playback
            .picture()
            .filter(|_| !is_empty && playback.failure.is_none());
        let has_failed = playback.failure.is_some();
        let copying = session.importing().filter(|_| is_empty).cloned();
        let project_has_media = session.project().listed_media().next().is_some();
        let broken_file = match playback.failure {
            Some(PlayerFailure::Frame(frame)) => video
                .clip_at(frame)
                .and_then(|placed| session.project().media(placed.clip.media_id))
                .map(files::source_name),
            _ => None,
        };
        let missing = playback
            .missing_overlay
            .filter(|_| !is_empty && !has_failed)
            .and_then(|media_id| session.project().media(media_id))
            .map(|media| missing_text(&files::source_name(media)));
        let playback = self.playback.clone();

        self.update_loading(picture.is_none() && !is_empty && !has_failed, cx);
        let hint = if has_failed {
            Some(failure_text(broken_file).into_any_element())
        } else if let Some((name, percent)) = copying {
            Some(copying_text(name, percent).into_any_element())
        } else if is_empty && project_has_media {
            Some(
                tr(
                    "Add a file from Media with “+” or drag it to the timeline",
                    "Добавьте файл из «Медиа» кнопкой «+» или перетащите на таймлайн",
                )
                .into_any_element(),
            )
        } else if is_empty {
            Some(tr("Drop videos here", "Перетащите сюда видео").into_any_element())
        } else if self.show_loading {
            Some(tr("Loading preview…", "Загружаем кадр…").into_any_element())
        } else {
            None
        };

        // A narrow frame in a small window wraps the hint inside itself.
        let hint_width = (self.place.size.width - HINT_PADDING * 2.0).min(px(HINT_WIDTH));
        let crop_frame = crop::overlay(&self.session, self.place, cx.entity_id(), cx);
        let session = self.session.clone();

        div()
            .size_full()
            .relative()
            .on_drag_move(
                cx.listener(|preview, event: &DragMoveEvent<Dragged>, window, cx| {
                    let over = (event.event.position, event.bounds);
                    let dragged = event.drag(cx).clone();
                    preview.hold(dragged, over, window, cx);
                }),
            )
            .on_drop(cx.listener(|preview, dragged: &Dragged, window, cx| {
                preview.drop_dragged(dragged, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|preview, _, window, cx| {
                    preview.end_drag(window, cx);
                    preview.bar_drag = None;
                    preview.compare.is_splitting = false;
                    if let Some(editing) = &mut preview.editing {
                        editing.is_selecting = false;
                    }
                    cx.notify();
                }),
            )
            // The menu is about what is under the pointer.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|preview, event, window, cx| {
                    preview.mouse_down(event, window, cx);
                    preview.drag = None;
                    preview.compare.is_splitting = false;
                }),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // The crop screen shows the whole picture, in all the room there is.
                        let shape = if is_cropping { bounds.size } else { video_size };
                        let place = fit(bounds, shape);
                        let scale = window.scale_factor();
                        let pixels = |length: Pixels| (f32::from(length) * scale).round() as u32;
                        let target = (pixels(place.size.width), pixels(place.size.height));

                        // A notify during painting is lost, and the frames would stay behind.
                        window.defer(cx, move |window, cx| {
                            let _ = measured.update(cx, |preview, cx| {
                                preview.origin = bounds.origin;
                                preview.area_size = bounds.size;
                                if preview.place != place {
                                    preview.place = place;
                                    cx.notify();
                                }
                            });
                            playback.update(cx, |playback, cx| {
                                playback.set_size(target, window, cx);
                            });
                        });
                        place
                    },
                    move |bounds, place, window, _| {
                        let corners = Corners::all(CORNER_RADIUS);
                        // Under the video, so only what is outside the frame is seen.
                        if let Some(picture) = whole
                            && let Some((frame, _, true)) = item_frame
                        {
                            let all = Bounds::from_corners(frame[0], frame[2]);
                            let mask = Some(gpui::ContentMask { bounds });
                            window.with_content_mask(mask, |window| {
                                let square = Corners::default();
                                if let Err(error) =
                                    window.paint_image(all, all, square, picture, 0, false)
                                {
                                    tracing::warn!(%error, "cannot draw the source picture");
                                    return;
                                }
                                let dim = theme::black().opacity(SOURCE_DIM);
                                window.paint_quad(gpui::fill(all, dim));
                            });
                        }
                        window.paint_quad(
                            gpui::fill(place, theme::surface()).corner_radii(CORNER_RADIUS),
                        );
                        if let Some(picture) = picture
                            && let Err(error) =
                                window.paint_image(place, place, corners, picture, 0, false)
                        {
                            tracing::warn!(%error, "cannot draw the picture");
                        }
                        if let Some(paint_before) = paint_before {
                            paint_before(place, window);
                        }
                        // Cut at the frame, as the export cuts it.
                        let cut =
                            |held: &HeldPicture| Some(gpui::ContentMask { bounds: held.frame });
                        if let Some(held) = &held_picture
                            && let Some(thumbnail) = held.thumbnail.clone()
                        {
                            window.with_content_mask(cut(held), |window| {
                                let at = held.bounds;
                                let square = Corners::default();
                                if let Err(error) =
                                    window.paint_image(at, at, square, thumbnail, 0, false)
                                {
                                    tracing::warn!(%error, "cannot draw the held picture");
                                }
                            });
                        }
                        if let Some(rules) = interface {
                            platform_view::paint_interface(place, rules, window);
                        }
                        if let Some((frame, guides, is_clip)) = item_frame {
                            // Past the picture the frame would cover the player; the corners stay whole.
                            // A clip reaches past the video, so its frame is cut at the preview.
                            let mask = Some(gpui::ContentMask {
                                bounds: if is_clip {
                                    bounds
                                } else {
                                    place.dilate(HANDLE_SIZE / 2.0)
                                },
                            });
                            window.with_content_mask(mask, |window| {
                                paint_item_frame(place, frame, guides, window);
                            });
                        }
                        if let Some(frame) = caption_frame {
                            let border = gpui::BorderStyle::Solid;
                            window.paint_quad(gpui::outline(frame, theme::white(), border));
                        }
                        if let Some(held) = &held_picture {
                            window.with_content_mask(cut(held), |window| {
                                let border = gpui::BorderStyle::Solid;
                                window.paint_quad(gpui::outline(
                                    held.bounds,
                                    theme::accent(),
                                    border,
                                ));
                            });
                        }
                        if let Some((scale, x, y, _)) = zoom_end {
                            let frame = zoom_frame(place, scale, x, y);
                            window.with_content_mask(
                                Some(gpui::ContentMask { bounds }),
                                |window| {
                                    window.paint_quad(gpui::outline(
                                        frame,
                                        theme::white(),
                                        gpui::BorderStyle::Dashed,
                                    ));
                                },
                            );
                        }
                        if let Some(marks) = marks {
                            marks.paint(window);
                        }
                        if is_dragging {
                            follow_mouse(&preview, window);
                        }
                    },
                )
                .size_full(),
            )
            .children(sticker_place)
            .children(zoom_label)
            .children(compare_parts)
            .children(unready)
            .children(crop_frame)
            .children(self.refusal_over_video(cx))
            .children(hidden_input)
            .children(hint.filter(|_| self.held_picture.is_none()).map(|hint| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme::muted())
                    .child(div().max_w(hint_width).text_center().child(hint))
            }))
            .children(missing.map(|missing| {
                div()
                    .absolute()
                    .bottom(px(4.0))
                    .left_0()
                    .w_full()
                    .px(SIDE_MARGIN)
                    .flex()
                    .justify_center()
                    .gap(px(8.0))
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .child(icon("warning", px(16.0), theme::text()))
                    .child(div().min_w_0().truncate().child(missing))
            }))
            .context_menu(move |menu, _, cx| menus::on_preview(menu, &session, cx))
            .children(source_picture.map(|picture| {
                let session = self.session.clone();
                let sample = picture.clone();
                let dimensions = picture.size(0);
                let dimensions = size(
                    px(dimensions.width.0 as f32),
                    px(dimensions.height.0 as f32),
                );
                let fitted = Rc::new(Cell::new(Bounds::default()));
                let pick_area = fitted.clone();
                let pick_session = session.clone();
                let key_sample = picture.clone();
                let key_session = session.clone();
                let aim_focus = self.aim.as_ref().map(|aim| aim.focus.clone());
                let aim_at = self.aim.as_ref().map(|aim| aim.at);
                div()
                    .id("source-preview")
                    .aria_label(if screen_pick.is_some() {
                        tr(
                            "Pick a color: arrows move, Enter picks",
                            "Выбор цвета: стрелки двигают, Enter берёт",
                        )
                    } else {
                        tr("Source picture", "Кадр источника")
                    })
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    .bg(theme::black())
                    .when_some(screen_pick, |view, target| {
                        view.cursor(CursorStyle::Crosshair).on_mouse_down(
                            MouseButton::Left,
                            move |event, window, cx| {
                                let area = pick_area.get();
                                if !area.contains(&event.position) {
                                    return;
                                }
                                let inside = event.position - area.origin;
                                let at =
                                    point(inside.x / area.size.width, inside.y / area.size.height);
                                pick_color(&pick_session, target, &sample, at, window, cx);
                                cx.stop_propagation();
                            },
                        )
                    })
                    .when_some(aim_focus.zip(screen_pick), |view, (focus, target)| {
                        let sample = key_sample.clone();
                        let session = key_session.clone();
                        view.key_context(COLOR_PICK_CONTEXT)
                            .track_focus(&focus)
                            .on_action(cx.listener(|view, _: &TogglePlayback, window, cx| {
                                toggle_playback(&view.session, window, cx);
                            }))
                            .on_key_down(cx.listener(
                                move |view, event: &KeyDownEvent, window, cx| {
                                    let Some(aim) = &mut view.aim else {
                                        return;
                                    };
                                    // Enter on the Cancel button must only cancel.
                                    if !focus.is_focused(window) {
                                        return;
                                    }
                                    let step = if event.keystroke.modifiers.shift {
                                        COARSE_AIM
                                    } else {
                                        FINE_AIM
                                    };
                                    let (right, down) = match event.keystroke.key.as_str() {
                                        "left" => (-step, 0.0),
                                        "right" => (step, 0.0),
                                        "up" => (0.0, -step),
                                        "down" => (0.0, step),
                                        "enter" | "space" => {
                                            let at = aim.at;
                                            pick_color(&session, target, &sample, at, window, cx);
                                            cx.stop_propagation();
                                            return;
                                        }
                                        _ => return,
                                    };
                                    aim.at = point(
                                        (aim.at.x + right).clamp(0.0, 1.0),
                                        (aim.at.y + down).clamp(0.0, 1.0),
                                    );
                                    cx.stop_propagation();
                                    cx.notify();
                                },
                            ))
                    })
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                let place = fit(bounds, dimensions);
                                fitted.set(place);
                                place
                            },
                            move |_, place, window, _| {
                                let _ = window.paint_image(
                                    place,
                                    place,
                                    Corners::all(CORNER_RADIUS),
                                    picture,
                                    0,
                                    false,
                                );
                                if let Some(at) = aim_at {
                                    paint_aim(place, at, window);
                                }
                            },
                        )
                        .size_full(),
                    )
                    .child(
                        raised_button(
                            "close-source",
                            if screen_pick.is_some() {
                                tr("Cancel", "Отмена")
                            } else {
                                tr("To timeline", "К таймлайну")
                            },
                        )
                        .aria_label(if screen_pick.is_some() {
                            tr("Cancel color picker", "Отменить выбор цвета")
                        } else {
                            tr("Back to timeline", "Вернуться к таймлайну")
                        })
                        .absolute()
                        .top(TOP_MARGIN)
                        .right(SIDE_MARGIN)
                        .on_click(move |_, _, cx| {
                            session.update(cx, |session, cx| session.close_source_preview(cx));
                        }),
                    )
            }))
    }
}

fn pick_color(
    session: &Entity<Session>,
    target: Target,
    sample: &RenderImage,
    at: Point<f32>,
    window: &mut Window,
    cx: &mut App,
) {
    let size = sample.size(0);
    let (width, height) = (size.width.0 as usize, size.height.0 as usize);
    let x = ((at.x * width as f32) as usize).min(width.saturating_sub(1));
    let y = ((at.y * height as f32) as usize).min(height.saturating_sub(1));
    let offset = (y * width + x) * 4;
    let Some(pixel) = sample
        .as_bytes(0)
        .and_then(|bytes| bytes.get(offset..offset + 3))
    else {
        return;
    };
    let color = u32::from_be_bytes([0, pixel[2], pixel[1], pixel[0]]);
    session.update(cx, |session, cx| {
        let video = session.video();
        let screen = match target {
            Target::ClipId(clip_id) => video
                .placed_clip(clip_id)
                .and_then(|placed| placed.clip.green_screen),
            Target::OverlayId(overlay_id) => video
                .overlays
                .iter()
                .find(|overlay| overlay.overlay_id == overlay_id)
                .and_then(|overlay| overlay.green_screen),
        };
        let Some(screen) = screen else {
            return;
        };
        let operation = Operation::SetGreenScreen {
            video_id: session.video_id(),
            target,
            green_screen: Some(GreenScreen {
                color: Some(color),
                ..screen
            }),
        };
        session.apply(operation, window, cx);
    });
}

/// A black ring around a white one, seen on any picture.
fn paint_aim(place: Bounds<Pixels>, at: Point<f32>, window: &mut Window) {
    let center = place.origin + point(place.size.width * at.x, place.size.height * at.y);
    for (radius, color) in [
        (AIM_RADIUS, theme::black()),
        (AIM_RADIUS - px(1.0), theme::white()),
    ] {
        let bounds = Bounds::centered_at(center, size(radius * 2.0, radius * 2.0));
        let ring = gpui::outline(bounds, color, gpui::BorderStyle::Solid);
        window.paint_quad(ring.corner_radii(radius));
    }
}

fn copying_text(name: SharedString, percent: u64) -> Div {
    div()
        .w(px(HINT_WIDTH))
        .max_w_full()
        .flex()
        .flex_col()
        .items_center()
        .child(tr("Copying the video", "Копируется видео"))
        .child(div().max_w_full().truncate().child(name))
        .child(format!("{percent} %"))
}

pub(super) fn source_failure_text(name: &str) -> String {
    tr(
        "Could not open “{file}”. Restore a working copy in the project folder or delete the clip",
        "Не удалось открыть «{file}». Верните исправную копию в папку проекта или удалите клип",
    )
    .replace("{file}", name)
}

fn failure_text(broken_file: Option<String>) -> SharedString {
    match broken_file {
        None => tr(
            "Cannot draw the picture. Reopen the project to try again.",
            "Не удалось показать кадр. Откройте проект заново.",
        )
        .into(),
        Some(name) => source_failure_text(&name).into(),
    }
}

fn missing_text(name: &str) -> SharedString {
    match Language::current() {
        Language::English => {
            format!("Restore “{name}” to the project folder or remove the overlay").into()
        }
        Language::Russian => {
            format!("Верните «{name}» в папку проекта или удалите наложение").into()
        }
    }
}

fn fit(area: Bounds<Pixels>, video: Size<Pixels>) -> Bounds<Pixels> {
    let room = size(
        area.size.width - SIDE_MARGIN * 2.0,
        area.size.height - TOP_MARGIN - BOTTOM_MARGIN,
    );
    let scale = (room.width / video.width).min(room.height / video.height);
    let fitted = size(video.width * scale, video.height * scale);
    let origin = point(
        area.left() + (area.size.width - fitted.width) / 2.0,
        area.top() + TOP_MARGIN + (room.height - fitted.height) / 2.0,
    );

    Bounds::new(origin, fitted)
}
