use std::time::Duration;

use editor_core::{ColorAdjustment, Video};
use gpui::{Context, Entity, Subscription, Task};

use crate::playback::Playback;
use crate::session::Session;

/// How long the views that only repeat typed words wait for the typing to stop.
const TYPING_PAUSE: Duration = Duration::from_millis(100);

/// Tells the timeline and the panels that repeat typed words when to draw: at once after a change
/// of the session, and after a pause when the change was typing. Only the drawing waits.
pub struct Echo {
    /// This draw waited: the view that holds the typed field has drawn the words already.
    pub is_late: bool,
    /// Nothing the timeline shows has changed since it last drew.
    pub is_look_only: bool,
    waiting: Option<Task<()>>,
    _changed: [Subscription; 2],
}

impl Echo {
    pub fn new(
        session: &Entity<Session>,
        playback: &Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let changed = [
            cx.observe(session, |echo, session, cx| {
                let (is_typed, is_look_only) = session.update(cx, |session, _| {
                    (
                        std::mem::take(&mut session.is_typed),
                        std::mem::take(&mut session.is_look_only),
                    )
                });
                if is_typed {
                    echo.waiting = Some(cx.spawn(async move |echo, cx| {
                        cx.background_executor().timer(TYPING_PAUSE).await;
                        let _ = echo.update(cx, |echo, cx| echo.draw(true, cx));
                    }));
                } else {
                    // Words still waiting have to be drawn whatever this change was.
                    let is_look_only = is_look_only && echo.waiting.is_none();
                    echo.draw(false, cx);
                    echo.is_look_only = is_look_only;
                }
            }),
            cx.observe(playback, |echo, playback, cx| {
                if echo.waiting.is_some() && playback.read(cx).is_playing() {
                    echo.draw(false, cx);
                }
            }),
        ];

        Self {
            is_late: false,
            is_look_only: false,
            waiting: None,
            _changed: changed,
        }
    }

    fn draw(&mut self, is_late: bool, cx: &mut Context<Self>) {
        self.is_late = is_late;
        self.is_look_only = false;
        self.waiting = None;
        cx.notify();
    }
}

/// Whether two states of a video differ at most in how the picture looks, which no block, wave or
/// mark of the timeline shows. It runs on each step of a drag, so it copies only the changed items.
pub fn differ_only_in_looks(before: &Video, after: &Video) -> bool {
    // Every field is named, so a new one does not count as a look by accident.
    let Video {
        video_id,
        name,
        width,
        height,
        frame_rate,
        clips,
        music,
        captions,
        caption_style: _,
        caption_look: _,
        words_per_line: _,
        caption_center_y: _,
        caption_key_look: _,
        progress_bar,
        style,
        style_overrides,
        titles,
        overlays,
        effects,
        tracks,
        platform,
        cover_ms,
        cover_media_id,
        generated_variants,
        post_text,
        post_hashtags,
        markers,
    } = before;

    *video_id == after.video_id
        && *name == after.name
        && (*width, *height) == (after.width, after.height)
        && *frame_rate == after.frame_rate
        && alike(clips, &after.clips, |clip, new| {
            clip.color.clone_from(&new.color);
            clip.filter.clone_from(&new.filter);
            clip.effect.clone_from(&new.effect);
            clip.placement.clone_from(&new.placement);
            clip.green_screen.clone_from(&new.green_screen);
            clip.background.clone_from(&new.background);
            clip.camera.clone_from(&new.camera);
        })
        && *music == after.music
        && *captions == after.captions
        && *progress_bar == after.progress_bar
        && *style == after.style
        && *style_overrides == after.style_overrides
        && alike(titles, &after.titles, |title, new| {
            title.style.clone_from(&new.style);
            title.center_x = new.center_x;
            title.center_y = new.center_y;
            title.scale_percent = new.scale_percent;
            title.look.clone_from(&new.look);
            title.animation.clone_from(&new.animation);
        })
        && alike(overlays, &after.overlays, |overlay, new| {
            overlay.center_x = new.center_x;
            overlay.center_y = new.center_y;
            overlay.scale_percent = new.scale_percent;
            overlay.green_screen.clone_from(&new.green_screen);
            overlay.placement.clone_from(&new.placement);
        })
        && alike(effects, &after.effects, |effect, new| {
            effect.strength_percent = new.strength_percent;
            // A block is named by which filter it has and whether it has a color.
            if let (Some(filter), Some(moved)) = (&mut effect.filter, new.filter)
                && filter.kind == moved.kind
            {
                *filter = moved;
            }
            let plain = ColorAdjustment::default();
            if (effect.color == plain) == (new.color == plain) {
                effect.color = new.color;
            }
        })
        && *tracks == after.tracks
        && *platform == after.platform
        && *cover_ms == after.cover_ms
        && *cover_media_id == after.cover_media_id
        && *generated_variants == after.generated_variants
        && *post_text == after.post_text
        && *post_hashtags == after.post_hashtags
        && *markers == after.markers
}

/// Whether two lists are equal once the looks of the new items are written over the old ones.
fn alike<T: Clone + PartialEq>(before: &[T], after: &[T], take_looks: impl Fn(&mut T, &T)) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| {
            old == new || {
                let mut seen = old.clone();
                take_looks(&mut seen, new);
                seen == *new
            }
        })
}
