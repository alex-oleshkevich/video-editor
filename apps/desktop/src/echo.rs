use std::time::Duration;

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
                let is_typed =
                    session.update(cx, |session, _| std::mem::take(&mut session.is_typed));
                if is_typed {
                    echo.waiting = Some(cx.spawn(async move |echo, cx| {
                        cx.background_executor().timer(TYPING_PAUSE).await;
                        let _ = echo.update(cx, |echo, cx| echo.draw(true, cx));
                    }));
                } else {
                    echo.draw(false, cx);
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
            waiting: None,
            _changed: changed,
        }
    }

    fn draw(&mut self, is_late: bool, cx: &mut Context<Self>) {
        self.is_late = is_late;
        self.waiting = None;
        cx.notify();
    }
}
