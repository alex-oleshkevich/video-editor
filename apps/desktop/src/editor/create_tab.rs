use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use editor_agent::Thoroughness;
use editor_core::{MediaId, MediaKind, Operation, swap_clip};
use editor_engine::clean_video_pictures;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, ElementId, Entity, FocusHandle, Image,
    ImageFormat, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription,
    WeakEntity, Window, canvas, div, img, prelude::*, px,
};
use gpui_component::WindowExt as _;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{InputEvent, Textarea, TextareaState};

use super::EditorView;
use super::chat::price_up;
use super::created::{
    act_button, aside_note, card, cost_increased, create_label, muted, question, show_clip,
    show_version, use_variant, variant_picture,
};
use super::sound_panel::wave;
use crate::account::KEY_CHANGES;
use crate::assistant::frames_png;
use crate::creation::{
    self, Access, Change, Job, Jobs, Kind, Order, Problem, SOURCE_EDGE, State, aspect_ratio,
    model_for, total_price,
};
use crate::language::{Language, tr};
use crate::parts::{
    Segmented, button, clock_text, field_ring, icon, plain_button, primary_button, revealed, rows,
    spinner, switch, wide_button,
};
use crate::playback::Listening;
use crate::session::Session;
use crate::settings::{Page, Settings};
use crate::theme;

const PROMPT_ROWS: usize = 6;
const MAX_PROMPT_CHARS: usize = 2_000;
// The three lengths offered are the listed ones nearest to these.
const WANTED_SECONDS: [u32; 3] = [3, 5, 8];
const TILE_WIDTH: f32 = 126.0;
const THUMB_WIDTH: f32 = 18.0;
const THUMB_HEIGHT: f32 = 32.0;
const TILE_HEIGHT: f32 = 224.0;
const REVEAL_MARGIN: f32 = 8.0;
// A new result does not move the panel this soon after the person typed or scrolled.
const QUIET: Duration = Duration::from_secs(3);
const MICROS_PER_SECOND: i64 = 1_000_000;
// The third choice of the media panel.
const CHANGE_MODE: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Media,
    Sound,
}

struct Frame {
    png: Arc<Vec<u8>>,
    picture: Arc<Image>,
    seconds: i64,
}

#[derive(Clone, Copy)]
enum FrameSlot {
    First,
    Last,
}

pub struct CreateTab {
    section: Section,
    session: Entity<Session>,
    editor: WeakEntity<EditorView>,
    jobs: Entity<Jobs>,
    prompt: Entity<TextareaState>,
    /// The chosen kind of the section; the media panel also changes a clip.
    mode: usize,
    is_extension: bool,
    seconds: u32,
    /// How many videos one order makes.
    variants: u32,
    fits_video: bool,
    /// Off again after each order: the consent is for one change.
    may_change_face: bool,
    has_voice: bool,
    first_frame: Option<Frame>,
    last_frame: Option<Frame>,
    // Indexed by `FrameSlot`: that frame is being drawn.
    is_taking: [bool; 2],
    selected: Option<MediaId>,
    /// The job whose cancel waits for the person's yes.
    cancelling: Option<u64>,
    listening: Listening,
    /// The count of key changes that the last look at the key saw.
    key_changes: u64,
    scroll: ScrollHandle,
    tile_focus: HashMap<MediaId, FocusHandle>,
    focused: Option<MediaId>,
    /// The variant to scroll to in the next frame.
    reveal: Option<MediaId>,
    reveal_job: Option<u64>,
    newest_action: Option<u64>,
    newest: Option<MediaId>,
    /// When the person last typed here or scrolled.
    touched_at: Option<Instant>,
    _subscriptions: [Subscription; 3],
}

