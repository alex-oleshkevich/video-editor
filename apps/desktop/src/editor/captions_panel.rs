use std::collections::{HashMap, HashSet};
use std::time::Duration;

use editor_core::{
    Caption, CaptionId, CaptionStyle, Media, Operation, TextLook, VideoId, captions_from_speech,
};
use editor_media::{LOCAL_MODELS, Model, speech_runs_here};
use gpui::{
    AnyElement, AppContext, Context, Div, Entity, FocusHandle, FontWeight, IntoElement,
    ListAlignment, ListState, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, accesskit::Role, div, list, prelude::*, px, relative, rgb,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::{Sizable, Size};

use super::panel::panel_header;
use super::speech_job::{Heard, Job, fetch_model, installed_model, recognise};
use crate::language::{Label, Language, tr};
use crate::parts::{
    Segmented, clock_text, icon, icon_button, plain_button, primary_button, quiet_button,
    wide_button,
};
use crate::session::{CaptionSelection, Session};
use crate::theme;

const CAPTION_SECONDS: i64 = 3;
const POLL_MILLIS: u64 = 100;
const OVERDRAW: f32 = 200.0;
/// The list starts with the styles and ends with the buttons, so that all of it scrolls.
const ROWS_AROUND_PHRASES: usize = 2;
const BYTES_PER_MB: u64 = 1_000_000;
/// The codes Whisper knows, with names short enough for one row.
const LANGUAGES: [(Option<&str>, Label); 5] = [
    (None, Label("Auto", "Авто")),
    (Some("ru"), Label("Рус", "Рус")),
    (Some("uk"), Label("Укр", "Укр")),
    (Some("be"), Label("Бел", "Бел")),
    (Some("en"), Label("Eng", "Eng")),
];
pub(super) const STYLES: [(CaptionStyle, Label); 4] = [
    (CaptionStyle::Plain, Label("Plain white", "Простой белый")),
    (
        CaptionStyle::Outline,
        Label("White with a black outline", "Белый с чёрной обводкой"),
    ),
    (
        CaptionStyle::Plate,
        Label("Black on a white plate", "Чёрный на белой плашке"),
    ),
    (
        CaptionStyle::CurrentWord,
        Label("Highlights the current word", "Подсветка текущего слова"),
    ),
];

pub struct CaptionsPanel {
    session: Entity<Session>,
    words: Entity<TextareaState>,
    edited: Option<CaptionId>,
    /// The letters typed in a row are one step of the history.
    is_typing: bool,
    current: Option<CaptionId>,
    list: ListState,
    focus: HashMap<CaptionId, (FocusHandle, Subscription)>,
    speech: Speech,
    /// The video the speech work was started for.
    speech_video: VideoId,
    model: Option<&'static Model>,
    language: usize,
    polling: Option<Task<()>>,
    _changed: [Subscription; 3],
}

enum Speech {
    Idle,
    Downloading(&'static Model, Job<std::path::PathBuf>),
    Recognising(Job<Heard>),
    /// Done, and waiting for the person: the video has captions already.
    Replacing(Heard),
    Silent,
    DownloadFailed(&'static Model),
    RecognitionFailed,
}

impl CaptionsPanel {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let words = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4));
        let playback = session.read(cx).playback.clone();
        let speech_video = session.read(cx).video_id();

        Self {
            _changed: [
                cx.observe(&session, |_, _, cx| cx.notify()),
                // Playing moves the marked phrase, so only a new phrase redraws the panel.
                cx.observe(&playback, |panel, _, cx| {
                    let current = panel.phrase_on_screen(cx);
                    if panel.current != current {
                        cx.notify();
                    }
                }),
                cx.subscribe_in(&words, window, |panel, _, event, window, cx| match event {
                    InputEvent::Change => panel.type_words(window, cx),
                    InputEvent::Focus => panel.is_typing = false,
                    InputEvent::Blur => panel.edited = None,
                    InputEvent::PressEnter { .. } => {}
                }),
            ],
            session,
            words,
            edited: None,
            is_typing: false,
            current: None,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            focus: HashMap::new(),
            speech: Speech::Idle,
            speech_video,
            model: installed_model(),
            language: 0,
            polling: None,
        }
    }

    /// The list draws only what is on screen, and Tab only reaches what is drawn: the rows next
    /// to the focused one have to be there.
    fn reveal(&mut self, caption_id: CaptionId, cx: &mut Context<Self>) {
        let captions = &self.session.read(cx).video().captions;
        let index = captions
            .iter()
            .position(|caption| caption.caption_id == caption_id);
        if let Some(index) = index {
            self.list.scroll_to_reveal_item(index);
            self.list.scroll_to_reveal_item(index + ROWS_AROUND_PHRASES);
            cx.notify();
        }
    }

    fn sync_list(&mut self, cx: &gpui::App) {
        let count = self.session.read(cx).video().captions.len() + ROWS_AROUND_PHRASES;
        if self.list.item_count() != count {
            let top = self.list.logical_scroll_top();
            self.focus.clear();
            self.list.reset(count);
            self.list.scroll_to(top);
        }
    }

    fn phrase_on_screen(&self, cx: &gpui::App) -> Option<CaptionId> {
        let session = self.session.read(cx);
        let frame = session.playback.read(cx).frame();
        session
            .video()
            .caption_at(frame)
            .map(|caption| caption.caption_id)
    }

    fn type_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(caption_id) = self.edited else {
            return;
        };
        let text = self.words.read(cx).value().to_string();
        let captions = &self.session.read(cx).video().captions;
        let Some(caption) = captions
            .iter()
            .find(|caption| caption.caption_id == caption_id && caption.text != text)
        else {
            return;
        };
        let caption = Caption {
            text,
            ..caption.clone()
        };

        let is_first = !std::mem::replace(&mut self.is_typing, true);
        self.session.update(cx, |session, cx| {
            let operation = Operation::UpdateCaption {
                video_id: session.video_id(),
                caption,
            };
            if is_first {
                session.apply(operation, window, cx);
            } else {
                session.apply_drag(operation, window, cx);
            }
        });
    }

    fn edit(&mut self, caption: &Caption, window: &mut Window, cx: &mut Context<Self>) {
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| {
            playback.seek(caption.start, window, cx);
        });

        self.edited = Some(caption.caption_id);
        self.is_typing = false;
        self.session.update(cx, |session, cx| {
            session.select_captions(CaptionSelection::Phrase(caption.caption_id), cx);
        });
        self.sync_list(cx);
        let captions = &self.session.read(cx).video().captions;
        let index = captions
            .iter()
            .position(|other| other.caption_id == caption.caption_id);
        if let Some(index) = index {
            self.list.scroll_to_reveal_item(index + 1);
        }
        let text = caption.text.clone();
        self.words.update(cx, |words, cx| {
            words.set_value(text, window, cx);
            words.focus(window, cx);
            words.select_all(window, cx);
        });
        cx.notify();
    }

    /// Fills the free place from the playhead, but no longer than a phrase lasts.
    fn add_phrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let video = session.video();
        let start = session.playback.read(cx).frame();
        if let Some(caption) = video.caption_at(start).cloned() {
            self.edit(&caption, window, cx);
            return;
        }

        let longest = video
            .frame_rate
            .micros_to_frames(CAPTION_SECONDS * 1_000_000);
        let next = video
            .captions
            .iter()
            .map(|caption| caption.start)
            .find(|next| *next > start)
            .unwrap_or(video.duration());
        let caption = Caption {
            caption_id: CaptionId::new(),
            start,
            duration: longest.min(next - start),
            text: tr("New phrase", "Новая фраза").into(),
            look: None,
            words: Vec::new(),
        };
        if caption.duration < 1 {
            return;
        }

        let operation = Operation::AddCaption {
            video_id: session.video_id(),
            caption: caption.clone(),
        };
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
        self.edit(&caption, window, cx);
    }

    fn delete(&mut self, caption_id: CaptionId, window: &mut Window, cx: &mut Context<Self>) {
        self.edited = None;
        self.session.update(cx, |session, cx| {
            let operation = Operation::DeleteCaption {
                video_id: session.video_id(),
                caption_id,
            };
            session.apply(operation, window, cx);
        });
    }

    /// The media on the timeline that can be heard, each once.
    fn audible<'a>(&self, video_id: VideoId, cx: &'a gpui::App) -> Vec<&'a Media> {
        let project = self.session.read(cx).project();
        let mut seen = HashSet::new();

        project
            .video(video_id)
            .into_iter()
            .flat_map(|video| &video.clips)
            .filter(|clip| clip.volume_percent > 0 && seen.insert(clip.media_id))
            .filter_map(|clip| project.media(clip.media_id))
            .filter(|media| media.has_audio)
            .collect()
    }

    fn recognise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.model else {
            return;
        };
        self.speech_video = self.session.read(cx).video_id();
        let session = self.session.read(cx);
        let sources = self
            .audible(self.speech_video, cx)
            .into_iter()
            .filter_map(|media| Some((media.media_id, session.media_file(media)?)))
            .collect();
        let project = self.session.read(cx).folder().to_owned();
        let language = LANGUAGES[self.language].0;
        self.speech = Speech::Recognising(recognise(project, sources, model, language));
        self.poll(window, cx);
    }

    fn download(&mut self, model: &'static Model, window: &mut Window, cx: &mut Context<Self>) {
        self.speech_video = self.session.read(cx).video_id();
        self.speech = Speech::Downloading(model, fetch_model(model));
        self.poll(window, cx);
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        self.polling = Some(cx.spawn_in(window, async move |panel, cx| {
            let mut shown = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(POLL_MILLIS))
                    .await;
                let is_running = panel.update_in(cx, |panel, window, cx| {
                    let percent = match &panel.speech {
                        Speech::Downloading(_, job) => job.percent(),
                        Speech::Recognising(job) => job.percent(),
                        _ => return false,
                    };
                    if percent != shown {
                        shown = percent;
                        cx.notify();
                    }
                    panel.take_result(window, cx)
                });
                if !is_running.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Returns false when no work is left to wait for.
    fn take_result(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match &self.speech {
            Speech::Downloading(model, job) => {
                let model = *model;
                match job.result() {
                    None => return true,
                    Some(Ok(_)) => {
                        self.model = Some(model);
                        self.recognise(window, cx);
                    }
                    Some(Err(_)) => self.speech = Speech::DownloadFailed(model),
                }
            }
            Speech::Recognising(job) => match job.result() {
                None => return true,
                Some(Ok(heard)) => self.finish(heard, window, cx),
                Some(Err(_)) => self.speech = Speech::RecognitionFailed,
            },
            _ => return false,
        }
        cx.notify();
        false
    }

    fn captions_of(&self, heard: &Heard, cx: &gpui::App) -> Vec<Caption> {
        let project = self.session.read(cx).project();
        project
            .video(self.speech_video)
            .map_or_else(Vec::new, |video| {
                captions_from_speech(project, video, heard)
            })
    }

    fn finish(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let captions = self.captions_of(&heard, cx);
        let project = self.session.read(cx).project();
        let has_captions = project
            .video(self.speech_video)
            .is_some_and(|video| !video.captions.is_empty());

        if captions.is_empty() {
            self.speech = Speech::Silent;
        } else if has_captions {
            self.speech = Speech::Replacing(heard);
        } else {
            self.create(captions, window, cx);
        }
    }

    /// Puts the new captions in place of the old ones, as one step of the history.
    fn create(&mut self, captions: Vec<Caption>, window: &mut Window, cx: &mut Context<Self>) {
        let video_id = self.speech_video;
        self.speech = Speech::Idle;
        self.edited = None;
        self.session.update(cx, |session, cx| {
            let old = session.project().video(video_id).into_iter();
            let deleted =
                old.flat_map(|video| &video.captions)
                    .map(|caption| Operation::DeleteCaption {
                        video_id,
                        caption_id: caption.caption_id,
                    });
            let added = captions
                .into_iter()
                .map(|caption| Operation::AddCaption { video_id, caption });
            let operations = deleted.chain(added).collect();
            session.apply(Operation::Batch { operations }, window, cx);
        });
    }

    fn speech_box(&self, has_phrases: bool, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: String| {
            div()
                .mb(px(8.0))
                .text_color(theme::muted())
                .child(text)
                .into_any_element()
        };
        let is_this_video = self.speech_video == self.session.read(cx).video_id();
        let content: Vec<AnyElement> = match &self.speech {
            Speech::Downloading(_, job) => self.progress(
                tr("Downloading the model", "Скачиваю модель"),
                job.percent(),
                cx,
            ),
            Speech::Recognising(job) => self.progress(
                tr("Recognising speech", "Распознаю речь"),
                job.percent(),
                cx,
            ),
            Speech::Replacing(_) if is_this_video => vec![
                note(
                    tr(
                        "Replace the captions of this video with new ones?",
                        "Заменить субтитры этого видео новыми?",
                    )
                    .into(),
                ),
                primary_button("replace-captions", tr("Replace", "Заменить"))
                    .w_full()
                    .on_click(cx.listener(|panel, _, window, cx| {
                        if let Speech::Replacing(heard) =
                            std::mem::replace(&mut panel.speech, Speech::Idle)
                        {
                            let captions = panel.captions_of(&heard, cx);
                            panel.create(captions, window, cx);
                        }
                    }))
                    .into_any_element(),
                quiet_button(
                    "keep-captions",
                    tr("Keep the old ones", "Оставить как есть"),
                )
                .mx_0()
                .w_full()
                .justify_center()
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.speech = Speech::Idle;
                    cx.notify();
                }))
                .into_any_element(),
            ],
            Speech::DownloadFailed(model) => {
                let model = *model;
                vec![
                    note(
                        tr(
                            "Could not download the model. Check the connection and the free space",
                            "Не удалось скачать модель. Проверьте сеть и место на диске",
                        )
                        .into(),
                    ),
                    wide_button("retry-download", tr("Try again", "Повторить"))
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            panel.download(model, window, cx);
                        }))
                        .child(tr("Try again", "Повторить"))
                        .into_any_element(),
                ]
            }
            Speech::RecognitionFailed if !speech_runs_here() => vec![note(
                tr(
                    "Speech recognition needs a newer processor, with AVX2",
                    "Распознаванию речи нужен процессор новее, с поддержкой AVX2",
                )
                .into(),
            )],
            Speech::RecognitionFailed => vec![
                note(
                    tr(
                        "Could not recognise the speech. A file may be missing or damaged",
                        "Не удалось распознать речь. Возможно, файл пропал или повреждён",
                    )
                    .into(),
                ),
                wide_button("retry-speech", tr("Try again", "Повторить"))
                    .on_click(cx.listener(|panel, _, window, cx| panel.recognise(window, cx)))
                    .child(tr("Try again", "Повторить"))
                    .into_any_element(),
            ],
            speech => {
                let mut content = Vec::new();
                if matches!(speech, Speech::Silent) && is_this_video {
                    content.push(note(tr("No speech was heard", "Речь не найдена").into()));
                }
                content.extend(self.start_controls(has_phrases, cx));
                content
            }
        };

        div().mt(px(12.0)).children(content).into_any_element()
    }

    fn start_controls(&self, has_phrases: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = |text: &'static str| {
            div()
                .mb(px(8.0))
                .text_color(theme::muted())
                .child(text)
                .into_any_element()
        };
        if self
            .audible(self.session.read(cx).video_id(), cx)
            .is_empty()
        {
            return vec![muted(tr(
                "Nothing in the video has sound to recognise",
                "В видео нет звука, из которого можно сделать субтитры",
            ))];
        }

        let panel = cx.weak_entity();
        let language = Segmented::new(
            "speech-language",
            LANGUAGES.map(|(_, name)| name.text()),
            self.language,
            move |index, _, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.language = index;
                    cx.notify();
                });
            },
        );
        let mut controls = vec![
            muted(tr("Language of the speech", "Язык речи")),
            div().mb(px(8.0)).child(language).into_any_element(),
        ];

        if self.model.is_some() {
            let label = tr("Captions from speech", "Субтитры из речи");
            let button = if has_phrases {
                wide_button("recognise", label).child(label)
            } else {
                primary_button("recognise", label).w_full()
            };
            controls.push(
                button
                    .on_click(cx.listener(|panel, _, window, cx| panel.recognise(window, cx)))
                    .into_any_element(),
            );
            return controls;
        }

        controls.push(muted(tr(
            "Speech is recognised on this computer. It needs a model once",
            "Речь распознаётся на этом компьютере. Один раз нужна модель",
        )));
        let [usual, small] = [&LOCAL_MODELS[0], &LOCAL_MODELS[1]];
        let megabytes = |model: &Model| model.size / BYTES_PER_MB;
        let (label, smaller) = match Language::current() {
            Language::English => (
                format!("Download, {} MB", megabytes(usual)),
                format!("Smaller model, {} MB", megabytes(small)),
            ),
            Language::Russian => (
                format!("Скачать, {} МБ", megabytes(usual)),
                format!("Модель поменьше, {} МБ", megabytes(small)),
            ),
        };
        controls.push(
            primary_button("download-model", label)
                .w_full()
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.download(usual, window, cx);
                }))
                .into_any_element(),
        );
        controls.push(
            quiet_button("download-small-model", smaller.clone())
                .mx_0()
                .w_full()
                .justify_center()
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel.download(small, window, cx);
                }))
                .into_any_element(),
        );
        controls
    }

    fn progress(
        &self,
        label: &'static str,
        percent: u32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        vec![
            div()
                .flex()
                .justify_between()
                .child(label)
                .child(
                    div()
                        .text_color(theme::muted())
                        .child(format!("{percent}\u{a0}%")),
                )
                .into_any_element(),
            div()
                .id("speech-progress")
                .role(Role::ProgressIndicator)
                .aria_label(label)
                .aria_numeric_value(f64::from(percent))
                .mt(px(8.0))
                .mb(px(8.0))
                .h(px(4.0))
                .rounded(px(2.0))
                .bg(theme::track())
                .child(
                    div()
                        .h_full()
                        .w(relative(percent as f32 / 100.0))
                        .rounded(px(2.0))
                        .bg(theme::text()),
                )
                .into_any_element(),
            wide_button("cancel-speech", tr("Cancel", "Отменить"))
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.speech = Speech::Idle;
                    cx.notify();
                }))
                .child(tr("Cancel", "Отменить"))
                .into_any_element(),
        ]
    }

    fn row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let video = session.video();
        let count = video.captions.len();

        if index == 0 {
            let style = video.caption_style;
            let styles: Vec<AnyElement> = (0..STYLES.len())
                .map(|index| self.style_tile(index, style, cx))
                .collect();
            return div()
                .px(px(20.0))
                .pt(px(16.0))
                .pb(px(20.0))
                .child(div().flex().gap(px(8.0)).children(styles))
                .into_any_element();
        }
        if let Some(caption) = video.captions.get(index - 1) {
            let seconds = video.frame_rate.frames_to_micros(caption.start) / 1_000_000;
            let caption = caption.clone();
            return div()
                .px(px(20.0))
                .child(self.phrase(index - 1, &caption, seconds, window, cx))
                .into_any_element();
        }

        let has_clips = !video.clips.is_empty();
        let hint = (count == 0).then_some(tr(
            "Move the playhead to where the speech starts and add a phrase",
            "Поставьте бегунок туда, где начинается речь, и добавьте фразу",
        ));
        div()
            .px(px(20.0))
            .pb(px(20.0))
            .when(has_clips, |footer| {
                footer.child(self.speech_box(count > 0, cx))
            })
            .children(hint.map(|hint| div().mt(px(16.0)).text_color(theme::muted()).child(hint)))
            .child(
                wide_button("add-phrase", tr("Add a phrase", "Добавить фразу"))
                    .mt(px(12.0))
                    .when(!has_clips, |button| button.opacity(0.4))
                    .on_click(cx.listener(|panel, _, window, cx| panel.add_phrase(window, cx)))
                    .child(icon("plus", px(16.0), theme::text()))
                    .child(tr("Add a phrase", "Добавить фразу")),
            )
            .into_any_element()
    }

    fn style_tile(
        &self,
        index: usize,
        current: CaptionStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (style, name) = STYLES[index];
        let is_current = style == current;

        plain_button(("caption-style", index), name.text())
            .aria_selected(is_current)
            .w(px(59.0))
            .h(px(56.0))
            .justify_center()
            .bg(theme::raised())
            .hover(|tile| tile.bg(theme::track()))
            .border_2()
            .border_color(if is_current {
                theme::white()
            } else {
                gpui::transparent_black()
            })
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.session.update(cx, |session, cx| {
                    let operation = Operation::SetCaptionStyle {
                        video_id: session.video_id(),
                        style,
                        look: TextLook::default(),
                    };
                    session.apply(operation, window, cx);
                    session.select_captions(CaptionSelection::Track, cx);
                });
            }))
            .child(style_sample(style))
            .into_any_element()
    }

    fn phrase(
        &mut self,
        index: usize,
        caption: &Caption,
        seconds: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let caption_id = caption.caption_id;
        let is_current = self.current == Some(caption_id);
        let is_edited = self.edited == Some(caption_id);
        let edited = caption.clone();

        let (focus, _) = self.focus.entry(caption_id).or_insert_with(|| {
            let focus = cx.focus_handle().tab_index(0).tab_stop(true);
            // Focus listeners run inside the draw, where a redraw cannot be asked for.
            let focused = cx.on_focus(&focus, window, move |_, window, cx| {
                cx.defer_in(window, move |panel, _, cx| panel.reveal(caption_id, cx));
            });
            (focus, focused)
        });

        let row = plain_button(("phrase", index), caption.text.clone())
            .track_focus(focus)
            .aria_selected(is_current)
            .group("phrase")
            .relative()
            .mx(px(-12.0))
            .p(px(12.0))
            .items_start()
            .gap(px(12.0))
            .when(is_current, |row| row.bg(theme::raised()))
            .child(
                div()
                    .flex_none()
                    .w(px(28.0))
                    .text_size(px(12.0))
                    .line_height(px(20.0))
                    .text_color(theme::muted())
                    .child(clock_text(seconds)),
            );

        if is_edited {
            return row
                .child(
                    Textarea::new(&self.words)
                        .aria_label(tr("Phrase text", "Слова фразы"))
                        .appearance(false)
                        .with_size(Size::XSmall)
                        .flex_1()
                        .p_0()
                        .mx(px(-4.0))
                        .text_size(px(15.0))
                        .line_height(px(20.0)),
                )
                .child(
                    icon_button(
                        "delete-phrase",
                        "trash",
                        tr("Delete the phrase", "Удалить фразу"),
                        theme::muted(),
                    )
                    .my(px(-6.0))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |panel, _, window, cx| {
                        panel.delete(caption_id, window, cx);
                    })),
                )
                .into_any_element();
        }

        row.on_click(cx.listener(move |panel, _, window, cx| panel.edit(&edited, window, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(15.0))
                    .line_height(px(20.0))
                    .child(caption.text.clone()),
            )
            .into_any_element()
    }
}

