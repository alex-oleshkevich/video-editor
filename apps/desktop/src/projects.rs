mod manage;
mod request_form;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{
    AnyElement, AppContext, Context, Div, Entity, ExternalPaths, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement, Render, Role,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, img, prelude::FluentBuilder, px,
    uniform_list,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenuItem, ShowContextMenu};
use gpui_component::tooltip::Tooltip;

use manage::{Renaming, copy_bar};
pub use manage::{duplication, init};
pub use request_form::{RequestForm, suggested_format};

use crate::app::Workspace;
use crate::files::{self, Problem, ProjectCard};
use crate::grid::{self, Grid, SIDE_PADDING};
use crate::language::{Language, tr};
use crate::media_library::{copies, notice_bar, progress_bar};
use crate::parts::{
    button, icon, icon_button, quiet_button, search_field, window_bar, window_bar_group,
};
use crate::previews::Previews;
use crate::settings::Settings;
use crate::theme;

// The cards of this screen are smaller than those of the library: the request is over them.
const CARDS: Grid = Grid {
    card_width: 148.0,
    gap: 19.0,
    side_padding: 60.0,
};
const COVER_HEIGHT: f32 = 222.0;
const NAME_LINES: usize = 2;
const NAME_LINE_HEIGHT: f32 = 18.0;
const ROW_HEIGHT: f32 = 306.0;
const SEARCH_WIDTH: f32 = 220.0;
const SECONDS_PER_DAY: u64 = 86_400;
const DROP_TINT: f32 = 0.12;

pub struct ProjectsView {
    workspace: WeakEntity<Workspace>,
    /// `None` while the folders are being read.
    cards: Option<Vec<ProjectCard>>,
    /// The cards that match the search.
    shown: Vec<usize>,
    cursor: Option<usize>,
    message: Option<String>,
    renaming: Option<Renaming>,
    request_form: Entity<RequestForm>,
    search: Entity<InputState>,
    previews: Entity<Previews>,
    focus: FocusHandle,
    /// Never focused: the current card carries it, so Shift+F10 reaches the menu of that card.
    current_card: FocusHandle,
    /// Holds the keyboard when there is no list to hold it, so that Tab starts somewhere.
    page: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 4],
}

