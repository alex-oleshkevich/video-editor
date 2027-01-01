use std::collections::HashSet;
use std::mem::discriminant;
use std::time::SystemTime;

use editor_core::{ClipId, Edge, Operation};

use crate::language::{Language, tr};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    Clips,
    Color,
    Effects,
    Transitions,
    Text,
    Captions,
    Sound,
    Other,
}

pub fn edit_kind(operation: &Operation) -> EditKind {
    match operation {
        Operation::InsertClip { .. }
        | Operation::SplitClip { .. }
        | Operation::CutRanges { .. }
        | Operation::TrimClip { .. }
        | Operation::MoveClip { .. }
        | Operation::DeleteClip { .. }
        | Operation::SetClipSpeed { .. }
        | Operation::ReplaceClipSource { .. }
        | Operation::ReplaceClip { .. } => EditKind::Clips,
        Operation::SetClipColor { .. } | Operation::SetClipFilter { .. } => EditKind::Color,
        Operation::SetClipEffect { .. }
        | Operation::SetLook { .. }
        | Operation::AddEffectLayer { .. }
        | Operation::SetEffectLayer { .. }
        | Operation::DeleteEffectLayer { .. } => EditKind::Effects,
        Operation::SetClipTransition { .. } => EditKind::Transitions,
        Operation::AddTitle { .. }
        | Operation::UpdateTitle { .. }
        | Operation::DeleteTitle { .. }
        | Operation::SetProgressBar { .. } => EditKind::Text,
        Operation::AddCaption { .. }
        | Operation::UpdateCaption { .. }
        | Operation::DeleteCaption { .. }
        | Operation::SetCaptionStyle { .. }
        | Operation::SetCaptionSettings { .. } => EditKind::Captions,
        Operation::SetClipVolume { .. }
        | Operation::SetClipMuted { .. }
        | Operation::AddMusic { .. }
        | Operation::SetMusicVolume { .. }
        | Operation::DeleteMusic { .. }
        | Operation::SetFade { .. }
        | Operation::SetDenoised { .. }
        | Operation::DetachSound { .. } => EditKind::Sound,
        Operation::Batch { operations } => match operations.as_slice() {
            [Operation::AddMedia { .. }, last] => edit_kind(last),
            _ => operations.first().map_or(EditKind::Other, edit_kind),
        },
        Operation::AddMedia { .. }
        | Operation::SetMediaRemoved { .. }
        | Operation::AddVideo { .. }
        | Operation::DeleteVideo { .. }
        | Operation::RestoreVideo { .. }
        | Operation::RememberVariant { .. }
        | Operation::RenameVideo { .. }
        | Operation::SetVideoFormat { .. }
        | Operation::SetCover { .. }
        | Operation::SetCoverImage { .. }
        | Operation::WritePost { .. }
        | Operation::SetBrief { .. }
        | Operation::AddOverlay { .. }
        | Operation::UpdateOverlay { .. }
        | Operation::DeleteOverlay { .. }
        | Operation::SetPlacement { .. }
        | Operation::SetGreenScreen { .. }
        | Operation::SetCutOut { .. }
        | Operation::SetClipBackground { .. }
        | Operation::SetKeyframes { .. }
        | Operation::SetClipCamera { .. }
        | Operation::SetTrack { .. }
        | Operation::AddTrack { .. }
        | Operation::DeleteTrack { .. }
        | Operation::UpdateMusic { .. }
        | Operation::SetMarkers { .. } => EditKind::Other,
    }
}

