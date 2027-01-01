use std::collections::HashSet;
use std::mem::discriminant;
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_core::{ChangeKind, FrameRate, Item, ItemChange, MessageId, Project, Video, VideoId};
use gpui::{Context, Div, EventEmitter, FontWeight, SharedString, Task, div, prelude::*, px};

use crate::editor::TRANSITIONS;
use crate::language::{Language, decimal, tr};
use crate::parts::icon;
use crate::projects::plural;
use crate::theme;

/// Edits this soon after the first one of a show belong to it.
const MERGE_WINDOW: Duration = Duration::from_millis(300);
pub const COME_IN: Duration = Duration::from_millis(150);
const HOLD: Duration = Duration::from_millis(900);
const FADE: Duration = Duration::from_millis(300);
/// How far apart the first and the last outline of one show start.
pub const STAGGER: Duration = Duration::from_millis(300);
/// How long a moved clip flies and a trimmed edge runs.
pub const TRAVEL: Duration = Duration::from_millis(450);
/// The shortest a look at frames is shown.
const LOOK_SHOWS: Duration = Duration::from_millis(900);
/// Once the turn is over, changes out of view are offered this long.
const PILL_STAYS: Duration = Duration::from_secs(4);
/// How long all that a turn touched, or a step did, is lit.
const GLOW: Duration = Duration::from_millis(1600);
const LABEL_TEXT_CHARS: usize = 24;
const CURSOR_SIZE: f32 = 22.0;
/// The tip of the arrow inside its icon.
const CURSOR_TIP: f32 = 2.0;
const CURSOR_MARGIN: f32 = 24.0;
const LABEL_LEFT: f32 = 13.0;
const LABEL_TOP: f32 = 15.0;
const LABEL_HEIGHT: f32 = 22.0;
/// The room one letter of the label takes, on the high side.
const LABEL_LETTER: f32 = 6.8;
const LABEL_PADDING: f32 = 8.0;
const MICROS_PER_TENTH: i64 = 100_000;

/// What the last edits of the agent changed, while it is being shown.
pub struct Show {
    /// The project before the first of these edits. A glow has none: no edit joins it.
    base: Option<Arc<Project>>,
    pub changes: Arc<[ItemChange]>,
    edits: usize,
    pub since: Instant,
    pub label: SharedString,
    /// Changes out of view are still offered.
    pub has_pill: bool,
    /// Everything lights at once, and nothing moves.
    pub is_glow: bool,
}

/// The person asked to see this item, which starts at this frame.
pub struct Reveal(pub Item, pub i64);

/// The frames the agent looks at.
pub struct Look {
    pub frames: Vec<i64>,
    pub since: Instant,
}

impl Show {
    fn of(
        base: Arc<Project>,
        after: &Project,
        video_id: VideoId,
        edits: usize,
        since: Instant,
    ) -> Option<Self> {
        let (before, video) = (base.video(video_id)?, after.video(video_id)?);
        let changes = video.changes_since(before, &after.media);
        if changes.is_empty() {
            return None;
        }
        let label = label(&changes, edits, before, video);

        Some(Self {
            base: Some(base),
            changes: changes.into(),
            edits,
            since,
            label,
            has_pill: true,
            is_glow: false,
        })
    }

    fn glow(changes: Vec<ItemChange>, has_pill: bool) -> Option<Self> {
        (!changes.is_empty()).then(|| Self {
            base: None,
            changes: changes.into(),
            edits: 1,
            since: Instant::now(),
            label: SharedString::default(),
            has_pill,
            is_glow: true,
        })
    }

    /// All that differs from `base`, each thing lit where it is now.
    fn touched(base: &Project, after: &Project, video_id: VideoId) -> Option<Self> {
        let (before, video) = (base.video(video_id)?, after.video(video_id)?);
        let changes = video.changes_since(before, &after.media).into_iter();
        let changes = changes.map(|change| {
            let kind = match change.kind {
                ChangeKind::Removed { .. } | ChangeKind::Cut { .. } => change.kind,
                _ => ChangeKind::Changed,
            };
            ItemChange { kind, ..change }
        });

        Self::glow(changes.collect(), true)
    }

    fn stays(&self) -> Duration {
        if self.is_glow {
            GLOW
        } else {
            COME_IN + HOLD + FADE
        }
    }

    fn length(&self) -> Duration {
        if self.is_glow {
            GLOW
        } else {
            STAGGER + self.stays()
        }
    }

