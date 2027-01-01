use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use editor_agent::SpeechLanguage;
use editor_core::{
    Caption, CaptionId, CaptionStyle, Operation, SubtitleError, SubtitleFormat, TextLook, VideoId,
    captions_from_speech, read_subtitles, sound_of_caption, write_subtitles,
};
use editor_media::{LOCAL_MODELS, Model, speech_runs_here};
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, FocusHandle, Focusable, FontWeight,
    IntoElement, ListAlignment, ListState, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, accesskit::Role, div, list,
    prelude::*, px, relative, rgb,
};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::{Sizable, Size, WindowExt};

use super::dragged::{DragGhost, Dragged};
use super::panel::panel_header;
use super::speech_job::{Heard, Job, audible, fetch_model, installed_model, recognise};
use super::speech_tab::{SpeechProperties, SpeechTab};
use crate::language::{Label, Language, tr};
use crate::parts::{
    Segmented, clock_text, field_ring, icon, icon_button, plain_button, primary_button,
    quiet_button, raised_button, revealed, wide_button,
};
use crate::session::{CaptionSelection, Session};
use crate::theme;

const CAPTION_SECONDS: i64 = 3;
const POLL_MILLIS: u64 = 100;
const OVERDRAW: f32 = 200.0;
const STYLE_TAB: usize = 0;
const TEXT_TAB: usize = 1;
const SPEECH_TAB: usize = 2;
/// The list starts with the file buttons and ends with "add", so that all of it scrolls.
const ROWS_AROUND_PHRASES: usize = 2;
const BYTES_PER_MB: u64 = 1_000_000;
const SUBTITLE_EXTENSIONS: [&str; 3] = ["srt", "vtt", "ass"];
/// The codes Whisper knows, with names short enough for one row.
const LANGUAGES: [(Option<&str>, Label); 5] = [
    (None, Label("Auto", "Авто")),
    (Some(SpeechLanguage::Ru.code()), Label("Рус", "Рус")),
    (Some(SpeechLanguage::Uk.code()), Label("Укр", "Укр")),
    (Some(SpeechLanguage::Be.code()), Label("Бел", "Бел")),
    (Some(SpeechLanguage::En.code()), Label("Eng", "Eng")),
];
/// In the order of the grid. The last one is offered only while the video has it.
const STYLES: [(CaptionStyle, Label); 9] = [
    (CaptionStyle::Marker, Label("Marker", "Маркер")),
    (CaptionStyle::Accent, Label("Accent", "Акцент")),
    (CaptionStyle::CurrentWord, Label("Karaoke", "Караоке")),
    (CaptionStyle::OneWord, Label("Word by word", "По слову")),
    (CaptionStyle::Plate, Label("Plate", "Плашка")),
    (CaptionStyle::Typewriter, Label("Typing", "Печать")),
    (CaptionStyle::Handwriting, Label("Handwriting", "Рукопись")),
    (CaptionStyle::Plain, Label("Quiet", "Тихие")),
    (CaptionStyle::Outline, Label("Outline", "Обводка")),
];
const STYLE_COLUMNS: u16 = 2;
const STYLE_HEIGHT: f32 = 56.0;
const SAMPLE_TEXT: f32 = 14.0;

pub(super) fn offered_styles(current: CaptionStyle) -> impl Iterator<Item = (CaptionStyle, Label)> {
    STYLES
        .into_iter()
        .filter(move |&(style, _)| style != CaptionStyle::Outline || current == style)
}

