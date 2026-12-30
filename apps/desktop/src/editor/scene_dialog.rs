//! What the model wrote about each scene of a file, for the person to correct.

use std::path::{Path, PathBuf};

use editor_agent::{SceneNote, correct_note, load_notes};
use editor_core::{Media, MediaId};
use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, px,
};
use gpui_component::WindowExt;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};

use crate::language::tr;
use crate::parts::clock_text;
use crate::session::Session;
use crate::theme;

const DIALOG_WIDTH: f32 = 560.0;
const LIST_HEIGHT: f32 = 360.0;
const TIME_WIDTH: f32 = 48.0;
const MILLIS_PER_SECOND: i64 = 1000;

struct Row {
    note: SceneNote,
    input: Entity<InputState>,
}

struct SceneDescriptions {
    session: Entity<Session>,
    folder: PathBuf,
    media_id: MediaId,
    /// `None` while the notes are being read.
    rows: Option<Vec<Row>>,
}

pub(super) fn open(session: Entity<Session>, media: &Media, window: &mut Window, cx: &mut App) {
    let folder = session.read(cx).folder().to_owned();
    let title = SharedString::from(format!(
        "{}: {}",
        tr("Scene descriptions", "Описания сцен"),
        media.name
    ));
    let media_id = media.media_id;
    let list = cx.new(|cx| SceneDescriptions::new(session, folder, media_id, window, cx));

    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let saved = list.clone();
        let has_notes = list.read(cx).rows.iter().flatten().next().is_some();
        let ok_text = if has_notes {
            tr("Save", "Сохранить")
        } else {
            tr("Close", "Закрыть")
        };
        dialog
            .centered()
            .width(px(DIALOG_WIDTH))
            .title(title.clone())
            .child(list.clone())
            .button_props(
                DialogButtonProps::default()
                    .show_cancel(has_notes)
                    .ok_text(ok_text)
                    .cancel_text(tr("Cancel", "Отмена")),
            )
            .on_ok(move |_, _, cx| {
                saved.update(cx, |list, cx| list.save(cx));
                true
            })
    });
}

impl SceneDescriptions {
    fn new(
        session: Entity<Session>,
        folder: PathBuf,
        media_id: MediaId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let read_from = folder.clone();
        cx.spawn_in(window, async move |list, cx| {
            let notes = cx
                .background_spawn(async move { load_notes(&read_from, media_id) })
                .await;
            let _ = list.update_in(cx, |list, window, cx| {
                let rows = notes.unwrap_or_default().into_iter().map(|note| {
                    let input = cx.new(|cx| InputState::new(window, cx).default_value(note.text()));
                    Row { note, input }
                });
                list.rows = Some(rows.collect());
                cx.notify();
            });
        })
        .detach();

        Self {
            session,
            folder,
            media_id,
            rows: None,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let changed: Vec<(i64, i64, String)> = self
            .rows
            .iter()
            .flatten()
            .filter_map(|row| {
                let written = row.input.read(cx).value();
                (written.as_ref() != row.note.text())
                    .then(|| (row.note.from_ms, row.note.to_ms, written.to_string()))
            })
            .collect();
        if changed.is_empty() {
            return;
        }
        let (session, folder, media_id) =
            (self.session.clone(), self.folder.clone(), self.media_id);

        // The dialog is gone before the write ends, so the task does not hold the list.
        cx.spawn(async move |_, cx| {
            let saved = cx
                .background_spawn(async move { write(&folder, media_id, changed) })
                .await;
            if saved.is_err() {
                tracing::warn!(%media_id, "cannot save a scene description");
                session.update(cx, |session, cx| {
                    session.message = Some(
                        tr(
                            "Could not save the description. Check the free disk space",
                            "Не удалось сохранить описание. Проверьте место на диске",
                        )
                        .into(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

fn write(
    folder: &Path,
    media_id: MediaId,
    changed: Vec<(i64, i64, String)>,
) -> std::io::Result<()> {
    for (from_ms, to_ms, text) in changed {
        correct_note(folder, media_id, from_ms, to_ms, &text)?;
    }

    Ok(())
}

impl Render for SceneDescriptions {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let status = match &self.rows {
            None => Some(tr("Reading…", "Читаем…")),
            Some(rows) if rows.is_empty() => Some(tr(
                "Nobody has described this file yet. Ask the agent to describe its scenes (paid).",
                "Этот файл ещё не описан. Попросите агента описать его сцены (платно).",
            )),
            Some(_) => None,
        };

        div()
            .id("scene-descriptions")
            .flex()
            .flex_col()
            .gap(px(8.0))
            .max_h(px(LIST_HEIGHT))
            .overflow_y_scroll()
            .children(status)
            .children(self.rows.iter().flatten().map(|row| {
                let time = clock_text(row.note.from_ms / MILLIS_PER_SECOND);
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(TIME_WIDTH))
                            .flex_none()
                            .text_color(theme::muted())
                            .child(time),
                    )
                    .child(
                        Input::new(&row.input)
                            .aria_label(clock_text(row.note.from_ms / MILLIS_PER_SECOND)),
                    )
            }))
    }
}
