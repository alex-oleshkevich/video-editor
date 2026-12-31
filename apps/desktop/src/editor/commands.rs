//! Every command of the editor once: its keys, its names and when it can be done. The key
//! bindings, the list of shortcuts and the command palette all read this.

use editor_core::{Edge, MusicId, Operation, TrackKind};
use gpui::{
    Action, App, Context, KeyBinding, KeyBindingContextPredicate, Keystroke, SharedString, Window,
};
use gpui_component::kbd::Kbd;

use super::clip_properties::{keyframe_at_playhead, point_at_playhead};
use super::timeline::{CutBy, toggled_fade, track_list};
use super::track_heads::{add_track, set_track, track_name};
use super::{
    CHAT_CONTEXT, ClearRange, CopyItems, CopySettings, CutItems, DeleteClip, DuplicateItems,
    EDITING_KEYS, EditTextByEnter, EditorView, FitTimeline, FreezeFrame, GoToEnd, GoToStart,
    ImportFiles, JoinPhrases, KEY_CONTEXT, LeapBack, LeapForward, MuteItems, NextCut, OpenExport,
    PasteItems, Pause, PlaceOverVideo, Play, PlayBack, PreviousCut, RangeEnd, RangeStart, Redo,
    ReplaceSource, STEP_KEYS, SelectAbove, SelectAll, SelectBelow, SelectNext, SelectPrevious,
    ShowPalette, ShowShortcuts, SplitClip, SplitSideBySide, SplitStacked, StepBack, StepForward,
    ToggleAgent, ToggleFullScreen, ToggleMarker, ToggleMaterials, TogglePlayback, ToggleProperties,
    ToggleRange, ToggleSnapping, ToggleTimeline, TrimEnd, TrimStart, Undo, ZoomIn, ZoomOut, crop,
    toggle_playback,
};
use crate::language::tr;
use crate::parts::SlidePhase;
use crate::session::{Panel, Session};

pub const MATERIALS_KEYS: &[&str] = &["secondary-1"];
pub const PROPERTIES_KEYS: &[&str] = &["secondary-2"];
pub const TIMELINE_KEYS: &[&str] = &["secondary-3"];
pub const AGENT_KEYS: &[&str] = &["secondary-4"];

type Do = fn(&mut EditorView, &mut Window, &mut Context<EditorView>);

#[derive(Clone, Copy)]
pub enum TrackChange {
    Sound,
    Lock,
    Rename,
    Delete,
}

pub enum Run {
    Action(Box<dyn Action>),
    Do(Do),
    Track(TrackKind, u32, TrackChange),
}

/// What must be there for a command to do something.
#[derive(Clone, Copy, PartialEq)]
pub enum Need {
    Nothing,
    Selection,
    SelectionOrRange,
    Range,
    /// Two picked clips that can share one screen.
    Pair,
    Clip,
    Clips,
    Cut,
    Splittable,
    /// A selected phrase with another after it.
    Joinable,
    PlainSpeed,
    Text,
    Undo,
    Redo,
    Copied,
    /// A sound that takes a volume point under the playhead.
    PointPlace,
    /// A picture that takes a keyframe under the playhead.
    KeyframePlace,
    /// One item with sound.
    Sounding,
    /// Only the control that has the focus does it.
    Focused,
    /// The same, and there must be a video to lie over.
    FocusedOverVideo,
}

pub struct Command {
    english: &'static str,
    russian: &'static str,
    /// The track it is about.
    of: Option<SharedString>,
    pub icon: &'static str,
    /// As GPUI reads them; the first is bound first.
    pub keys: &'static [&'static str],
    context: &'static str,
    pub run: Run,
    need: Need,
}

fn keyed(
    action: impl Action,
    (english, russian): (&'static str, &'static str),
    icon: &'static str,
    keys: &'static [&'static str],
    context: &'static str,
    need: Need,
) -> Command {
    Command {
        english,
        russian,
        of: None,
        icon,
        keys,
        context,
        run: Run::Action(Box::new(action)),
        need,
    }
}