fn style_sample(style: CaptionStyle) -> Div {
    let word = div()
        .text_size(px(15.0))
        .line_height(px(20.0))
        .font_weight(FontWeight::SEMIBOLD);

    match style {
        CaptionStyle::Plain => word.child(tr("Coffee", "Кофе")),
        CaptionStyle::Outline => word
            .relative()
            .children(
                [
                    (-1.5, 0.0),
                    (1.5, 0.0),
                    (0.0, -1.5),
                    (0.0, 1.5),
                    (-1.0, -1.0),
                    (1.0, 1.0),
                    (-1.0, 1.0),
                    (1.0, -1.0),
                ]
                .map(|(left, top)| {
                    div()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .whitespace_nowrap()
                        .text_color(theme::black())
                        .child(tr("Coffee", "Кофе"))
                }),
            )
            .child(div().relative().child(tr("Coffee", "Кофе"))),
        CaptionStyle::Plate => word
            .px(px(4.0))
            .rounded(px(4.0))
            .bg(theme::white())
            .text_color(theme::black())
            .child(tr("Coffee", "Кофе")),
        CaptionStyle::CurrentWord => word
            .flex()
            .child(tr("Cof", "Ко"))
            .child(div().text_color(rgb(0x8E8E93)).child(tr("fee", "фе"))),
    }
}

impl Render for CaptionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.current = self.phrase_on_screen(cx);
        self.sync_list(cx);
        let rows = list(
            self.list.clone(),
            cx.processor(|panel, index, window, cx| panel.row(index, window, cx)),
        )
        .size_full();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Captions", "Субтитры"), &self.session))
            .child(div().flex_1().min_h_0().child(rows))
    }
}
