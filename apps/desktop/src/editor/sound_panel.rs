use editor_core::{Media, MediaId, MediaKind, Operation};
use gpui::{
    AnyElement, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, canvas, div,
    prelude::*, px,
};

use super::EditorView;
use super::create_tab::{CreateTab, Section};
use super::panel::panel_header;
use crate::language::tr;
use crate::parts::{Segmented, button, clock_text, icon, quiet_button, wide_button};
use crate::session::{Session, loudest};
use crate::theme;

const WAVE_WIDTH: f32 = 160.0;
const WAVE_HEIGHT: f32 = 16.0;
const BAR_STEP: f32 = 4.0;

pub(super) fn wave(session: &Session, media_id: MediaId, length: i64) -> impl IntoElement + use<> {
    let count = (WAVE_WIDTH / BAR_STEP) as i64;
    let levels: Vec<f32> = session.peaks(media_id).map_or_else(Vec::new, |peaks| {
        (0..count)
            .map(|index| loudest(peaks, length * index / count, length * (index + 1) / count))
            .collect()
    });
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            for (index, level) in levels.iter().enumerate() {
                let height = px((level * WAVE_HEIGHT).max(2.0));
                let bar = gpui::Bounds::new(
                    gpui::point(
                        bounds.left() + px(index as f32 * BAR_STEP),
                        bounds.center().y - height / 2.0,
                    ),
                    gpui::size(px(2.0), height),
                );
                window.paint_quad(gpui::fill(bar, theme::muted()).corner_radii(px(1.0)));
            }
        },
    )
    .mt(px(4.0))
    .w(px(WAVE_WIDTH))
    .h(px(WAVE_HEIGHT))
}

pub struct SoundPanel {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    create: Option<Entity<CreateTab>>,
    is_creating: bool,
    _session_changed: Subscription,
}

impl SoundPanel {
    pub fn new(
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _session_changed: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            editor,
            create: None,
            is_creating: false,
        }
    }

    fn show_tab(&mut self, is_creating: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.is_creating = is_creating;
        if is_creating {
            let create = self.create.get_or_insert_with(|| {
                let (session, editor) = (self.session.clone(), self.editor.clone());
                let create =
                    cx.new(|cx| CreateTab::new(Section::Sound, session, editor, window, cx));
                // The panel is drawn from its cache, so a change in the tab has to reach it.
                cx.observe(&create, |_, _, cx| cx.notify()).detach();
                create
            });
            create.update(cx, |create, cx| create.shown(cx));
        }
        cx.notify();
    }

    fn track(
        &self,
        index: usize,
        media: &Media,
        is_current: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let length = media.time_base.ticks_to_micros(media.duration);
        let wave = is_current.then(|| wave(self.session.read(cx), media.media_id, length));
        let added = media.clone();
        let color = if is_current {
            theme::text()
        } else {
            theme::muted()
        };

        button(
            ("track", index),
            format!("{}: {}", tr("Music", "Музыка"), media.name),
        )
        .aria_selected(is_current)
        .mx(px(-12.0))
        .h(px(if is_current { 56.0 } else { 40.0 }))
        .pl(px(8.0))
        .pr(px(12.0))
        .gap(px(12.0))
        .when(is_current, |row| row.bg(theme::raised()))
        .on_click(cx.listener(move |panel, _, window, cx| {
            panel.session.update(cx, |session, cx| {
                if !is_current {
                    session.add_to_timeline(&added, 0, window, cx);
                    return;
                }
                let media_id = added.media_id;
                let video = session.video();
                if let Some(music) = video.music.iter().find(|music| music.media_id == media_id) {
                    let music_id = music.music_id;
                    session.select_music(music_id, cx);
                }
            });
        }))
        .child(icon(
            if is_current { "check" } else { "sound" },
            px(16.0),
            color,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(media.name.clone()))
                .children(wave),
        )
        .child(
            div()
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(theme::muted())
                .child(clock_text(length / 1_000_000)),
        )
        .into_any_element()
    }
}

impl Render for SoundPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let project = session.project().clone();
        let music = session.video().music.clone();
        let removed = session
            .selected_music()
            .or_else(|| music.first())
            .map(|music| music.music_id);
        let has_clips = !session.video().clips.is_empty();
        let video_id = session.video_id();

        let tracks: Vec<AnyElement> = project
            .media
            .iter()
            .filter(|media| media.kind == MediaKind::Audio)
            .enumerate()
            .map(|(index, media)| {
                let is_current = music.iter().any(|music| music.media_id == media.media_id);
                self.track(index, media, is_current, cx)
            })
            .collect();
        let hint = tracks.is_empty().then_some(tr(
            "Add your music, it will play under the whole video",
            "Добавьте свою музыку, она ляжет под всё видео",
        ));

        let add = wide_button("add-music", tr("Add music", "Добавить музыку"))
            .when(!has_clips, |button| button.opacity(0.4))
            .on_click(cx.listener(move |panel, _, window, cx| {
                if has_clips {
                    let _ = panel
                        .editor
                        .update(cx, |editor, cx| editor.choose_files(window, cx));
                }
            }))
            .child(icon("plus", px(16.0), theme::text()))
            .child(tr("Add music", "Добавить музыку"));
        let remove = removed.map(|music_id| {
            quiet_button("remove-music", tr("Remove music", "Убрать музыку"))
                .mt(px(12.0))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.session.update(cx, |session, cx| {
                        session.apply(Operation::DeleteMusic { video_id, music_id }, window, cx);
                    });
                }))
        });

        let music_tab = div()
            .flex()
            .flex_col()
            .child(add)
            .child(div().h(px(12.0)))
            .children(tracks)
            .children(hint.map(|hint| div().text_color(theme::muted()).child(hint)))
            .children(remove.map(|remove| div().flex().child(remove)));
        let panel = cx.weak_entity();
        let tabs = Segmented::new(
            "sound-tabs",
            [tr("Music", "Музыка"), tr("Create", "Создать")],
            usize::from(self.is_creating),
            move |index, window, cx| {
                let _ = panel.update(cx, |panel, cx| panel.show_tab(index == 1, window, cx));
            },
        );
        let content = match &self.create {
            Some(create) if self.is_creating => create.clone().into_any_element(),
            _ => div()
                .id("sound-music")
                .size_full()
                .overflow_y_scroll()
                .child(div().px(px(20.0)).pb(px(20.0)).child(music_tab))
                .into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Sound", "Звук"), &self.session))
            .child(
                div()
                    .mt(px(16.0))
                    .mb(px(12.0))
                    .px(px(20.0))
                    .flex_none()
                    .child(tabs),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