impl ProjectsView {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        request_form: Entity<RequestForm>,
        message: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let copied = cx.observe(&copies(cx), |_, _, cx| cx.notify());
        let duplicated = cx.observe_in(&duplication(cx), window, |view, _, window, cx| {
            view.follow_duplication(window, cx);
        });
        // A copy that failed while the person was elsewhere still says why.
        let failure = duplication(cx).update(cx, |duplication, _| duplication.take_failure());
        let message = message.or_else(|| failure.map(str::to_owned));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Search", "Поиск")));
        let searched = cx.subscribe(&search, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                view.filter(cx);
            }
        });
        let previews = cx.new(|_| Previews::default());
        let previewed = cx.observe(&previews, |_, _, cx| cx.notify());
        let focus = cx.focus_handle().tab_stop(true);
        let current_card = cx.focus_handle();
        let page = cx.focus_handle();
        request_form.update(cx, |form, cx| {
            form.focus(window, cx);
            form.refresh(cx);
        });

        let mut view = Self {
            workspace,
            cards: None,
            shown: Vec::new(),
            cursor: None,
            message,
            renaming: None,
            request_form,
            search,
            previews,
            focus,
            current_card,
            page,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: [searched, previewed, copied, duplicated],
        };
        view.load(window, cx);

        view
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remembered = cx.global::<Settings>().projects.clone();
        cx.spawn_in(window, async move |view, cx| {
            let cards = cx
                .background_spawn(async move {
                    files::list_projects(&files::projects_folder(), &remembered)
                })
                .await;
            let _ = view.update_in(cx, |view, _, cx| {
                let pointed = view.cursor.and_then(|at| view.card_at(at));
                let pointed = pointed.map(|card| card.folder.clone());
                view.cards = Some(cards);
                view.filter(cx);
                if let Some(folder) = pointed {
                    view.point_at(&folder);
                }
            });
        })
        .detach();
    }

    fn card_at(&self, position: usize) -> Option<&ProjectCard> {
        self.cards.as_ref()?.get(*self.shown.get(position)?)
    }

    /// Puts the ring on the card of a project.
    fn point_at(&mut self, folder: &Path) {
        self.cursor = (0..self.shown.len())
            .find(|&at| self.card_at(at).is_some_and(|card| card.folder == folder));
    }

    /// The list of projects, or the page itself when there is none.
    fn focus_home(&self, window: &mut Window, cx: &mut Context<Self>) {
        let has_list = self.cards.as_ref().is_some_and(|cards| !cards.is_empty());
        window.focus(if has_list { &self.focus } else { &self.page }, cx);
    }

    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        let cards = self.cards.iter().flatten().enumerate();
        self.shown = cards
            .filter(|(_, card)| card.name.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect();
        self.cursor = None;
        cx.notify();
    }

    fn in_workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        // The workspace is being drawn around this view, so it changes after the event.
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            let _ = workspace.update(cx, |workspace, cx| act(workspace, window, cx));
        });
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let Some(folder) = rfd::AsyncFileDialog::new()
                .set_title(tr("Choose a project folder", "Выберите папку проекта"))
                .pick_folder()
                .await
            else {
                return;
            };
            let folder = folder.path().to_owned();
            let _ = view.update_in(cx, |view, window, cx| {
                view.in_workspace(window, cx, move |workspace, window, cx| {
                    workspace.open(&folder, window, cx);
                });
            });
        })
        .detach();
    }

    fn open_card(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.cards.as_ref().and_then(|cards| cards.get(index)) else {
            return;
        };
        if card.problem == Some(Problem::Missing) {
            self.message = Some(
                tr(
                    "This project is not where it was. Put the folder back, or remove it from the list",
                    "Проекта нет на прежнем месте. Верните папку или уберите его из списка",
                )
                .into(),
            );
            cx.notify();
            return;
        }

        let folder = card.folder.clone();
        self.in_workspace(window, cx, move |workspace, window, cx| {
            workspace.open(&folder, window, cx);
        });
    }

    fn forget(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        Settings::forget_project(folder, cx);
        if let Some(cards) = &mut self.cards {
            cards.retain(|card| card.folder != folder);
        }
        self.focus_home(window, cx);
        self.filter(cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keys go to the name being typed.
        if self.renaming.is_some() {
            return;
        }
        let columns = CARDS.columns(window);
        // Before an arrow is pressed the ring is on the first.
        let current = self.shown.get(self.cursor.unwrap_or(0)).copied();

        if let Some(at) = grid::step(
            &event.keystroke,
            self.cursor.or(Some(0)),
            columns,
            self.shown.len(),
        ) {
            self.cursor = Some(at);
            self.scroll
                .scroll_to_item(at / columns, ScrollStrategy::Nearest);
            cx.notify();
        } else if let Some(index) = current {
            let Some(card) = self.cards.as_ref().and_then(|cards| cards.get(index)) else {
                return;
            };
            let (folder, is_broken) = (card.folder.clone(), card.problem.is_some());
            let can_forget = can_forget(card);
            match event.keystroke.key.as_str() {
                "enter" | "space" => self.open_card(index, window, cx),
                "f10" if event.keystroke.modifiers.shift => {
                    self.current_card
                        .dispatch_action(&ShowContextMenu, window, cx);
                }
                "delete" | "backspace" if can_forget => self.forget(&folder, window, cx),
                "delete" | "backspace" if !is_broken => self.ask_to_delete(folder, window, cx),
                "f2" if !is_broken => self.rename_card(folder, window, cx),
                "d" if !is_broken && event.keystroke.modifiers.secondary(cx) => {
                    self.duplicate_card(folder, window, cx);
                }
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn card(
        &self,
        position: usize,
        // The position that shows the focus, when the list has it.
        is_focused: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let index = *self.shown.get(position)?;
        let card = self.cards.as_ref()?.get(index)?;
        let preview = card.cover.as_ref().and_then(|(path, ticks)| {
            self.previews
                .update(cx, |previews, cx| previews.get(path, *ticks, cx))
        });
        let is_lost = preview
            .as_ref()
            .is_some_and(|preview| preview.picture.is_none());
        let picture = preview.and_then(|preview| preview.picture.clone());
        let has_cursor = is_focused == Some(position);
        let detail = match card.problem {
            None => day_text(card.changed_at),
            Some(Problem::Missing) => tr("Not found", "Не найден").into(),
            Some(Problem::Unreadable) => tr("Cannot be opened", "Не открывается").into(),
        };

        let folder = card.folder.clone();
        let broken = card.problem.map(|_| {
            let forget = can_forget(card).then(|| {
                quiet_button(
                    ("forget", position),
                    tr("Remove from list", "Убрать из списка"),
                )
                .mx_0()
                .px(px(8.0))
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.forget(&folder, window, cx);
                }))
            });
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .child(icon("warning", px(20.0), theme::text()))
                .children(forget)
        });
        let cover = div()
            .w(px(CARDS.card_width))
            .h(px(COVER_HEIGHT))
            .rounded(px(8.0))
            .overflow_hidden()
            .bg(theme::raised())
            .children(picture.clone().map(|picture| {
                img(picture)
                    .size_full()
                    .rounded(px(8.0))
                    .object_fit(ObjectFit::Cover)
            }))
            .when(picture.is_none() && broken.is_none(), |cover| {
                let lost = is_lost.then(|| tr("File not found", "Файл не найден"));
                cover.child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.0))
                        .child(icon(
                            if is_lost { "warning" } else { "film" },
                            px(20.0),
                            theme::text(),
                        ))
                        .children(lost),
                )
            })
            .children(broken);

        let renaming = self
            .renaming
            .as_ref()
            .filter(|renaming| renaming.folder == card.folder);
        let name = match renaming {
            Some(renaming) => div()
                .mt(px(8.0))
                .on_action(cx.listener(|view, _: &Escape, window, cx| view.end_rename(window, cx)))
                .child(Input::new(&renaming.input))
                .into_any_element(),
            None => {
                let whole = SharedString::from(card.name.clone());
                div()
                    .id("project-name")
                    .mt(px(8.0))
                    .line_height(px(NAME_LINE_HEIGHT))
                    .line_clamp(NAME_LINES)
                    .text_ellipsis()
                    .tooltip({
                        let whole = whole.clone();
                        move |window, cx| Tooltip::new(whole.clone()).build(window, cx)
                    })
                    .child(whole)
                    .into_any_element()
            }
        };
        let shown = div()
            .id(("project", position))
            .role(Role::ListBoxOption)
            .aria_label(SharedString::from(format!("{}, {detail}", card.name)))
            .aria_selected(has_cursor)
            .w(px(CARDS.card_width))
            .flex_none()
            .cursor_pointer()
            .hover(|style| style.opacity(0.85))
            .when(renaming.is_none(), |shown| {
                shown.on_click(cx.listener(move |view, _, window, cx| {
                    view.open_card(index, window, cx);
                }))
            })
            .child(
                div()
                    .relative()
                    .child(cover)
                    .children(has_cursor.then(|| ring(theme::accent()))),
            )
            .child(name)
            .child(
                div()
                    .text_size(px(11.0))
                    .line_height(px(16.0))
                    .text_color(theme::muted())
                    .child(detail),
            );
        let is_current = position == self.cursor.unwrap_or(0);
        let shown = shown.children(is_current.then(|| div().track_focus(&self.current_card)));
        // A project that cannot be read has no menu.
        if card.problem.is_some() {
            return Some(shown.into_any_element());
        }

        let (view, folder) = (cx.weak_entity(), card.folder.clone());
        Some(
            shown
                .context_menu(move |menu, _, _| {
                    let item = |name: &'static str,
                                act: fn(&mut Self, PathBuf, &mut Window, &mut Context<Self>)| {
                        let (view, folder) = (view.clone(), folder.clone());
                        PopupMenuItem::new(name).on_click(move |_, window, cx| {
                            let _ = view.update(cx, |view, cx| {
                                act(view, folder.clone(), window, cx);
                            });
                        })
                    };
                    menu.item(item(tr("Rename", "Переименовать"), Self::rename_card))
                        .item(item(tr("Duplicate", "Дублировать"), Self::duplicate_card))
                        .item(item(tr("Delete", "Удалить"), Self::ask_to_delete))
                })
                .into_any_element(),
        )
    }

    fn recent(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let columns = CARDS.columns(window);
        let has_projects = self.cards.as_ref().is_some_and(|cards| !cards.is_empty());
        let open = button("open-folder", tr("Open folder", "Открыть папку"))
            .h(px(28.0))
            .px(px(8.0))
            .gap(px(8.0))
            .child(icon("folder", px(16.0), theme::text()))
            .child(tr("Open folder", "Открыть папку"))
            .on_click(cx.listener(|view, _, window, cx| view.choose_folder(window, cx)));
        let title = has_projects.then(|| {
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr("Recent projects", "Недавние проекты"))
        });
        let heading = div()
            .px(px(CARDS.side_padding))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(16.0))
            .children(title)
            .child(div().flex_1())
            .child(open)
            .children(has_projects.then(|| search_field(&self.search, SEARCH_WIDTH)));
        let content = match &self.cards {
            None => Some(centered_text(tr("Loading…", "Загрузка…")).into_any_element()),
            Some(cards) if cards.is_empty() => None,
            Some(_) if self.shown.is_empty() => {
                Some(centered_text(tr("Nothing found", "Ничего не нашлось")).into_any_element())
            }
            Some(_) => Some(
                uniform_list(
                    "project-grid",
                    self.shown.len().div_ceil(columns),
                    cx.processor(move |view, rows: Range<usize>, window, cx| {
                        // Reached by Tab, the list shows where Enter would go.
                        let first = window.last_input_was_keyboard().then_some(0);
                        let is_focused = view.focus.is_focused(window);
                        let is_focused = is_focused.then(|| view.cursor.or(first)).flatten();
                        rows.map(|row| {
                            let cards = (row * columns..(row + 1) * columns)
                                .filter_map(|position| view.card(position, is_focused, cx));
                            grid_row(ROW_HEIGHT, &CARDS, window).children(cards)
                        })
                        .collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .into_any_element(),
            ),
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(heading)
            .children(content.map(|content| {
                div()
                    .id("projects-focus")
                    .role(Role::ListBox)
                    .aria_label(tr("Recent projects", "Недавние проекты"))
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key))
                    .mt(px(8.0))
                    .flex_1()
                    .min_h_0()
                    .child(content)
            }))
    }
}

