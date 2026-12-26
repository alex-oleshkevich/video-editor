use std::sync::Arc;

use editor_core::{Item, TrackKind};
use gpui::{
    AnyElement, ClickEvent, Context, IntoElement, ObjectFit, ParentElement, RenderImage,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, div, img, prelude::*, px,
};

use super::rows::Rows;
use super::{HANDLE_WIDTH, Scale, TimelineView};
use crate::language::tr;
use crate::parts::{icon, plain_button};
use crate::session::Session;
use crate::theme;

const PICTURE_WIDTH: f32 = 28.0;
const GRIP_HEIGHT: f32 = 20.0;
const NARROWEST_TEXT: f32 = 48.0;

/// One thing on a row other than the video's own.
pub struct Block {
    /// Its place among all the items. The element id hangs on it, and the keyboard focus on that.
    key: usize,
    pub item: Item,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub name: SharedString,
    picture: Option<Arc<RenderImage>>,
    is_selected: bool,
    /// Its track is out of the picture or the sound.
    pub is_off: bool,
}

/// The blocks that can be seen: rows out of sight and items out of the window are left out.
pub fn blocks(
    session: &Session,
    scale: &Scale,
    rows: &Rows,
    (scroll, width, height): (f32, f32, f32),
) -> Vec<Block> {
    let video = session.video();
    let project = session.project();
    let picked = session.picked();
    let mut blocks = Vec::new();
    let mut seen = 0;

    let mut add = |item: Item, kind: TrackKind, track: u32, name: &str, picture| {
        let key = seen;
        seen += 1;
        let (Some(row), Some((start, end))) = (rows.get(kind, track), video.span(item)) else {
            return;
        };
        let top = row.top - scroll;
        let left = scale.x(start);
        let block_width = scale.x(end) - left;
        if top + row.height < 0.0 || top > height || left > width || left + block_width < 0.0 {
            return;
        }
        let switches = video.tracks.get(kind, track);
        blocks.push(Block {
            key,
            item,
            left,
            top,
            width: block_width,
            height: row.height,
            name: name.replace('\n', " ").into(),
            picture,
            is_selected: picked.contains(&item),
            is_off: switches.is_silent(),
        });
    };

    for title in &video.titles {
        let item = Item::Title(title.title_id);
        add(item, TrackKind::Text, title.track, &title.text, None);
    }
    for caption in &video.captions {
        let item = Item::Caption(caption.caption_id);
        add(item, TrackKind::Captions, 0, &caption.text, None);
    }
    for overlay in &video.overlays {
        let item = Item::Overlay(overlay.overlay_id);
        let name = project
            .media(overlay.media_id)
            .map(|media| media.name.as_str());
        let picture = session
            .filmstrip(overlay.media_id)
            .and_then(|strip| strip.at(overlay.source_start))
            .cloned();
        add(
            item,
            TrackKind::Overlays,
            0,
            name.unwrap_or_default(),
            picture,
        );
    }
    for music in &video.music {
        let item = Item::Music(music.music_id);
        let name = project
            .media(music.media_id)
            .map(|media| media.name.as_str());
        add(
            item,
            TrackKind::Music,
            music.track,
            name.unwrap_or_default(),
            None,
        );
    }

    // The selected ones are drawn last, so that their edges are never covered.
    blocks.sort_by_key(|block| block.is_selected);
    blocks
}

pub fn element(block: Block, cx: &mut Context<TimelineView>) -> AnyElement {
    let item = block.item;
    let kind_name = match item {
        Item::Clip(_) => tr("Video", "Видео"),
        Item::Overlay(_) => tr("On top of the video", "Поверх видео"),
        Item::Title(_) => tr("Text", "Текст"),
        Item::Caption(_) => tr("Caption", "Субтитр"),
        Item::Music(_) => tr("Sound", "Звук"),
    };
    let label = format!("{kind_name}: {}", block.name);
    let color = if block.is_off || matches!(item, Item::Caption(_)) {
        theme::muted()
    } else {
        theme::text()
    };
    let grip_height = GRIP_HEIGHT.min(block.height - 12.0);
    let grip = |left: bool| {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(HANDLE_WIDTH))
            .when(left, |grip| grip.left_0())
            .when(!left, |grip| grip.right_0())
            .bg(theme::accent())
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(2.0))
                    .h(px(grip_height))
                    .rounded(px(1.0))
                    .bg(theme::white()),
            )
    };
    // The waveform of music is painted under its block, so only its name has a ground.
    let is_music = matches!(item, Item::Music(_));
    let has_edges = block.is_selected;

    plain_button(("block", block.key), label)
        .aria_selected(block.is_selected)
        .absolute()
        .left(px(block.left + 1.0))
        .top(px(block.top))
        .w(px((block.width - 2.0).max(1.0)))
        .h(px(block.height))
        .overflow_hidden()
        .rounded(px(if block.is_selected { 4.0 } else { 6.0 }))
        .when(!is_music, |element| element.bg(theme::raised()))
        .when(block.is_selected, |element| {
            element.border(px(2.0)).border_color(theme::accent())
        })
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(color)
        // The mouse selects on press; this is for the keyboard.
        .on_click(cx.listener(move |timeline, event: &ClickEvent, _, cx| {
            if event.is_keyboard() {
                timeline
                    .session
                    .update(cx, |session, cx| session.select_item(item, cx));
            }
        }))
        .when(block.width > NARROWEST_TEXT, |element| {
            element.child(
                div()
                    .h_full()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(if has_edges { HANDLE_WIDTH + 4.0 } else { 8.0 }))
                    .when(is_music, |chip| chip.bg(theme::raised()))
                    .children(block.picture.map(|picture| {
                        img(picture)
                            .flex_none()
                            .w(px(PICTURE_WIDTH))
                            .h(px(20.0))
                            .object_fit(ObjectFit::Cover)
                    }))
                    .when(matches!(item, Item::Title(_)), |chip| {
                        chip.child(icon("text", px(12.0), theme::muted()))
                    })
                    .child(div().min_w_0().truncate().child(block.name)),
            )
        })
        .when(has_edges, |element| {
            element.child(grip(true)).child(grip(false))
        })
        .into_any_element()
}