pub struct CaptionsPanel {
    session: Entity<Session>,
    words: Entity<TextareaState>,
    tab: usize,
    speech_tab: Entity<SpeechTab>,
    speech_properties: Entity<SpeechProperties>,
    /// The work under way is for editing by text: it adds no captions.
    only_listens: bool,
    edited: Option<CaptionId>,
    /// The letters typed in a row are one step of the history.
    is_typing: bool,
    current: Option<CaptionId>,
    list: ListState,
    styles_scroll: ScrollHandle,
    focus: HashMap<CaptionId, (FocusHandle, Subscription)>,
    speech: Speech,
    /// The video the speech work was started for.
    speech_video: VideoId,
    model: Option<&'static Model>,
    language: usize,
    polling: Option<Task<()>>,
    _changed: [Subscription; 4],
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
    pub fn new(
        session: Entity<Session>,
        speech_tab: Entity<SpeechTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let words = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4));
        let playback = session.read(cx).playback.clone();
        let speech_video = session.read(cx).video_id();
        let mut trimming = session.read(cx).pending_trim.is_some();

        Self {
            _changed: [
                cx.observe(&session, move |_, session, cx| {
                    let pending = session.read(cx).pending_trim.is_some();
                    if pending != trimming {
                        trimming = pending;
                        cx.notify();
                    }
                }),
                cx.observe_in(
                    &session.read(cx).echo.clone(),
                    window,
                    |panel, echo, window, cx| {
                        let is_holder = panel.words.focus_handle(cx).is_focused(window);
                        if !(echo.read(cx).is_late && is_holder) {
                            cx.notify();
                        }
                    },
                ),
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
                    InputEvent::Blur => {
                        panel.edited = None;
                        panel.session.update(cx, Session::draw_typed);
                    }
                    InputEvent::PressEnter { .. } => {
                        panel.session.update(cx, Session::draw_typed);
                    }
                }),
            ],
            session,
            words,
            tab: STYLE_TAB,
            speech_properties: cx.new(|cx| SpeechProperties::new(speech_tab.clone(), cx)),
            speech_tab,
            only_listens: false,
            edited: None,
            is_typing: false,
            current: None,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            styles_scroll: ScrollHandle::new(),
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
            session.is_typed = true;
        });
    }

    fn edit(&mut self, caption_id: CaptionId, window: &mut Window, cx: &mut Context<Self>) {
        let captions = &self.session.read(cx).video().captions;
        let Some(caption) = captions
            .iter()
            .find(|caption| caption.caption_id == caption_id)
            .cloned()
        else {
            return;
        };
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
            self.edit(caption.caption_id, window, cx);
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
        let mut caption = Caption {
            caption_id: CaptionId::new(),
            start,
            duration: longest.min(next - start),
            text: tr("New phrase", "Новая фраза").into(),
            look: None,
            style: None,
            words: Vec::new(),
            anchor_music_id: None,
        };
        if caption.duration < 1 {
            return;
        }

        caption.anchor_music_id = sound_of_caption(session.project(), video, &caption);
        let operation = video.add_caption(caption.clone());
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
        self.edit(caption.caption_id, window, cx);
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

    fn recognise(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.model else {
            return;
        };
        self.speech_video = self.session.read(cx).video_id();
        let session = self.session.read(cx);
        let sources = audible(session.project(), self.speech_video)
            .into_iter()
            .filter_map(|media| Some((media.media_id, session.media_file(media)?)))
            .collect();
        let project = self.session.read(cx).folder().to_owned();
        let language = LANGUAGES[self.language].0;
        self.only_listens = self.tab == SPEECH_TAB;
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
                        self.session.update(cx, |session, cx| {
                            session.has_speech_model = Some(true);
                            cx.notify();
                        });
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
        if self.only_listens {
            self.speech = Speech::Idle;
            self.speech_tab.update(cx, |tab, cx| tab.reread(cx));
            return;
        }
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
            let Some(video) = session.project().video(video_id) else {
                return;
            };
            let operation = video.replace_captions(captions);
            session.apply(operation, window, cx);
        });
    }

    fn import_subtitles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        cx.spawn_in(window, async move |_, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(tr("Import subtitles", "Импорт субтитров"))
                .add_filter(
                    tr("Subtitle files", "Файлы субтитров"),
                    &SUBTITLE_EXTENSIONS,
                )
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_owned();
            let _ = cx.update(|window, cx| import_subtitle_file(session, path, window, cx));
        })
        .detach();
    }

    fn export_subtitles(&self, is_vtt: bool, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let current = session.read(cx);
        if current.pending_trim.is_some() {
            return;
        }
        let video = current.video();
        let project_folder = current.folder().to_owned();
        let (captions, rate) = (video.captions.clone(), video.frame_rate);
        let (filter, extension, name) = if is_vtt {
            (tr("VTT subtitles", "Субтитры VTT"), "vtt", "captions.vtt")
        } else {
            (tr("SRT subtitles", "Субтитры SRT"), "srt", "captions.srt")
        };
        cx.spawn_in(window, async move |_, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(tr("Save subtitles", "Сохранить субтитры"))
                .add_filter(filter, &[extension])
                .set_file_name(name)
                .save_file()
                .await
            else {
                return;
            };
            let path = file.path().to_owned();
            let result = cx
                .background_spawn(async move {
                    if path.starts_with(&project_folder) {
                        let is_link =
                            fs::symlink_metadata(&path).is_ok_and(|entry| entry.is_symlink());
                        let stays_in_project = path
                            .parent()
                            .and_then(|parent| parent.canonicalize().ok())
                            .is_some_and(|parent| parent.starts_with(&project_folder));
                        if is_link || !stays_in_project {
                            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                        }
                    }
                    fs::write(path, write_subtitles(&captions, rate, is_vtt))
                })
                .await;
            if let Err(error) = result {
                let message = if error.kind() == io::ErrorKind::PermissionDenied {
                    tr(
                        "Cannot write subtitles. Check links and access",
                        "Не удалось записать субтитры. Проверьте ссылки и права",
                    )
                } else {
                    tr(
                        "Could not save subtitles. Choose another folder.",
                        "Субтитры не сохранены. Выберите другую папку.",
                    )
                };
                subtitle_notice(&session, message, cx);
            }
        })
        .detach();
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
                    "Speech recognition does not work on this computer's processor. Add phrases by hand or import subtitles",
                    "На процессоре этого компьютера распознавание речи не работает. Добавьте фразы вручную или импортируйте субтитры",
                )
                .into(),
            )],
            Speech::RecognitionFailed => vec![
                note(
                    tr(
                        "Could not recognise the speech. Check that the files open in Media, then try again",
                        "Не удалось распознать речь. Проверьте, что файлы открываются в «Медиа», и повторите",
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
                    content.push(note(tr("No speech was heard. Choose the language of the speech or add phrases by hand", "Речь не найдена. Выберите язык речи или добавьте фразы вручную").into()));
                }
                content.extend(self.start_controls(has_phrases, cx));
                content
            }
        };

        div().mt(px(12.0)).children(content).into_any_element()
    }

    /// None unless recognition can be started now.
    fn language_choice(&self, cx: &mut Context<Self>) -> Option<Div> {
        let session = self.session.read(cx);
        let is_offered = match self.speech {
            Speech::Idle | Speech::Silent => true,
            Speech::Replacing(_) => self.speech_video != session.video_id(),
            _ => false,
        };
        if !is_offered || audible(session.project(), session.video_id()).is_empty() {
            return None;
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
        let label = tr("Language of the speech", "Язык речи");

        Some(
            div()
                .mt(px(12.0))
                .child(div().mb(px(8.0)).text_color(theme::muted()).child(label))
                .child(language),
        )
    }

    fn start_controls(&self, has_phrases: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let muted = |text: &'static str| {
            div()
                .mb(px(8.0))
                .text_color(theme::muted())
                .child(text)
                .into_any_element()
        };
        let session = self.session.read(cx);
        if audible(session.project(), session.video_id()).is_empty() {
            return vec![muted(tr(
                "Nothing in the video has sound to recognise. Add a clip with speech or add phrases by hand",
                "В видео нет звука, из которого можно сделать субтитры. Добавьте клип с речью или фразы вручную",
            ))];
        }

        let mut controls = Vec::new();

        if self.model.is_some() {
            let label = if self.tab == SPEECH_TAB {
                tr("Recognise speech", "Распознать речь")
            } else {
                tr("Captions from speech", "Субтитры из речи")
            };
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
            return self.file_buttons(count > 0, cx);
        }
        if let Some(caption) = video.captions.get(index - 1) {
            let seconds = video.frame_rate.frames_to_micros(caption.start) / 1_000_000;
            let caption = caption.clone();
            return div()
                .px(px(16.0))
                .child(self.phrase(index - 1, &caption, seconds, window, cx))
                .into_any_element();
        }

        let has_clips = !video.clips.is_empty();
        let hint = (count == 0 && matches!(self.speech, Speech::Idle)).then_some(tr(
            "Move the playhead to where the speech starts and add a phrase",
            "Поставьте бегунок туда, где начинается речь, и добавьте фразу",
        ));
        div()
            .px(px(16.0))
            .pb(px(20.0))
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

    fn file_buttons(&self, has_phrases: bool, cx: &mut Context<Self>) -> AnyElement {
        let button =
            |id: &'static str, label: &'static str| raised_button(id, label).whitespace_nowrap();
        let trimming = self.session.read(cx).pending_trim.is_some();
        let save = |id, label, is_vtt| {
            let button = button(id, label);
            if trimming {
                button.tab_stop(false).cursor_default().opacity(0.5)
            } else {
                button.on_click(cx.listener(move |panel, _, window, cx| {
                    panel.export_subtitles(is_vtt, window, cx);
                }))
            }
        };

        div()
            .flex()
            .flex_wrap()
            .px(px(16.0))
            .pb(px(8.0))
            .gap(px(8.0))
            .child(
                button("import-subtitles", tr("Import", "Импорт"))
                    .aria_label(tr("Import subtitles", "Импорт субтитров"))
                    .on_click(cx.listener(|panel, _, window, cx| {
                        panel.import_subtitles(window, cx);
                    })),
            )
            .when(has_phrases, |row| {
                row.child(save("export-srt", tr("Save SRT", "Сохранить SRT"), false))
                    .child(save("export-vtt", tr("Save VTT", "Сохранить VTT"), true))
                    .when(trimming, |row| {
                        row.child(tr(
                            "Wait for the trim to finish",
                            "Дождитесь окончания обрезки",
                        ))
                    })
            })
            .into_any_element()
    }

    /// The words of the video, under the recognition controls while a source has none.
    fn speech_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let speech_tab = self.speech_tab.read(cx);
        let (is_missing, has_words) = (speech_tab.needs_recognition(), speech_tab.has_words());
        let has_phrases = !self.session.read(cx).video().captions.is_empty();

        div()
            .size_full()
            .flex()
            .flex_col()
            .when(is_missing, |body| {
                body.child(
                    div()
                        .px(px(16.0))
                        .pb(px(8.0))
                        .children(self.language_choice(cx))
                        .child(self.speech_box(has_phrases, cx)),
                )
            })
            .child(div().flex_1().min_h_0().child(self.speech_tab.clone()))
            .when(!is_missing || has_words, |body| {
                body.child(self.speech_properties.clone())
            })
            .into_any_element()
    }

    fn styles_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let video = self.session.read(cx).video();
        let (style, key) = (video.caption_style, video.shown_key_look());
        let has_clips = !video.clips.is_empty();
        let has_phrases = !video.captions.is_empty();
        let styles: Vec<AnyElement> = offered_styles(style)
            .enumerate()
            .map(|(index, offered)| {
                // The chosen tile shows the key words as the video does.
                let key = if offered.0 == style {
                    key.clone()
                } else {
                    offered.0.key_look()
                };
                let tile = self.style_tile(index, offered, offered.0 == style, &key, cx);
                revealed(("reveal-caption-style", index), &self.styles_scroll, tile)
                    .into_any_element()
            })
            .collect();

        let language = has_clips
            .then(|| self.language_choice(cx))
            .flatten()
            .map(|choice| revealed("reveal-speech-language", &self.styles_scroll, choice));
        // Pinned under the styles, so that its button is never below the fold.
        let speech = has_clips.then(|| {
            div()
                .flex_none()
                .px(px(16.0))
                .pb(px(12.0))
                .child(self.speech_box(has_phrases, cx))
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("caption-styles")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.styles_scroll)
                    .px(px(16.0))
                    .child(
                        div()
                            .grid()
                            .grid_cols(STYLE_COLUMNS)
                            .gap(px(8.0))
                            .children(styles),
                    )
                    .children(language),
            )
            .children(speech)
            .into_any_element()
    }

    fn style_tile(
        &self,
        index: usize,
        (style, name): (CaptionStyle, Label),
        is_current: bool,
        key: &TextLook,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = if is_current {
            theme::text()
        } else {
            theme::muted()
        };
        let sample = div()
            .h(px(STYLE_HEIGHT))
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .rounded(px(8.0))
            .bg(theme::raised())
            .border_2()
            .border_color(if is_current {
                theme::white()
            } else {
                gpui::transparent_black()
            })
            .child(style_sample(style, key));

        plain_button(("caption-style", index), name.text())
            .aria_selected(is_current)
            .flex_col()
            .items_start()
            .gap(px(4.0))
            .hover(|tile| tile.opacity(0.9))
            .on_drag(Dragged::CaptionStyle(style), move |_, grabbed, _, cx| {
                cx.new(|_| DragGhost(name.text().into(), grabbed))
            })
            .on_click(cx.listener(move |panel, _, window, cx| {
                panel.session.update(cx, |session, cx| {
                    session.set_caption_style(style, None, window, cx);
                });
            }))
            .child(sample)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(color)
                    .child(name.text()),
            )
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
                    .text_size(px(11.0))
                    .line_height(px(20.0))
                    .text_color(theme::muted())
                    .child(clock_text(seconds)),
            );

        if is_edited {
            return row
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .mx(px(-4.0))
                        .child(
                            Textarea::new(&self.words)
                                .aria_label(tr("Phrase text", "Слова фразы"))
                                .appearance(false)
                                .with_size(Size::XSmall)
                                .p_0()
                                .text_size(px(12.0))
                                .line_height(px(17.0)),
                        )
                        .child(field_ring(&self.words, 4.0)),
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

        row.on_click(cx.listener(move |panel, _, window, cx| {
            panel.edit(caption_id, window, cx);
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .line_height(px(17.0))
                .child(caption.text.clone()),
        )
        .into_any_element()
    }
}

/// Two words as each style shows them.
fn style_sample(style: CaptionStyle, key: &TextLook) -> Div {
    let line = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .whitespace_nowrap()
        .text_size(px(SAMPLE_TEXT))
        .line_height(px(22.0))
        .font_weight(FontWeight::SEMIBOLD);
    let (first, second) = (tr("Pour", "Льём"), tr("milk", "молоко"));
    let marked = || {
        let base = style.base_look().size.unwrap_or_default().max(1);
        div()
            .when_some(key.background, |word, background| {
                word.px(px(4.0)).rounded(px(4.0)).bg(rgb(background.color))
            })
            .when_some(key.color, |word, color| word.text_color(rgb(color)))
            .when_some(key.size, |word, size| {
                word.text_size(px(SAMPLE_TEXT * size as f32 / base as f32))
            })
            .child(second)
    };
    let both = format!("{first} {second}");

    match style {
        CaptionStyle::Plain => line.font_weight(FontWeight::NORMAL).child(both),
        CaptionStyle::Outline => {
            // GPUI has no text outline: black copies around the words.
            let around = [(-1.5, 0.0), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5)].map(|(left, top)| {
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .text_color(theme::black())
                    .child(both.clone())
            });
            line.relative()
                .children(around)
                .child(div().relative().child(both))
        }
        CaptionStyle::Plate => line.child(
            div()
                .px(px(6.0))
                .rounded(px(4.0))
                .bg(theme::white())
                .text_color(theme::black())
                .child(both),
        ),
        CaptionStyle::Marker | CaptionStyle::Accent => line.child(first).child(marked()),
        CaptionStyle::CurrentWord => line
            .child(first)
            .child(div().text_color(rgb(0x8E8E93)).child(second)),
        CaptionStyle::OneWord => line.text_size(px(19.0)).child(second),
        CaptionStyle::Typewriter => line
            .font_family("JetBrains Mono")
            .text_size(px(12.0))
            .gap(px(2.0))
            .child(tr("Pour mi", "Льём мол"))
            .child(div().w(px(2.0)).h(px(15.0)).bg(theme::white())),
        CaptionStyle::Handwriting => line.font_family("Caveat").text_size(px(20.0)).child(both),
    }
}

