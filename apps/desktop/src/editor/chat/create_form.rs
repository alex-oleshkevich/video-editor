use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use editor_agent::Thoroughness;
use editor_core::{GeneratedVariant, MediaId, MediaKind, VideoId};
use editor_engine::clean_video_pictures;
use gpui::{
    Anchor, AnyElement, AppContext, ClickEvent, Context, Div, Entity, EventEmitter, Image,
    ImageFormat, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, WeakEntity,
    Window, div, img, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Sizable, Size, WindowExt as _};

use super::orders::compare_row;
use super::price_up;
use crate::account::KEY_CHANGES;
use crate::app::Workspace;
use crate::assistant::frames_png;
use crate::creation::{
    self, Access, Change, Jobs, Kind, Order, Quote, SOURCE_EDGE, aspect_ratio, model_for,
    total_price,
};
use crate::editor::created::{create_label, muted, show_version, use_variant, variant_picture};
use crate::language::{Language, tr};
use crate::parts::{clock_text, icon, plain_button, primary_button, rows, spinner, wide_button};
use crate::session::Session;
use crate::settings::{Page, Settings};
use crate::theme;

const PROMPT_ROWS: usize = 6;
const MAX_PROMPT_CHARS: usize = 2_000;
// The three lengths offered are the listed ones nearest to these.
const WANTED_SECONDS: [u32; 3] = [3, 5, 8];
const THUMB_WIDTH: f32 = 14.0;
const THUMB_HEIGHT: f32 = 24.0;
const VERSION_SIZE: (f32, f32) = (36.0, 64.0);
// Two rows of saved versions and the top of a third, so that more are seen to be there.
const VERSIONS_HEIGHT: f32 = 152.0;
const CHOICE_HEIGHT: f32 = 28.0;
// The "+" of the chat stands at the left of the last row.
const PLUS_ROOM: f32 = 32.0;
const MICROS_PER_SECOND: i64 = 1_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Making {
    Video,
    Image,
    Music,
    Effect,
    Change,
}

impl Making {
    pub const ALL: [Self; 5] = [
        Self::Video,
        Self::Image,
        Self::Music,
        Self::Effect,
        Self::Change,
    ];

    pub fn of(order: &Order) -> Self {
        if order.change.is_some() {
            return Self::Change;
        }
        match order.kind {
            Kind::Video => Self::Video,
            Kind::Image => Self::Image,
            Kind::Music => Self::Music,
            Kind::Effect => Self::Effect,
        }
    }

    /// What the chat calls what an order makes.
    pub fn name_of(order: &Order) -> &'static str {
        if order.is_voiceover() {
            tr("Voiceover", "Озвучка")
        } else {
            Self::of(order).label()
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Video => tr("Video", "Видео"),
            Self::Image => tr("Picture", "Картинка"),
            Self::Music => tr("Music", "Музыка"),
            Self::Effect => tr("Sound effect", "Звуковой эффект"),
            Self::Change => tr("Change clip", "Изменить клип"),
        }
    }

    pub fn mark(self) -> &'static str {
        match self {
            Self::Video => "film",
            Self::Image => "media",
            Self::Music => "sound",
            Self::Effect => "volume",
            Self::Change => "effects",
        }
    }

    fn kind(self) -> Kind {
        match self {
            Self::Video | Self::Change => Kind::Video,
            Self::Image => Kind::Image,
            Self::Music => Kind::Music,
            Self::Effect => Kind::Effect,
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Change => tr("What to change?", "Что изменить?"),
            Self::Video | Self::Image => tr("What should it show?", "Что должно быть в кадре?"),
            Self::Music => tr("How should it sound?", "Как это должно звучать?"),
            Self::Effect => tr(
                "How should it sound? For a voiceover, write Say: \"your words\"",
                "Как это должно звучать? Для озвучки напишите Скажи: «ваши слова»",
            ),
        }
    }
}

struct Frame {
    png: Arc<Vec<u8>>,
    picture: Arc<Image>,
    seconds: i64,
}

enum Shot {
    Empty,
    /// Dropped with the slot, so a frame of another video never lands.
    Taking {
        _task: Task<()>,
    },
    Failed,
    Taken(Frame),
}

#[derive(Clone, Copy)]
enum FrameSlot {
    First,
    Last,
}

/// The job that a press on the price started, and the words the person typed for it.
pub struct Ordered {
    pub job_id: u64,
    pub typed: SharedString,
}

/// The person closed the form with its chip.
pub struct Closed;

