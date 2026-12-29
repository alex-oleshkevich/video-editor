use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;

use editor_core::{
    Media, Operation, Overlay, STICKER_CANVAS_FILE, STICKER_CANVAS_SVG, Sticker, StickerKind,
    folder_inside,
};
use gpui::{AppContext, Context, Window};

use super::Session;
use crate::language::tr;
use crate::settings::Settings;

const STICKER_MICROS: i64 = 3_000_000;
const APPEAR_MICROS: i64 = 500_000;
const STICKER_SCALE_PERCENT: u32 = 40;
const CANVAS_SIZE: (u32, u32) = (1000, 1000);

/// The empty picture the stickers of a project stand on.
fn write_canvas(folder: &Path) -> io::Result<()> {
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
                            "Cannot write to the project folder",
                            "Не удаётся записать в папку проекта",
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
        let duration = video.frame_rate.micros_to_frames(STICKER_MICROS);
        let appear_frames = video.frame_rate.micros_to_frames(APPEAR_MICROS);
        let canvas = self
            .project()
            .media
            .iter()
            .find(|media| media.is_sticker_canvas())
            .cloned();
        let is_new = canvas.is_none();
        let canvas = canvas.unwrap_or_else(Media::sticker_canvas);

        let mut overlay = Overlay::new(canvas.media_id, start, duration.min(end - start), false);
        overlay.sticker = Some(Sticker::new(kind, appear_frames));
        let platforms = &cx.global::<Settings>().platforms;
        let place = platforms.free_place(video, CANVAS_SIZE, STICKER_SCALE_PERCENT);
        overlay.center_x = place.center_x;
        overlay.center_y = place.center_y;
        overlay.scale_percent = place.scale_percent;
        let overlay_id = overlay.overlay_id;

        let added = Operation::AddOverlay {
            video_id: self.video_id,
            overlay,
        };
        let operation = if is_new {
            Operation::Batch {
                operations: vec![Operation::AddMedia { media: canvas }, added],
            }
        } else {
            added
        };
        self.apply(operation, window, cx);
        self.select_overlay(overlay_id, cx);
        // At its first frame a sticker that appears is not there yet.
        let appeared = start + appear_frames.min(duration.min(end - start) - 1);
        self.playback
            .update(cx, |playback, cx| playback.seek(appeared, window, cx));
    }
}