fn unkeyed(
    run: Do,
    (english, russian): (&'static str, &'static str),
    icon: &'static str,
    need: Need,
) -> Command {
    Command {
        english,
        russian,
        of: None,
        icon,
        keys: &[],
        context: KEY_CONTEXT,
        run: Run::Do(run),
        need,
    }
}

// One command to a line reads as the table it is.
#[rustfmt::skip]
pub fn table() -> Vec<Command> {
    use Need::{Clip, Clips, Copied, Nothing, Selection};
    let (edit, step, anywhere) = (EDITING_KEYS, STEP_KEYS, KEY_CONTEXT);

    vec![
        keyed(ShowPalette, ("Command palette", "Палитра команд"), "search", &["secondary-k", "secondary-shift-p"], anywhere, Nothing),
        keyed(TogglePlayback, ("Play or pause", "Играть или пауза"), "play", &["space"], edit, Nothing),
        keyed(PlayBack, ("Back a second", "Назад на секунду"), "previous-cut", &["j"], edit, Nothing),
        keyed(Pause, ("Pause", "Пауза"), "pause", &["k"], edit, Nothing),
        keyed(Play, ("Play", "Играть"), "play", &["l"], edit, Nothing),
        keyed(StepBack, ("One frame back", "На кадр назад"), "back", &["left"], step, Nothing),
        keyed(StepForward, ("One frame forward", "На кадр вперёд"), "chevron-right", &["right"], step, Nothing),
        keyed(LeapBack, ("Ten frames back", "На десять кадров назад"), "back", &["shift-left"], step, Nothing),
        keyed(LeapForward, ("Ten frames forward", "На десять кадров вперёд"), "chevron-right", &["shift-right"], step, Nothing),
        keyed(PreviousCut, ("Previous cut", "К предыдущему стыку"), "previous-cut", &["up"], step, Nothing),
        keyed(NextCut, ("Next cut", "К следующему стыку"), "next-cut", &["down"], step, Nothing),
        keyed(GoToStart, ("Go to the start", "В начало"), "previous-cut", &["home"], edit, Nothing),
        keyed(GoToEnd, ("Go to the end", "В конец"), "next-cut", &["end"], edit, Nothing),
        keyed(SelectPrevious, ("Select the item before", "Выделить предыдущий элемент"), "back", &["alt-left"], step, Nothing),
        keyed(SelectNext, ("Select the item after", "Выделить следующий элемент"), "chevron-right", &["alt-right"], step, Nothing),
        keyed(SelectAbove, ("Select on the track above", "Выделить на дорожке выше"), "chevron-down", &["alt-up"], step, Nothing),
        keyed(SelectBelow, ("Select on the track below", "Выделить на дорожке ниже"), "chevron-down", &["alt-down"], step, Nothing),
        keyed(SelectAll, ("Select all", "Выделить всё"), "check", &["secondary-a"], edit, Nothing),
        keyed(SplitClip, ("Split at the playhead", "Разрезать на бегунке"), "split", &["s", "secondary-b"], edit, Need::Splittable),
        keyed(JoinPhrases, ("Join with the next", "Соединить со следующей"), "merge", &[], edit, Need::Joinable),
        keyed(TrimStart, ("Trim start to the playhead", "Обрезать начало до бегунка"), "split", &["q"], edit, Clips),
        keyed(TrimEnd, ("Trim end to the playhead", "Обрезать конец до бегунка"), "split", &["w"], edit, Clips),
        keyed(FreezeFrame, ("Freeze frame", "Стоп-кадр"), "pause", &["shift-f"], edit, Clip),
        keyed(DeleteClip, ("Delete", "Удалить"), "trash", &["delete", "backspace"], edit, Need::SelectionOrRange),
        keyed(CopyItems, ("Copy", "Копировать"), "copy", &["secondary-c"], edit, Selection),
        keyed(CutItems, ("Cut", "Вырезать"), "copy", &["secondary-x"], edit, Selection),
        keyed(PasteItems, ("Paste at the playhead", "Вставить на бегунке"), "copy", &["secondary-v"], edit, Copied),
        keyed(DuplicateItems, ("Duplicate", "Дублировать"), "copy", &["secondary-d"], edit, Selection),
        keyed(CopySettings, ("Copy settings to selected clips", "Настройки на выбранные клипы"), "copy", &["secondary-shift-c"], edit, Clip),
        keyed(ReplaceSource, ("Replace source with the chosen file", "Заменить исходник выбранным файлом"), "media", &["secondary-shift-r"], edit, Need::Focused),
        keyed(PlaceOverVideo, ("Put the chosen file over the video", "Поставить выбранный файл поверх видео"), "media", &[], edit, Need::FocusedOverVideo),
        keyed(MuteItems, ("Sound of the selected clips on or off", "Звук выбранных клипов вкл/выкл"), "volume", &[], anywhere, Selection),
        keyed(SplitStacked, ("Two clips on one screen: above and below", "Два клипа в кадре: сверху и снизу"), "split", &[], anywhere, Need::Pair),
        keyed(SplitSideBySide, ("Two clips on one screen: side by side", "Два клипа в кадре: рядом"), "split", &[], anywhere, Need::Pair),
        keyed(ToggleRange, ("Range tool", "Инструмент «Отрезок»"), "range", &["r"], edit, Clips),
        keyed(RangeStart, ("Start the range at the playhead", "Начало отрезка на бегунке"), "range", &["i"], edit, Clips),
        keyed(RangeEnd, ("End the range at the playhead", "Конец отрезка на бегунке"), "range", &["o"], edit, Clips),
        keyed(ClearRange, ("Clear the range", "Снять отрезок"), "close", &[], edit, Need::Range),
        keyed(ToggleMarker, ("Marker on or off", "Поставить или снять метку"), "bookmark", &["m"], edit, Nothing),
        keyed(Undo, ("Undo", "Отменить"), "undo", &["secondary-z"], edit, Need::Undo),
        keyed(Redo, ("Redo", "Повторить"), "redo", &["secondary-shift-z", "secondary-y"], edit, Need::Redo),
        keyed(ToggleMaterials, ("Materials on or off", "Материалы: показать или скрыть"), "panel-left", MATERIALS_KEYS, anywhere, Nothing),
        keyed(ToggleProperties, ("Properties on or off", "Свойства: показать или скрыть"), "sliders", PROPERTIES_KEYS, anywhere, Nothing),
        keyed(ToggleTimeline, ("Timeline on or off", "Таймлайн: показать или скрыть"), "panel-bottom", TIMELINE_KEYS, anywhere, Nothing),
        keyed(ToggleAgent, ("Agent on or off", "Агент: показать или скрыть"), "chat", AGENT_KEYS, anywhere, Nothing),
        keyed(ToggleSnapping, ("Snapping on or off", "Прилипание вкл/выкл"), "magnet", &["n"], edit, Nothing),
        keyed(FitTimeline, ("Fit the video in the timeline", "Вписать ролик в таймлайн"), "fit", &["shift-z"], edit, Nothing),
        keyed(ZoomIn, ("Zoom in the timeline", "Увеличить таймлайн"), "plus", &["secondary-="], anywhere, Nothing),
        keyed(ZoomOut, ("Zoom out the timeline", "Уменьшить таймлайн"), "minus", &["secondary--"], anywhere, Nothing),
        keyed(ToggleFullScreen, ("Full screen", "Во весь экран"), "full-screen", &["f"], edit, Nothing),
        keyed(ImportFiles, ("Add files", "Добавить файлы"), "folder", &["secondary-i"], anywhere, Nothing),
        keyed(OpenExport, ("Export", "Экспорт"), "download", &["secondary-e"], anywhere, Clips),
        keyed(ShowShortcuts, ("Keyboard shortcuts", "Горячие клавиши"), "settings", &["?", "f1"], edit, Nothing),
        unkeyed(|editor, window, cx| editor.preview.update(cx, |preview, cx| preview.edit_selected(window, cx)), ("Edit the text", "Изменить текст"), "text", Need::Text),
        unkeyed(|editor, window, cx| editor.timeline.update(cx, |timeline, cx| timeline.cut_by(CutBy::Scenes, window, cx)), ("Cut by scene", "Монтаж по сценам"), "film", Clips),
        unkeyed(|editor, window, cx| editor.timeline.update(cx, |timeline, cx| timeline.cut_by(CutBy::Beats, window, cx)), ("Cut by beat", "Монтаж под бит"), "sound", Clips),
        unkeyed(|editor, window, cx| add_track(&editor.session, TrackKind::Text, window, cx), ("Add a text track", "Добавить дорожку текста"), "plus", Nothing),
        unkeyed(|editor, window, cx| add_track(&editor.session, TrackKind::Music, window, cx), ("Add a sound track", "Добавить дорожку звука"), "plus", Nothing),
        unkeyed(|editor, window, cx| editor.apply_found(point_at_playhead, window, cx), ("Volume point at the playhead", "Точка громкости на бегунке"), "sound", Need::PointPlace),
        unkeyed(|editor, window, cx| editor.apply_found(keyframe_at_playhead, window, cx), ("Keyframe at the playhead", "Ключевой кадр на бегунке"), "bookmark", Need::KeyframePlace),
        unkeyed(|editor, window, cx| editor.apply_found(|session, _| toggled_fade(session, Edge::Start), window, cx), ("Fade in on or off", "Нарастание в начале вкл/выкл"), "sound", Need::Sounding),
        unkeyed(|editor, window, cx| editor.apply_found(|session, _| toggled_fade(session, Edge::End), window, cx), ("Fade out on or off", "Затухание в конце вкл/выкл"), "sound", Need::Sounding),
        unkeyed(add_transition, ("Add a transition at the nearest cut", "Добавить переход на ближайшем стыке"), "transition", Need::Cut),
        unkeyed(detach_sound, ("Detach sound", "Отделить звук"), "sound", Need::PlainSpeed),
        unkeyed(|editor, window, cx| crop::start(&editor.session, window, cx), ("Crop", "Обрезать кадр"), "crop", Clip),
        unkeyed(|editor, window, cx| crop::rotate(&editor.session, window, cx), ("Rotate", "Повернуть"), "rotate", Clip),
        unkeyed(|editor, window, cx| crop::mirror(&editor.session, window, cx), ("Mirror", "Отразить"), "mirror", Clip),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Media, cx), ("Open Media", "Открыть «Медиа»"), "media", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Text, cx), ("Open Text", "Открыть «Текст»"), "text", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Captions, cx), ("Open Captions", "Открыть «Субтитры»"), "captions", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Sound, cx), ("Open Sound", "Открыть «Звук»"), "sound", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Transitions, cx), ("Open Transitions", "Открыть «Переходы»"), "transition", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Effects, cx), ("Open Effects", "Открыть «Эффекты»"), "effects", Nothing),
        unkeyed(|editor, _, cx| editor.open_panel(Panel::Color, cx), ("Open Color", "Открыть «Цвет»"), "color", Nothing),
    ]
}