pub struct CreateForm {
    making: Option<Making>,
    session: Entity<Session>,
    workspace: WeakEntity<Workspace>,
    jobs: Entity<Jobs>,
    prompt: Entity<TextareaState>,
    is_extension: bool,
    seconds: u32,
    /// How many videos one order makes.
    variants: u32,
    fits_video: bool,
    /// Off again after each order: the consent is for one change.
    may_change_face: bool,
    has_voice: bool,
    // Indexed by `FrameSlot`.
    frames: [Shot; 2],
    /// The video that the frames and the consent belong to.
    video_id: VideoId,
    versions_scroll: ScrollHandle,
    /// The count of key changes that the last look at the key saw.
    key_changes: u64,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Ordered> for CreateForm {}
impl EventEmitter<Closed> for CreateForm {}

impl CreateForm {
    pub fn new(
        session: Entity<Session>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, PROMPT_ROWS));
        let jobs = creation::jobs(cx);
        let subscriptions = [
            cx.observe(&jobs, |_, _, cx| cx.notify()),
            cx.observe(&session, |form, session, cx| {
                let video_id = session.read(cx).video_id();
                if form.video_id != video_id {
                    form.video_id = video_id;
                    form.frames = [Shot::Empty, Shot::Empty];
                    form.may_change_face = false;
                }
                cx.notify();
            }),
            cx.subscribe(&prompt, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];

        Self {
            making: None,
            video_id: session.read(cx).video_id(),
            session,
            workspace,
            jobs,
            prompt,
            is_extension: false,
            seconds: WANTED_SECONDS[1],
            variants: 1,
            fits_video: true,
            may_change_face: false,
            has_voice: false,
            frames: [Shot::Empty, Shot::Empty],
            versions_scroll: ScrollHandle::new(),
            key_changes: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn making(&self) -> Option<Making> {
        self.making
    }

    pub fn prompt(&self) -> &Entity<TextareaState> {
        &self.prompt
    }

    pub fn open(&mut self, making: Making, window: &mut Window, cx: &mut Context<Self>) {
        self.making = Some(making);
        self.shown(cx);
        self.prompt.update(cx, |prompt, cx| {
            prompt.set_placeholder(making.hint(), window, cx);
            prompt.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.making = None;
        cx.notify();
    }

    /// The key or the model list may have changed since the form was last on screen.
    fn shown(&mut self, cx: &mut Context<Self>) {
        self.key_changes = KEY_CHANGES.load(Ordering::Relaxed);
        self.jobs.update(cx, |jobs, cx| {
            jobs.refresh(cx);
            jobs.refresh_payment(cx);
        });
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

    fn lengths(&self, making: Making, cx: &Context<Self>) -> Vec<u32> {
        let listed = match &self.jobs.read(cx).access {
            Access::Ready(catalog) => {
                let chosen = &cx.global::<Settings>().models;
                let order = Order {
                    change: self.change("", cx).filter(|_| making == Making::Change),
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

    fn typed(&self, cx: &Context<Self>) -> String {
        self.prompt.read(cx).value().trim().to_owned()
    }

    fn is_too_long(&self, cx: &Context<Self>) -> bool {
        self.typed(cx).chars().count() > MAX_PROMPT_CHARS
    }

    fn video_seconds(&self, cx: &Context<Self>) -> i64 {
        let video = self.session.read(cx).video();
        video.frame_rate.frames_to_micros(video.duration()) / MICROS_PER_SECOND
    }

    fn order(&self, making: Making, cx: &Context<Self>) -> Order {
        let kind = making.kind();
        let video = self.session.read(cx).video();
        let aspect_ratio = aspect_ratio(video.width, video.height);
        let mut prompt = self.typed(cx);
        let video_seconds = self.video_seconds(cx);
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
        let png = |slot: FrameSlot| match &self.frames[slot as usize] {
            Shot::Taken(frame) if making == Making::Video => Some(frame.png.clone()),
            _ => None,
        };

        let is_change = making == Making::Change;
        let change = self.change(&prompt, cx).filter(|_| is_change);

        Order {
            change,
            prompt,
            seconds: if kind == Kind::Video {
                self.chosen_seconds(&self.lengths(making, cx))
            } else {
                0
            },
            aspect_ratio: aspect_ratio.into(),
            first_frame: png(FrameSlot::First),
            last_frame: png(FrameSlot::Last),
            ..Order::new(kind, String::new(), aspect_ratio)
        }
    }

    // A frame on its way, or one that failed, belongs to the order: without it another video would
    // be bought.
    fn is_waiting_for_frame(&self, making: Making) -> bool {
        let is_missing = |shot: &Shot| matches!(shot, Shot::Taking { .. } | Shot::Failed);
        making == Making::Video && self.frames.iter().any(is_missing)
    }

    // Only a new video comes in variants.
    fn variants_of(&self, order: &Order) -> u32 {
        if order.kind == Kind::Video && order.change.is_none() {
            self.variants
        } else {
            1
        }
    }

    fn quote(&self, order: &Order, cx: &Context<Self>) -> Option<Quote> {
        let Access::Ready(catalog) = &self.jobs.read(cx).access else {
            return None;
        };
        let chosen = &cx.global::<Settings>().models;
        model_for(catalog, chosen, order, Thoroughness::Normal)
            .filter(|model| order.fits_frames(model))
            .and_then(|model| order.quote(model))
    }

    /// `quote` and `total` are what the button said when it was drawn.
    fn create(&mut self, quote: Quote, total: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(making) = self.making else {
            return;
        };
        let order = self.order(making, cx);
        if self.is_waiting_for_frame(making) || (making == Making::Change && order.change.is_none())
        {
            return;
        }
        if order.prompt.is_empty() {
            self.prompt
                .update(cx, |prompt, cx| prompt.focus(window, cx));
            return;
        }
        // Never cut: an order without its end would be bought.
        if self.is_too_long(cx) {
            cx.notify();
            return;
        }
        // The clip, the kind or the number of videos can change between the draw and the press.
        let is_as_shown = self.quote(&order, cx).is_some_and(|now| {
            let now_total = total_price(now.estimate, self.variants_of(&order));
            now.model_id == quote.model_id && now_total == total
        });
        if !is_as_shown {
            cx.notify();
            return;
        }

        if making == Making::Change && self.may_change_face {
            self.ask_to_change_face(order, quote, total, window, cx);
            return;
        }
        self.start(order, quote, window, cx);
    }

    fn start(&mut self, order: Order, quote: Quote, window: &mut Window, cx: &mut Context<Self>) {
        let variants = self.variants_of(&order);
        let session = self.session.clone();
        let typed = self.typed(cx).into();
        let job_id = self.jobs.update(cx, |jobs, cx| {
            jobs.start(order, quote, variants, &session, cx)
        });

        self.may_change_face = false;
        self.frames = [Shot::Empty, Shot::Empty];
        self.prompt
            .update(cx, |prompt, cx| prompt.set_value("", window, cx));
        self.close(cx);
        cx.emit(Ordered { job_id, typed });
    }

    /// Nothing is cut or sent before the yes.
    fn ask_to_change_face(
        &mut self,
        mut order: Order,
        quote: Quote,
        total: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(change) = &mut order.change {
            change.allow_face_change(&order.prompt);
        }

        let form = cx.weak_entity();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let (form, order, quote) = (form.clone(), order.clone(), quote.clone());
            let agree = format!("{} {}", tr("Change for", "Изменить за"), price_up(total));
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
                        .ok_text(agree)
                        .cancel_text(tr("Cancel", "Отмена")),
                )
                .on_ok(move |_, window, cx| {
                    let _ = form.update(cx, |form, cx| {
                        form.start(order.clone(), quote.clone(), window, cx);
                    });
                    true
                })
        });
    }

    fn fail_frame(&mut self, slot: FrameSlot, cx: &mut Context<Self>) {
        self.frames[slot as usize] = Shot::Failed;
        self.session.update(cx, |session, cx| {
            session.message = Some(tr("The frame was not taken", "Кадр не получился").into());
            cx.notify();
        });
        cx.notify();
    }

    /// Takes the frame under the playhead, as the person sees it.
    fn take_frame(&mut self, slot: FrameSlot, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if session.video().duration() == 0 {
            self.fail_frame(slot, cx);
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

        let task = cx.spawn(async move |form, cx| {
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
            let _ = form.update(cx, |form, cx| {
                let Some(png) = png else {
                    form.fail_frame(slot, cx);
                    return;
                };
                form.frames[slot as usize] = Shot::Taken(Frame {
                    picture: Arc::new(Image::from_bytes(ImageFormat::Png, png.clone())),
                    png: Arc::new(png),
                    seconds,
                });
                cx.notify();
            });
        });
        self.frames[slot as usize] = Shot::Taking { _task: task };
        cx.notify();
    }

    fn frame_choice(&self, slot: FrameSlot, cx: &Context<Self>) -> Div {
        let (id, remove_id, name) = match slot {
            FrameSlot::First => (
                "first-frame",
                "remove-first-frame",
                tr("First frame", "Первый кадр"),
            ),
            FrameSlot::Last => (
                "last-frame",
                "remove-last-frame",
                tr("Last frame", "Последний кадр"),
            ),
        };
        let shot = &self.frames[slot as usize];
        let remove = matches!(shot, Shot::Taken(_) | Shot::Failed).then(|| {
            let label = format!("{name}. {}", tr("Remove", "Убрать"));
            plain_button(remove_id, label)
                .size(px(CHOICE_HEIGHT))
                .justify_center()
                .rounded(px(6.0))
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.frames[slot as usize] = Shot::Empty;
                    cx.notify();
                }))
                .child(icon("close", px(12.0), theme::muted()))
        });
        let body = match shot {
            Shot::Taken(frame) => div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .pl(px(8.0))
                .child(
                    img(frame.picture.clone())
                        .w(px(THUMB_WIDTH))
                        .h(px(THUMB_HEIGHT))
                        .rounded(px(3.0))
                        .object_fit(ObjectFit::Cover),
                )
                .child(format!("{name} {}", clock_text(frame.seconds)))
                .into_any_element(),
            Shot::Taking { .. } => div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .child(spinner(id))
                .child(name)
                .into_any_element(),
            Shot::Empty | Shot::Failed => {
                let label = format!("{name}. {}", tr("Take the one on screen", "Взять с экрана"));
                plain_button(id, label)
                    .h(px(CHOICE_HEIGHT))
                    .px(px(8.0))
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .hover(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(move |form, _, _, cx| form.take_frame(slot, cx)))
                    .child(icon("plus", px(14.0), theme::text()))
                    .child(name)
                    .into_any_element()
            }
        };

        chip().child(body).children(remove)
    }

    /// One setting of the row: its value, and the others in a menu over it.
    fn choice(
        &self,
        id: &'static str,
        name: &'static str,
        options: Vec<SharedString>,
        selected: usize,
        on_choose: impl Fn(&mut Self, usize) + 'static,
        cx: &Context<Self>,
    ) -> Div {
        let form = cx.weak_entity();
        let on_choose = Rc::new(on_choose);
        let current = options.get(selected).cloned().unwrap_or_default();
        let button = Button::new(id)
            .ghost()
            .with_size(Size::Small)
            .label(current.clone())
            .accessibility_label(format!("{name}: {current}"))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                options
                    .iter()
                    .enumerate()
                    .fold(menu, |menu, (index, option)| {
                        let (form, on_choose) = (form.clone(), on_choose.clone());
                        let item = PopupMenuItem::new(option.clone()).checked(index == selected);
                        menu.item(item.on_click(move |_, _, cx| {
                            let _ = form.update(cx, |form, cx| {
                                on_choose(form, index);
                                cx.notify();
                            });
                        }))
                    })
            });

        chip().child(button)
    }

    fn length_choice(&self, making: Making, cx: &Context<Self>) -> Div {
        let lengths = self.lengths(making, cx);
        let chosen = self.chosen_seconds(&lengths);
        let selected = lengths.iter().position(|length| *length == chosen);
        let labels = lengths
            .iter()
            .map(|length| format!("{length} {}", tr("s", "с")).into())
            .collect();

        self.choice(
            "create-seconds",
            tr("Length", "Длина"),
            labels,
            selected.unwrap_or_default(),
            move |form, index| form.seconds = lengths[index],
            cx,
        )
    }

    fn settings(&self, making: Making, cx: &Context<Self>) -> Vec<Div> {
        match making {
            Making::Image | Making::Effect => Vec::new(),
            Making::Video => {
                let videos = [
                    tr("1 video", "1 вариант"),
                    tr("2 videos", "2 варианта"),
                    tr("3 videos", "3 варианта"),
                ];
                vec![
                    self.length_choice(making, cx),
                    self.frame_choice(FrameSlot::First, cx),
                    self.frame_choice(FrameSlot::Last, cx),
                    self.choice(
                        "create-variants",
                        tr("Number of videos", "Сколько вариантов"),
                        videos.map(SharedString::from).into(),
                        self.variants as usize - 1,
                        |form, index| form.variants = index as u32 + 1,
                        cx,
                    ),
                ]
            }
            Making::Music => {
                let voice = [
                    tr("Without voice", "Без голоса"),
                    tr("With voice", "С голосом"),
                ];
                let seconds = self.video_seconds(cx);
                let mut fits = tr("As long as the video", "По длине видео").to_owned();
                if seconds > 0 {
                    fits = format!("{fits}, {}", clock_text(seconds));
                }
                vec![
                    self.choice(
                        "music-voice",
                        tr("Voice", "Голос"),
                        voice.map(SharedString::from).into(),
                        usize::from(self.has_voice),
                        |form, index| form.has_voice = index == 1,
                        cx,
                    ),
                    self.choice(
                        "music-length",
                        tr("Length", "Длина"),
                        vec![fits.into(), tr("Any length", "Любая длина").into()],
                        usize::from(!self.fits_video),
                        |form, index| form.fits_video = index == 0,
                        cx,
                    ),
                ]
            }
            Making::Change => self.change_settings(cx),
        }
    }

    /// Empty while no clip with a picture is selected.
    fn change_settings(&self, cx: &Context<Self>) -> Vec<Div> {
        if self.change("", cx).is_none() {
            return Vec::new();
        }
        let session = self.session.read(cx);
        let Some(clip) = session.selected_clip().map(|placed| placed.clip) else {
            return Vec::new();
        };
        let name = session
            .project()
            .media(clip.media_id)
            .map_or_else(String::new, |media| media.name.clone());
        let picture = session
            .filmstrip(clip.media_id)
            .and_then(|strip| strip.at(clip.source_start))
            .cloned();
        let clip_chip = chip()
            .min_w_0()
            .px(px(8.0))
            .gap(px(6.0))
            .children(picture.map(|picture| {
                img(picture)
                    .w(px(THUMB_WIDTH))
                    .h(px(THUMB_HEIGHT))
                    .rounded(px(3.0))
                    .object_fit(ObjectFit::Cover)
            }))
            .child(div().min_w_0().truncate().child(name));
        let how = [tr("Change", "Правка"), tr("Make longer", "Продлить")];
        let face = [
            tr("Keep the face", "Лицо не менять"),
            tr("Change the face", "Менять лицо"),
        ];

        let mut settings = vec![
            clip_chip,
            self.choice(
                "change-how",
                tr("Kind of change", "Что сделать"),
                how.map(SharedString::from).into(),
                usize::from(self.is_extension),
                |form, index| form.is_extension = index == 1,
                cx,
            ),
        ];
        if self.is_extension {
            settings.push(self.length_choice(Making::Change, cx));
        }
        settings.push(self.choice(
            "change-face",
            tr("Face", "Лицо"),
            face.map(SharedString::from).into(),
            usize::from(self.may_change_face),
            |form, index| form.may_change_face = index == 1,
            cx,
        ));

        settings
    }

    /// The original of the selected clip and its ready replacements, the one on the clip marked.
    fn versions(&self, cx: &Context<Self>) -> Option<Div> {
        let session = self.session.read(cx);
        let clip = session.selected_clip()?.clip;
        let variants: Vec<&GeneratedVariant> = session
            .video()
            .generated_variants
            .iter()
            .filter(|variant| variant.original.clip_id == clip.clip_id && !variant.is_extension)
            .collect();
        // The oldest one was made from the clip as it was before any replacement.
        let original = (*variants.first()?).clone();
        let video_id = session.video_id();

        let mut versions: Vec<(MediaId, Option<GeneratedVariant>)> =
            vec![(original.original.media_id, None)];
        versions.extend(
            variants
                .iter()
                .map(|variant| (variant.media_id, Some((*variant).clone()))),
        );
        let tiles = versions
            .into_iter()
            .enumerate()
            .filter_map(|(index, (media_id, variant))| {
                let is_on_clip = media_id == clip.media_id;
                let id = ("clip-version", index);
                let tile = variant_picture(session, media_id, id, VERSION_SIZE, is_on_clip)?;
                let original = original.clone();

                Some(tile.on_click(cx.listener(move |form, _, window, cx| {
                    form.session
                        .update(cx, |session, cx| session.set_compare(None, cx));
                    match &variant {
                        Some(variant) => {
                            let change = Change::from_variant(video_id, variant);
                            use_variant(&form.session, media_id, &change, window, cx);
                        }
                        None => {
                            let change = Change::from_variant(video_id, &original);
                            let clip = original.original.clone();
                            show_version(&form.session, &change, clip, window, cx);
                        }
                    }
                })))
            });

        let strip = rows("clip-versions", &self.versions_scroll)
            .flex()
            .flex_wrap()
            .gap(px(8.0))
            .children(tiles);
        let strip = div()
            .id("clip-versions")
            .max_h(px(VERSIONS_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.versions_scroll)
            .child(strip);
        let compare = compare_row(&self.session, &self.jobs, "form", clip.clip_id, cx);

        Some(stack().child(strip).children(compare))
    }

    fn settings_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let label = tr("Open settings", "Открыть настройки");
        wide_button("create-settings", label)
            .bg(theme::track())
            .on_click(cx.listener(|form, _, window, cx| {
                let workspace = form.workspace.clone();
                window.defer(cx, move |window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.show_settings_page(Page::Agent, window, cx);
                    });
                });
            }))
            .child(label)
    }

    /// Why nothing can be bought now, in place of the button.
    fn blocked(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let block = match &self.jobs.read(cx).access {
            Access::Ready(_) => return None,
            Access::Checking => muted(tr("Loading…", "Загрузка…")).into_any_element(),
            Access::NoKey => stack()
                .child(muted(tr(
                    "Creating needs your OpenRouter key",
                    "Для создания нужен ваш ключ OpenRouter",
                )))
                .child(self.settings_button(cx))
                .into_any_element(),
            Access::Offline => stack()
                .child(muted(tr(
                    "No network: the models and their prices are not loaded",
                    "Нет сети: модели и цены не загружены",
                )))
                .child(
                    wide_button("create-reload", tr("Try again", "Повторить"))
                        .bg(theme::track())
                        .on_click(cx.listener(|form, _, _, cx| form.shown(cx)))
                        .child(tr("Try again", "Повторить")),
                )
                .into_any_element(),
        };

        Some(block)
    }

    fn price_button(&self, making: Making, cx: &Context<Self>) -> AnyElement {
        if self.is_too_long(cx) {
            let text = tr(
                "The description is longer than 2000 characters",
                "Описание длиннее 2000 символов",
            );
            return muted(text).into_any_element();
        }
        let order = self.order(making, cx);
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
        let total = total_price(price.estimate, variants);
        let label = create_label(variants, total);
        let is_waiting = self.is_waiting_for_frame(making);

        primary_button("create", label)
            .h(px(28.0))
            .when(order.prompt.is_empty() || is_waiting, |button| {
                button.opacity(0.4)
            })
            .on_click(cx.listener(move |form, event: &ClickEvent, window, cx| {
                if event.click_count() <= 1 {
                    form.create(price.clone(), total, window, cx);
                }
            }))
            .into_any_element()
    }
}

