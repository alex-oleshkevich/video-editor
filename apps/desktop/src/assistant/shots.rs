//! What the video still lacks: the shots the agent names, and what the person does with them.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use editor_agent::{CreateRequest, Creation, Shot, Submission, ToolReply};
use editor_core::{MessageId, Project, VideoId};
use gpui::{AppContext, Context};

use super::Assistant;
use crate::creation::{self, Asked, AskedBy, Price, order_of, price_of};
use crate::settings::{self, Settings};

pub struct ShotCard {
    pub shot: Shot,
    pub price: Price,
    /// Set once the person has asked to have it made.
    pub job_id: Option<u64>,
    /// Set from the press until the job exists, so that Stop reaches the request.
    pub ordering: Option<Submission>,
}

const MS_PER_SECOND: i64 = 1000;

impl Assistant {
    pub(super) fn suggest_shots(
        &mut self,
        project: Arc<Project>,
        video_id: VideoId,
        shots: Vec<Shot>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let is_clip = |clip_id| {
            project
                .video(video_id)
                .is_some_and(|video| video.clips.iter().any(|clip| clip.clip_id == clip_id))
        };
        if !shots
            .iter()
            .filter_map(|shot| shot.after_clip_id)
            .all(is_clip)
        {
            let why = "after_clip_id is not a clip of this video: get_project lists the clips";
            let _ = reply.send(ToolReply::Refused(why.into()));
            return;
        }
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        // Stop finds a shot that is being prepared through its card.
        if exchange.shots.iter().any(|card| card.ordering.is_some()) {
            let why = "the person is ordering a shot from the card right now; keep that card";
            let _ = reply.send(ToolReply::Refused(why.into()));
            return;
        }
        let message_id = exchange.message_id;
        exchange.shots = shots
            .iter()
            .map(|shot| ShotCard {
                shot: shot.clone(),
                price: Price::Loading,
                job_id: None,
                ordering: None,
            })
            .collect();
        let _ = reply.send(ToolReply::Done {
            text: "The shots are shown as a card under your reply. Say in a sentence what is \
                   missing; do not repeat the list."
                .into(),
            frames_png: Vec::new(),
        });
        cx.notify();

        for (index, shot) in shots.iter().enumerate() {
            let asked = self.asked_for(shot, project.clone(), video_id, cx);
            let priced = shot.clone();
            cx.spawn(async move |assistant, cx| {
                let price = cx.background_spawn(async move { price_of(asked) }).await;
                let _ = assistant.update(cx, |assistant, cx| {
                    // The cards may have been replaced since: a price fits only its own shot.
                    if let Some(card) = assistant
                        .shot_card(message_id, index)
                        .filter(|card| card.shot == priced)
                    {
                        card.price = price;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// The person pressed "create": the shot is bought on the path every creation takes. A price
    /// above the one on the button is asked about first.
    pub fn create_shot(&mut self, message_id: MessageId, index: usize, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let folder = session.folder().to_owned();
        let project = session.project().clone();
        let project_id = project.project_id.to_string();
        let Some(exchange) = self
            .exchanges
            .iter()
            .find(|exchange| exchange.message_id == message_id)
        else {
            return;
        };
        let (video_id, task_id) = (exchange.video_id, exchange.task_id());
        let Some(card) = self.shot_card(message_id, index) else {
            return;
        };
        let Price::Known(shown) = card.price.clone() else {
            return;
        };
        if card.ordering.is_some() {
            return;
        }
        let submission = Submission::default();
        card.ordering = Some(submission.clone());
        let shot = card.shot.clone();
        let asked = self.asked_for(&shot, project, video_id, cx);
        if let Some(exchange) = self
            .exchanges
            .iter_mut()
            .find(|exchange| exchange.message_id == message_id)
        {
            exchange.creations.push(submission.clone());
        }
        // The yes of the press: "Advice only" chosen after it takes it back.
        let yes = settings::advice().yes();
        cx.notify();

        cx.spawn(async move |assistant, cx| {
            let planned = cx.background_spawn(async move { order_of(asked) }).await;
            let _ = assistant.update(cx, |assistant, cx| {
                let is_stopped = submission.is_stopped();
                let job = planned.ok().filter(|_| !is_stopped).map(|planned| {
                    let asked_by = AskedBy {
                        message_id,
                        yes: Some(yes),
                        // The person pressed a price: a dearer one asks.
                        skips_questions: None,
                    };
                    creation::jobs(cx).update(cx, |jobs, cx| {
                        jobs.start_for_task(
                            planned,
                            Some(&shown),
                            folder,
                            project_id,
                            task_id,
                            1,
                            Some(asked_by),
                            submission,
                            cx,
                        )
                    })
                });
                let Some(exchange) = assistant
                    .exchanges
                    .iter_mut()
                    .find(|exchange| exchange.message_id == message_id)
                else {
                    return;
                };
                let Some(card) = exchange.shots.get_mut(index) else {
                    return;
                };
                card.ordering = None;
                match job {
                    Some(job_id) => card.job_id = Some(job_id),
                    None if is_stopped => {}
                    None => card.price = Price::Unknown,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn shot_card(&mut self, message_id: MessageId, index: usize) -> Option<&mut ShotCard> {
        self.exchanges
            .iter_mut()
            .find(|exchange| exchange.message_id == message_id)?
            .shots
            .get_mut(index)
    }

    fn asked_for(
        &self,
        shot: &Shot,
        project: Arc<Project>,
        video_id: VideoId,
        cx: &Context<Self>,
    ) -> Asked {
        Asked {
            folder: self.session.read(cx).folder().to_owned(),
            project,
            video_id,
            what: Creation::Video,
            request: CreateRequest {
                prompt: shot.what.clone(),
                duration_ms: Some(i64::from(shot.seconds) * MS_PER_SECOND),
                from_media_id: None,
                from_ms: None,
                to_ms: None,
                variant_count: None,
            },
            chosen: cx.global::<Settings>().models.clone(),
        }
    }
}