/// What the head of each track offers, in its menu and on its switch.
pub fn of_tracks(session: &Session) -> Vec<Command> {
    let video = session.video();
    let mut commands = Vec::new();

    for (kind, index) in track_list(video) {
        let name = track_name(video, kind, index);
        let track = video.tracks.get(kind, index);
        let is_heard = matches!(kind, TrackKind::Main | TrackKind::Music);
        let (sound, sound_ru, icon) = match (is_heard, track.is_muted, track.is_hidden) {
            (true, true, _) => ("Turn the sound on", "Включить звук", "volume"),
            (true, false, _) => ("Turn the sound off", "Выключить звук", "volume-off"),
            (false, _, true) => ("Show the track", "Показать дорожку", "eye"),
            (false, _, false) => ("Hide the track", "Скрыть дорожку", "eye-off"),
        };
        let (lock, lock_ru, lock_icon) = if track.is_locked {
            ("Unlock the track", "Снять замок с дорожки", "lock-open")
        } else {
            ("Lock the track", "Поставить замок на дорожку", "lock")
        };
        let mut add = |english, russian, icon, change| {
            commands.push(Command {
                english,
                russian,
                of: Some(name.clone()),
                icon,
                keys: &[],
                context: KEY_CONTEXT,
                run: Run::Track(kind, index, change),
                need: Need::Nothing,
            });
        };
        add(sound, sound_ru, icon, TrackChange::Sound);
        add(lock, lock_ru, lock_icon, TrackChange::Lock);
        add(
            "Rename the track",
            "Переименовать дорожку",
            "text",
            TrackChange::Rename,
        );
        if matches!(kind, TrackKind::Text | TrackKind::Music) {
            add(
                "Delete the track",
                "Удалить дорожку",
                "trash",
                TrackChange::Delete,
            );
        }
    }

    commands
}