    /// How bright a mark is this long after it began: it comes, holds and fades.
    pub fn brightness(&self, age: Duration) -> f32 {
        let fading = (age + FADE).saturating_sub(self.stays());
        if fading.is_zero() {
            (age.as_secs_f32() / COME_IN.as_secs_f32()).min(1.0)
        } else {
            (1.0 - fading.as_secs_f32() / FADE.as_secs_f32()).max(0.0)
        }
    }

    pub fn is_over(&self) -> bool {
        self.since.elapsed() >= self.length()
    }
}

/// How far the running turn of the agent is.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Turn {
    /// On the answer to this message.
    Working(MessageId),
    /// It waits for the person, was stopped or failed.
    Halted(MessageId),
    /// The answer to this message ended well.
    Done(MessageId),
    #[default]
    Idle,
}

/// What the agent does in the open video, for the views that draw it over the editor. It is never
/// part of the picture, and no edit waits for it.
#[derive(Default)]
pub struct AgentLayer {
    pub show: Option<Show>,
    pub turn: Turn,
    pub look: Option<Look>,
    /// The project before the first edit of this message.
    turn_base: Option<(MessageId, Arc<Project>)>,
    show_end: Option<Task<()>>,
    look_end: Option<Task<()>>,
    pill_end: Option<Task<()>>,
    glow_start: Option<Task<()>>,
}

impl EventEmitter<Reveal> for AgentLayer {}

impl AgentLayer {
    /// An edit of the agent: `before` is the project without it.
    pub fn edited(
        &mut self,
        message_id: MessageId,
        before: Arc<Project>,
        after: &Project,
        video_id: VideoId,
        cx: &mut Context<Self>,
    ) {
        // A file that an earlier turn asked for is shown, but is no work of the running one.
        if [Turn::Working(message_id), Turn::Halted(message_id)].contains(&self.turn) {
            let base = self.turn_base.take().filter(|(of, _)| *of == message_id);
            self.turn_base = Some(base.unwrap_or_else(|| (message_id, before.clone())));
            self.glow_start = None;
        }
        self.replay(before, after, video_id, cx);
    }

    fn replay(
        &mut self,
        before: Arc<Project>,
        after: &Project,
        video_id: VideoId,
        cx: &mut Context<Self>,
    ) {
        let merged = self
            .show
            .as_ref()
            .filter(|show| show.since.elapsed() < MERGE_WINDOW)
            .and_then(|show| Some((show.base.clone()?, show.since, show.edits + 1)));
        let is_merged = merged.is_some();
        let (base, since, edits) = merged.unwrap_or_else(|| (before, Instant::now(), 1));

        match Show::of(base, after, video_id, edits, since) {
            Some(show) => self.start(show, cx),
            // The edits of one show took each other back.
            None if is_merged => {
                self.show = None;
                cx.notify();
            }
            None => {}
        }
    }

    fn start(&mut self, show: Show, cx: &mut Context<Self>) {
        let length = show.length();
        self.show = Some(show);
        // A view that does not animate learns the end from this.
        self.show_end = Some(later(length, |_, _| {}, cx));
        self.end_pill_later(cx);
        cx.notify();
    }

    pub fn set_turn(
        &mut self,
        turn: Turn,
        project: &Project,
        video_id: VideoId,
        cx: &mut Context<Self>,
    ) {
        if self.turn == turn {
            return;
        }
        self.turn = turn;
        if let Turn::Done(message_id) = turn {
            self.glow_later(message_id, project, video_id, cx);
        }
        self.end_pill_later(cx);
        cx.notify();
    }

    /// Everything the turn touched lights once, after its last edit was shown to the end.
    fn glow_later(
        &mut self,
        message_id: MessageId,
        project: &Project,
        video_id: VideoId,
        cx: &mut Context<Self>,
    ) {
        let base = self.turn_base.take().filter(|(of, _)| *of == message_id);
        let Some(mut glow) = base.and_then(|(_, base)| Show::touched(&base, project, video_id))
        else {
            return;
        };
        let wait = self.show.as_ref().map_or(Duration::ZERO, |show| {
            show.length().saturating_sub(show.since.elapsed())
        });
        self.glow_start = Some(later(
            wait,
            move |layer, cx| {
                glow.since = Instant::now();
                layer.start(glow, cx);
            },
            cx,
        ));
    }

    /// The items the person asked to see light once, where they are now.
    pub fn light(&mut self, video: &Video, items: &HashSet<Item>, cx: &mut Context<Self>) {
        let changes: Vec<ItemChange> = video
            .items()
            .into_iter()
            .filter(|item| items.contains(item))
            .filter_map(|item| {
                Some(ItemChange {
                    item,
                    kind: ChangeKind::Changed,
                    span: video.span(item)?,
                })
            })
            .collect();
        let first = changes.iter().min_by_key(|change| change.span.0).copied();
        if let Some((show, first)) = Show::glow(changes, false).zip(first) {
            self.glow_start = None;
            self.start(show, cx);
            cx.emit(Reveal(first.item, first.span.0));
        }
    }

