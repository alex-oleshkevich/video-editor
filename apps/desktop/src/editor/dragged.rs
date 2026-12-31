use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use editor_core::{
    CaptionStyle, Dropped, EffectKind, FrameRate, Media, MediaKind, Refused, StickerKind,
    TitleStyle, TransitionKind,
};
use gpui::{
    App, Context, CursorStyle, Div, IntoElement, ParentElement, Pixels, Point, Render, RenderImage,
    SharedString, Styled, Window, div, px,
};

use crate::parts::icon;
use crate::session::{Session, source_frames};
use crate::theme;

pub const TAG_HEIGHT: f32 = 20.0;
/// The width kept for a refusal, so that it stays inside the view.
pub const REASON_ROOM: f32 = 440.0;
/// How far from the pointer the name of what is held starts, past the cursor.
const GHOST_GAP: f32 = 14.0;

/// The small tag beside something held, placed and coloured by the caller.
pub fn tag() -> Div {
    div()
        .absolute()
        .h(px(TAG_HEIGHT))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .whitespace_nowrap()
        .text_size(px(11.0))
}

pub fn refusal_tag(refused: Refused, reason: String) -> Div {
    let icon_name = match refused {
        Refused::Locked(..) => "lock",
        _ => "warning",
    };

    tag()
        .bg(theme::raised())
        .border_1()
        .border_color(theme::muted())
        .text_color(theme::text())
        .child(icon(icon_name, px(12.0), theme::text()))
        // Text takes its whole line as its smallest width, so only this lets a reason wrap.
        .child(div().min_w_0().child(reason))
}

/// A tile or a style dragged onto the video or the timeline.
#[derive(Clone)]
pub enum Dragged {
    /// A source of the project, or the part of it that a search found.
    Media {
        media: Media,
        range: Option<Range<i64>>,
        thumbnail: Option<Arc<RenderImage>>,
    },
    File(LibraryFile),
    Title(TitleStyle),
    CaptionStyle(CaptionStyle),
    Sticker(StickerKind),
    Effect(EffectKind),
    Transition(TransitionKind),
}

/// A file of the library.
#[derive(Clone)]
pub struct LibraryFile {
    pub path: PathBuf,
    pub name: String,
    pub is_generated: bool,
    pub is_meme: bool,
    pub kind: MediaKind,
    pub micros: i64,
    /// Upright width and height.
    pub size: (u32, u32),
    pub thumbnail: Option<Arc<RenderImage>>,
}

/// A dragged picture or sound, as the video and the timeline take it.
pub struct Tile<'a> {
    /// Without its green screen, which may be read while it is held.
    pub dropped: Dropped,
    pub source_start: i64,
    pub name: &'a str,
    pub file: &'a Path,
    pub kind: MediaKind,
    pub size: (u32, u32),
    pub thumbnail: Option<&'a Arc<RenderImage>>,
}

impl Dragged {
    /// A sound or a transition has no place in the frame.
    pub fn is_timeline_only(&self) -> bool {
        match self {
            Self::Transition(_) => true,
            Self::Media { media, .. } => media.kind == MediaKind::Audio,
            Self::File(file) => file.kind == MediaKind::Audio,
            Self::Title(_) | Self::CaptionStyle(_) | Self::Sticker(_) | Self::Effect(_) => false,
        }
    }

    /// `None` for what is not a file.
    pub fn tile(&self, rate: FrameRate) -> Option<Tile<'_>> {
        match self {
            Self::Media {
                media,
                range,
                thumbnail,
            } => {
                let (source_start, dropped) = Session::dropped(media, rate, range.as_ref());

                Some(Tile {
                    dropped,
                    source_start,
                    name: &media.name,
                    file: &media.file,
                    kind: media.kind,
                    size: (media.width, media.height),
                    thumbnail: thumbnail.as_ref(),
                })
            }
            Self::File(file) => {
                let length = source_frames(file.kind, file.micros, rate);

                Some(Tile {
                    dropped: Dropped::file(file.kind, &file.path, length),
                    source_start: 0,
                    name: &file.name,
                    file: &file.path,
                    kind: file.kind,
                    size: file.size,
                    thumbnail: file.thumbnail.as_ref(),
                })
            }
            Self::Title(_)
            | Self::CaptionStyle(_)
            | Self::Sticker(_)
            | Self::Effect(_)
            | Self::Transition(_) => None,
        }
    }
}

/// Shows on the pointer whether what is held can be let go here. `was_refused` is what the caller
/// showed last, so that the window is drawn again only on a change.
pub fn show_refused(is_refused: bool, was_refused: bool, window: &mut Window, cx: &mut App) {
    if is_refused != was_refused {
        let cursor = if is_refused {
            CursorStyle::OperationNotAllowed
        } else {
            CursorStyle::PointingHand
        };
        cx.set_active_drag_cursor_style(cursor, window);
    }
}

/// The name that follows the pointer while something is dragged, and where the tile was grabbed.
pub struct DragGhost(pub SharedString, pub Point<Pixels>);

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let name = div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::accent())
            .whitespace_nowrap()
            .text_size(px(11.0))
            .text_color(theme::text())
            .child(self.0.clone());

        // GPUI draws this where the tile was, so the name is moved to under the pointer: what
        // the video and the timeline say stands above it.
        div()
            .pl(self.1.x + px(GHOST_GAP))
            .pt(self.1.y + px(GHOST_GAP))
            .child(name)
    }
}
