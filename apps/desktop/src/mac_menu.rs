use gpui::{App, KeyBinding, Menu, MenuItem, actions};

use crate::app::close_window;
use crate::language::tr;

actions!(mac_menu, [Quit, Hide, HideOthers, ShowAll, Minimize]);

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    // Never `cx.quit()`: closing the window saves the last edit and asks about a running export.
    // Deferred, because the window that heard the key is in use until the action ends.
    cx.on_action(|_: &Quit, cx| {
        cx.defer(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, cx| close_window(window, cx));
            }
        });
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| {
        cx.defer(|cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, _| window.minimize_window());
            }
        });
    });
    set_menus(cx);
}

/// Again after the language changes.
pub fn set_menus(cx: &mut App) {
    let app_menu = Menu::new(tr("Video Editor", "Видеоредактор")).items([
        MenuItem::action(tr("Hide Video Editor", "Скрыть Видеоредактор"), Hide),
        MenuItem::action(tr("Hide Others", "Скрыть остальные"), HideOthers),
        MenuItem::action(tr("Show All", "Показать все"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(tr("Quit Video Editor", "Завершить Видеоредактор"), Quit),
    ]);
    let window_menu = Menu::new(tr("Window", "Окно"))
        .items([MenuItem::action(tr("Minimize", "Свернуть"), Minimize)]);

    cx.set_menus([app_menu, window_menu]);
}