pub fn key_bindings(cx: &App) -> Vec<KeyBinding> {
    let os = cx.platform_info().os;
    let mut bindings = Vec::new();

    for command in table() {
        let Run::Action(action) = command.run else {
            continue;
        };
        bindings.extend(command.keys.iter().filter_map(|keys| {
            let modifiers = Keystroke::parse_with_os(keys, os).ok()?.modifiers;
            // Space goes to the button or to the player by itself, see `TogglePlayback`.
            let is_typed = !modifiers.secondary(cx) && !modifiers.alt && *keys != "space";
            let context = if is_typed && command.context == EDITING_KEYS {
                format!("{EDITING_KEYS} && !{CHAT_CONTEXT}")
            } else {
                command.context.to_owned()
            };
            let context = KeyBindingContextPredicate::parse(&context).ok()?;
            let context = Some(std::rc::Rc::new(context));
            KeyBinding::load(keys, action.boxed_clone(), context, false, None, cx).ok()
        }));
    }

    bindings
}

/// The keys as this system writes them.
pub fn shown_keys(keys: &[&str], cx: &App) -> String {
    let os = cx.platform_info().os;
    let shown: Vec<String> = keys
        .iter()
        .filter_map(|keys| Keystroke::parse_with_os(keys, os).ok())
        .map(|keys| {
            Kbd::format(&keys)
                .replace("Left", "←")
                .replace("Right", "→")
                .replace("Up", "↑")
                .replace("Down", "↓")
                .replace("Space", tr("Space", "Пробел"))
        })
        .collect();

    shown.join("  ")
}

