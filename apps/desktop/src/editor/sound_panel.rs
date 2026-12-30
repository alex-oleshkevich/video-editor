use editor_core::{Media, MediaId, MediaKind, MusicClip, Operation, VideoId};
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
    canvas, div, prelude::*, px,
};

use super::EditorView;
use super::clip_properties::MAX_MUSIC_VOLUME;
use super::create_tab::{CreateTab, Section};
use super::dragged::{DragGhost, Dragged};
use super::panel::panel_header;
use super::property_parts::{points_set_volume, row, switch_row};
use super::voice_tab::VoiceTab;
use crate::language::tr;
use crate::parts::{
    Segmented, SlidePhase, Slider, button, clock_text, icon, raised_button, wide_button,
};
use crate::session::{AddTo, Session, loudest};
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Music,
    Voice,
    Create,
}

const TABS: [Tab; 3] = [Tab::Music, Tab::Voice, Tab::Create];

pub struct SoundPanel {
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    create: Option<Entity<CreateTab>>,
    voice: Option<Entity<VoiceTab>>,
    tab: Tab,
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
            voice: None,
            tab: Tab::Music,
        }
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Voice && self.voice.is_none() {
            let session = self.session.clone();
            let voice = cx.new(|cx| VoiceTab::new(session, cx));
            cx.observe(&voice, |_, _, cx| cx.notify()).detach();
            self.voice = Some(voice);
        }
        if tab == Tab::Create {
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
        let dragged = Dragged::Media {
            media: media.clone(),
            range: None,
            thumbnail: None,
        };
        let name = SharedString::from(media.name.clone());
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
        .on_drag(dragged, move |_, _, _, cx| {
            cx.new(|_| DragGhost(name.clone()))
        })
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
                .text_size(px(11.0))
                .line_height(px(16.0))
                .text_color(theme::muted())
                .child(clock_text(length / 1_000_000)),
        )
        .into_any_element()
    }

    /// The volume of the music and whether it gets quieter under a voice.
    fn mix(&self, video_id: VideoId, music: &MusicClip) -> Div {
        let name = tr("Volume", "Громкость");
        let (session, music_id) = (self.session.clone(), music.music_id);
        let position = music.volume_percent as f32 / MAX_MUSIC_VOLUME;
        let volume = Slider::new(
            "music-volume",
            name,
            position,
            move |position, phase, window, cx| {
                let operation = Operation::SetMusicVolume {
                    video_id,
                    music_id,
                    volume_percent: (position * MAX_MUSIC_VOLUME).round() as u32,
                };
                session.update(cx, |session, cx| match phase {
                    SlidePhase::Start => {
                        session.apply(operation, window, cx);
                    }
                    SlidePhase::Move => session.apply_drag(operation, window, cx),
                });
            },
        );
        let ducked = (!music.is_voice).then(|| {
            let session = self.session.clone();
            let operation = Operation::UpdateMusic {
                video_id,
                music: MusicClip {
                    is_ducked: !music.is_ducked,
                    ..music.clone()
                },
            };
            switch_row(
                "music-ducked",
                tr("Quieter under a voice", "Тише под голосом"),
                music.is_ducked,
                None::<Div>,
                move |_, window, cx| {
                    session.update(cx, |session, cx| {
                        session.apply(operation.clone(), window, cx);
                    });
                },
            )
        });

        let mix = div().mt(px(12.0));
        let mix = match points_set_volume(&music.keyframes) {
            Some(note) => mix.child(note),
            None => mix
                .child(row(name).child(format!("{} %", music.volume_percent)))
                .child(volume),
        };
        mix.children(ducked)
    }
}

impl Render for SoundPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let project = session.project().clone();
        let mut music = session.video().music.clone();
        music.retain(|music| !music.is_voice);
        let selected = session.selected_music().filter(|music| !music.is_voice);
        let current = selected.or_else(|| music.first()).cloned();
        let has_clips = !session.video().clips.is_empty();
        let video_id = session.video_id();

        let tracks: Vec<AnyElement> = project
            .listed_media()
            .filter(|media| media.kind == MediaKind::Audio)
            .enumerate()
            .map(|(index, media)| {
                let is_current = music.iter().any(|music| music.media_id == media.media_id);
                self.track(index, media, is_current, cx)
            })
            .collect();
        let hint = tracks.is_empty().then_some(tr(
            "Add your music, it will start at the playhead",
            "Добавьте свою музыку, она начнётся с бегунка",
        ));

        let add = wide_button("add-music", tr("Add music", "Добавить музыку"))
            .when(!has_clips, |button| button.opacity(0.4))
            .on_click(cx.listener(move |panel, _, window, cx| {
                if has_clips {
                    panel.session.update(cx, |session, cx| {
                        session.choose_files(AddTo::Video(None), window, cx);
                    });
                }
            }))
            .child(icon("plus", px(16.0), theme::text()))
            .child(tr("Add music", "Добавить музыку"));
        let mix = current.as_ref().map(|music| self.mix(video_id, music));
        let remove = current.map(|music| {
            let music_id = music.music_id;
            raised_button("remove-music", tr("Remove music", "Убрать музыку"))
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
            .children(mix)
            .children(remove.map(|remove| div().flex().child(remove)));
        let panel = cx.weak_entity();
        let tabs = Segmented::new(
            "sound-tabs",
            [
                tr("Music", "Музыка"),
                tr("Voice", "Голос"),
                tr("Create", "Создать"),
            ],
            TABS.iter().position(|tab| *tab == self.tab).unwrap_or(0),
            move |index, window, cx| {
                let _ = panel.update(cx, |panel, cx| panel.show_tab(TABS[index], window, cx));
            },
        );
        let content = match (self.tab, &self.voice, &self.create) {
            (Tab::Create, _, Some(create)) => create.clone().into_any_element(),
            (Tab::Voice, Some(voice), _) => {
                div().px(px(16.0)).child(voice.clone()).into_any_element()
            }
            _ => div()
                .id("sound-music")
                .size_full()
                .overflow_y_scroll()
                .child(div().px(px(16.0)).pb(px(20.0)).child(music_tab))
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
                    .px(px(16.0))
                    .flex_none()
                    .child(tabs),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