impl CreateTab {
    pub fn new(
        section: Section,
        session: Entity<Session>,
        editor: WeakEntity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, PROMPT_ROWS)
                .placeholder(hint(section, false))
        });
        let jobs = creation::jobs(cx);
        let subscriptions = [
            cx.observe(&jobs, |tab, _, cx| {
                let newest_action = tab.newest_action(cx);
                if newest_action != tab.newest_action {
                    tab.newest_action = newest_action;
                    tab.reveal_job = newest_action;
                }
                let newest = tab.newest(cx);
                if newest != tab.newest {
                    tab.newest = newest;
                    let is_busy = tab.touched_at.is_some_and(|at| at.elapsed() < QUIET);
                    if !is_busy {
                        tab.reveal = newest;
                    }
                }
                cx.notify();
            }),
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe(&prompt, |tab, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    tab.touched_at = Some(Instant::now());
                    cx.notify();
                }
            }),
        ];

        let mut tab = Self {
            section,
            session,
            editor,
            jobs,
            prompt,
            mode: 0,
            is_extension: false,
            seconds: WANTED_SECONDS[1],
            variants: 1,
            fits_video: true,
            may_change_face: false,
            has_voice: false,
            first_frame: None,
            last_frame: None,
            is_taking: [false; 2],
            selected: None,
            cancelling: None,
            listening: Listening::default(),
            key_changes: 0,
            scroll: ScrollHandle::new(),
            tile_focus: HashMap::new(),
            focused: None,
            reveal: None,
            reveal_job: None,
            newest_action: None,
            newest: None,
            touched_at: None,
            _subscriptions: subscriptions,
        };
        // What was made before the tab opened is not news.
        tab.newest = tab.newest(cx);

        tab
    }

    /// The key or the model list may have changed since the tab was last on screen.
    pub fn shown(&mut self, cx: &mut Context<Self>) {
        self.key_changes = KEY_CHANGES.load(Ordering::Relaxed);
        self.jobs.update(cx, |jobs, cx| {
            jobs.refresh(cx);
            jobs.refresh_payment(cx);
        });
    }

    fn kind(&self) -> Kind {
        match (self.section, self.mode) {
            (Section::Media, 1) => Kind::Image,
            (Section::Media, _) => Kind::Video,
            (Section::Sound, 0) => Kind::Music,
            (Section::Sound, _) => Kind::Effect,
        }
    }

    fn is_change(&self) -> bool {
        self.mode == CHANGE_MODE
    }

    /// The selected clip with a picture, as the change that would be sent.
    fn change(&self, prompt: &str, cx: &Context<Self>) -> Option<Change> {
        let session = self.session.read(cx);
        let clip = session.selected_clip()?.clip;
        let media = session.project().media(clip.media_id)?;
        (media.kind != MediaKind::Audio).then_some(())?;

        Change::new(
            session.project().clone(),
            session.video_id(),
            clip.clone(),
            self.is_extension,
            true,
            prompt,
        )
    }

    fn lengths(&self, cx: &Context<Self>) -> Vec<u32> {
        let listed = match &self.jobs.read(cx).access {
            Access::Ready(catalog) => {
                let chosen = &cx.global::<Settings>().models;
                let order = Order {
                    change: self.change("", cx).filter(|_| self.is_change()),
                    ..Order::new(Kind::Video, String::new(), "")
                };
                model_for(catalog, chosen, &order, Thoroughness::Normal)
                    .map_or_else(Vec::new, |model| model.durations.clone())
            }
            _ => Vec::new(),
        };
        if listed.is_empty() {
            return WANTED_SECONDS.into();
        }

        let mut lengths: Vec<u32> = WANTED_SECONDS
            .iter()
            .filter_map(|wanted| {
                listed
                    .iter()
                    .copied()
                    .min_by_key(|listed| listed.abs_diff(*wanted))
            })
            .collect();
        lengths.sort_unstable();
        lengths.dedup();

        lengths
    }

    /// The length that is chosen, or the nearest one the model can make.
    fn chosen_seconds(&self, lengths: &[u32]) -> u32 {
        lengths
            .iter()
            .copied()
            .min_by_key(|length| length.abs_diff(self.seconds))
            .unwrap_or(self.seconds)
    }

    fn order(&self, cx: &Context<Self>) -> Order {
        let kind = self.kind();
        let video = self.session.read(cx).video();
        let aspect_ratio = aspect_ratio(video.width, video.height);
        let mut prompt: String = self
            .prompt
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(MAX_PROMPT_CHARS)
            .collect();
        let video_seconds = video.frame_rate.frames_to_micros(video.duration()) / MICROS_PER_SECOND;
        if kind == Kind::Music && !prompt.is_empty() {
            let voice = if self.has_voice {
                "With vocals"
            } else {
                "Instrumental, no vocals"
            };
            prompt = format!("{}. {voice}.", prompt.trim_end_matches('.'));
            if self.fits_video && video_seconds > 0 {
                prompt = format!("{prompt} About {video_seconds} seconds long.");
            }
        }
        let png = |frame: &Option<Frame>| frame.as_ref().map(|frame| frame.png.clone());
        let is_video = kind == Kind::Video;

        let change = self.change(&prompt, cx).filter(|_| self.is_change());
        let is_video = is_video && !self.is_change();

        Order {
            change,
            prompt,
            seconds: if is_video || self.is_change() {
                self.chosen_seconds(&self.lengths(cx))
            } else {
                0
            },
            aspect_ratio: aspect_ratio.into(),
            first_frame: png(&self.first_frame).filter(|_| is_video),
            last_frame: png(&self.last_frame).filter(|_| is_video),
            ..Order::new(kind, String::new(), aspect_ratio)
        }
    }

    fn create(
        &mut self,
        quote: crate::creation::Quote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let order = self.order(cx);
        if self.is_waiting_for_frame() || (self.is_change() && order.change.is_none()) {
            return;
        }
        if order.prompt.is_empty() {
            self.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            return;
        }

        if self.is_change() && self.may_change_face {
            self.ask_to_change_face(order, quote, window, cx);
            return;
        }
        self.start(order, quote, cx);
    }

    // A frame on its way belongs to the order: without it another video would be bought.
    fn is_waiting_for_frame(&self) -> bool {
        !self.is_change() && self.is_taking.contains(&true)
    }

    // Only a new video comes in variants.
    fn variants_of(&self, order: &Order) -> u32 {
        if order.kind == Kind::Video && order.change.is_none() {
            self.variants
        } else {
            1
        }
    }

    fn start(&mut self, order: Order, quote: crate::creation::Quote, cx: &mut Context<Self>) {
        let variants = self.variants_of(&order);
        let session = self.session.clone();
        self.jobs.update(cx, |jobs, cx| {
            jobs.start(order, quote, variants, &session, cx);
        });
    }

    /// Nothing is cut or sent before the yes.
    fn ask_to_change_face(
        &mut self,
        mut order: Order,
        quote: crate::creation::Quote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(change) = &mut order.change {
            change.allow_face_change(&order.prompt);
        }

        let tab = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (tab, order, quote) = (tab.clone(), order.clone(), quote.clone());
            dialog
                .confirm()
                .centered()
                .title(tr("Change a person's face?", "Изменить лицо человека?"))
                .description(tr(
                    "The clip goes to a paid model, and the face in the result can differ. Go on only if the person agreed to it.",
                    "Клип уйдёт в платную модель, и лицо в результате может стать другим. Продолжайте, только если человек на это согласен.",
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(tr("Change the face", "Изменить лицо"))
                        .cancel_text(tr("Cancel", "Отмена")),
                )
                .on_ok(move |_, _, cx| {
                    let _ = tab.update(cx, |tab, cx| {
                        tab.may_change_face = false;
                        tab.start(order.clone(), quote.clone(), cx);
                        cx.notify();
                    });
                    true
                })
        });
    }

    /// Takes the frame under the playhead, as the person sees it, or gives the taken one up.
    fn toggle_frame(&mut self, slot: FrameSlot, cx: &mut Context<Self>) {
        if self.is_taking[slot as usize] {
            return;
        }

        let frame = match slot {
            FrameSlot::First => &mut self.first_frame,
            FrameSlot::Last => &mut self.last_frame,
        };
        if frame.take().is_some() {
            cx.notify();
            return;
        }

        let session = self.session.read(cx);
        if session.video().duration() == 0 {
            return;
        }
        let playhead = session.playback.read(cx).frame();
        let video = session.video();
        let playhead = playhead.clamp(0, video.duration() - 1);
        let seconds = video.frame_rate.frames_to_micros(playhead) / MICROS_PER_SECOND;
        let (folder, project, video_id) = (
            session.folder().to_owned(),
            session.project().clone(),
            session.video_id(),
        );
        self.is_taking[slot as usize] = true;
        cx.notify();

        cx.spawn(async move |tab, cx| {
            let png = cx
                .background_spawn(async move {
                    frames_png(
                        folder,
                        project,
                        video_id,
                        &[playhead],
                        SOURCE_EDGE,
                        clean_video_pictures,
                    )
                    .ok()?
                    .pop()
                })
                .await;
            let _ = tab.update(cx, |tab, cx| {
                let frame = png.map(|png| Frame {
                    picture: Arc::new(Image::from_bytes(ImageFormat::Png, png.clone())),
                    png: Arc::new(png),
                    seconds,
                });
                match slot {
                    FrameSlot::First => tab.first_frame = frame,
                    FrameSlot::Last => tab.last_frame = frame,
                }
                tab.is_taking[slot as usize] = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn frame_row(&self, slot: FrameSlot, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (id, name, frame) = match slot {
            FrameSlot::First => (
                "first-frame",
                tr("First frame", "Первый кадр"),
                &self.first_frame,
            ),
            FrameSlot::Last => (
                "last-frame",
                tr("Last frame", "Последний кадр"),
                &self.last_frame,
            ),
        };
        let is_taking = self.is_taking[slot as usize];
        // A second click gives the taken frame up.
        let label = match frame {
            None if is_taking => format!("{name}. {}", tr("Taking the frame", "Снимаю кадр")),
            Some(frame) => format!(
                "{name} {}. {}",
                clock_text(frame.seconds),
                tr("Remove", "Убрать")
            ),
            None => format!("{name}. {}", tr("Take the one on screen", "Взять с экрана")),
        };
        let lead = match frame {
            None if is_taking => spinner(id).into_any_element(),
            Some(frame) => img(frame.picture.clone())
                .w(px(THUMB_WIDTH))
                .h(px(THUMB_HEIGHT))
                .rounded(px(4.0))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => icon("plus", px(16.0), theme::text()).into_any_element(),
        };

        plain_button(id, label)
            .flex_1()
            .h(px(28.0))
            .justify_center()
            .px(px(6.0))
            .gap(px(4.0))
            .bg(theme::raised())
            .hover(|style| style.bg(theme::track()))
            .text_size(px(11.0))
            .on_click(cx.listener(move |tab, _, _, cx| tab.toggle_frame(slot, cx)))
            .child(lead)
            .child(name)
    }

    fn form(&self, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.kind();
        let tab = cx.weak_entity();
        let kinds = match self.section {
            Section::Media => vec![
                tr("Video", "Видео"),
                tr("Picture", "Картинка"),
                tr("Change clip", "Изменить"),
            ],
            Section::Sound => vec![tr("Music", "Музыка"), tr("Effect", "Эффект")],
        };
        let kinds = Segmented::new("create-kind", kinds, self.mode, move |index, window, cx| {
            let _ = tab.update(cx, |tab, cx| {
                tab.mode = index;
                let hint = hint(tab.section, tab.is_change());
                tab.prompt
                    .update(cx, |prompt, cx| prompt.set_placeholder(hint, window, cx));
                cx.notify();
            });
        });
        let prompt = div()
            .rounded(px(12.0))
            .bg(theme::raised())
            .px(px(8.0))
            .py(px(8.0))
            .child(
                Textarea::new(&self.prompt)
                    .aria_label(tr("Description", "Описание"))
                    .appearance(false)
                    .text_size(px(12.0))
                    .line_height(px(18.0)),
            )
            .relative()
            .child(field_ring(&self.prompt, 12.0));

        let mut form = rows("create-form", &self.scroll)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(prompt)
            .child(kinds);
        if self.is_change() {
            if self.change("", cx).is_none() {
                return form
                    .child(muted(tr(
                        "Select a clip on the timeline",
                        "Выберите клип на таймлайне",
                    )))
                    .into_any_element();
            }
            let tab = cx.weak_entity();
            form = form
                .child(Segmented::new(
                    "change-how",
                    [tr("Change", "Правка"), tr("Make longer", "Продлить")],
                    usize::from(self.is_extension),
                    move |index, _, cx| {
                        let _ = tab.update(cx, |tab, cx| {
                            tab.is_extension = index == 1;
                            cx.notify();
                        });
                    },
                ))
                .child(muted(if self.may_change_face {
                    tr(
                        "Your words may change the face. Speech stays",
                        "Ваши слова могут изменить лицо. Речь не меняется",
                    )
                } else {
                    tr(
                        "Background, object or style, in your words. Faces and speech stay",
                        "Фон, предмет или стиль своими словами. Лица и речь не меняются",
                    )
                }))
                .child(self.face_row(cx));
        }
        let is_video = kind == Kind::Video && !self.is_change();
        if is_video || self.is_change() && self.is_extension {
            let lengths = self.lengths(cx);
            let chosen = self.chosen_seconds(&lengths);
            let tab = cx.weak_entity();
            let selected = lengths.iter().position(|length| *length == chosen);
            let labels: Vec<SharedString> = lengths
                .iter()
                .map(|length| format!("{length} {}", tr("s", "с")).into())
                .collect();
            if is_video {
                form = form.child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(self.frame_row(FrameSlot::First, cx))
                        .child(self.frame_row(FrameSlot::Last, cx)),
                );
            }
            form = form.child(Segmented::new(
                "create-seconds",
                labels,
                selected.unwrap_or_default(),
                move |index, _, cx| {
                    let _ = tab.update(cx, |tab, cx| {
                        tab.seconds = lengths[index];
                        cx.notify();
                    });
                },
            ));
        }
        if is_video {
            let tab = cx.weak_entity();
            form = form.child(Segmented::new(
                "create-variants",
                [
                    tr("1 video", "1 вариант"),
                    tr("2 videos", "2 варианта"),
                    tr("3 videos", "3 варианта"),
                ],
                self.variants as usize - 1,
                move |index, _, cx| {
                    let _ = tab.update(cx, |tab, cx| {
                        tab.variants = index as u32 + 1;
                        cx.notify();
                    });
                },
            ));
        }
        if kind == Kind::Music {
            let tab = cx.weak_entity();
            form = form.child(Segmented::new(
                "music-voice",
                [
                    tr("Without voice", "Без голоса"),
                    tr("With voice", "С голосом"),
                ],
                usize::from(self.has_voice),
                move |index, _, cx| {
                    let _ = tab.update(cx, |tab, cx| {
                        tab.has_voice = index == 1;
                        cx.notify();
                    });
                },
            ));
            let label = tr("As long as the video", "По длине видео");
            let toggle = switch("fits-video", label, self.fits_video).on_click(cx.listener(
                |tab, _, _, cx| {
                    tab.fits_video = !tab.fits_video;
                    cx.notify();
                },
            ));
            form = form.child(
                div()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(label)
                    .child(toggle),
            );
        }

        form.child(self.price_button(cx)).into_any_element()
    }

    fn face_row(&self, cx: &mut Context<Self>) -> Div {
        let label = tr("Change the face", "Менять лицо");
        let toggle = switch("change-face", label, self.may_change_face).on_click(cx.listener(
            |tab, _, _, cx| {
                tab.may_change_face = !tab.may_change_face;
                cx.notify();
            },
        ));

        div()
            .h(px(28.0))
            .flex()
            .items_center()
            .justify_between()
            .child(label)
            .child(toggle)
    }

    fn price_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let order = self.order(cx);
        let model = match &self.jobs.read(cx).access {
            Access::Ready(catalog) => {
                let chosen = &cx.global::<Settings>().models;
                model_for(catalog, chosen, &order, Thoroughness::Normal)
            }
            _ => None,
        };
        // Said before the press: what the chosen model cannot start without, or cannot take.
        if let Some(model) = model.filter(|model| !order.fits_frames(model)) {
            let name = &model.name;
            let has_no_frame = order.first_frame.is_none() && order.last_frame.is_none();
            let text = match (has_no_frame, Language::current()) {
                (true, Language::English) => format!(
                    "{name} needs a first frame. Add one, or choose another model in Settings"
                ),
                (true, Language::Russian) => format!(
                    "Модели {name} нужен первый кадр. Добавьте его или выберите другую модель \
                     в настройках"
                ),
                (false, Language::English) => format!(
                    "{name} does not take these frames. Remove one, or choose another model in \
                     Settings"
                ),
                (false, Language::Russian) => format!(
                    "Модель {name} не принимает такие кадры. Уберите лишний или выберите другую \
                     модель в настройках"
                ),
            };
            return muted(text).into_any_element();
        }
        let Some(price) = model.and_then(|model| order.quote(model)) else {
            let text = match &order.change {
                Some(change) if !change.is_extension => tr(
                    "No model can change this clip. A shorter clip may work",
                    "Ни одна модель не изменит этот клип. Попробуйте клип покороче",
                ),
                _ => tr(
                    "No price is known for this, so it cannot be made. Choose another model in Settings",
                    "Цена неизвестна, поэтому создать нельзя. Выберите другую модель в настройках",
                ),
            };
            return muted(text).into_any_element();
        };
        let variants = self.variants_of(&order);
        let label = create_label(variants, total_price(price.estimate, variants));
        let is_waiting = self.is_waiting_for_frame();

        primary_button("create", label)
            .w_full()
            .h(px(28.0))
            .text_size(px(12.0))
            .when(order.prompt.is_empty() || is_waiting, |button| {
                button.opacity(0.4)
            })
            .on_click(cx.listener(move |tab, event: &ClickEvent, window, cx| {
                if event.click_count() <= 1 {
                    tab.create(price.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    fn open_settings(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.editor.update(cx, |editor, cx| {
            editor.show_settings_page(Page::Agent, window, cx);
        });
    }

    fn settings_button(&self, id: impl Into<ElementId>, cx: &Context<Self>) -> Stateful<Div> {
        let label = tr("Open settings", "Открыть настройки");
        wide_button(id, label)
            .on_click(cx.listener(|tab, _, window, cx| tab.open_settings(window, cx)))
            .child(label)
    }

    fn blocked(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let block = match &self.jobs.read(cx).access {
            Access::Ready(_) => return None,
            Access::Checking => muted(tr("Loading…", "Загрузка…")).into_any_element(),
            Access::NoKey => stack()
                .child(muted(tr(
                    "Creating needs your OpenRouter key",
                    "Для создания нужен ваш ключ OpenRouter",
                )))
                .child(self.settings_button("create-settings", cx))
                .into_any_element(),
            Access::Offline => stack()
                .child(muted(tr(
                    "No network: the models and their prices are not loaded",
                    "Нет сети: модели и цены не загружены",
                )))
                .child(
                    wide_button("create-reload", tr("Try again", "Повторить"))
                        .on_click(cx.listener(|tab, _, _, cx| tab.shown(cx)))
                        .child(tr("Try again", "Повторить")),
                )
                .into_any_element(),
        };

        Some(block)
    }

    /// The jobs of this project that belong to this panel, the newest first.
    fn results(&self, cx: &mut Context<Self>) -> AnyElement {
        let folder: PathBuf = self.session.read(cx).folder().to_owned();
        let jobs = self.jobs.clone();
        let jobs = jobs.read(cx);
        let video_id = self.session.read(cx).video_id();
        let project_id = self.session.read(cx).project().project_id.to_string();
        let mine = |job: &&Job| {
            job.folder == folder && job.belongs_to(&project_id) && self.shows(job.order.kind)
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut done: Vec<MediaId> = Vec::new();
        let mut changes: Vec<(MediaId, Change)> = Vec::new();
        for job in jobs.list.iter().rev().filter(mine) {
            match &job.state {
                State::Done {
                    media_id,
                    aside,
                    library_failed,
                    price_increased,
                } => {
                    done.push(*media_id);
                    if let Some(aside) = aside {
                        let project = self.session.read(cx).project();
                        rows.push(aside_note(job, *aside, project).into_any_element());
                    }
                    if *library_failed {
                        rows.push(
                            card(
                                "warning",
                                job.order.prompt.clone(),
                                tr(
                                    "Saved to the project, but not to the library. Save it to the library from Media.",
                                    "Сохранено в проекте, но не в библиотеке. Сохраните в библиотеку из «Медиа».",
                                )
                                .into(),
                                Vec::new(),
                            )
                            .into_any_element(),
                        );
                    }
                    if let Some(cost) = price_increased {
                        let job_id = job.job_id;
                        let close =
                            act_button(("job-price-seen", job_id as usize), tr("Close", "Закрыть"))
                                .on_click(cx.listener(move |tab, _, _, cx| {
                                    tab.jobs
                                        .update(cx, |jobs, cx| jobs.close_price_note(job_id, cx));
                                    cx.notify();
                                }));
                        rows.push(
                            card(
                                "warning",
                                job.order.prompt.clone(),
                                cost_increased(*cost),
                                vec![close],
                            )
                            .into_any_element(),
                        );
                    }
                    let change = job.order.change.clone();
                    changes.extend(
                        change
                            .filter(|change| change.is_placed && change.video_id == video_id)
                            .map(|change| (*media_id, change)),
                    );
                }
                _ => rows.push(
                    div()
                        .relative()
                        .child(self.waiting(job, cx))
                        .children(self.probe(self.reveal_job == Some(job.job_id)))
                        .into_any_element(),
                ),
            }
        }

        let session = self.session.read(cx);
        if self.section == Section::Media {
            for variant in session.video().generated_variants.iter().rev() {
                if !done.contains(&variant.media_id) {
                    done.push(variant.media_id);
                    changes.push((
                        variant.media_id,
                        Change::from_variant(session.video_id(), variant),
                    ));
                }
            }
        }
        let variants: Vec<AnyElement> = match self.section {
            Section::Media => done
                .iter()
                .enumerate()
                .filter_map(|(index, media_id)| {
                    let change = changes.iter().find(|(id, _)| id == media_id);
                    self.tile(index, *media_id, change.map(|(_, change)| change), cx)
                })
                .collect(),
            Section::Sound => done
                .iter()
                .enumerate()
                .filter_map(|(index, media_id)| {
                    self.sound_row(done.len() - index, *media_id, index == 0, cx)
                })
                .collect(),
        };
        let title = (!variants.is_empty()).then(|| muted(tr("Ready variants", "Готовые варианты")));
        let empty = (rows.is_empty() && variants.is_empty()).then(|| {
            muted(tr(
                "What you create appears here and in the library",
                "Созданное появится здесь и в библиотеке",
            ))
        });
        let variants = match self.section {
            Section::Media => div().flex().flex_wrap().gap(px(8.0)).children(variants),
            Section::Sound => div().flex().flex_col().gap(px(8.0)).children(variants),
        };

        let compare = self
            .compare_row(&changes, cx)
            .map(|row| revealed("create-compare", &self.scroll, row));

        stack()
            .children((!rows.is_empty()).then(|| {
                let column = crate::parts::rows("create-results", &self.scroll);
                column.flex().flex_col().gap(px(8.0)).children(rows)
            }))
            .children(compare)
            .children(title)
            .child(variants)
            .children(empty)
            .into_any_element()
    }

    fn waiting(&self, job: &Job, cx: &Context<Self>) -> AnyElement {
        if let Some(question) = question(job, &self.jobs, cx) {
            return question.into_any_element();
        }
        let job_id = job.job_id;
        let act = |id: &'static str,
                   label: String,
                   action: fn(&mut Jobs, u64, &mut Context<Jobs>)| {
            act_button((id, job_id as usize), label).on_click(cx.listener(move |tab, _, _, cx| {
                tab.cancelling = None;
                tab.jobs.update(cx, |jobs, cx| action(jobs, job_id, cx));
                cx.notify();
            }))
        };
        let remove = || act("job-remove", tr("Remove", "Убрать").into(), Jobs::discard);

        let (mark, text, actions): (&str, String, Vec<Stateful<gpui::Div>>) = match &job.state {
            State::Running | State::Failed { is_kept: true, .. }
                if self.cancelling == Some(job_id) =>
            {
                (
                    "warning",
                    tr(
                        "It may be paid already. Give up the result?",
                        "Возможно, уже оплачено. Отказаться от результата?",
                    )
                    .into(),
                    vec![
                        act(
                            "job-discard",
                            tr("Give up result", "Отказаться от результата").into(),
                            Jobs::discard,
                        ),
                        act_button(("job-keep", job_id as usize), tr("Keep", "Оставить")).on_click(
                            cx.listener(|tab, _, _, cx| {
                                tab.cancelling = None;
                                cx.notify();
                            }),
                        ),
                    ],
                )
            }
            State::Running => (
                "effects",
                tr(
                    "Creating. You can go on editing",
                    "Создаётся. Можно монтировать дальше",
                )
                .into(),
                vec![
                    act_button(("job-cancel", job_id as usize), tr("Cancel", "Отменить")).on_click(
                        cx.listener(move |tab, _, _, cx| {
                            tab.cancelling = Some(job_id);
                            cx.notify();
                        }),
                    ),
                ],
            ),
            State::Failed {
                problem,
                cost_micro_dollars,
                is_kept,
            } => {
                let is_kept = *is_kept;
                let model = match &self.jobs.read(cx).access {
                    Access::Ready(catalog) if !is_kept => {
                        let chosen = &cx.global::<Settings>().models;
                        model_for(catalog, chosen, &job.order, job.thoroughness)
                    }
                    _ => None,
                };
                // Money that may be gone is said first, whatever the model can start from.
                let misfit = model.filter(|model| {
                    !matches!(problem, Problem::Lost) && !job.order.fits_frames(model)
                });
                let quote = model.and_then(|model| job.order.quote(model));
                let other = quote
                    .as_ref()
                    .and_then(|quote| job.other_model(quote))
                    .map(str::to_owned);
                // A retry that buys anew says what it costs.
                let again = quote.as_ref().map_or_else(
                    || tr("Retry", "Повторить").to_owned(),
                    |quote| {
                        format!(
                            "{} · {}",
                            tr("Retry", "Повторить"),
                            price_up(total_price(quote.estimate, job.variants))
                        )
                    },
                );
                let kept = if is_kept && !matches!(problem, Problem::Lost) {
                    tr(
                        ". Retry will only try to recover this result",
                        ". Повтор попробует восстановить этот результат",
                    )
                } else {
                    ""
                };
                let cost = match cost_micro_dollars {
                    0 => String::new(),
                    cost => format!(". {} {}", tr("Cost: up to", "Расход: до"), price_up(*cost)),
                };
                let mut actions = vec![if is_kept && !matches!(problem, Problem::Lost) {
                    act_button(("job-remove", job_id as usize), tr("Remove", "Убрать")).on_click(
                        cx.listener(move |tab, _, _, cx| {
                            tab.cancelling = Some(job_id);
                            cx.notify();
                        }),
                    )
                } else {
                    remove()
                }];
                if !matches!(problem, Problem::Lost) && misfit.is_none() {
                    actions.insert(
                        0,
                        act_button(("job-retry", job_id as usize), again).on_click(cx.listener(
                            move |tab, _, _, cx| {
                                tab.cancelling = None;
                                tab.jobs
                                    .update(cx, |jobs, cx| jobs.retry(job_id, quote.clone(), cx));
                                cx.notify();
                            },
                        )),
                    );
                }
                if misfit.is_some()
                    || matches!(
                        problem,
                        Problem::NoKey | Problem::KeyRefused | Problem::NoMoney
                    )
                {
                    actions.push(self.settings_button(("job-settings", job_id as usize), cx));
                }
                let text = match (misfit, other) {
                    (Some(model), _) => {
                        format!("{}{cost}", frames_needed(&job.order, &model.name))
                    }
                    (None, Some(model)) => format!(
                        "{}{cost}{kept}\n{} {model}",
                        problem_text(*problem),
                        tr("Another model now:", "Теперь другая модель:")
                    ),
                    (None, None) => format!("{}{cost}{kept}", problem_text(*problem)),
                };
                ("warning", text, actions)
            }
            State::Ask { .. }
            | State::OverLimit { .. }
            | State::CostIncreased { .. }
            | State::Restored { .. }
            | State::Done { .. } => {
                return div().into_any_element();
            }
        };

        card(mark, job.order.prompt.clone(), text, actions).into_any_element()
    }

    /// The before and after of the newest change, and the way back.
    fn compare_row(
        &self,
        changes: &[(MediaId, Change)],
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (_, newest) = changes.first()?;
        if newest.is_extension {
            return None;
        }
        let (_, change) = changes.iter().rev().find(|(_, change)| {
            !change.is_extension && change.clip.clip_id == newest.clip.clip_id
        })?;
        let before = change.before.clone();
        let original_for_compare = change.clip.clone();
        let video_id = change.video_id;
        let is_comparing = self.session.read(cx).compare.is_some();
        let label = if is_comparing {
            tr("Stop comparing", "Закрыть сравнение")
        } else {
            tr("Compare", "Сравнить")
        };
        let original = change.clone();
        let clip_id = change.clip.clip_id;
        let back = tr("Back to the original", "Вернуть как было");

        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    wide_button("compare", label)
                        .on_click(cx.listener(move |tab, _, window, cx| {
                            let before = (!is_comparing)
                                .then(|| {
                                    before.clone().or_else(|| {
                                        let mut project =
                                            (**tab.session.read(cx).project()).clone();
                                        let operations = swap_clip(
                                            &project,
                                            video_id,
                                            clip_id,
                                            original_for_compare.clone(),
                                        )
                                        .ok()?;
                                        Operation::Batch { operations }.apply(&mut project).ok()?;
                                        Some(Arc::new(project))
                                    })
                                })
                                .flatten();
                            if before.is_some() {
                                show_clip(&tab.session, clip_id, window, cx);
                            }
                            tab.session.update(cx, |session, cx| {
                                session.compare = before;
                                cx.notify();
                            });
                        }))
                        .child(label),
                )
                .child(act_button(("restore", 0usize), back).on_click(cx.listener(
                    move |tab, _, window, cx| {
                        tab.session.update(cx, |session, cx| {
                            session.compare = None;
                            cx.notify();
                        });
                        let clip = original.clip.clone();
                        show_version(&tab.session, &original, clip, window, cx);
                    },
                ))),
        )
    }

    /// Puts a variant on the timeline: a change takes its clip's place, the rest is inserted.
    fn insert(
        &mut self,
        media_id: MediaId,
        change: Option<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(change) = change.filter(|change| !change.is_extension) {
            use_variant(&self.session, media_id, &change, window, cx);
            return;
        }

        self.session.update(cx, |session, cx| {
            let Some(media) = session.project().media(media_id).cloned() else {
                return;
            };
            session.insert_media(&media, None, window, cx);
        });
    }

    fn insert_button(
        &self,
        index: usize,
        media_id: MediaId,
        change: Option<Change>,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let label = match &change {
            Some(change) if !change.is_extension => tr("Use", "Поставить"),
            _ => tr("Insert", "Вставить"),
        };

        wide_button(("insert-variant", index), label)
            .h(px(28.0))
            .on_click(cx.listener(move |tab, _, window, cx| {
                // The tile under the button only selects.
                cx.stop_propagation();
                tab.insert(media_id, change.clone(), window, cx);
            }))
            .child(label)
    }

    fn tile(
        &self,
        index: usize,
        media_id: MediaId,
        change: Option<&Change>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let media = session.project().media(media_id)?;
        let is_selected = self
            .selected
            .map_or(index == 0, |selected| selected == media_id);
        let length = (media.kind == MediaKind::Video).then(|| {
            clock_text(media.time_base.ticks_to_micros(media.duration) / MICROS_PER_SECOND)
        });
        let insert = is_selected.then(|| {
            div()
                .absolute()
                .left(px(8.0))
                .right(px(8.0))
                .bottom(px(8.0))
                .child(self.insert_button(index, media_id, change.cloned(), cx))
        });
        let size = (TILE_WIDTH, TILE_HEIGHT);
        let tile = variant_picture(session, media_id, ("variant", index), size, is_selected)?;

        Some(
            tile.when_some(self.tile_focus.get(&media_id), |tile, focus| {
                tile.track_focus(focus)
            })
            .on_click(cx.listener(move |tab, _, _, cx| {
                tab.selected = Some(media_id);
                cx.notify();
            }))
            .children(length.map(|length| {
                div()
                    .absolute()
                    .top(px(8.0))
                    .left(px(8.0))
                    .px(px(4.0))
                    .rounded(px(4.0))
                    .bg(theme::shade())
                    .text_size(px(11.0))
                    .child(length)
            }))
            .children(insert)
            .children(self.probe(self.reveal == Some(media_id)))
            .into_any_element(),
        )
    }

    /// Scrolls the panel to the variant it sits in, once it has a place on the screen.
    fn probe(&self, should_reveal: bool) -> Option<impl IntoElement + use<>> {
        let scroll = should_reveal.then(|| self.scroll.clone())?;
        let seen = canvas(
            move |bounds, window, _| {
                let view = scroll.bounds();
                let margin = px(REVEAL_MARGIN);
                let hidden_above = view.top() + margin - bounds.top();
                let hidden_below = bounds.bottom() + margin - view.bottom();
                let shift = if hidden_above > px(0.0) {
                    hidden_above
                } else if hidden_below > px(0.0) {
                    // A tile taller than the panel shows from its top.
                    -hidden_below.min(-hidden_above)
                } else {
                    return;
                };
                let mut offset = scroll.offset();
                offset.y += shift;
                scroll.set_offset(offset);
                window.request_animation_frame();
            },
            |_, _, _, _| {},
        );

        Some(seen.absolute().size_full())
    }

    /// The newest finished file of this panel.
    fn newest(&self, cx: &App) -> Option<MediaId> {
        let folder = self.session.read(cx).folder();
        self.jobs
            .read(cx)
            .list
            .iter()
            .rev()
            .filter(|job| job.folder == folder && self.shows(job.order.kind))
            .find_map(|job| match job.state {
                State::Done { media_id, .. } => Some(media_id),
                _ => None,
            })
    }

    fn newest_action(&self, cx: &App) -> Option<u64> {
        let folder = self.session.read(cx).folder();
        self.jobs
            .read(cx)
            .list
            .iter()
            .rev()
            .find(|job| job.folder == folder && self.shows(job.order.kind))
            .filter(|job| {
                matches!(
                    job.state,
                    State::Ask { .. } | State::OverLimit { .. } | State::Failed { .. }
                )
            })
            .map(|job| job.job_id)
    }

    fn shows(&self, kind: Kind) -> bool {
        match kind {
            Kind::Video | Kind::Image => self.section == Section::Media,
            Kind::Music | Kind::Effect => self.section == Section::Sound,
        }
    }

    /// A tile that takes the keyboard's focus is brought into view.
    fn follow_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.session.read(cx).folder().to_owned();
        let done: Vec<MediaId> = self
            .jobs
            .read(cx)
            .list
            .iter()
            .filter(|job| job.folder == folder && self.shows(job.order.kind))
            .filter_map(|job| match job.state {
                State::Done { media_id, .. } => Some(media_id),
                _ => None,
            })
            .collect();
        for media_id in done {
            self.tile_focus
                .entry(media_id)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let focused = self
            .tile_focus
            .iter()
            .find(|(_, focus)| focus.contains_focused(window, cx))
            .map(|(media_id, _)| *media_id);
        if focused != self.focused {
            self.focused = focused;
            // A click must not move what is under the pointer.
            if window.last_input_was_keyboard() && focused.is_some() {
                self.reveal = focused;
            }
        }
    }

    fn sound_row(
        &self,
        number: usize,
        media_id: MediaId,
        is_newest: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.session.read(cx);
        let media = session.project().media(media_id)?;
        let path = session.media_file(media)?;
        let micros = media.time_base.ticks_to_micros(media.duration);
        // The newest one is chosen until the person chooses.
        let is_selected = self
            .selected
            .map_or(is_newest, |selected| selected == media_id);
        let is_playing = self.listening.is_playing(&path);
        let name = format!("{} {number}", tr("Variant", "Вариант"));
        let play_label = if is_playing {
            tr("Stop", "Остановить")
        } else {
            tr("Play", "Слушать")
        };
        let wave = wave(session, media_id, micros);
        let play = button(("play-variant", number), format!("{play_label}: {name}"))
            .size(px(24.0))
            .justify_center()
            .child(icon(
                if is_playing { "pause" } else { "play" },
                px(16.0),
                theme::text(),
            ))
            .on_click(cx.listener(move |tab, _, _, cx| {
                cx.stop_propagation();
                tab.listening.toggle(
                    path.clone(),
                    micros,
                    |tab: &mut Self| &mut tab.listening,
                    cx,
                );
            }));
        let row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(play)
            .child(div().flex_1().min_w_0().child(name.clone()).child(wave))
            .child(muted(clock_text(micros / MICROS_PER_SECOND)));
        let insert = is_selected.then(|| {
            self.insert_button(number, media_id, None, cx)
                .bg(theme::track())
        });

        Some(
            button(("variant-sound", number), name)
                .aria_selected(is_selected)
                .relative()
                .when_some(self.tile_focus.get(&media_id), |row, focus| {
                    row.track_focus(focus)
                })
                .mx(px(-12.0))
                .p(px(8.0))
                .pr(px(12.0))
                .flex_col()
                .items_stretch()
                .gap(px(8.0))
                .when(is_selected, |row| row.bg(theme::raised()))
                .on_click(cx.listener(move |tab, _, _, cx| {
                    tab.selected = Some(media_id);
                    cx.notify();
                }))
                .child(row)
                .children(insert)
                .children(self.probe(self.reveal == Some(media_id)))
                .into_any_element(),
        )
    }
}

impl Render for CreateTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The person may come back from the settings with a key, without a click on the tab.
        if self.key_changes != KEY_CHANGES.load(Ordering::Relaxed) {
            self.shown(cx);
        }
        let top = self.blocked(cx).map_or_else(
            || self.form(cx),
            |block| revealed("create-blocked", &self.scroll, block).into_any_element(),
        );
        self.follow_focus(window, cx);
        let results = self.results(cx);
        self.reveal = None;
        self.reveal_job = None;

        let content = div()
            .id("create")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|tab, _, _, _| tab.touched_at = Some(Instant::now())))
            .child(
                div()
                    .px(px(16.0))
                    .pb(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .children(
                        super::created::unanswered_payment(cx)
                            .map(|card| revealed("create-unanswered", &self.scroll, card)),
                    )
                    .child(top)
                    .child(results),
            );
        div().relative().size_full().child(content).child(
            div().absolute().inset_0().child(
                gpui_component::scroll::Scrollbar::vertical(&self.scroll)
                    .mode(gpui_component::scroll::ScrollbarMode::Always),
            ),
        )
    }
}

fn hint(section: Section, is_change: bool) -> &'static str {
    match section {
        Section::Media if is_change => tr("What to change?", "Что изменить?"),
        Section::Media => tr("What should it show?", "Что должно быть в кадре?"),
        Section::Sound => tr("How should it sound?", "Как это должно звучать?"),
    }
}

fn stack() -> gpui::Div {
    div().flex().flex_col().gap(px(8.0))
}

pub(super) fn problem_text(problem: Problem) -> &'static str {
    match problem {
        Problem::NoKey => tr(
            "No OpenRouter key. Add it in Settings",
            "Нет ключа OpenRouter. Добавьте его в настройках",
        ),
        Problem::NoKeychain => tr(
            "The system keychain is not available. Unlock it and press “Retry”",
            "Связка ключей системы недоступна. Разблокируйте её и нажмите «Повторить»",
        ),
        Problem::KeyRefused => tr(
            "OpenRouter refused the key. Check it in Settings",
            "OpenRouter не принял ключ. Проверьте его в настройках",
        ),
        Problem::Offline => tr(
            "No network. Check the connection and retry",
            "Нет сети. Проверьте подключение и повторите",
        ),
        Problem::Timeout => tr(
            "The model took too long. Press “Retry”",
            "Модель отвечала слишком долго. Нажмите «Повторить»",
        ),
        Problem::RateLimit => tr(
            "Too many requests, try in a minute",
            "Слишком много запросов, повторите через минуту",
        ),
        Problem::NoMoney => tr(
            "The OpenRouter account has no money left. Add money on openrouter.ai",
            "На счёте OpenRouter закончились деньги. Пополните его на openrouter.ai",
        ),
        Problem::Refused => tr(
            "The model could not make it. Create it again with other words",
            "Модель не смогла это сделать. Создайте заново другими словами",
        ),
        Problem::NoPrice => tr(
            "No price is known for this. Choose another model in Settings",
            "Цена неизвестна. Выберите другую модель в настройках",
        ),
        Problem::NoBudget => tr(
            "The budget file cannot be read. Restart the app and try again",
            "Не читается файл бюджета. Перезапустите приложение и повторите",
        ),
        Problem::UnconfirmedPayment => tr(
            "An earlier payment is unconfirmed. Spending is paused. Check OpenRouter Activity",
            "Предыдущий платёж не подтверждён. Расходы приостановлены. Проверьте историю OpenRouter",
        ),
        Problem::BadFile => tr(
            "The file that came back cannot be used. Press “Retry”",
            "Полученный файл нельзя использовать. Нажмите «Повторить»",
        ),
        Problem::Busy => tr(
            "Another copy of the app is handling this job. Close it and press “Retry”",
            "Задание выполняется в другой копии приложения. Закройте её и нажмите «Повторить»",
        ),
        Problem::RecoveryUnreadable => tr(
            "The saved job cannot be read. Check OpenRouter before you create it again",
            "Не удалось прочитать сохранённое задание. Проверьте расходы в OpenRouter, прежде чем создавать снова",
        ),
        Problem::SaveFailed => tr(
            "Could not save the created file to the project. Retry saves it locally.",
            "Не удалось сохранить файл в проекте. Повтор сохранит его локально.",
        ),
        Problem::RemoveFailed => tr(
            "The app could not remove this creation. Restart the app and remove it again",
            "Не удалось удалить это создание. Перезапустите приложение и удалите ещё раз",
        ),
        Problem::AdviceOnly => tr(
            "“Advice only” is on, so nothing was bought. Turn it off in the chat and press “Retry”",
            "Включено «Только советует», поэтому ничего не куплено. Выключите это в чате и нажмите «Повторить»",
        ),
        Problem::NoFrames => tr(
            "This model cannot start from these frames, so nothing was bought. Choose another video model in Settings",
            "Эта модель не принимает такие кадры, поэтому ничего не куплено. Выберите другую модель видео в настройках",
        ),
        Problem::Lost => tr(
            "The result cannot be fetched and may have been charged. Check OpenRouter before creating it again",
            "Результат недоступен. Деньги могли списаться. Проверьте расходы в OpenRouter перед новым запросом",
        ),
    }
}

/// Why a failed job cannot be bought again from the model that would take it now.
fn frames_needed(order: &Order, model_name: &str) -> String {
    let has_no_frame = order.first_frame.is_none() && order.last_frame.is_none();
    match (has_no_frame, Language::current()) {
        (true, Language::English) => format!(
            "{model_name} needs a first frame, and this request has none. Choose another video \
             model in Settings"
        ),
        (true, Language::Russian) => format!(
            "Модели {model_name} нужен первый кадр, а в этом запросе его нет. Выберите другую \
             модель видео в настройках"
        ),
        (false, Language::English) => format!(
            "{model_name} does not take these frames. Choose another video model in Settings"
        ),
        (false, Language::Russian) => format!(
            "Модель {model_name} не принимает такие кадры. Выберите другую модель видео в \
             настройках"
        ),
    }
}
