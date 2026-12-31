use editor_agent::{FOLDED_LINES, FilePlace, PermissionFile, PermissionKind, PermissionRequest};
use gpui::{
    AnimationElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{ChatView, choice, stop_asking_line};
use crate::assistant::Exchange;
use crate::language::{Language, tr};
use crate::parts::{fade_in, icon, plain_button, quiet_button};
use crate::projects::plural;
use crate::settings::Settings;
use crate::theme;

/// Above the number of files a card shows with their changes, so these name the other blocks.
const OTHER_FILES_BLOCK: usize = 998;
const COMMAND_BLOCK: usize = 999;
const TITLE_BLOCK: usize = 997;
const DETAILS_BLOCK: usize = 996;
const TURNED_DOWN_BLOCK: usize = 995;

impl ChatView {
    pub(super) fn permissions(
        &self,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Vec<AnimationElement<Div>> {
        exchange
            .permissions
            .iter()
            .map(|request| {
                // The yes to an agent that never asks holds until it stops, so it is not "once".
                let answers = match request.kind {
                    PermissionKind::StartWithoutAsking => [
                        (true, tr("Use it", "Работать с ним")),
                        (false, tr("Don't use it", "Не работать")),
                    ],
                    PermissionKind::Export => [
                        (true, tr("Export", "Экспортировать")),
                        (false, tr("Don't export", "Не экспортировать")),
                    ],
                    _ => [
                        (true, tr("Allow once", "Разрешить один раз")),
                        (false, tr("Don't allow", "Не разрешать")),
                    ],
                };
                let card = request.request_id as usize;
                let buttons = answers.map(|(is_allowed, label)| {
                    let request_id = request.request_id;
                    choice(("permission", card * 2 + usize::from(is_allowed)), label)
                        .on_click(cx.listener(move |chat, _, _, cx| {
                            chat.assistant.update(cx, |assistant, cx| {
                                assistant.answer_permission(request_id, is_allowed, cx);
                            });
                        }))
                        .child(label)
                });
                // These two are asked whatever the switch says.
                let can_stop_asking = !matches!(
                    request.kind,
                    PermissionKind::StartWithoutAsking | PermissionKind::Export
                ) && !cx.global::<Settings>().skips_questions;
                let stop_asking = can_stop_asking.then(|| {
                    stop_asking_line(("stop-asking", card)).on_click(cx.listener(
                        |chat, _, _, cx| {
                            chat.assistant
                                .update(cx, |assistant, cx| assistant.stop_asking(cx));
                        },
                    ))
                });

                let question = self
                    .permission_facts(request, cx)
                    .children(buttons)
                    .children(stop_asking);

                fade_in(("permission-in", card), question)
            })
            .collect()
    }

    /// What was refused without a question, folded, and the way to be asked about it.
    pub(super) fn turned_down(
        &self,
        index: usize,
        exchange: &Exchange,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let count = exchange.turned_down_count;
        if count == 0 {
            return None;
        }
        let block = (index, TURNED_DOWN_BLOCK);
        let label = match Language::current() {
            Language::English if count == 1 => "Refused 1 request".to_owned(),
            Language::English => format!("Refused {count} requests"),
            Language::Russian => format!(
                "{} {count} {}",
                plural(count, ["Отклонён", "Отклонено", "Отклонено"]),
                plural(count, ["запрос", "запроса", "запросов"]),
            ),
        };
        let requests = exchange
            .turned_down
            .iter()
            .filter(|_| self.unfolded.contains(&block))
            .map(|request| self.permission_facts(request, cx));
        let is_last = index + 1 == self.assistant.read(cx).exchanges.len();
        let repeat = (is_last && !exchange.is_busy()).then(|| {
            let label = tr("Repeat with questions", "Повторить с вопросами");
            quiet_button(("repeat-with-questions", index), label)
                .self_start()
                .on_click(cx.listener(move |chat, _, window, cx| {
                    chat.assistant.update(cx, |assistant, cx| {
                        assistant.repeat_with_questions(index, window, cx);
                    });
                }))
        });

        Some(
            div()
                .mt(px(20.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(icon("close", px(16.0), theme::muted()))
                        .child(fold_button(block, label.clone(), label, cx)),
                )
                .children(requests)
                .children(repeat),
        )
    }

    /// All that a request would do, in the words of the app and then of the agent.
    fn permission_facts(&self, request: &PermissionRequest, cx: &Context<Self>) -> Div {
        // Blocks go by the request, so a card keeps its own when it moves.
        let card = request.request_id as usize;
        let is_edit = matches!(
            request.kind,
            PermissionKind::Edit | PermissionKind::Delete | PermissionKind::Move
        );
        let files =
            request.files.iter().enumerate().map(|(file_index, file)| {
                self.permission_file((card, file_index), file, is_edit, cx)
            });
        let other_files = (!request.other_files.is_empty()).then(|| self.other_files(request, cx));
        let text = |block, name: &str, lines: &[String]| {
            (!lines.is_empty())
                .then(|| self.shown_text((card, block), name, lines, cx).mb(px(12.0)))
        };
        // Under the app's own words comes the title in the agent's words and language.
        let title = (!request.title.is_empty()).then(|| {
            self.shown_text(
                (card, TITLE_BLOCK),
                tr("title", "название"),
                &request.title,
                cx,
            )
            .mb(px(8.0))
            .text_size(px(12.0))
        });
        let reach = (!request.reach.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .mb(px(12.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .children(request.reach.iter().map(|line| div().child(line.clone())))
        });
        let command = text(COMMAND_BLOCK, tr("command", "команду"), &request.command);
        let details = text(
            DETAILS_BLOCK,
            tr("details", "подробности"),
            &request.details,
        );
        div()
            .mt(px(20.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(heading(request).map(|heading| {
                div()
                    .mb(px(4.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading)
            }))
            .children(title)
            .children(files)
            .children(other_files)
            .children(reach)
            .children(command)
            .children(details)
    }

    fn permission_file(
        &self,
        block: (usize, usize),
        file: &PermissionFile,
        is_edit: bool,
        cx: &Context<Self>,
    ) -> Div {
        let warning = match file.place {
            FilePlace::ProjectFile => Some(tr(
                "This is the project file itself",
                "Это файл самого проекта",
            )),
            FilePlace::Outside => Some(tr("Outside the project folder", "Вне папки проекта")),
            FilePlace::Inside => None,
        };
        let change = if !file.change.is_empty() {
            Some(self.shown_text(block, &file.path, &file.change, cx))
        } else {
            is_edit.then(|| {
                note(tr(
                    "The agent did not send the change. If you are not sure, do not allow it",
                    "Агент не прислал саму правку. Если не уверены, не разрешайте",
                ))
            })
        };

        div()
            .mb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .w_full()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(file.path.clone()),
            )
            .children(warning.map(|warning| div().w_full().child(warning)))
            .children(change)
    }

    /// The names of the files after those shown with their changes.
    fn other_files(&self, request: &PermissionRequest, cx: &Context<Self>) -> Div {
        let block = (request.request_id as usize, OTHER_FILES_BLOCK);
        let is_open = self.unfolded.contains(&block);
        let names = request.other_files.iter().filter(|_| is_open);
        let unshown = note(tr(
            "The changes of the other files are not shown",
            "Правки остальных файлов не показаны",
        ));
        let label = if is_open {
            tr("Show less", "Свернуть").to_owned()
        } else {
            let show = tr("Show all files:", "Показать все файлы:");
            format!("{show} {}", request.files.len() + request.other_files.len())
        };

        div()
            .mb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(unshown)
            .child(fold_button(block, label.clone(), label, cx))
            .children(names.map(|name| div().w_full().child(name.clone())))
    }

    /// Text of the agent as plain lines, folded when long.
    fn shown_text(
        &self,
        block: (usize, usize),
        name: &str,
        text: &[String],
        cx: &Context<Self>,
    ) -> Div {
        let is_open = self.unfolded.contains(&block);
        let is_long = text.len() > FOLDED_LINES;
        let shown = if is_open { text.len() } else { FOLDED_LINES };
        let lines = text
            .iter()
            .take(shown)
            .map(|line| div().w_full().child(line.clone()));
        let fold = is_long.then(|| {
            let label = if is_open {
                tr("Show less", "Свернуть").to_owned()
            } else {
                let show = tr("Show all lines:", "Показать все строки:");
                format!("{show} {}", text.len())
            };
            let name = format!("{label}, {name}");

            fold_button(block, name, label, cx)
        });
        div()
            .flex()
            .flex_col()
            .text_size(px(11.0))
            .children(lines)
            .children(fold)
    }
}

/// What the app itself says a question is about.
fn heading(request: &PermissionRequest) -> Option<&'static str> {
    let has_files = !request.files.is_empty();
    Some(match request.kind {
        PermissionKind::Edit if has_files => tr("Edit files", "Изменить файлы"),
        PermissionKind::Delete if has_files => tr("Delete files", "Удалить файлы"),
        PermissionKind::Move if has_files => tr("Move files", "Переместить файлы"),
        PermissionKind::Edit => tr("Edit", "Изменить"),
        PermissionKind::Delete => tr("Delete", "Удалить"),
        PermissionKind::Move => tr("Move", "Переместить"),
        PermissionKind::Read => tr("Read", "Прочитать"),
        PermissionKind::Search => tr("Search", "Поискать"),
        PermissionKind::Run => tr("Run a command", "Выполнить команду"),
        PermissionKind::Fetch => tr("Open an address", "Открыть адрес"),
        PermissionKind::StartWithoutAsking => tr(
            "This agent does not ask before it acts. Use it anyway?",
            "Этот агент не спрашивает перед действиями. Всё равно работать с ним?",
        ),
        PermissionKind::Export => tr("Export this video?", "Экспортировать этот ролик?"),
        PermissionKind::Other => return None,
    })
}

fn fold_button(block: (usize, usize), name: String, label: String, cx: &Context<ChatView>) -> Div {
    let id = block.0 * 1000 + block.1;

    div().flex().child(
        plain_button(("unfold", id), name)
            .h(px(28.0))
            .text_size(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|style| style.opacity(0.8))
            .on_click(cx.listener(move |chat, _, _, cx| {
                if !chat.unfolded.remove(&block) {
                    chat.unfolded.insert(block);
                }
                cx.notify();
            }))
            .child(label),
    )
}

fn note(text: impl IntoElement) -> Div {
    div().w_full().text_color(theme::muted()).child(text)
}
