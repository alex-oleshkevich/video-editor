use std::collections::HashMap;
use std::sync::Arc;

use editor_agent::{
    SaidWord, Spoken, Waste, cut_said, cut_waste, merged, phrase_starts, said_words, waste,
};
use editor_core::{Clip, MediaId, Operation, VideoId};
use gpui::{
    AnyElement, Context, Div, FocusHandle, IntoElement, ListAlignment, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Task, Window, accesskit::Role, actions, div, list, prelude::*, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};

use super::panel::labelled_slider;
use crate::cut;
use crate::language::{Language, tr};
use crate::parts::{Slider, plain_button, quiet_button, wide_button};
use crate::session::{Panel, Session};
use crate::theme;

pub const KEY_CONTEXT: &str = "SpeechText";

const OVERDRAW: f32 = 200.0;
const MIN_PAUSE_MS: (i64, i64) = (200, 2000);
const KEEP_MS: (i64, i64) = (0, 500);
const DEFAULT_PAUSE_MS: i64 = 600;
const DEFAULT_KEEP_MS: i64 = 150;
const SLIDER_STEP_MS: i64 = 50;
const SHOWN_WORDS: usize = 24;
const SETTINGS_HEIGHT: f32 = 240.0;

actions!(
    speech,
    [
        NextWord,
        PreviousWord,
        ExtendNext,
        ExtendPrevious,
        NextPhrase,
        PreviousPhrase,
        CutSpoken,
        ClearSpoken,
    ]
);

pub struct SpeechTab {
    session: gpui::Entity<Session>,
    is_open: bool,
    pause_ms: i64,
    keep_ms: i64,
    /// What the data was read for: a change of the clips or of a setting reads it again.
    read: Option<(VideoId, Vec<Clip>, i64, i64, bool)>,
    data: Option<Arc<Data>>,
    reading: Option<Task<()>>,
    /// The first and the last chosen word; the second moves with the keyboard and the mouse.
    chosen: Option<(usize, usize)>,
    list: ListState,
    focus: FocusHandle,
    _changed: Subscription,
}

struct Data {
    spoken: HashMap<MediaId, Spoken>,
    words: Vec<SaidWord>,
    /// The number of the first word of each phrase.
    phrases: Vec<usize>,
    waste: Waste,
    /// A source with sound has no transcript yet.
    is_missing: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    Pauses,
    Fillers,
    Repeats,
    All,
}

impl Data {
    fn ranges(&self, kind: Kind) -> Vec<(i64, i64)> {
        let waste = &self.waste;
        match kind {
            Kind::Pauses => waste.pauses.clone(),
            Kind::Fillers => waste.fillers.clone(),
            Kind::Repeats => waste.repeats.clone(),
            Kind::All => waste.all.clone(),
        }
    }

    fn count(&self, kind: Kind) -> usize {
        match kind {
            Kind::Pauses => self.waste.pauses.len(),
            Kind::Fillers => self.words.iter().filter(|word| word.is_filler).count(),
            Kind::Repeats => self.waste.repeats.len(),
            Kind::All => 0,
        }
    }
}

impl SpeechTab {
    pub fn new(session: gpui::Entity<Session>, cx: &mut Context<Self>) -> Self {
        Self {
            _changed: cx.observe(&session, |tab, _, cx| {
                tab.refresh(cx);
                cx.notify();
            }),
            session,
            is_open: false,
            pause_ms: DEFAULT_PAUSE_MS,
            keep_ms: DEFAULT_KEEP_MS,
            read: None,
            data: None,
            reading: None,
            chosen: None,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
        }
    }

    pub fn set_open(&mut self, is_open: bool, cx: &mut Context<Self>) {
        if self.is_open == is_open {
            return;
        }
        self.is_open = is_open;
        // Speech may have been recognised since the tab was last open.
        self.read = None;
        self.refresh(cx);
        self.show_on_timeline(cx);
    }

    /// Speech was recognised: what was read is out of date.
    pub fn reread(&mut self, cx: &mut Context<Self>) {
        self.read = None;
        self.refresh(cx);
    }

