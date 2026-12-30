//! The chip in the input that says what the next message points at.

use editor_core::{Item, MediaId};
use gpui::{
    Context, Div, InteractiveElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, div, px,
};
use gpui_component::tooltip::Tooltip;

use super::ChatView;
use crate::language::{Language, tr};
use crate::parts::{clock_text, icon, plain_button, span_text};
use crate::session::{CaptionSelection, Panel, Session};
use crate::theme;

const MICROS_PER_SECOND: i64 = 1_000_000;
const CHIP_HEIGHT: f32 = 24.0;
const REMOVE_SIZE: f32 = 18.0;

struct Pointed {
    mark: &'static str,
    name: SharedString,
    start: Option<String>,
}

fn clock(micros: i64) -> String {
    clock_text(micros / MICROS_PER_SECOND)
}

/// What "this" means in the next message, in the order the agent is told: the previewed source,
/// the file chosen in Media, then the selection.
fn pointed_at(session: &Session) -> Option<Pointed> {
    let project = session.project();
    let file_name = |media_id: MediaId| {
        project
            .media(media_id)
            .map(|media| SharedString::from(media.name.clone()))
    };
    if session.source_picture.is_some()
        && let Some((media_id, ticks)) = session.source_moment
    {
        let media = project.media(media_id)?;
        return Some(Pointed {
            mark: "media",
            name: media.name.clone().into(),
            start: Some(clock(media.time_base.ticks_to_micros(ticks))),
        });
    }
    if let Some(media_id) = session.chosen_media_id
        && matches!(session.panel(), Some(Panel::Media))
    {
        return Some(Pointed {
            mark: "media",
            name: file_name(media_id)?,
            start: None,
        });
    }
    let video = session.video();
    let at = |frame: i64| clock(video.frame_rate.frames_to_micros(frame));
    let start_of = |item: Item| video.span(item).map(|(start, _)| start);
    if let Some((start, end)) = session.range() {
        return Some(Pointed {
            mark: "range",
            name: span_text(video.frame_rate, start, end).into(),
            start: None,
        });
    }
    if session.selected_captions() == Some(CaptionSelection::Track) {
        let first = video.captions.first();
        return Some(Pointed {
            mark: "captions",
            name: tr("Captions", "Субтитры").into(),
            start: first
                .and_then(|caption| start_of(Item::Caption(caption.caption_id)))
                .map(at),
        });
    }
    let picked = session.picked();
    let (mark, name) = match picked[..] {
        [] => return None,
        [Item::Clip(clip_id)] => {
            let media_id = video.placed_clip(clip_id)?.clip.media_id;
            ("film", file_name(media_id)?)
        }
        [Item::Overlay(overlay_id)] => {
            let overlay = video
                .overlays
                .iter()
                .find(|it| it.overlay_id == overlay_id)?;
            ("film", file_name(overlay.media_id)?)
        }
        [Item::Music(music_id)] => {
            let music = video.music.iter().find(|it| it.music_id == music_id)?;
            ("sound", file_name(music.media_id)?)
        }
        [Item::Title(title_id)] => {
            let title = video.titles.iter().find(|it| it.title_id == title_id)?;
            ("text", title.text.replace('\n', " ").into())
        }
        [Item::Caption(caption_id)] => {
            let caption = video
                .captions
                .iter()
                .find(|it| it.caption_id == caption_id)?;
            ("captions", caption.text.replace('\n', " ").into())
        }
        [Item::Effect(_)] => ("effects", tr("Effect layer", "Слой эффекта").into()),
        _ => {
            let count = picked.len();
            let name = match Language::current() {
                Language::English => format!("{count} selected"),
                Language::Russian => format!("Выделено: {count}"),
            };
            ("range", name.into())
        }
    };
    let start = picked.iter().filter_map(|&item| start_of(item)).min();

    Some(Pointed {
        mark,
        name,
        start: start.map(at),
    })
}

impl ChatView {
    pub(super) fn selection_chip(&self, cx: &Context<Self>) -> Option<Div> {
        let pointed = pointed_at(self.session.read(cx))?;
        let label = tr("Remove from the request", "Убрать из просьбы");
        let remove = plain_button("remove-selection", label)
            .size(px(REMOVE_SIZE))
            .justify_center()
            .rounded(px(4.0))
            .hover(|style| style.bg(theme::raised()))
            .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
            .on_click(cx.listener(|chat, _, _, cx| {
                chat.session.update(cx, |session, cx| {
                    session.close_source_preview(cx);
                    session.select(None, cx);
                });
            }))
            .child(icon("close", px(12.0), theme::muted()));

        Some(
            div().flex().min_w_0().mt(px(8.0)).ml(px(4.0)).child(
                div()
                    .min_w_0()
                    .h(px(CHIP_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pl(px(8.0))
                    .pr(px(4.0))
                    .rounded(px(6.0))
                    .bg(theme::track())
                    .child(icon(pointed.mark, px(14.0), theme::text()))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(pointed.name))
                            .children(
                                pointed
                                    .start
                                    .map(|start| div().flex_none().child(format!(", {start}"))),
                            ),
                    )
                    .child(remove),
            ),
        )
    }
}