pub fn sentence(operation: &Operation) -> String {
    let text = match operation {
        Operation::AddMedia { media } => {
            return named(tr("Added a file", "Добавлен файл"), &media.name);
        }
        Operation::AddVideo { video, .. } => {
            return named(tr("New video", "Новое видео"), &video.name);
        }
        Operation::CutRanges { ranges, .. } => {
            let label = tr("Cut out pieces", "Вырезано кусков");
            return format!("{label}: {}", ranges.len());
        }
        Operation::SetVideoFormat {
            width,
            height,
            platform,
            ..
        } => {
            let platform =
                platform.map_or(String::new(), |platform| format!(", {}", platform.name()));
            return format!("{}: {width} × {height}{platform}", tr("Format", "Формат"));
        }
        Operation::RenameVideo { name, .. } => {
            return named(tr("Renamed the video", "Видео переименовано"), name);
        }
        Operation::SetCover { .. } | Operation::SetCoverImage { .. } => {
            tr("Changed the cover", "Изменена обложка")
        }
        Operation::WritePost { .. } => tr("Changed the post", "Изменён текст поста"),
        Operation::SetBrief { .. } => tr("Changed the brief", "Изменён бриф"),
        Operation::InsertClip { .. } => tr("Added a clip", "Добавлен клип"),
        Operation::SplitClip { .. } => tr("Split a clip in two", "Клип разрезан на два"),
        Operation::TrimClip {
            edge: Edge::Start, ..
        } => tr("Trimmed the start of a clip", "Обрезано начало клипа"),
        Operation::TrimClip {
            edge: Edge::End, ..
        } => tr("Trimmed the end of a clip", "Обрезан конец клипа"),
        Operation::MoveClip { .. } => tr("Moved a clip", "Клип переставлен"),
        Operation::DeleteClip { .. } => tr("Removed a clip", "Убран клип"),
        Operation::ReplaceClipSource { .. } => {
            tr("Replaced a clip source", "Заменён исходник клипа")
        }
        Operation::ReplaceClip { .. } => tr("Replaced a clip", "Заменён клип"),
        Operation::SetClipSpeed { speed_percent, .. } => {
            return percent(tr("Clip speed", "Скорость клипа"), *speed_percent);
        }
        Operation::SetClipVolume { volume_percent, .. } => {
            return percent(tr("Clip volume", "Громкость клипа"), *volume_percent);
        }
        Operation::SetClipMuted { is_muted: true, .. } => {
            tr("Turned the sound of a clip off", "Звук клипа выключен")
        }
        Operation::SetClipMuted {
            is_muted: false, ..
        } => tr("Turned the sound of a clip on", "Звук клипа включён"),
        Operation::SetClipColor { .. } => tr("Changed the color of a clip", "Изменён цвет клипа"),
        Operation::SetClipFilter {
            filter: Some(_), ..
        } => tr("Set a filter on a clip", "Поставлен фильтр на клип"),
        Operation::SetClipFilter { filter: None, .. } => {
            tr("Removed the filter from a clip", "Убран фильтр с клипа")
        }
        Operation::SetClipEffect {
            effect: Some(_), ..
        } => tr("Set an effect on a clip", "Поставлен эффект на клип"),
        Operation::SetClipEffect { effect: None, .. } => {
            tr("Removed the effect from a clip", "Убран эффект с клипа")
        }
        Operation::SetClipTransition {
            transition: Some(_),
            ..
        } => tr("Set a transition", "Поставлен переход"),
        Operation::SetClipTransition {
            transition: None, ..
        } => tr("Removed a transition", "Убран переход"),
        Operation::AddMusic { .. } => tr("Added music", "Добавлена музыка"),
        Operation::SetMusicVolume { volume_percent, .. } => {
            return percent(tr("Music volume", "Громкость музыки"), *volume_percent);
        }
        Operation::DeleteMusic { .. } => tr("Removed the music", "Убрана музыка"),
        Operation::AddCaption { caption, .. } => {
            return named(tr("Added a caption", "Добавлен субтитр"), &caption.text);
        }
        Operation::UpdateCaption { caption, .. } => {
            return named(tr("Changed a caption", "Изменён субтитр"), &caption.text);
        }
        Operation::DeleteCaption { .. } => tr("Removed a caption", "Убран субтитр"),
        Operation::SetCaptionStyle { .. } => {
            tr("Changed the caption style", "Изменён стиль субтитров")
        }
        Operation::SetCaptionSettings { .. } => tr("Moved the captions", "Настроены субтитры"),
        Operation::SetProgressBar { .. } => {
            tr("Set the progress bar", "Настроена полоса прогресса")
        }
        Operation::SetLook { range: Some(_), .. } => {
            tr("Styled a range", "Применён стиль к отрезку")
        }
        Operation::SetLook { style: None, .. } => tr("Took the style off", "Стиль снят"),
        Operation::SetLook { .. } => tr("Styled the whole video", "Применён стиль ко всему видео"),
        Operation::AddEffectLayer { .. } => tr("Added an effect layer", "Добавлен слой эффекта"),
        Operation::SetEffectLayer { .. } => tr("Changed an effect layer", "Изменён слой эффекта"),
        Operation::DeleteEffectLayer { .. } => tr("Removed an effect layer", "Удалён слой эффекта"),
        Operation::AddTitle { title, .. } => {
            return named(tr("Added text", "Добавлен текст"), &title.text);
        }
        Operation::UpdateTitle { title, .. } => {
            return named(tr("Changed text", "Изменён текст"), &title.text);
        }
        Operation::DeleteTitle { .. } => tr("Removed text", "Убран текст"),
        Operation::AddOverlay { overlay, .. } if overlay.sticker.is_some() => {
            tr("Added a sticker", "Добавлен стикер")
        }
        Operation::UpdateOverlay { overlay, .. } if overlay.sticker.is_some() => {
            tr("Changed a sticker", "Изменён стикер")
        }
        Operation::AddOverlay { .. } => tr("Added on top of the video", "Добавлено поверх видео"),
        Operation::UpdateOverlay { .. } => {
            tr("Changed what is on top", "Изменено то, что поверх видео")
        }
        Operation::DeleteOverlay { .. } => tr("Removed from on top", "Убрано то, что поверх видео"),
        Operation::SetPlacement { .. } => tr("Changed the placement", "Изменено расположение"),
        Operation::SetGreenScreen { .. } => tr("Changed the green screen", "Изменён зелёный экран"),
        Operation::SetClipBackground { .. } => tr("Changed the background", "Изменён фон"),
        Operation::SetCutOut {
            is_cut_out: true, ..
        } => tr("Cut out the person", "Человек вырезан"),
        Operation::SetCutOut { .. } => tr("Put the background back", "Фон возвращён"),
        Operation::SetTrack { .. } => tr("Changed a track", "Изменена дорожка"),
        Operation::AddTrack { .. } => tr("Added a track", "Добавлена дорожка"),
        Operation::DeleteTrack { .. } => tr("Deleted a track", "Удалена дорожка"),
        Operation::UpdateMusic { .. } => tr("Changed the music", "Изменена музыка"),
        Operation::SetMarkers { .. } => tr("Changed the markers", "Изменены метки"),
        Operation::SetMediaRemoved { .. } => tr("Changed the files", "Изменены файлы"),
        Operation::DeleteVideo { .. } => tr("Deleted a video", "Видео удалено"),
        Operation::RestoreVideo { .. } => {
            tr("Returned to an earlier version", "Возврат к прежней версии")
        }
        Operation::RememberVariant { .. } => tr("Saved a variant", "Вариант сохранён"),
        Operation::SetKeyframes { .. } => tr("Changed the animation", "Изменена анимация"),
        Operation::SetClipCamera { .. } => {
            tr("Changed the camera move", "Изменено движение камеры")
        }
        Operation::SetFade { .. } => tr("Changed a fade", "Изменено затухание"),
        Operation::DetachSound { .. } => tr("Detached the sound", "Звук отделён"),
        Operation::SetDenoised {
            is_denoised: true, ..
        } => tr("Turned noise removal on", "Шумоподавление включено"),
        Operation::SetDenoised {
            is_denoised: false, ..
        } => tr("Turned noise removal off", "Шумоподавление выключено"),
        Operation::Batch { operations } => match operations.as_slice() {
            // New music takes the place of the old one in one step.
            [
                Operation::DeleteMusic { .. },
                last @ Operation::AddMusic { .. },
            ]
            // A meme or a sound of the library joins the sources in the same step.
            | [Operation::AddMedia { .. }, last]
            | [last] => {
                return sentence(last);
            }
            [
                Operation::UpdateCaption { .. },
                Operation::AddCaption { .. },
            ] => tr("Split a phrase", "Фраза разделена"),
            [
                Operation::UpdateCaption { .. },
                Operation::DeleteCaption { .. },
            ] => tr("Joined two phrases", "Фразы соединены"),
            _ => return batch_sentence(operations),
        },
    };

    text.into()
}