/// The file, when what was dropped is one file of subtitles.
pub(super) fn subtitle_file(paths: &[PathBuf]) -> Option<&PathBuf> {
    let [path] = paths else {
        return None;
    };
    let extension = path.extension()?.to_str()?;

    SUBTITLE_EXTENSIONS
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
        .then_some(path)
}

/// Reads a subtitle file and puts it in place of the captions, after asking when there are some.
pub(super) fn import_subtitle_file(
    session: Entity<Session>,
    path: PathBuf,
    window: &mut Window,
    cx: &mut App,
) {
    let video = session.read(cx).video();
    let (video_id, rate, duration) = (video.video_id, video.frame_rate, video.duration());
    window
        .spawn(cx, async move |cx| {
            let imported = cx
                .background_spawn(async move {
                    let extension = path
                        .extension()
                        .and_then(|value| value.to_str())
                        .ok_or(SubtitleError::Invalid)?
                        .to_ascii_lowercase();
                    let format = match extension.as_str() {
                        "srt" => SubtitleFormat::Srt,
                        "vtt" => SubtitleFormat::Vtt,
                        "ass" => SubtitleFormat::Ass,
                        _ => return Err(SubtitleError::Invalid),
                    };
                    if !path.is_file() {
                        return Err(SubtitleError::Invalid);
                    }
                    let file = File::open(path).map_err(|_| SubtitleError::Invalid)?;
                    read_subtitles(file, format, rate, duration)
                })
                .await;
            let (mut captions, was_cut) = match imported {
                Ok((captions, was_cut)) if !captions.is_empty() => (captions, was_cut),
                result => {
                    let message = match result {
                        Ok((_, true)) => tr(
                            "All subtitles are past the end of the video. Choose the subtitle file made for this video.",
                            "Все субтитры начинаются после конца видео. Выберите файл субтитров от этого видео.",
                        ),
                        Ok((_, false)) => tr(
                            "The file has no usable subtitles. Choose another SRT or VTT file.",
                            "В файле нет подходящих субтитров. Выберите другой файл SRT или VTT.",
                        ),
                        Err(SubtitleError::Encoding) => tr(
                            "Save the subtitle file as UTF-8 and try again.",
                            "Сохраните файл субтитров в UTF-8 и повторите импорт.",
                        ),
                        Err(SubtitleError::Invalid) => tr(
                            "Choose a readable SRT or VTT file.",
                            "Выберите исправный файл SRT или VTT.",
                        ),
                    };
                    subtitle_notice(&session, message, cx);
                    return;
                }
            };
            let apply = {
                let session = session.clone();
                move |window: &mut Window, cx: &mut App| {
                    let video = session.read(cx).video();
                    if (video.video_id, video.frame_rate, video.duration())
                        != (video_id, rate, duration)
                    {
                        subtitle_notice(
                            &session,
                            tr(
                                "The video changed. Try importing again.",
                                "Видео изменилось. Повторите импорт.",
                            ),
                            cx,
                        );
                        return;
                    }
                    let first_caption_id = captions[0].caption_id;
                    session.update(cx, |session, cx| {
                        let video = session.video();
                        for caption in &mut captions {
                            caption.anchor_music_id =
                                sound_of_caption(session.project(), video, caption);
                        }
                        let operation = video.replace_captions(captions);
                        session.apply(operation, window, cx);
                    });
                    if was_cut
                        && session
                            .read(cx)
                            .video()
                            .captions
                            .iter()
                            .any(|caption| caption.caption_id == first_caption_id)
                    {
                        subtitle_notice(
                            &session,
                            tr(
                                "Subtitles beyond the video were cut or skipped. Check the last phrases.",
                                "Лишние субтитры обрезаны или пропущены. Проверьте последние фразы.",
                            ),
                            cx,
                        );
                    }
                }
            };
            let _ = cx.update(|window, cx| {
                if session.read(cx).video().captions.is_empty() {
                    apply(window, cx);
                    return;
                }
                let apply = Rc::new(Cell::new(Some(apply)));
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let apply = apply.clone();
                    alert
                        .centered()
                        .confirm()
                        .title(tr(
                            "Replace the captions in this video?",
                            "Заменить субтитры в этом видео?",
                        ))
                        .button_props(
                            DialogButtonProps::default()
                                .ok_text(tr("Replace", "Заменить"))
                                .cancel_text(tr("Cancel", "Отмена")),
                        )
                        .on_ok(move |_, window, cx| {
                            if let Some(apply) = apply.take() {
                                apply(window, cx);
                            }
                            true
                        })
                });
            });
        })
        .detach();
}