    fn end_pill_later(&mut self, cx: &mut Context<Self>) {
        let is_over = !matches!(self.turn, Turn::Working(_)) && self.show.is_some();
        self.pill_end = is_over.then(|| later(PILL_STAYS, Self::close_pill, cx));
    }

    pub fn close_pill(&mut self, cx: &mut Context<Self>) {
        if let Some(show) = &mut self.show {
            show.has_pill = false;
            cx.notify();
        }
    }

    pub fn look(&mut self, frames: Vec<i64>, cx: &mut Context<Self>) {
        self.look = Some(Look {
            frames,
            since: Instant::now(),
        });
        self.look_end = None;
        cx.notify();
    }

    /// The frames are with the agent: the marks on them go.
    pub fn looked(&mut self, cx: &mut Context<Self>) {
        let Some(look) = &self.look else {
            return;
        };
        let left = LOOK_SHOWS.saturating_sub(look.since.elapsed());
        self.look_end = Some(later(left, |layer, _| layer.look = None, cx));
    }

    /// The person took over, or what was shown is gone from the screen.
    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.turn_base = None;
        self.glow_start = None;
        let had_look = self.look.take().is_some();
        if self.show.take().is_some() || had_look {
            cx.notify();
        }
    }
}

/// Changes the layer and draws it again when `wait` is over, unless the task is dropped first.
fn later(
    wait: Duration,
    change: impl FnOnce(&mut AgentLayer, &mut Context<AgentLayer>) + 'static,
    cx: &mut Context<AgentLayer>,
) -> Task<()> {
    cx.spawn(async move |layer, cx| {
        cx.background_executor().timer(wait).await;
        let _ = layer.update(cx, |layer, cx| {
            change(layer, cx);
            cx.notify();
        });
    })
}

