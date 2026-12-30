use std::sync::Arc;

use editor_core::{ColorAdjustment, EffectLayer, Item};
use gpui::{
    AnyElement, ClickEvent, Context, Entity, IntoElement, ObjectFit, ParentElement, Render,
    RenderImage, SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, div, img,
    prelude::*, px,
};

use super::super::color_panel::filter_name;
use super::super::effects_panel::effect_name;
use super::super::text_panel::sticker_name;
use super::super::{TogglePlayback, toggle_playback};
use super::rows::Rows;
use super::{HANDLE_WIDTH, HEADS_WIDTH, Scale};
use crate::language::{Language, tr};
use crate::parts::{icon, plain_button};
use crate::session::Session;
use crate::theme;

const PICTURE_WIDTH: f32 = 28.0;
const GRIP_HEIGHT: f32 = 20.0;
const NARROWEST_TEXT: f32 = 48.0;
const CHIP_GAP: f32 = 6.0;
const TITLE_ICON_WIDTH: f32 = 12.0;

/// One thing on a row other than the video's own.
#[derive(Clone)]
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
    is_past_end: bool,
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

    let mut add = |item: Item, start, duration, name: &str, picture, is_past_end| {
        let key = seen;
        seen += 1;
        let Some(row) = rows.of_item(video, item) else {
            return;
        };
        let top = row.top - scroll;
        let left = scale.x(start);
        let block_width = scale.x(start + duration) - left;
        if top + row.height < 0.0
            || top > height
            || left > width
            || left + block_width < HEADS_WIDTH
        {
            return;
        }
        let switches = video.tracks.get(row.kind, row.track);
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
            is_past_end,
        });
    };

    for placed in video.placed_clips() {
        let name = project
            .media(placed.clip.media_id)
            .map(|media| media.name.as_str());
        add(
            Item::Clip(placed.clip.clip_id),
            placed.start,
            placed.clip.duration,
            name.unwrap_or_default(),
            None,
            false,
        );
    }
    for title in &video.titles {
        let item = Item::Title(title.title_id);
        add(item, title.start, title.duration, &title.text, None, false);
    }
    for caption in &video.captions {
        let item = Item::Caption(caption.caption_id);
        add(
            item,
            caption.start,
            caption.duration,
            &caption.text,
            None,
            false,
        );
    }
    for overlay in &video.overlays {
        let item = Item::Overlay(overlay.overlay_id);
        let name = match overlay.sticker {
            Some(sticker) => Some(sticker_name(sticker.kind)),
            None => project
                .media(overlay.media_id)
                .map(|media| media.name.as_str()),
        };
        let picture = session
            .filmstrip(overlay.media_id)
            .and_then(|strip| strip.at(overlay.source_start))
            .cloned();
        add(
            item,
            overlay.start,
            overlay.duration,
            name.unwrap_or_default(),
            picture,
            false,
        );
    }
    for layer in &video.effects {
        add(
            Item::Effect(layer.effect_id),
            layer.start,
            layer.duration,
            &layer_name(layer),
            None,
            false,
        );
    }
    for music in &video.music {
        let item = Item::Music(music.music_id);
        let is_past_end = video.is_past_end(music);
        let name = if is_past_end {
            Some(tr("Music past the end", "Музыка за концом"))
        } else {
            project
                .media(music.media_id)
                .map(|media| media.name.as_str())
        };
        add(
            item,
            music.start,
            music.duration,
            name.unwrap_or_default(),
            None,
            is_past_end,
        );
    }

    // The selected ones are drawn last, so that their edges are never covered. A clip has no
    // edges here and keeps its place in the order of the keyboard.
    blocks.sort_by_key(|block| block.is_selected && !matches!(block.item, Item::Clip(_)));
    blocks
}

fn layer_name(layer: &EffectLayer) -> String {
    let effect = layer.kind.map(effect_name);
    let filter = layer.filter.map(|filter| filter_name(filter.kind));
    let has_color = layer.color != ColorAdjustment::default();
    let name = match (effect, filter) {
        (Some(effect), Some(filter)) => match Language::current() {
            Language::English => format!("{effect}, {filter} filter"),
            Language::Russian => format!("{effect}, фильтр «{filter}»"),
        },
        (None, Some(filter)) => match Language::current() {
            Language::English => format!("{filter} filter"),
            Language::Russian => format!("Фильтр «{filter}»"),
        },
        (Some(effect), None) => effect.to_owned(),
        (None, None) if has_color => return tr("Color", "Цвет").to_owned(),
        (None, None) => tr("Empty block", "Пустой блок").to_owned(),
    };

    if has_color {
        format!("{name}, {}", tr("color", "цвет"))
    } else {
        name
    }
}

