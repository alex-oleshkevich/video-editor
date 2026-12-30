use std::sync::Arc;

use editor_core::{Problem, ReviewText};
use gpui::{Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, px};

use super::ChatView;
use crate::assistant::{Exchange, TurnState};
use crate::language::tr;
use crate::parts::{clock_text, quiet_button};
use crate::review;
use crate::theme;

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_MILLI: i64 = 1_000;

impl ChatView {
    pub(super) fn review_panel(&self, exchange: &Exchange, cx: &Context<Self>) -> Option<Div> {
        let (project, findings) = exchange.review.as_ref()?;
        if exchange.state != TurnState::Done || findings.is_empty() {
            return None;
        }
        let session = self.session.read(cx);
        let video_id = exchange.video_id;
        let is_current = session.video_id() == video_id && Arc::ptr_eq(session.project(), project);
        let video = project.video(video_id)?;
        let rows = findings.iter().enumerate().map(|(index, finding)| {
            let micros = video.frame_rate.frames_to_micros(finding.at);
            let at = clock_text(micros / MICROS_PER_SECOND);
            let problem = review::label(&finding.problem);
            let target = match finding.problem {
                Problem::TitleCovered { title_id, .. }
                | Problem::StickerPlaceTaken {
                    text: ReviewText::Title(title_id),
                    ..
                } => format!(" · title_id {title_id}"),
                Problem::CaptionsCovered { caption_id, .. }
                | Problem::StickerPlaceTaken {
                    text: ReviewText::Caption(caption_id),
                    ..
                }
                | Problem::FastCaption { caption_id, .. } => {
                    format!(" · caption_id {caption_id}")
                }
                Problem::MusicPastEnd { music_id } => format!(" · music_id {music_id}"),
                _ => String::new(),
            };
            let request = format!(
                "{} · {at} · {problem}",
                tr("Fix this review finding", "Исправь замечание проверки"),
            );
            // The agent finds the text by its id; the person has no use for it.
            let detailed = format!("{request} · {} ms{target}", micros / MICROS_PER_MILLI);
            let frame = finding.at.min(video.duration() - 1);
            let checked = project.clone();
            let can_fix = is_current && !matches!(finding.problem, Problem::GeneratedMedia);
            let fix = can_fix.then(|| {
                quiet_button(("fix-review", index), tr("Fix", "Исправить"))
                    .self_start()
                    .on_click(cx.listener(move |chat, _, window, cx| {
                        let session = chat.session.read(cx);
                        if session.video_id() != video_id
                            || !Arc::ptr_eq(session.project(), &checked)
                            || chat.assistant.read(cx).is_busy()
                        {
                            return;
                        }
                        session
                            .playback
                            .clone()
                            .update(cx, |playback, cx| playback.seek(frame, window, cx));
                        chat.scroll.scroll_to_bottom();
                        chat.assistant.update(cx, |assistant, cx| {
                            assistant.apply_suggestion(
                                request.clone(),
                                detailed.clone(),
                                window,
                                cx,
                            )
                        });
                    }))
            });

            div()
                .flex()
                .gap(px(12.0))
                .p(px(8.0))
                .child(div().flex_none().text_color(theme::muted()).child(at))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(problem)
                        .children(fix),
                )
        });

        Some(
            div()
                .mt(px(12.0))
                .flex()
                .flex_col()
                .children(rows)
                .children((!is_current).then(|| {
                    div().text_color(theme::muted()).child(tr(
                        "Run the review again for this edit",
                        "Повторите проверку после правок",
                    ))
                })),
        )
    }
}