impl Render for ProjectsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let library = button("media-library", tr("Media library", "Медиатека"))
            .h(px(28.0))
            .px(px(8.0))
            .gap(px(8.0))
            .child(icon("library", px(16.0), theme::text()))
            .child(tr("Media library", "Медиатека"))
            .on_click(cx.listener(|view, _, window, cx| {
                view.in_workspace(window, cx, |workspace, window, cx| {
                    workspace.show_library(window, cx);
                });
            }));
        let settings = icon_button(
            "settings",
            "settings",
            tr("Settings", "Настройки"),
            theme::text(),
        )
        .on_click(cx.listener(|view, _, window, cx| {
            view.in_workspace(window, cx, |workspace, window, cx| {
                workspace.show_settings(window, cx);
            });
        }));
        let message = self.message.clone().map(|message| {
            let close = icon_button(
                "close-message",
                "close",
                tr("Close", "Закрыть"),
                theme::text(),
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.message = None;
                cx.notify();
            }));

            message_bar(message, true).child(close)
        });

        div()
            .id("projects")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .track_focus(&self.page)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "tab" {
                    return;
                }
                if event.keystroke.modifiers.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
                cx.stop_propagation();
            }))
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.bg(theme::accent().opacity(DROP_TINT))
            })
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                let paths = paths.paths().to_vec();
                view.request_form
                    .update(cx, |form, cx| form.add_files(paths, cx));
            }))
            .child(
                window_bar().child(
                    window_bar_group()
                        .ml_auto()
                        .mr(px(6.0))
                        .gap(px(8.0))
                        .child(library)
                        .child(settings),
                ),
            )
            .child(self.request_form.clone())
            .child(self.recent(window, cx))
            .children(message)
            .children(copy_bar(cx))
            .children(notice_bar(&copies(cx), None, cx))
            .children(progress_bar(&copies(cx), cx))
    }
}

