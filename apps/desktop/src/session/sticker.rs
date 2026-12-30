use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use editor_core::{STICKER_CANVAS_FILE, STICKER_CANVAS_SVG, StickerKind, folder_inside};
use gpui::{AppContext, Context, Window};

use super::Session;
use crate::language::tr;
use crate::settings::Settings;

const STICKER_MICROS: i64 = 3_000_000;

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
        if self.video().duration() == 0 {
            self.message = Some(tr("Add a video first", "Сначала добавьте видео").into());
            cx.notify();
            return;
        }

        let playhead = self.playback.read(cx).frame();
        let folder = self.folder.clone();
        cx.spawn_in(window, async move |session, cx| {
            let written = cx
                .background_spawn(async move { write_canvas(&folder) })
                .await;
            let _ = session.update_in(cx, |session, window, cx| match written {
                Ok(()) => session.insert_sticker(kind, playhead, window, cx),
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
        playhead: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let video = self.video();
        let end = video.duration();
        if end == 0 {
            return;
        }

        let start = playhead.clamp(0, end - 1);
        let duration = video
            .frame_rate
            .micros_to_frames(STICKER_MICROS)
            .min(end - start);
        let platforms = &cx.global::<Settings>().platforms;
        let Some((operation, overlay)) = self.project().add_sticker(
            self.video_id,
            kind,
            (start, duration),
            (None, None),
            platforms,
        ) else {
            return;
        };
        self.apply(operation, window, cx);
        self.select_overlay(overlay.overlay_id, cx);
        // At its first frame a sticker that appears is not there yet.
        let appear_frames = overlay.sticker.map_or(0, |sticker| sticker.appear_frames);
        let appeared = start + appear_frames.min(duration - 1);
        self.playback
            .update(cx, |playback, cx| playback.seek(appeared, window, cx));
    }
}
