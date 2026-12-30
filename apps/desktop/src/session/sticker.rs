use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use editor_core::{
    Dropped, Landing, Over, Pointed, STICKER_CANVAS_FILE, STICKER_CANVAS_SVG, StickerKind,
    folder_inside,
};
use gpui::{AppContext, Context, Window};

use super::Session;
use crate::language::tr;
use crate::settings::Settings;

/// The empty picture the stickers of a project stand on.
pub fn write_canvas(folder: &Path) -> io::Result<()> {
    folder_inside(folder, "sources")?;

    // A file that is already there is left alone, and a link is not followed.
    let path = folder.join(STICKER_CANVAS_FILE);
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(STICKER_CANVAS_SVG.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

impl Session {
    /// Puts a sticker at the playhead and selects it.
    pub fn add_sticker(&mut self, kind: StickerKind, window: &mut Window, cx: &mut Context<Self>) {
        let pointed = Pointed {
            frame: self.playback.read(cx).frame(),
            over: Over::Picture { center: None },
            is_following: false,
        };
        match self
            .project()
            .landing(self.video(), Dropped::Sticker, pointed)
        {
            Ok(landing) => self.drop_sticker(kind, landing, pointed, window, cx),
            Err(refused) => {
                self.message = Some(self.refused_drop(refused));
                cx.notify();
            }
        }
    }

    /// Adds a sticker where `landing` answered the drop at `place`, once its canvas is written.
    pub fn drop_sticker(
        &mut self,
        kind: StickerKind,
        landing: Landing,
        place: Pointed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video_id = self.video_id;
        // Asked again once the canvas is written, at the moment it was aimed at.
        let shown = self.shown(Dropped::Sticker, landing, place);
        let aim = self.aim_at(place.frame);
        let folder = self.folder.clone();
        cx.spawn_in(window, async move |session, cx| {
            let written = cx
                .background_spawn(async move { write_canvas(&folder) })
                .await;
            let _ = session.update_in(cx, |session, window, cx| match written {
                Ok(()) => {
                    let found = session.aimed_at(aim).map(|frame| {
                        let at = Pointed { frame, ..place };
                        let project = session.project();
                        (
                            frame,
                            project.landing(session.video(), Dropped::Sticker, at),
                        )
                    });
                    match found {
                        Some((frame, Ok(landing)))
                            if session.video_id == video_id
                                && shown.is_still(landing, frame, session.video()) =>
                        {
                            session.insert_sticker(kind, landing, window, cx);
                        }
                        found => {
                            session.message = Some(match found {
                                Some((_, Err(refused))) => session.refused_drop(refused),
                                _ => tr(
                                    "The video changed, so the sticker was not added",
                                    "Видео изменилось, стикер не добавлен",
                                )
                                .to_owned(),
                            });
                            cx.notify();
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %error.kind(), "the sticker canvas is not written");
                    session.message = Some(
                        tr(
                            "Cannot write to the project folder. Check the free disk space and your access",
                            "Не удалось записать в папку проекта. Проверьте место на диске и права",
                        )
                        .into(),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn insert_sticker(
        &mut self,
        kind: StickerKind,
        landing: Landing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let platforms = &cx.global::<Settings>().platforms;
        let center = landing.center.unzip();
        let Some((operation, overlay)) = self.project().add_sticker(
            self.video_id,
            kind,
            (landing.start, landing.duration),
            center,
            platforms,
        ) else {
            return;
        };
        self.apply(operation, window, cx);
        self.select_overlay(overlay.overlay_id, cx);
        // At its first frame a sticker that appears is not there yet.
        let appear_frames = overlay.sticker.map_or(0, |sticker| sticker.appear_frames);
        let appeared = landing.start + appear_frames;
        self.playback
            .update(cx, |playback, cx| playback.seek(appeared, window, cx));
    }
}