/// A damaged project of the projects folder would be listed again, so it cannot be taken off.
fn can_forget(card: &ProjectCard) -> bool {
    match card.problem {
        None => false,
        Some(Problem::Missing) => true,
        Some(Problem::Unreadable) => {
            card.folder.parent() != Some(files::projects_folder().as_path())
        }
    }
}

pub fn grid_row(height: f32, grid: &Grid, window: &Window) -> Div {
    div()
        .h(px(height))
        .w_full()
        .px(px(grid.side_padding))
        .pt(px(4.0))
        .flex()
        .items_start()
        .gap(px(grid.spacing(window)))
}

/// The frame around a cover that is selected or has the keyboard.
pub fn ring(color: gpui::Hsla) -> Div {
    div()
        .absolute()
        .top(px(-4.0))
        .bottom(px(-4.0))
        .left(px(-4.0))
        .right(px(-4.0))
        .rounded(px(12.0))
        .border_2()
        .border_color(color)
}

pub fn centered_text(text: &'static str) -> Div {
    div()
        .flex_1()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .text_color(theme::muted())
        .child(text)
}

/// A line over the bottom of a screen: what went wrong or what is done, never color alone.
pub fn message_bar(message: String, is_problem: bool) -> Div {
    div()
        .absolute()
        .left(px(SIDE_PADDING))
        .bottom(px(SIDE_PADDING))
        .max_w(px(720.0))
        .pl(px(16.0))
        .pr(px(8.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(theme::line())
        .bg(theme::surface())
        .occlude()
        .child(icon(
            if is_problem { "warning" } else { "check" },
            px(20.0),
            theme::text(),
        ))
        .child(div().flex_1().min_w_0().whitespace_normal().child(message))
}

pub fn day_text(changed_at: SystemTime) -> String {
    let day = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs() / SECONDS_PER_DAY)
    };

    let today = day(SystemTime::now());
    match today.saturating_sub(day(changed_at)) {
        0 => tr("Today", "Сегодня").into(),
        1 => tr("Yesterday", "Вчера").into(),
        _ => date_text(day(changed_at), today),
    }
}

/// "12 December", with the year when it is not this one. Both arguments are days since 1970.
fn date_text(day: u64, today: u64) -> String {
    let (year, month, day_of_month) = date(day);
    let months = match Language::current() {
        Language::English => [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ],
        Language::Russian => [
            "января",
            "февраля",
            "марта",
            "апреля",
            "мая",
            "июня",
            "июля",
            "августа",
            "сентября",
            "октября",
            "ноября",
            "декабря",
        ],
    };
    let text = format!("{day_of_month} {}", months[month]);

    if year == date(today).0 {
        text
    } else {
        format!("{text} {year}")
    }
}

/// Year, month from 0 and day of the month. The count of days starts at 1 March 0000, so that the
/// leap day ends its year.
fn date(days_since_1970: u64) -> (u64, usize, u64) {
    let days = days_since_1970 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day_of_month = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = (march_month + 2) % 12;
    let year = year_of_era + era * 400 + u64::from(month < 2);

    (year, month as usize, day_of_month)
}

pub fn plural(count: u64, forms: [&'static str; 3]) -> &'static str {
    match (count % 100, count % 10) {
        (11..=14, _) => forms[2],
        (_, 1) => forms[0],
        (_, 2..=4) => forms[1],
        _ => forms[2],
    }
}