/// What a person reaches for before anything was used.
const STARTERS: [&str; 5] = [
    "Split at the playhead",
    "Delete",
    "Open Captions",
    "Export",
    "Undo",
];

impl Command {
    /// Its place in the list before anything is typed: the last used, the usual, the rest.
    pub fn rank(&self, recent: &[String]) -> usize {
        let used = recent.iter().position(|id| *id == self.id());
        let usual = || STARTERS.iter().position(|name| *name == self.id());

        used.or_else(|| usual().map(|place| recent.len() + place))
            .unwrap_or(recent.len() + STARTERS.len())
    }

    /// The same in either language.
    pub fn id(&self) -> String {
        let of = self.of.as_deref().unwrap_or_default();
        format!("{}{of}", self.english)
    }

    pub fn name(&self) -> String {
        let name = tr(self.english, self.russian);
        match &self.of {
            Some(of) => format!("{name}: {of}"),
            None => name.to_owned(),
        }
    }

    /// Every word, in any order, in either language.
    pub fn matches(&self, query: &str) -> bool {
        let of = self.of.as_deref().unwrap_or_default();
        let names = format!("{} {} {of}", self.english, self.russian)
            .to_lowercase()
            .replace('ё', "е");

        query
            .to_lowercase()
            .replace('ё', "е")
            .split_whitespace()
            .all(|word| names.contains(word))
    }

