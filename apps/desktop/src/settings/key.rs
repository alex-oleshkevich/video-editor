use editor_agent::{ApiError, ApiKey, KeyError, delete_key, read_key, save_key};
use gpui::{
    AppContext, Context, Div, Entity, FontWeight, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use crate::account;
use crate::language::tr;
use crate::parts::{field, icon, quiet_button};
use crate::theme;

// Stands for a saved key: the key itself is never read back into the window.
const SAVED_DOTS: &str = "••••••••••••••••••••••••";

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyState {
    Reading,
    Missing,
    Saved,
    Refused,
    NoKeychain,
    Failed,
    NotAKey,
}

enum Change {
    Read,
    Save(ApiKey),
    Remove,
}

pub struct KeyField {
    input: Entity<InputState>,
    state: KeyState,
    _typed: Subscription,
}

impl KeyField {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let _typed = cx.subscribe_in(&input, window, |view, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => view.save(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        let mut view = Self {
            input,
            state: KeyState::Reading,
            _typed,
        };
        view.apply(Change::Read, window, cx);

        view
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value();
        match ApiKey::new(&typed) {
            Some(key) => self.apply(Change::Save(key), window, cx),
            None if typed.trim().is_empty() => {}
            None => {
                self.state = KeyState::NotAKey;
                cx.notify();
            }
        }
    }

    /// The keychain and OpenRouter both block, so they answer later.
    fn apply(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| {
            let is_change = !matches!(change, Change::Read);
            let changed = cx
                .background_spawn(async move {
                    match change {
                        Change::Read => read_key(),
                        Change::Save(key) => save_key(&key).map(|()| Some(key)),
                        Change::Remove => delete_key().map(|()| None),
                    }
                })
                .await;
            let key = changed.as_ref().ok().cloned().flatten();
            let _ = view.update_in(cx, |view, window, cx| {
                view.state = match changed {
                    Ok(Some(_)) => KeyState::Saved,
                    Ok(None) => KeyState::Missing,
                    Err(KeyError::NoKeychain) => KeyState::NoKeychain,
                    Err(KeyError::Failed) => KeyState::Failed,
                };
                let is_saved = view.state == KeyState::Saved;
                view.input.update(cx, |input, cx| {
                    if is_saved {
                        input.set_value("", window, cx);
                    }
                    input.set_placeholder(
                        if is_saved { SAVED_DOTS } else { "sk-or-…" },
                        window,
                        cx,
                    );
                });
                if is_change {
                    account::key_changed();
                }
                cx.notify();
            });

            let Some(key) = key else { return };
            let checked = cx
                .background_spawn(async move { account::client(Some(key))?.check_key() })
                .await;
            if matches!(checked, Err(ApiError::KeyRefused)) {
                let _ = view.update(cx, |view, cx| {
                    view.state = KeyState::Refused;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn note(&self) -> Div {
        let (is_problem, text) = match self.state {
            KeyState::Reading => (false, tr("Looking for the key…", "Ищу ключ…")),
            KeyState::Missing | KeyState::Saved => (
                false,
                tr(
                    "Stored in the system keychain",
                    "Хранится в системной связке ключей",
                ),
            ),
            KeyState::Refused => (
                true,
                tr(
                    "OpenRouter refused this key. Enter another one",
                    "OpenRouter не принял этот ключ. Введите другой",
                ),
            ),
            KeyState::NoKeychain => (
                true,
                tr(
                    "No keychain is available on this computer, so the key cannot be saved",
                    "На этом компьютере нет связки ключей, поэтому ключ сохранить нельзя",
                ),
            ),
            KeyState::Failed => (
                true,
                tr(
                    "The keychain refused. Try again",
                    "Связка ключей отказала. Попробуйте ещё раз",
                ),
            ),
            KeyState::NotAKey => (
                true,
                tr(
                    "A key has no spaces. Copy it again",
                    "В ключе не бывает пробелов. Скопируйте его ещё раз",
                ),
            ),
        };

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .gap(px(8.0))
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(theme::muted())
            .children(is_problem.then(|| icon("warning", px(16.0), theme::text())))
            .child(div().flex_1().min_w_0().child(text))
    }
}

impl Render for KeyField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_typed = !self.input.read(cx).value().is_empty();
        let save = has_typed.then(|| {
            quiet_button("save-key", tr("Save", "Сохранить"))
                .on_click(cx.listener(|view, _, window, cx| view.save(window, cx)))
        });
        let has_key = matches!(self.state, KeyState::Saved | KeyState::Refused);
        let remove = (has_key && !has_typed).then(|| {
            quiet_button("remove-key", tr("Remove the key", "Удалить ключ"))
                .on_click(cx.listener(|view, _, window, cx| view.apply(Change::Remove, window, cx)))
        });
        let title = tr("OpenRouter key", "Ключ OpenRouter");

        div()
            .mt(px(32.0))
            .child(
                div()
                    .mb(px(8.0))
                    .h(px(32.0))
                    .flex()
                    .items_center()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                field().child(
                    Input::new(&self.input)
                        .appearance(false)
                        .px_0()
                        .disabled(self.state == KeyState::NoKeychain)
                        .aria_label(title),
                ),
            )
            .child(
                div()
                    .min_h(px(32.0))
                    .flex()
                    .items_center()
                    .gap(px(16.0))
                    .child(self.note())
                    .children(save)
                    .children(remove),
            )
    }
}