impl Render for CreateForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The person may come back from the settings with a key, without a click here.
        if self.making.is_some() && self.key_changes != KEY_CHANGES.load(Ordering::Relaxed) {
            self.shown(cx);
        }
        let Some(making) = self.making else {
            return div();
        };

        let close_label = tr("Close", "Закрыть");
        let close = plain_button("close-create", close_label)
            .size(px(18.0))
            .justify_center()
            .rounded(px(4.0))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|form, _, _, cx| {
                form.close(cx);
                cx.emit(Closed);
            }))
            .child(icon("close", px(12.0), theme::muted()));
        let head = chip()
            .self_start()
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .child(icon(making.mark(), px(14.0), theme::text()))
            .child(making.label())
            .child(close);
        let prompt = Textarea::new(&self.prompt)
            .aria_label(tr("Description", "Описание"))
            .appearance(false)
            .text_size(px(12.0))
            .line_height(px(18.0));

        let settings = self.settings(making, cx);
        let is_change = making == Making::Change;
        let has_no_clip = is_change && settings.is_empty();
        let versions = is_change.then(|| self.versions(cx)).flatten();
        let buy = if has_no_clip {
            muted(tr(
                "Select a clip on the timeline",
                "Выберите клип на таймлайне",
            ))
            .into_any_element()
        } else {
            self.blocked(cx)
                .unwrap_or_else(|| self.price_button(making, cx))
        };

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(head)
            .child(prompt)
            .children(
                (!settings.is_empty())
                    .then(|| div().flex().flex_wrap().gap(px(8.0)).children(settings)),
            )
            .children(versions)
            .child(
                div()
                    .min_h(px(CHOICE_HEIGHT))
                    .pl(px(PLUS_ROOM))
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(div().min_w_0().child(buy)),
            )
    }
}

/// The ground of the form's chip and of each setting.
fn chip() -> Div {
    div()
        .flex_none()
        .max_w_full()
        .h(px(CHOICE_HEIGHT))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .bg(theme::track())
}

fn stack() -> Div {
    div().flex().flex_col().gap(px(8.0))
}