    /// True when a source with sound has no transcript, and while nothing was read yet.
    pub fn needs_recognition(&self) -> bool {
        self.data.as_ref().is_some_and(|data| data.is_missing)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if !self.is_open || session.panel() != Some(Panel::Captions) {
            return;
        }
        let video = session.video();
        let wanted = (
            session.video_id(),
            video.clips.clone(),
            self.pause_ms,
            self.keep_ms,
            self.is_locked(cx),
        );
        if self.read.as_ref() == Some(&wanted) {
            return;
        }
        let (folder, project) = (session.folder().to_owned(), session.project().clone());
        let (video_id, pause_micros, keep_micros) = (wanted.0, wanted.2 * 1000, wanted.3 * 1000);
        self.read = Some(wanted);
        self.chosen = None;
        self.reading = Some(cx.spawn(async move |tab, cx| {
            let data = cx
                .background_spawn(async move {
                    let (spoken, is_missing) =
                        cut::spoken(&folder, &project, video_id, pause_micros, keep_micros);
                    let words = said_words(&project, video_id, &spoken).unwrap_or_default();
                    let phrases = project
                        .video(video_id)
                        .map_or_else(Vec::new, |video| phrase_starts(&words, video.frame_rate));
                    Data {
                        phrases,
                        waste: waste(&project, video_id, &spoken, &words, keep_micros),
                        spoken,
                        words,
                        is_missing,
                    }
                })
                .await;
            let _ = tab.update(cx, |tab, cx| {
                let top = tab.list.logical_scroll_top();
                tab.list.reset(data.phrases.len());
                tab.list.scroll_to(top);
                tab.data = Some(Arc::new(data));
                tab.show_on_timeline(cx);
                cx.notify();
            });
        }));
    }

    /// Hatches on the timeline what the buttons and the Delete key would take out.
    fn show_on_timeline(&self, cx: &mut Context<Self>) {
        let is_shown = self.is_open && !self.is_locked(cx);
        let ranges = self.data.as_ref().filter(|_| is_shown).map(|data| {
            let mut ranges = data.ranges(Kind::All);
            if let Some(Operation::CutRanges { ranges: chosen, .. }) = self.cut_of_chosen(cx) {
                ranges.extend(chosen);
            }
            Arc::<[(i64, i64)]>::from(merged(ranges))
        });
        self.session.update(cx, |session, cx| {
            if session.hatched != ranges {
                session.hatched = ranges;
                cx.notify();
            }
        });
    }

    fn chosen_words(&self) -> Option<&[SaidWord]> {
        let (anchor, head) = self.chosen?;
        self.data
            .as_ref()?
            .words
            .get(anchor.min(head)..=anchor.max(head))
    }

    fn cut_of_chosen(&self, cx: &gpui::App) -> Option<Operation> {
        let session = self.session.read(cx);
        let data = self.data.as_ref()?;
        let words = self.chosen_words()?;
        cut_said(session.project(), session.video_id(), &data.spoken, words).ok()
    }

    fn choose(&mut self, word: usize, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let Some(said) = data.words.get(word) else {
            return;
        };
        let anchor = match self.chosen {
            Some((anchor, _)) if extend => anchor,
            _ => word,
        };
        self.chosen = Some((anchor, word));
        let row = data.phrases.partition_point(|&first| first <= word);
        self.list.scroll_to_reveal_item(row.saturating_sub(1));
        let playback = self.session.read(cx).playback.clone();
        playback.update(cx, |playback, cx| playback.seek(said.start, window, cx));
        self.show_on_timeline(cx);
        cx.notify();
    }

    fn step(&mut self, by: isize, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.data.as_ref().map_or(0, |data| data.words.len());
        let word = match self.chosen {
            Some((_, head)) => head.saturating_add_signed(by),
            None => 0,
        };
        if last > 0 {
            self.choose(word.min(last - 1), extend, window, cx);
        }
    }

    fn step_phrase(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let head = self.chosen.map_or(0, |(_, head)| head);
        let row = data.phrases.partition_point(|&first| first <= head);
        let row = row
            .saturating_sub(1)
            .saturating_add_signed(by)
            .min(data.phrases.len().saturating_sub(1));
        if let Some(&first) = data.phrases.get(row) {
            self.choose(first, false, window, cx);
        }
    }

    fn choose_phrase(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let Some(&first) = data.phrases.get(row) else {
            return;
        };
        let end = data.phrases.get(row + 1).copied();
        self.choose(first, false, window, cx);
        self.choose(end.unwrap_or(data.words.len()) - 1, true, window, cx);
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if self.chosen.is_none() {
            // Escape then does what it does everywhere.
            cx.propagate();
            return;
        }
        self.chosen = None;
        self.show_on_timeline(cx);
        cx.notify();
    }