fn batch_sentence(operations: &[Operation]) -> String {
    let several = tr("Several changes at once", "Несколько изменений сразу");
    let Some(first) = operations.first() else {
        return several.into();
    };
    // Speech and subtitle files bring captions in one batch with the removal of the old ones.
    let is_captions = operations.iter().all(|operation| {
        matches!(
            operation,
            Operation::AddCaption { .. }
                | Operation::DeleteCaption { .. }
                | Operation::SetCaptionSettings { .. }
        )
    });
    let added: Vec<&Operation> = operations
        .iter()
        .filter(|operation| matches!(operation, Operation::AddCaption { .. }))
        .collect();
    if is_captions && !added.is_empty() {
        let count = added.len();
        return match (added.as_slice(), Language::current()) {
            ([only], _) => sentence(only),
            (_, Language::English) => format!("Added {count} captions"),
            (_, Language::Russian) => format!("Добавлено субтитров: {count}"),
        };
    }
    // Two phrases joined into one remove the second and change the first.
    let changed: Vec<&Operation> = operations
        .iter()
        .filter(|operation| matches!(operation, Operation::UpdateCaption { .. }))
        .collect();
    if is_captions && !changed.is_empty() {
        let count = changed.len();
        return match (changed.as_slice(), Language::current()) {
            ([only], _) => sentence(only),
            (_, Language::English) => format!("Changed {count} captions"),
            (_, Language::Russian) => format!("Изменено субтитров: {count}"),
        };
    }
    if operations
        .iter()
        .any(|operation| discriminant(operation) != discriminant(first))
    {
        return several.into();
    }

    // Two changes of one clip count as one clip.
    let clips: HashSet<ClipId> = operations.iter().filter_map(changed_clip).collect();
    let count = if clips.is_empty() {
        operations.len()
    } else {
        clips.len()
    };
    if count == 1 {
        return sentence(first);
    }

    let (english, english_unit, russian) = match first {
        Operation::InsertClip { .. } => ("Added", "clips", "Добавлено клипов"),
        Operation::SplitClip { .. } => ("Split", "clips", "Разрезано клипов"),
        Operation::TrimClip { .. } => ("Trimmed", "clips", "Обрезано клипов"),
        Operation::MoveClip { .. } => ("Moved", "clips", "Переставлено клипов"),
        Operation::DeleteClip { .. } => ("Removed", "clips", "Убрано клипов"),
        Operation::SetClipSpeed { .. } => {
            ("Changed the speed of", "clips", "Изменена скорость клипов")
        }
        Operation::SetClipVolume { .. } => (
            "Changed the volume of",
            "clips",
            "Изменена громкость клипов",
        ),
        Operation::SetClipMuted { .. } => ("Changed the sound of", "clips", "Изменён звук клипов"),
        Operation::SetClipColor { .. } => ("Changed the color of", "clips", "Изменён цвет клипов"),
        Operation::SetClipFilter { .. } => {
            ("Changed the filter of", "clips", "Изменён фильтр клипов")
        }
        Operation::SetClipEffect { .. } => {
            ("Changed the effect of", "clips", "Изменён эффект клипов")
        }
        Operation::SetClipTransition { .. } => ("Changed", "transitions", "Изменено переходов"),
        Operation::AddCaption { .. } => ("Added", "captions", "Добавлено субтитров"),
        Operation::UpdateCaption { .. } => ("Changed", "captions", "Изменено субтитров"),
        Operation::DeleteCaption { .. } => ("Removed", "captions", "Убрано субтитров"),
        Operation::AddTitle { .. } => ("Added", "texts", "Добавлено надписей"),
        Operation::UpdateTitle { .. } => ("Changed", "texts", "Изменено надписей"),
        Operation::DeleteTitle { .. } => ("Removed", "texts", "Убрано надписей"),
        Operation::AddOverlay { .. } => ("Added", "overlays", "Добавлено наложений"),
        Operation::UpdateOverlay { .. } => ("Changed", "overlays", "Изменено наложений"),
        Operation::DeleteOverlay { .. } => ("Removed", "overlays", "Убрано наложений"),
        _ => return several.into(),
    };

    match Language::current() {
        Language::English => format!("{english} {count} {english_unit}"),
        Language::Russian => format!("{russian}: {count}"),
    }
}