    /// Why it cannot be done now.
    pub fn blocked(&self, session: &Session, window: &Window, cx: &App) -> Option<&'static str> {
        let has_clip = session.selected_clip().is_some();
        let is_possible = match self.need {
            Need::Nothing => true,
            Need::Selection => !session.picked().is_empty(),
            Need::SelectionOrRange => !session.picked().is_empty() || session.range().is_some(),
            Need::Range => session.range().is_some(),
            Need::Pair => session.can_split_screen(),
            Need::Clip => has_clip,
            Need::Clips => !session.video().clips.is_empty(),
            Need::Cut => session.video().clips.len() > 1,
            Need::Splittable => match session.selected_phrase() {
                Some(phrase) => phrase.split(session.playback.read(cx).frame()).is_some(),
                None => {
                    has_clip
                        || session.selected_music().is_some()
                        || session.selected_effect().is_some()
                        || !session.video().clips.is_empty()
                }
            },
            Need::Joinable => session.joined_phrase().is_some(),
            Need::PlainSpeed => session
                .selected_clip()
                .is_some_and(|placed| placed.clip.speed_percent == 100),
            Need::Text => session.selected_title().is_some(),
            Need::Undo => session.can_undo(),
            Need::Redo => session.editor().can_redo(session.video_id()),
            Need::Copied => session.has_copied(),
            Need::PointPlace => point_at_playhead(session, cx).is_some(),
            Need::KeyframePlace => keyframe_at_playhead(session, cx).is_some(),
            Need::Sounding => toggled_fade(session, Edge::Start).is_some(),
            Need::Focused | Need::FocusedOverVideo => match &self.run {
                Run::Action(action) => {
                    let has_video =
                        self.need != Need::FocusedOverVideo || !session.video().clips.is_empty();
                    has_video && window.is_action_available(action.as_ref(), cx)
                }
                _ => false,
            },
        };
        if is_possible {
            return None;
        }

        Some(match self.need {
            Need::Selection | Need::SelectionOrRange => {
                tr("Select something first", "Сначала что-то выделите")
            }
            Need::Range => tr("Make a range first", "Сначала выделите отрезок"),
            Need::Pair => tr(
                "Select two clips, the later one at 1× pace",
                "Выделите два клипа, у второго темп 1×",
            ),
            Need::Clip => tr("Select a clip first", "Сначала выделите клип"),
            Need::Splittable if session.selected_phrase().is_some() => {
                let phrase = session.selected_phrase()?;
                if phrase.text.split_whitespace().count() < 2 {
                    tr(
                        "Choose a phrase with two words or more",
                        "Выберите фразу из двух слов или больше",
                    )
                } else {
                    tr(
                        "Put the playhead on the phrase",
                        "Поставьте бегунок на фразу",
                    )
                }
            }
            Need::Joinable => match session.selected_phrase() {
                None => tr(
                    "Select a caption phrase first",
                    "Сначала выделите фразу субтитров",
                ),
                Some(phrase) if session.video().captions.last() == Some(phrase) => {
                    tr("Choose an earlier phrase", "Выберите фразу раньше")
                }
                Some(phrase)
                    if session
                        .phrase_after(phrase)
                        .is_some_and(|next| next.anchor_music_id != phrase.anchor_music_id) =>
                {
                    tr(
                        "The next phrase belongs to another sound",
                        "Следующая фраза относится к другому звуку",
                    )
                }
                Some(_) => tr("Shorten a phrase first", "Сначала сократите фразу"),
            },
            Need::Clips | Need::Splittable => tr(
                "Add a clip to the video first",
                "Сначала добавьте клип в видео",
            ),
            Need::Cut => tr("Needs two clips", "Нужно два клипа"),
            Need::PlainSpeed => tr("Select a clip at 1× pace", "Выделите клип с темпом 1×"),
            Need::Text => tr("Select a text first", "Сначала выделите текст"),
            Need::Undo => tr("Nothing to undo", "Отменять нечего"),
            Need::Redo => tr("Nothing to redo", "Повторять нечего"),
            Need::Copied => tr("Nothing is copied", "Ничего не скопировано"),
            Need::PointPlace => tr(
                "Select a sound and put the playhead on it",
                "Выделите звук и поставьте бегунок на него",
            ),
            Need::KeyframePlace => tr(
                "Select a clip and put the playhead on it",
                "Выделите клип и поставьте бегунок на него",
            ),
            Need::Sounding => tr(
                "Select one item with sound",
                "Выделите один элемент со звуком",
            ),
            Need::FocusedOverVideo if session.video().clips.is_empty() => tr(
                "Add a clip to the video first",
                "Сначала добавьте клип в видео",
            ),
            Need::Focused | Need::FocusedOverVideo => tr(
                "Choose a file in Media first",
                "Сначала выберите файл в «Медиа»",
            ),
            Need::Nothing => return None,
        })
    }
}