    fn apply(&mut self, operation: Option<Operation>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = operation else {
            return;
        };
        self.chosen = None;
        self.session
            .update(cx, |session, cx| session.apply(operation, window, cx));
    }

    fn cut_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let operation = self.cut_of_chosen(cx);
        self.apply(operation, window, cx);
    }

    fn remove(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let operation = self
            .data
            .as_ref()
            .and_then(|data| cut_waste(session.project(), session.video_id(), data.ranges(kind)));
        self.apply(operation, window, cx);
    }

    fn is_locked(&self, cx: &gpui::App) -> bool {
        let session = self.session.read(cx);
        let probe = Operation::CutRanges {
            video_id: session.video_id(),
            ranges: vec![(0, 1)],
        };
        probe.locked_track(session.video()).is_some()
    }

    fn seconds(&self, ranges: &[(i64, i64)], cx: &gpui::App) -> String {
        let video = self.session.read(cx).video();
        let frames: i64 = ranges.iter().map(|(from, to)| to - from).sum();
        seconds_text(video.frame_rate.frames_to_micros(frames) / 1000)
    }

    fn summary(&self, data: &Data, is_locked: bool, cx: &mut Context<Self>) -> Div {
        let rows = [
            (Kind::Pauses, tr("Pauses", "Паузы")),
            (
                Kind::Fillers,
                tr("\u{201c}Um\u{201d}, \u{201c}well\u{201d}", "«Э-э», «ну»"),
            ),
            (Kind::Repeats, tr("Repeats", "Повторы")),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (kind, name))| {
            let count = data.count(kind);
            let is_off = count == 0 || is_locked;
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().flex_1().child(name))
                .child(div().text_color(theme::muted()).child(format!(
                    "{count} · {}",
                    self.seconds(&merged(data.ranges(kind)), cx)
                )))
                .child(
                    quiet_button(("remove-kind", index), tr("Remove", "Убрать"))
                        .mx_0()
                        .when(is_off, |button| button.opacity(0.4))
                        .on_click(cx.listener(move |tab, _, window, cx| {
                            tab.remove(kind, window, cx);
                        })),
                )
        });

        div()
            .px(px(16.0))
            .pb(px(8.0))
            .border_b_1()
            .border_color(theme::track())
            .children(rows)
    }

    fn phrase_row(&mut self, row: usize, cx: &mut Context<Self>) -> AnyElement {
        let (Some(data), Some(&first)) = (
            self.data.clone(),
            self.data.as_ref().and_then(|data| data.phrases.get(row)),
        ) else {
            return div().into_any_element();
        };
        let end = data
            .phrases
            .get(row + 1)
            .copied()
            .unwrap_or(data.words.len());
        let video = self.session.read(cx).video();
        let rate = video.frame_rate;
        let seconds = rate.frames_to_micros(data.words[first].start) / 1_000_000;
        let chosen = self
            .chosen
            .map(|(anchor, head)| anchor.min(head)..=anchor.max(head));

        let mut chips: Vec<AnyElement> = Vec::new();
        for index in first..end {
            let word = &data.words[index];
            let is_chosen = chosen.as_ref().is_some_and(|words| words.contains(&index));
            let is_marked = word.is_filler || word.is_repeat;
            chips.push(
                div()
                    .id(("word", index))
                    .px(px(2.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .when(is_marked, |chip| {
                        chip.underline().text_color(theme::muted())
                    })
                    .when(is_chosen, |chip| {
                        chip.bg(theme::accent()).text_color(theme::white())
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |tab, event: &MouseDownEvent, window, cx| {
                            window.focus(&tab.focus, cx);
                            tab.choose(index, event.modifiers.shift, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |tab, event: &MouseMoveEvent, window, cx| {
                        let is_new = tab.chosen.is_some_and(|(_, head)| head != index);
                        if event.dragging() && is_new {
                            tab.choose(index, true, window, cx);
                        }
                    }))
                    .child(word.text.trim().to_owned())
                    .into_any_element(),
            );

            // The pause that follows this word.
            let next = data
                .words
                .get(index + 1)
                .map_or(i64::MAX, |next| next.start);
            let after = data
                .waste
                .pauses
                .iter()
                .filter(|&&(from, _)| from >= word.end && from < next);
            for &pause in after {
                chips.push(
                    div()
                        .px(px(6.0))
                        .rounded(px(6.0))
                        .bg(theme::raised())
                        .text_size(px(11.0))
                        .text_color(theme::muted())
                        .child(self.seconds(&[pause], cx))
                        .into_any_element(),
                );
            }
        }

        div()
            .flex()
            .items_start()
            .w_full()
            .gap(px(12.0))
            .px(px(16.0))
            .py(px(6.0))
            .child(
                plain_button(
                    ("spoken-phrase", row),
                    tr("Select the phrase", "Выбрать фразу"),
                )
                .w(px(28.0))
                .text_size(px(11.0))
                .line_height(px(20.0))
                .text_color(theme::muted())
                .on_click(cx.listener(move |tab, _, window, cx| {
                    window.focus(&tab.focus, cx);
                    tab.choose_phrase(row, window, cx);
                }))
                .child(crate::parts::clock_text(seconds)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(2.0))
                    .gap_y(px(4.0))
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .children(chips),
            )
            .into_any_element()
    }

    /// The settings of the cuts, and the chosen words.
    pub fn properties(&mut self, cx: &mut Context<Self>) -> Div {
        let chosen = self.chosen_words().map(|words| {
            let mut text: Vec<&str> = words
                .iter()
                .take(SHOWN_WORDS)
                .map(|word| word.text.trim())
                .collect();
            if words.len() > SHOWN_WORDS {
                text.push("…");
            }
            text.join(" ")
        });
        let is_locked = self.is_locked(cx);
        let chosen = chosen.map(|text| {
            let removed = match self.cut_of_chosen(cx) {
                Some(Operation::CutRanges { ranges, .. }) => self.seconds(&ranges, cx),
                _ => seconds_text(0),
            };
            let with_it = match Language::current() {
                Language::English => format!("{removed} of video go with it"),
                Language::Russian => format!("Вместе с этим уйдёт {removed} видео"),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().child(tr("Selected", "Выбрано")))
                .child(div().text_color(theme::muted()).child(text))
                .child(div().text_color(theme::muted()).child(with_it))
                .child(
                    wide_button("cut-spoken", tr("Cut from the video", "Вырезать из видео"))
                        .when(is_locked, |button| button.opacity(0.4))
                        .on_click(cx.listener(|tab, _, window, cx| tab.cut_chosen(window, cx)))
                        .child(tr("Cut from the video", "Вырезать из видео"))
                        .child(div().text_color(theme::muted()).child("Del")),
                )
        });

        let slider = |id: &'static str,
                      label: &'static str,
                      value: i64,
                      (low, high): (i64, i64),
                      set: fn(&mut Self, i64),
                      cx: &mut Context<Self>| {
            let tab = cx.weak_entity();
            let share = (value - low) as f32 / (high - low) as f32;
            let slider = Slider::new(id, label, share, move |share, _, _, cx| {
                let _ = tab.update(cx, |tab, cx| {
                    let millis = low + (share * (high - low) as f32) as i64;
                    set(tab, millis / SLIDER_STEP_MS * SLIDER_STEP_MS);
                    tab.refresh(cx);
                    cx.notify();
                });
            });
            labelled_slider(label, setting_text(value), slider)
        };
        let longer = slider(
            "pause-longer",
            tr("Longer than", "Длиннее"),
            self.pause_ms,
            MIN_PAUSE_MS,
            |tab, millis| tab.pause_ms = millis,
            cx,
        );
        let keep = slider(
            "pause-keep",
            tr("Keep", "Оставлять"),
            self.keep_ms,
            KEEP_MS,
            |tab, millis| tab.keep_ms = millis,
            cx,
        );

        div()
            .px(px(16.0))
            .pt(px(8.0))
            .flex()
            .flex_col()
            .gap(px(16.0))
            .children(chosen)
            .child(div().child(tr("Pauses", "Паузы")))
            .child(longer)
            .child(keep)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme::muted())
                    .child(tr(
                        "Words are never clipped. One undo brings everything back",
                        "Слова не обрезаются. Всё можно вернуть одной отменой",
                    )),
            )
    }
}

/// "0,9 с": tenths of a second, with the comma Russian writes.
fn seconds_text(millis: i64) -> String {
    let tenths = (millis + 50) / 100;
    spelled(tenths / 10, (tenths % 10).to_string())
}

/// A setting moves in steps of hundredths, so "0,15 с" is shown whole.
fn setting_text(millis: i64) -> String {
    let hundredths = format!("{:02}", millis % 1000 / 10);
    let part = hundredths.strip_suffix('0').unwrap_or(&hundredths);
    spelled(millis / 1000, part.to_owned())
}

fn spelled(whole: i64, part: String) -> String {
    match Language::current() {
        Language::English => format!("{whole}.{part} s"),
        Language::Russian => format!("{whole},{part} с"),
    }
}

impl Render for SpeechTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = |text: &'static str| {
            div()
                .px(px(16.0))
                .py(px(12.0))
                .text_color(theme::muted())
                .child(text)
        };
        let Some(data) = self.data.clone() else {
            return div().child(note(tr("Reading the speech…", "Читаю речь…")));
        };
        if data.words.is_empty() {
            let text = if data.is_missing {
                ""
            } else {
                tr("There is no speech in the video", "В видео нет речи")
            };
            return div().child(note(text));
        }

        let is_locked = self.is_locked(cx);
        let all = merged(data.ranges(Kind::All));
        let all_label = if all.is_empty() {
            tr("Nothing to remove", "Лишнего нет").to_owned()
        } else {
            let removed = self.seconds(&all, cx);
            match Language::current() {
                Language::English => format!("Remove everything extra: {removed}"),
                Language::Russian => format!("Убрать всё лишнее: {removed}"),
            }
        };
        let rows = list(
            self.list.clone(),
            cx.processor(|tab, row, _, cx| tab.phrase_row(row, cx)),
        )
        .size_full();

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.summary(&data, is_locked, cx))
            .when(is_locked, |tab| {
                tab.child(note(tr(
                    "The video track is locked. Unlock it to cut",
                    "Дорожка видео заблокирована. Разблокируйте её, чтобы резать",
                )))
            })
            .child(
                div()
                    .id("spoken")
                    .role(Role::Group)
                    .aria_label(tr(
                        "Words of the video. Arrows choose, Delete cuts",
                        "Слова видео. Стрелки выбирают, Delete вырезает",
                    ))
                    .track_focus(&self.focus)
                    .key_context(KEY_CONTEXT)
                    .on_action(cx.listener(|tab, _: &NextWord, window, cx| {
                        tab.step(1, false, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &PreviousWord, window, cx| {
                        tab.step(-1, false, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &ExtendNext, window, cx| {
                        tab.step(1, true, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &ExtendPrevious, window, cx| {
                        tab.step(-1, true, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &NextPhrase, window, cx| {
                        tab.step_phrase(1, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &PreviousPhrase, window, cx| {
                        tab.step_phrase(-1, window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &CutSpoken, window, cx| {
                        tab.cut_chosen(window, cx);
                    }))
                    .on_action(cx.listener(|tab, _: &ClearSpoken, _, cx| tab.clear(cx)))
                    .focus_visible(|style| style.border_1().border_color(theme::accent()))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(rows)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::vertical(&self.list).mode(ScrollbarMode::Always)),
                    ),
            )
            .child(
                div().px(px(16.0)).py(px(12.0)).child(
                    wide_button("remove-all", all_label.clone())
                        .when(all.is_empty() || is_locked, |button| button.opacity(0.4))
                        .on_click(cx.listener(|tab, _, window, cx| {
                            tab.remove(Kind::All, window, cx);
                        }))
                        .child(all_label),
                ),
            )
    }
}

/// The settings under the words.
pub struct SpeechProperties {
    tab: gpui::Entity<SpeechTab>,
    _changed: Subscription,
}

impl SpeechProperties {
    pub fn new(tab: gpui::Entity<SpeechTab>, cx: &mut Context<Self>) -> Self {
        Self {
            _changed: cx.observe(&tab, |_, _, cx| cx.notify()),
            tab,
        }
    }
}

impl Render for SpeechProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let properties = self.tab.update(cx, |tab, cx| tab.properties(cx));

        div()
            .id("speech-properties")
            .flex_none()
            .max_h(px(SETTINGS_HEIGHT))
            .overflow_y_scroll()
            .border_t_1()
            .border_color(theme::line())
            .child(properties)
    }
}
