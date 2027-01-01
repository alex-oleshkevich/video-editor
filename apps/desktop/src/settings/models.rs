use std::sync::Arc;

use editor_agent::{Catalog, Work};
use gpui::{
    AppContext, Context, Div, Entity, EventEmitter, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};

use super::{AgentKind, Settings};
use crate::account::{self, ModelList};
use crate::language::{Label, tr};
use crate::model_menu::{Groups, ModelMenu, OpenProviders, Trigger};
use crate::parts::icon;
use crate::theme;

const WORKS: [(Work, Label); 8] = [
    (Work::Chat, Label("Chat and editing", "Чат и монтаж")),
    (Work::Watch, Label("Watching video", "Просмотр видео")),
    (Work::CreateVideo, Label("Creating video", "Создание видео")),
    (Work::EditVideo, Label("Editing video", "Правка видео")),
    (Work::Image, Label("Pictures", "Картинки")),
    (Work::Music, Label("Music", "Музыка")),
    (Work::Sound, Label("Sound effects", "Звуковые эффекты")),
    (
        Work::Transcribe,
        Label("Speech recognition", "Распознавание речи"),
    ),
];

pub struct ModelsPage {
    list: ModelList,
    menus: [Entity<ModelMenu>; WORKS.len()],
    _asked: Subscription,
}

impl EventEmitter<OpenProviders> for ModelsPage {}

impl ModelsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let menus = std::array::from_fn(|row| {
            let (work, label) = WORKS[row];
            // Outside agents only chat and edit so far.
            let groups = if work == Work::Chat {
                Groups::Agents
            } else {
                Groups::OpenRouter
            };
            cx.new(|cx| ModelMenu::new(work, label.text(), groups, Trigger::Field, window, cx))
        });
        let _asked = cx.subscribe(&menus[0], |_, _, _: &OpenProviders, cx| {
            cx.emit(OpenProviders);
        });
        let mut page = Self {
            list: ModelList::Loading,
            menus,
            _asked,
        };
        page.load(cx);

        page
    }

    /// The saved list shows at once; a fresh one replaces it when it comes.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.list = ModelList::Loading;
        cx.spawn(async move |page, cx| {
            let saved = cx
                .background_spawn(async { account::saved_catalog().map(Arc::new) })
                .await;
            if let Some(saved) = saved.clone() {
                let _ = page.update(cx, |page, cx| page.show(ModelList::Fresh(saved), cx));
            }
            let list = cx
                .background_spawn(async { account::refreshed_list(saved) })
                .await;
            let _ = page.update(cx, |page, cx| page.show(list, cx));
        })
        .detach();
    }

    fn show(&mut self, list: ModelList, cx: &mut Context<Self>) {
        self.list = list;
        if let ModelList::Fresh(catalog) | ModelList::Saved(catalog) = &self.list {
            for menu in &self.menus {
                menu.update(cx, |menu, cx| menu.set_catalog(Some(catalog.clone()), cx));
            }
        }
        cx.notify();
    }

    fn catalog(&self) -> Option<&Catalog> {
        match &self.list {
            ModelList::Fresh(catalog) | ModelList::Saved(catalog) => Some(catalog),
            ModelList::Loading | ModelList::Failed => None,
        }
    }

    fn row(&self, row: usize, cx: &mut Context<Self>) -> Div {
        let (work, label) = WORKS[row];
        let settings = cx.global::<Settings>();
        // An outside agent chats with its own models, so nothing here is in use then.
        let is_outside = work == Work::Chat && settings.agent.kind() != AgentKind::BuiltIn;
        let chosen = settings.models.get(work.name()).filter(|_| !is_outside);
        let is_gone = chosen.is_some_and(|model_id| {
            self.catalog().is_some_and(|catalog| {
                !catalog
                    .for_work(work)
                    .any(|model| &model.model_id == model_id)
            })
        });
        let gone = is_gone.then(|| {
            div()
                .mt(px(4.0))
                .flex()
                .justify_end()
                .items_center()
                .gap(px(8.0))
                .text_size(px(11.0))
                .text_color(theme::muted())
                .child(icon("warning", px(16.0), theme::text()))
                .child(tr(
                    "The chosen model is no longer listed, so Automatic is used",
                    "Выбранной модели больше нет в списке, работает «Автоматически»",
                ))
        });

        div()
            .mb(px(16.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(12.0)).child(label.text()))
                    .child(self.menus[row].clone()),
            )
            .children(gone)
    }

    fn state_note(&self, cx: &mut Context<Self>) -> Option<Div> {
        let text = match &self.list {
            ModelList::Fresh(_) => return None,
            ModelList::Loading => tr("Getting the list of models…", "Получаю список моделей…"),
            ModelList::Saved(_) => tr(
                "No connection. This is the list saved earlier",
                "Нет связи. Это сохранённый раньше список",
            ),
            ModelList::Failed => account::no_list_text(),
        };
        let mark = (!matches!(self.list, ModelList::Loading))
            .then(|| icon("warning", px(16.0), theme::text()));
        let retry = matches!(self.list, ModelList::Failed | ModelList::Saved(_)).then(|| {
            let label = tr("Try again", "Повторить");
            crate::parts::quiet_button("retry-models", label)
                .ml_auto()
                .on_click(cx.listener(|page, _, _, cx| {
                    page.load(cx);
                    cx.notify();
                }))
        });

        Some(
            div()
                .mb(px(16.0))
                .min_h(px(28.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_color(theme::muted())
                .children(mark)
                .child(text)
                .children(retry),
        )
    }
}

impl Render for ModelsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let note = self.state_note(cx);
        let rows: Vec<Div> = (0..WORKS.len()).map(|row| self.row(row, cx)).collect();

        div().children(rows).children(note)
    }
}