fn add_transition(editor: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    let session = editor.session.read(cx);
    let Some((_, to)) = session.nearest_cut(cx) else {
        return;
    };
    let cut = to.start;
    let playback = session.playback.clone();
    editor.open_panel(Panel::Transitions, cx);
    playback.update(cx, |playback, cx| playback.seek(cut, window, cx));
}

fn detach_sound(editor: &mut EditorView, window: &mut Window, cx: &mut Context<EditorView>) {
    editor.session.update(cx, |session, cx| {
        let Some(clip_id) = session.selected_clip().map(|placed| placed.clip.clip_id) else {
            return;
        };
        let operation = Operation::DetachSound {
            video_id: session.video_id(),
            clip_id,
            music_id: MusicId::new(),
        };
        session.apply(operation, window, cx);
    });
}

impl EditorView {
    fn apply_found(
        &mut self,
        find: fn(&Session, &App) -> Option<Operation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.session.update(cx, |session, cx| {
            if let Some(operation) = find(session, cx) {
                session.apply(operation, window, cx);
            }
        });
    }

    fn open_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.session
            .update(cx, |session, cx| session.show_panel(Some(panel), cx));
    }

    pub(super) fn run_command(&mut self, run: Run, window: &mut Window, cx: &mut Context<Self>) {
        match run {
            // Dispatched, it would press the control that the palette gave the focus back to.
            Run::Action(action) if action.partial_eq(&TogglePlayback) => {
                toggle_playback(&self.session, window, cx);
            }
            // Enter on a control is the control's; asked by name it edits the text.
            Run::Action(action) if action.partial_eq(&EditTextByEnter) => {}
            Run::Action(action) => window.dispatch_action(action, cx),
            Run::Do(run) => run(self, window, cx),
            Run::Track(kind, index, change) => match change {
                TrackChange::Rename => {
                    self.show_timeline(cx);
                    self.timeline.update(cx, |timeline, cx| {
                        timeline.rename_track(kind, index, window, cx);
                    });
                }
                TrackChange::Delete => self.session.update(cx, |session, cx| {
                    let operation = Operation::DeleteTrack {
                        video_id: session.video_id(),
                        kind,
                        index,
                    };
                    session.apply(operation, window, cx);
                }),
                TrackChange::Sound | TrackChange::Lock => set_track(
                    &self.session,
                    (kind, index),
                    |track| match change {
                        TrackChange::Lock => track.is_locked = !track.is_locked,
                        _ if matches!(kind, TrackKind::Main | TrackKind::Music) => {
                            track.is_muted = !track.is_muted;
                        }
                        _ => track.is_hidden = !track.is_hidden,
                    },
                    SlidePhase::Start,
                    window,
                    cx,
                ),
            },
        }
    }
}