/// The arrow of the agent with what it does. `is_flipped` puts the label on the left of the arrow.
pub fn cursor(
    (x, y): (f32, f32),
    label: Option<SharedString>,
    is_flipped: bool,
    opacity: f32,
) -> Div {
    let arrow = |name, color| {
        icon(name, px(CURSOR_SIZE), color)
            .absolute()
            .left(px(-CURSOR_TIP))
            .top(px(-CURSOR_TIP))
    };
    let label = label.map(|label| {
        div()
            .absolute()
            .top(px(LABEL_TOP))
            .map(|tag| {
                if is_flipped {
                    tag.right(px(0.0)).rounded_tr(px(2.0))
                } else {
                    tag.left(px(LABEL_LEFT)).rounded_tl(px(2.0))
                }
            })
            .h(px(LABEL_HEIGHT))
            .px(px(LABEL_PADDING))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .rounded(px(8.0))
            .bg(theme::agent())
            .shadow_md()
            .text_color(theme::background())
            .text_size(px(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label)
    });

    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .opacity(opacity)
        .child(arrow("cursor", theme::agent()))
        .child(arrow("cursor-edge", theme::background()))
        .children(label)
}

/// The place for the arrow in an area of this size, with room for its label under it.
pub fn keep_inside(
    (x, y): (f32, f32),
    (left, top): (f32, f32),
    (width, height): (f32, f32),
) -> (f32, f32) {
    let lowest = (height - CURSOR_MARGIN - LABEL_HEIGHT).max(top);

    (
        x.clamp(left, (width - CURSOR_MARGIN).max(left)),
        y.clamp(top, lowest),
    )
}

/// Whether a label right of the arrow would leave an area of this width.
pub fn is_label_flipped(label: &str, x: f32, width: f32) -> bool {
    let label_width = label.chars().count() as f32 * LABEL_LETTER + LABEL_PADDING * 2.0;

    x + LABEL_LEFT + label_width > width
}

/// The frames to look at for this change: the edge, seam or transition, or else the whole item.
pub fn changed_part(change: &ItemChange) -> (i64, i64) {
    match change.kind {
        ChangeKind::Cut { at, .. } | ChangeKind::Transition { at, .. } => (at, at),
        ChangeKind::Trimmed { from } if is_start_trimmed(change, from) => {
            (change.span.0, change.span.0)
        }
        ChangeKind::Trimmed { .. } => (change.span.1, change.span.1),
        _ => change.span,
    }
}

/// A clip keeps its place when its start is trimmed, so only the end of its block moves.
pub fn is_start_trimmed(change: &ItemChange, from: (i64, i64)) -> bool {
    !matches!(change.item, Item::Clip(_)) && change.span.0 != from.0
}

/// What the changes are, in a few words.
fn label(changes: &[ItemChange], edits: usize, before: &Video, video: &Video) -> SharedString {
    let shortened = before.duration() - video.duration();
    let is_cut = |change: &ItemChange| matches!(change.kind, ChangeKind::Cut { .. });
    // A cut takes words and titles with it: one edit with seams is named by them.
    if edits == 1 && changes.iter().any(is_cut) {
        return cut_label(changes, shortened, video.frame_rate).into();
    }

    let group = |change: &ItemChange| {
        let kind = match (change.item, change.kind) {
            // New words and changed words read as the same work.
            (Item::Caption(_) | Item::Title(_), ChangeKind::New) => ChangeKind::Changed,
            (_, kind) => kind,
        };
        (discriminant(&change.item), discriminant(&kind))
    };
    let first = changes[0];
    let is_clip = |change: &&ItemChange| matches!(change.item, Item::Clip(_));
    let clips = changes.iter().filter(is_clip).count();
    // The clips are listed first. What one edit of them took along does not name it.
    let changes = if edits == 1 && clips > 0 {
        &changes[..clips]
    } else {
        changes
    };
    let count = changes.len();
    if changes.iter().any(|change| group(change) != group(&first)) {
        return if edits > 1 {
            counted(
                edits,
                ["edit at once", "edits at once"],
                ["правка сразу", "правки сразу", "правок сразу"],
            )
        } else {
            counted(
                count,
                ["change", "changes"],
                ["изменение", "изменения", "изменений"],
            )
        }
        .into();
    }

    match (first.kind, first.item) {
        (ChangeKind::Cut { .. }, _) => cut_label(changes, shortened, video.frame_rate).into(),
        (ChangeKind::Trimmed { .. }, _) => {
            let grown: i64 = changes.iter().map(grown).sum();
            let sign = if grown < 0 { "−" } else { "+" };
            let seconds = seconds_text(video.frame_rate.frames_to_micros(grown.abs()));
            let trim = format!("{}, {sign}{seconds}", tr("Trim", "Обрезка"));
            times(&trim, count)
        }
        (ChangeKind::Transition { kind, .. }, _) => {
            let is_one_kind = changes.iter().all(|change| {
                matches!(change.kind, ChangeKind::Transition { kind: other, .. } if other == kind)
            });
            let name = TRANSITIONS
                .iter()
                .find(|(listed, _)| Some(*listed) == kind)
                .map(|(_, name)| name.text());
            let label = match name {
                _ if !is_one_kind => tr("Transitions", "Переходы").to_owned(),
                Some(name) => match Language::current() {
                    Language::English => format!("Transition “{name}”"),
                    Language::Russian => format!("Переход «{name}»"),
                },
                None => tr("Transition removed", "Переход убран").to_owned(),
            };
            times(&label, count)
        }
        (ChangeKind::Moved { .. }, item) => times(
            match item {
                Item::Clip(_) => tr("Clip moved", "Перенос клипа"),
                Item::Overlay(_) => tr("Overlay moved", "Перенос наложения"),
                Item::Title(_) => tr("Text moved", "Перенос текста"),
                Item::Caption(_) => tr("Captions moved", "Перенос субтитров"),
                Item::Music(_) => tr("Sound moved", "Перенос звука"),
                Item::Effect(_) => tr("Effect moved", "Перенос эффекта"),
            },
            count,
        ),
        (ChangeKind::Removed { .. }, item) => times(
            match item {
                Item::Clip(_) => tr("Clip removed", "Удаление клипа"),
                Item::Overlay(_) => tr("Overlay removed", "Удаление наложения"),
                Item::Title(_) => tr("Text removed", "Удаление текста"),
                Item::Caption(_) => tr("Captions removed", "Удаление субтитров"),
                Item::Music(_) => tr("Sound removed", "Удаление звука"),
                Item::Effect(_) => tr("Effect removed", "Удаление эффекта"),
            },
            count,
        ),
        (ChangeKind::New | ChangeKind::Changed, Item::Caption(_)) => format!(
            "{}, {}",
            tr("Captions", "Субтитры"),
            counted(count, ["phrase", "phrases"], ["фраза", "фразы", "фраз"])
        )
        .into(),
        (ChangeKind::New | ChangeKind::Changed, Item::Title(title_id)) => {
            let title = video.titles.iter().find(|title| title.title_id == title_id);
            match title.filter(|_| count == 1) {
                Some(title) => title_label(&title.text),
                None => format!(
                    "{}, {}",
                    tr("Text", "Текст"),
                    counted(
                        count,
                        ["title", "titles"],
                        ["надпись", "надписи", "надписей"]
                    )
                )
                .into(),
            }
        }
        (ChangeKind::New, item) => times(
            match item {
                Item::Clip(_) => tr("New clip", "Новый клип"),
                Item::Overlay(_) => tr("New overlay", "Новое наложение"),
                Item::Music(_) => tr("New sound", "Новый звук"),
                Item::Effect(_) => tr("New effect", "Новый эффект"),
                Item::Title(_) | Item::Caption(_) => tr("New text", "Новый текст"),
            },
            count,
        ),
        (ChangeKind::Changed, item) => times(
            match item {
                Item::Clip(_) if is_recolored(changes, before, video) => {
                    tr("Clip color", "Цвет клипа")
                }
                Item::Clip(_) => tr("Clip changed", "Клип изменён"),
                Item::Overlay(_) => tr("Overlay changed", "Наложение изменено"),
                Item::Music(_) => tr("Sound changed", "Звук изменён"),
                Item::Effect(_) => tr("Effect changed", "Эффект изменён"),
                Item::Title(_) | Item::Caption(_) => tr("Text changed", "Текст изменён"),
            },
            count,
        ),
    }
}

fn grown(change: &ItemChange) -> i64 {
    match change.kind {
        ChangeKind::Trimmed { from } => (change.span.1 - change.span.0) - (from.1 - from.0),
        _ => 0,
    }
}

/// How many of the same there are goes after the name.
fn times(name: &str, count: usize) -> SharedString {
    if count == 1 {
        name.to_owned().into()
    } else {
        format!("{name} ×{count}").into()
    }
}

/// `shortened` is by how many frames the video is shorter: a cut also takes the ends of clips and
/// whole ones.
fn cut_label(changes: &[ItemChange], shortened: i64, frame_rate: FrameRate) -> String {
    let mut between = 0;
    let mut places = HashSet::new();
    for change in changes {
        match (change.item, change.kind) {
            (_, ChangeKind::Cut { at, length }) if length > 0 => {
                between += length;
                places.insert(at);
            }
            (Item::Clip(_), ChangeKind::Trimmed { from }) => {
                let (start, end) = change.span;
                places.extend((from.0 < start).then_some(start));
                places.extend((from.1 > end).then_some(end));
            }
            (Item::Clip(_), ChangeKind::Removed { .. }) => {
                places.insert(change.span.0);
            }
            _ => {}
        }
    }
    if between == 0 {
        return tr("Split", "Разрез").to_owned();
    }
    let gone = if shortened > 0 { shortened } else { between };
    let seconds = seconds_text(frame_rate.frames_to_micros(gone));
    if places.len() == 1 {
        return format!("{}, −{seconds}", tr("Cut", "Вырезано"));
    }
    let places = counted(
        places.len(),
        ["place", "places"],
        ["место", "места", "мест"],
    );

    format!("{}, {places}, −{seconds}", tr("Pauses", "Паузы"))
}

fn counted(count: usize, english: [&'static str; 2], russian: [&'static str; 3]) -> String {
    let word = match Language::current() {
        Language::English => english[usize::from(count != 1)],
        Language::Russian => plural(count as u64, russian),
    };

    format!("{count} {word}")
}

fn seconds_text(micros: i64) -> String {
    let tenths = (micros + MICROS_PER_TENTH / 2) / MICROS_PER_TENTH;

    format!(
        "{} {}",
        decimal(format!("{}.{}", tenths / 10, tenths % 10)),
        tr("s", "с")
    )
}

fn title_label(text: &str) -> SharedString {
    let text = text.replace('\n', " ");
    let mut shown: String = text.chars().take(LABEL_TEXT_CHARS).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }

    match Language::current() {
        Language::English => format!("Text “{shown}”"),
        Language::Russian => format!("Текст «{shown}»"),
    }
    .into()
}

fn is_recolored(changes: &[ItemChange], before: &Video, video: &Video) -> bool {
    changes.iter().any(|change| {
        let Item::Clip(clip_id) = change.item else {
            return false;
        };
        let clip = |video: &Video| {
            let clip = video.clips.iter().find(|clip| clip.clip_id == clip_id);
            clip.map(|clip| (clip.color, clip.filter))
        };
        clip(before) != clip(video)
    })
}