pub(super) struct DragBlocks {
    pub session: Entity<Session>,
    pub blocks: Vec<Block>,
}

impl Render for DragBlocks {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(
            self.blocks
                .iter()
                .cloned()
                .map(|block| element(block, &self.session)),
        )
    }
}

pub fn element(block: Block, session: &Entity<Session>) -> AnyElement {
    let item = block.item;
    if let Item::Clip(_) = item {
        return clip_target(block, session);
    }
    let kind_name = match item {
        Item::Clip(_) => tr("Video", "Видео"),
        Item::Overlay(_) => tr("On top of the video", "Поверх видео"),
        Item::Title(_) => tr("Text", "Текст"),
        Item::Caption(_) => tr("Caption", "Субтитр"),
        Item::Music(_) => tr("Sound", "Звук"),
        Item::Effect(_) => tr("Effect layer", "Слой эффекта"),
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
    let is_title = matches!(item, Item::Title(_));
    let has_edges = block.is_selected;
    let has_icon_room = block.width > NARROWEST_TEXT;
    let mark = if block.is_past_end {
        Some(("warning", theme::text()))
    } else {
        is_title.then(|| ("text", theme::muted()))
    };
    let has_name_room = block.width
        > NARROWEST_TEXT
            + if mark.is_some() {
                TITLE_ICON_WIDTH + CHIP_GAP
            } else {
                0.0
            };
    let chip_padding = if has_edges { HANDLE_WIDTH + 4.0 } else { 8.0 };
    let session = session.clone();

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
        .on_action({
            let session = session.clone();
            move |_: &TogglePlayback, window, cx| toggle_playback(&session, window, cx)
        })
        // The mouse selects on press; this is for the keyboard.
        .on_click(move |event: &ClickEvent, _, cx| {
            if event.is_keyboard() {
                session.update(cx, |session, cx| session.select_item(item, cx));
            }
        })
        .when_some(
            mark.filter(|_| has_icon_room && !has_name_room),
            |element, (name, color)| {
                element
                    .pl(px(chip_padding))
                    .child(icon(name, px(TITLE_ICON_WIDTH), color))
            },
        )
        .when(has_name_room, |element| {
            element.child(
                div()
                    .h_full()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(CHIP_GAP))
                    .px(px(chip_padding))
                    .when(is_music, |chip| chip.bg(theme::raised()))
                    .children(block.picture.map(|picture| {
                        img(picture)
                            .flex_none()
                            .w(px(PICTURE_WIDTH))
                            .h(px(20.0))
                            .object_fit(ObjectFit::Cover)
                    }))
                    .when_some(mark, |chip, (name, color)| {
                        chip.child(icon(name, px(TITLE_ICON_WIDTH), color))
                    })
                    .child(div().min_w_0().truncate().child(block.name)),
            )
        })
        .when(has_edges, |element| {
            element.child(grip(true)).child(grip(false))
        })
        .into_any_element()
}

/// A clip of the main track is painted with the rows; this is what the keyboard stops on.
fn clip_target(block: Block, session: &Entity<Session>) -> AnyElement {
    let item = block.item;
    let label = format!("{}: {}", tr("Video", "Видео"), block.name);
    let selected = session.clone();
    let played = session.clone();

    plain_button(("block", block.key), label)
        .aria_selected(block.is_selected)
        .absolute()
        .left(px(block.left + 1.0))
        .top(px(block.top))
        .w(px((block.width - 2.0).max(1.0)))
        .h(px(block.height))
        .rounded(px(6.0))
        .on_action(move |_: &TogglePlayback, window, cx| toggle_playback(&played, window, cx))
        .on_click(move |event: &ClickEvent, _, cx| {
            if event.is_keyboard() {
                selected.update(cx, |session, cx| session.select_item(item, cx));
            }
        })
        .into_any_element()
}