fn subtitle_notice(session: &Entity<Session>, message: &str, cx: &mut impl AppContext) {
    session.update(cx, |session, cx| {
        session.message = Some(message.to_owned());
        cx.notify();
    });
}

impl Render for CaptionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.current = self.phrase_on_screen(cx);
        self.sync_list(cx);
        let panel = cx.weak_entity();
        let tabs = Segmented::new(
            "captions-tabs",
            [
                tr("Style", "Стиль"),
                tr("Text", "Текст"),
                tr("Speech", "Речь"),
            ],
            self.tab,
            move |tab, _, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.tab = tab;
                    panel
                        .speech_tab
                        .update(cx, |speech, cx| speech.set_open(tab == SPEECH_TAB, cx));
                    cx.notify();
                });
            },
        );
        let body = match self.tab {
            TEXT_TAB => {
                let rows = list(
                    self.list.clone(),
                    cx.processor(|panel, index, window, cx| panel.row(index, window, cx)),
                )
                .size_full();
                let has_phrases = !self.session.read(cx).video().captions.is_empty();
                let speech = (!matches!(self.speech, Speech::Idle)).then(|| {
                    div()
                        .flex_none()
                        .px(px(16.0))
                        .pb(px(12.0))
                        .child(self.speech_box(has_phrases, cx))
                });
                let phrases = div().relative().flex_1().min_h_0().child(rows).child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(Scrollbar::vertical(&self.list).mode(ScrollbarMode::Always)),
                );
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(speech)
                    .child(phrases)
                    .into_any_element()
            }
            SPEECH_TAB => self.speech_body(cx),
            _ => self.styles_tab(cx),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(panel_header(tr("Captions", "Субтитры"), &self.session))
            .child(div().px(px(16.0)).pt(px(12.0)).pb(px(12.0)).child(tabs))
            .child(div().flex_1().min_h_0().child(body))
    }
}
