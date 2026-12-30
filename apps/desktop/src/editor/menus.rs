use editor_core::Item;
use gpui::{Action, App, Context, Entity};
use gpui_component::menu::PopupMenu;

use super::{
    ClearRange, CopyItems, CutItems, DeleteClip, DuplicateItems, FitTimeline, JoinPhrases,
    MuteItems, PasteItems, SelectAll, ShowShortcuts, SplitClip, SplitSideBySide, SplitStacked,
    ToggleFullScreen, ToggleMarker, TogglePlayback, ToggleSnapping, TrimEnd, TrimStart,
};
use crate::language::tr;
use crate::session::Session;

fn with(menu: PopupMenu, name: &'static str, action: impl Action) -> PopupMenu {
    menu.menu(name, Box::new(action))
}

/// What can be done with everything that is selected.
fn about_selected(menu: PopupMenu, session: &Session, cx: &App) -> PopupMenu {
    let picked = session.picked();
    let has_clips = picked.iter().any(|item| matches!(item, Item::Clip(_)));
    let mut menu = with(menu, tr("Copy", "Копировать"), CopyItems);
    menu = with(menu, tr("Cut", "Вырезать"), CutItems);
    menu = with(
        menu,
        tr("Paste at the playhead", "Вставить на бегунке"),
        PasteItems,
    );
    menu = with(menu, tr("Duplicate", "Дублировать"), DuplicateItems);
    if has_clips {
        menu = with(menu.separator(), tr("Split", "Разрезать"), SplitClip);
        menu = with(
            menu,
            tr("Trim start to playhead", "Обрезать начало до бегунка"),
            TrimStart,
        );
        menu = with(
            menu,
            tr("Trim end to playhead", "Обрезать конец до бегунка"),
            TrimEnd,
        );
        menu = with(menu, tr("Sound on or off", "Звук вкл/выкл"), MuteItems);
    }
    if let Some(phrase) = session.selected_phrase() {
        let can_split = phrase.split(session.playback.read(cx).frame()).is_some();
        menu = menu.separator().menu_with_disabled(
            tr("Split", "Разрезать"),
            Box::new(SplitClip),
            !can_split,
        );
        menu = menu.menu_with_disabled(
            tr("Join with the next", "Соединить со следующей"),
            Box::new(JoinPhrases),
            session.joined_phrase().is_none(),
        );
    }
    let clips = picked.iter().filter(|item| matches!(item, Item::Clip(_)));
    if clips.count() == 2 {
        menu = with(
            menu.separator(),
            tr("One screen: above and below", "В один кадр: сверху и снизу"),
            SplitStacked,
        );
        menu = with(
            menu,
            tr("One screen: side by side", "В один кадр: рядом"),
            SplitSideBySide,
        );
    }

    with(menu.separator(), tr("Delete", "Удалить"), DeleteClip)
}

pub fn on_timeline(
    menu: PopupMenu,
    session: &Entity<Session>,
    cx: &Context<PopupMenu>,
) -> PopupMenu {
    let picked = session.read(cx).picked();
    let menu = if session.read(cx).range().is_some() {
        let menu = with(
            menu,
            tr("Split at the edges", "Разрезать по краям"),
            SplitClip,
        );
        let menu = with(menu, tr("Delete", "Удалить"), DeleteClip);
        with(menu, tr("Clear", "Снять"), ClearRange)
    } else if picked.is_empty() {
        let menu = with(
            menu,
            tr("Paste at the playhead", "Вставить на бегунке"),
            PasteItems,
        );
        let menu = with(menu, tr("Select all", "Выделить всё"), SelectAll);
        let menu = with(menu, tr("Fit the video", "Вписать ролик"), FitTimeline);
        with(
            menu,
            tr("Snapping on or off", "Прилипание вкл/выкл"),
            ToggleSnapping,
        )
    } else {
        about_selected(menu, session.read(cx), cx)
    };
    let menu = with(menu.separator(), tr("Marker", "Метка"), ToggleMarker);

    with(
        menu,
        tr("Keyboard shortcuts", "Горячие клавиши"),
        ShowShortcuts,
    )
}

pub fn on_preview(menu: PopupMenu, session: &Entity<Session>, cx: &App) -> PopupMenu {
    let picked = session.read(cx).picked();
    let menu = with(
        menu,
        tr("Play or pause", "Играть или пауза"),
        TogglePlayback,
    );
    let menu = with(menu, tr("Full screen", "Во весь экран"), ToggleFullScreen);
    let menu = with(menu, tr("Marker", "Метка"), ToggleMarker).separator();

    if picked.is_empty() {
        with(
            menu,
            tr("Paste at the playhead", "Вставить на бегунке"),
            PasteItems,
        )
    } else {
        about_selected(menu, session.read(cx), cx)
    }
}