fn changed_clip(operation: &Operation) -> Option<ClipId> {
    match operation {
        Operation::SplitClip { clip_id, .. }
        | Operation::TrimClip { clip_id, .. }
        | Operation::MoveClip { clip_id, .. }
        | Operation::DeleteClip { clip_id, .. }
        | Operation::SetClipSpeed { clip_id, .. }
        | Operation::SetClipVolume { clip_id, .. }
        | Operation::SetClipMuted { clip_id, .. }
        | Operation::SetClipColor { clip_id, .. }
        | Operation::SetClipFilter { clip_id, .. }
        | Operation::SetClipEffect { clip_id, .. }
        | Operation::SetClipTransition { clip_id, .. } => Some(*clip_id),
        Operation::ReplaceClip { clip, .. } => Some(clip.clip_id),
        _ => None,
    }
}

fn named(action: &str, name: &str) -> String {
    format!("{action}: {}", name.replace('\n', " "))
}

fn percent(setting: &str, value: u32) -> String {
    format!("{setting}: {value}%")
}

/// How long ago, because the standard library does not know the local time.
pub fn age_text(at: SystemTime) -> String {
    let minutes = at.elapsed().map_or(0, |elapsed| elapsed.as_secs() / 60);
    let (count, unit) = match minutes {
        0 => return tr("now", "сейчас").into(),
        1..60 => (minutes, tr("min", "мин")),
        _ => (minutes / 60, tr("h", "ч")),
    };

    format!("{count} {unit}")
}
