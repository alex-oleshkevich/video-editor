use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{anyhow, ensure};
use editor_agent::{
    CREATION_TIMEOUT, ExportOptions, PermissionRequest, SpeechLanguage, SubtitleKind, ToolReply,
    describe_review, describe_transcript,
};
use editor_core::{
    MediaId, Platform, PlatformTable, Project, Video, VideoId, captions_from_speech, media_path,
    write_subtitles,
};
use editor_engine::{VideoParts, video_parts};
use editor_media::Analysis;
use gpui::{AppContext, AsyncApp, Context, WeakEntity, Window};

use super::{
    ADVICE_ONLY, Assistant, CREATION_POLL, MAX_LISTED_VIDEOS, MAX_VIDEO_NAME_CHARS, REPORT_MARGIN,
    STOPPED, StepKind, TurnId, TurnState,
};
use crate::cut;
use crate::editor::speech_job::{audible, installed_model, recognise, recognise_with};
use crate::editor::{ExportChoice, YOUTUBE, platform_files};
use crate::files;
use crate::language::tr;
use crate::review;
use crate::session::ExportFiles;
use crate::settings::{self, Settings};

const SPEECH_POLL: Duration = Duration::from_millis(100);
const SPEECH_WAIT: Duration = CREATION_TIMEOUT.saturating_sub(Duration::from_secs(60));
const MAX_SPEECH_PERCENT_RUNNING: u32 = 99;
const MICROS_PER_SECOND: i64 = 1_000_000;
const NOT_CONFIRMED: &str = "Nothing was queued: the person did not confirm the export on its \
    card. Do not call export again unless they ask";
const CHANGED_MEANWHILE: &str = "Nothing was queued: the video changed while the person was \
    asked. Call export again";
const TRIMMING: &str = "Nothing was queued. Wait for the trim to finish before exporting";

impl Assistant {
    pub(super) fn get_transcript(
        &mut self,
        turn: TurnId,
        media_id: MediaId,
        range: Range<i64>,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let Some(media) = session
            .project()
            .media(media_id)
            .filter(|media| media.has_audio)
        else {
            let _ = reply.send(ToolReply::Refused(
                "No file with sound has this media_id: pass one from get_project".into(),
            ));
            return;
        };
        let folder = session.folder().to_owned();
        let file = media.file.clone();
        let duration = media.time_base.ticks_to_micros(media.duration);
        let Some((exchange_index, step_index)) = self.step(StepKind::Speech, cx) else {
            return;
        };
        self.exchanges[exchange_index].steps[step_index].running += 1;
        let deadline = Instant::now() + SPEECH_WAIT;
        cx.spawn(async move |assistant, cx| {
            let requested = range.clone();
            let prepared = cx
                .background_spawn(async move {
                    if let Some(text) = Analysis::load(&folder, media_id)
                        .and_then(|analysis| cut::transcript(&analysis, media_id, requested.clone()))
                    {
                        return Ok((Some(text), None));
                    }
                    let model = installed_model()
                        .ok_or(
                            "There is no speech model: ask the person to download one in Captions, \
                             then try again",
                        )?;
                    let path = media_path(&folder, &file)
                        .ok_or("The media file is outside the project: tell the person")?;
                    let job = recognise_with(
                        folder,
                        vec![(media_id, path)],
                        model,
                        None,
                        move |analysis, media_id| cut::transcript(analysis, media_id, requested.clone()),
                    );
                    Ok::<_, &'static str>((None, Some(job)))
                })
                .await;
            let mut replied = false;
            let text = match prepared {
                Ok((Some(text), _)) => Ok(text),
                Ok((None, Some(job))) => loop {
                    if !assistant
                        .update(cx, |assistant, cx| {
                            let step = &mut assistant.exchanges[exchange_index].steps[step_index];
                            let percent = Some(job.percent().min(MAX_SPEECH_PERCENT_RUNNING));
                            if step.percent != percent {
                                step.percent = percent;
                                cx.notify();
                            }
                            assistant.is_running(turn)
                        })
                        .unwrap_or(false)
                    {
                        break Err(STOPPED);
                    }
                    if let Some(result) = job.result() {
                        break result
                            .map_err(|_| "The speech of this file could not be recognised: \
                                 tell the person")
                            .and_then(|mut heard| {
                                heard
                                    .remove(&media_id)
                                    .flatten()
                                    .ok_or("No speech was heard in this file: go on without \
                                     its words")
                            });
                    }
                    if !replied && Instant::now() >= deadline {
                        let text = job.speech_progress(|progress| {
                            let words: Vec<_> = progress.words.iter()
                                .map(|word| (word.start / 1000, word.end / 1000, word.text.as_str()))
                                .collect();
                            let transcript = if words.is_empty() {
                                String::new()
                            } else {
                                describe_transcript(media_id, "", &words, &[], &[], range.clone())
                            };
                            format!(
                                "Partial transcript through {} of {}. Recognition is still running. Call get_transcript again to continue.\n{transcript}",
                                speech_time(progress.through_micros), speech_time(duration),
                            )
                        });
                        let _ = reply.send(ToolReply::Done { text, frames_png: Vec::new() });
                        replied = true;
                    }
                    cx.background_executor().timer(SPEECH_POLL).await;
                },
                Ok((None, None)) => Err("No speech was heard in this file: go on without \
                                     its words"),
                Err(reason) => Err(reason),
            };
            let _ = assistant.update(cx, |assistant, cx| {
                assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                cx.notify();
                if replied {
                    return;
                }
                if !assistant.is_running(turn) {
                    let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                    return;
                }
                match text {
                    Ok(text) => {
                        let _ = reply.send(ToolReply::Done {
                            text,
                            frames_png: Vec::new(),
                        });
                    }
                    Err(reason) => {
                        assistant.fail_step(exchange_index, step_index, cx);
                        let _ = reply.send(ToolReply::Refused(reason.into()));
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn export(
        &mut self,
        turn: TurnId,
        project: Arc<Project>,
        video_id: VideoId,
        ((platforms, is_youtube), options): ((Vec<Platform>, bool), ExportOptions),
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        // The switch itself: the yes of a suggestion or of a plan is for edits.
        if settings::advice().refuses(None) {
            let _ = reply.send(ToolReply::Refused(ADVICE_ONLY.into()));
            return;
        }
        if self.session.read(cx).pending_trim.is_some() {
            let _ = reply.send(ToolReply::Refused(TRIMMING.into()));
            return;
        }
        let Some(video) = project.video(video_id).filter(|video| video.duration() > 0) else {
            let why = "The video is empty: add_clip first";
            let _ = reply.send(ToolReply::Refused(why.into()));
            return;
        };
        if is_youtube && !video.is_wide() {
            let why = "youtube is for a wide 16:9 video; this one is not wide: use shorts";
            let _ = reply.send(ToolReply::Refused(why.into()));
            return;
        }
        let limits = &cx.global::<Settings>().platforms;
        if let Some(reason) = export_refusal(video, &platforms, limits) {
            let why = format!("{reason}: shorten it or leave out that platform");
            let _ = reply.send(ToolReply::Refused(why));
            return;
        }
        if options.subtitles.is_some() && video.captions.is_empty() {
            let why = "The video has no captions for a subtitle file; nothing was queued: \
                       make_captions first or leave out subtitles";
            let _ = reply.send(ToolReply::Refused(why.into()));
            return;
        }
        // The person's saved export choice stays as it is: this one is made for the call.
        let mut choice = ExportChoice::for_platforms();
        choice.short_side = options.height.unwrap_or(choice.short_side);
        choice.frames_per_second = options.frame_rate;
        choice.quality_percent = options.quality_percent.unwrap_or(choice.quality_percent);
        let settings = choice.settings(video, false, 0);
        let subtitles = options.subtitles.map(|kind| {
            let is_vtt = kind == SubtitleKind::Vtt;
            let extension = if is_vtt { "vtt" } else { "srt" };
            let text = write_subtitles(&video.captions, video.frame_rate, is_vtt);
            (video.name.clone(), extension, text)
        });
        let seconds = limits.rules(Platform::Stories).max_seconds;
        let splits = platforms.contains(&Platform::Stories)
            && video.frame_rate.frames_to_micros(video.duration())
                > i64::from(seconds) * MICROS_PER_SECOND;
        let folder = self.session.read(cx).folder().to_owned();

        // The person confirms what the app reads from the video: no words of a model go on the card.
        let mut targets: Vec<&str> = platforms.iter().map(|platform| platform.name()).collect();
        targets.extend(is_youtube.then_some(YOUTUBE));
        let mut format = format!("{} × {}", settings.width, settings.height);
        if let Some(rate) = options.frame_rate {
            format.push_str(&format!(", {rate} fps"));
        }
        if let Some(quality) = options.quality_percent {
            format.push_str(&format!(", {} {quality}%", tr("quality", "качество")));
        }
        if let Some((_, extension, _)) = &subtitles {
            format.push_str(&format!(", .{extension}"));
        }
        let lines = vec![video.name.clone(), targets.join(", "), format];
        let (answer, pressed) = mpsc::channel();
        let request = PermissionRequest::export(lines, answer);
        let card = request.request_id;
        let Some(exchange) = self.exchanges.last_mut() else {
            return;
        };
        // Put on the card here, so "Ask for permission" off does not answer it.
        exchange.permissions.push(request);
        cx.notify();

        cx.spawn(async move |assistant, cx| {
            if !is_export_pressed(&assistant, card, pressed, cx).await {
                let _ = reply.send(ToolReply::Refused(NOT_CONFIRMED.into()));
                return;
            }
            let checked = folder.clone();
            if let Err(error) = cx
                .background_spawn(async move { files::renders_folder(&checked) })
                .await
            {
                let why = format!("Nothing was queued: {error}. Tell the person");
                let _ = reply.send(ToolReply::Refused(why));
                return;
            }
            let mut parts = VideoParts::default();
            if splits {
                // The parts are cut on the frame grid of the export.
                let source = project.with_frame_rate(video_id, settings.frame_rate);
                let folder = folder.clone();
                parts = cx
                    .background_spawn(
                        async move { video_parts(&folder, &source, video_id, seconds) },
                    )
                    .await;
            }
            let written = match subtitles {
                Some((name, extension, text)) => {
                    let written = cx
                        .background_spawn(async move {
                            files::write_beside_renders(&folder, &name, extension, &text)
                        })
                        .await;
                    let Ok(path) = written else {
                        let why = "The subtitle file could not be written; nothing was queued: \
                                   tell the person or leave out subtitles";
                        let _ = reply.send(ToolReply::Refused(why.into()));
                        return;
                    };
                    Some(path)
                }
                None => None,
            };
            let _ = assistant.update(cx, |assistant, cx| {
                let session = assistant.session.read(cx);
                let is_changed = session.project().video(video_id) != project.video(video_id);
                let advice_only = settings::advice().refuses(None).then_some(ADVICE_ONLY);
                let refusal = advice_only
                    .or_else(|| assistant.barred(turn, Some(video_id), cx))
                    .or(session.pending_trim.is_some().then_some(TRIMMING))
                    .or(is_changed.then_some(CHANGED_MEANWHILE));
                if let Some(refusal) = refusal {
                    if let Some(path) = written {
                        cx.background_spawn(async move { std::fs::remove_file(path) })
                            .detach();
                    }
                    let _ = reply.send(ToolReply::Refused(refusal.into()));
                    return;
                }
                let subtitled = written
                    .as_deref()
                    .and_then(|path| path.file_name())
                    .map(|name| format!(" Subtitles are in {:?}.", name.to_string_lossy()))
                    .unwrap_or_default();
                let is_held = assistant.session.read(cx).is_analysing(&parts.unheard);
                let frames = if is_held { &[][..] } else { &parts.frames };
                let mut files = platform_files(platforms, frames);
                if is_youtube {
                    files.push((YOUTUBE.into(), None));
                }
                let names: Vec<_> = files.iter().map(|(name, _)| name.as_ref()).collect();
                let names = names.join(", ");
                assistant.session.update(cx, |session, cx| {
                    session.start_exports(
                        (&project, video_id),
                        ExportFiles::Platforms(files),
                        None,
                        &settings,
                        Some(turn.message_id),
                        cx,
                    );
                    if is_held {
                        let name = Platform::Stories.name();
                        session.wait_for_sound(name, seconds, parts.unheard.clone());
                    }
                });
                let held = if is_held {
                    " Stories wait for the sound analysis, then are cut at pauses by themselves."
                } else {
                    ""
                };
                let others: Vec<String> = project
                    .videos
                    .iter()
                    .filter(|other| other.video_id != video_id && other.duration() > 0)
                    .take(MAX_LISTED_VIDEOS)
                    .map(|other| {
                        let name = other.name.chars().take(MAX_VIDEO_NAME_CHARS);
                        format!("{:?}", name.collect::<String>())
                    })
                    .collect();
                let left_out = if others.is_empty() {
                    String::new()
                } else {
                    let others = others.join(", ");
                    format!(" Only the open video is in this export, not {others}: say so.")
                };
                let _ = reply.send(ToolReply::Done {
                    text: format!(
                        "Queued {names}. The chat will show the result.{held}{subtitled}{left_out}"
                    ),
                    frames_png: Vec::new(),
                });
            });
        })
        .detach();
    }

    pub(super) fn make_captions(
        &mut self,
        turn: TurnId,
        video_id: VideoId,
        (media_ids, language): (Vec<MediaId>, Option<SpeechLanguage>),
        reply: Sender<ToolReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session.read(cx);
        let heard_media = audible(session.project(), video_id);
        let sources: Vec<_> = heard_media
            .iter()
            .filter(|media| media_ids.contains(&media.media_id))
            .map(|media| (media.media_id, media.file.clone()))
            .collect();
        let unheard = media_ids
            .iter()
            .find(|media_id| !sources.iter().any(|(heard, _)| heard == *media_id));
        if let Some(media_id) = unheard {
            let why = format!(
                "{media_id} is not heard in this video: it must be on a clip of the main track or \
                 on a sound with is_voice"
            );
            let _ = reply.send(ToolReply::Refused(why));
            return;
        }
        let folder = session.folder().to_owned();
        let Some((exchange_index, step_index)) = self.step(StepKind::Speech, cx) else {
            return;
        };
        // From here, so a stop during the preparation cuts the step.
        self.exchanges[exchange_index].steps[step_index].running += 1;
        let deadline = Instant::now() + SPEECH_WAIT;
        cx.spawn_in(window, async move |assistant, cx| {
            let prepared = cx
                .background_spawn(async move {
                    let model = installed_model().ok_or(
                        "There is no speech model on this computer, so captions cannot be synced \
                         with the speech. Ask the person to open Captions, then Download. Do not \
                         call captions placed by hand synced.",
                    )?;
                    let sources = sources
                        .into_iter()
                        .map(|(media_id, file)| Some((media_id, media_path(&folder, &file)?)))
                        .collect::<Option<Vec<_>>>()
                        .ok_or("A media file is outside the project: tell the person")?;
                    let language = language.map(SpeechLanguage::code);
                    Ok::<_, &'static str>(recognise(folder, sources, model, language))
                })
                .await;
            let job = match prepared {
                Ok(job) => job,
                Err(reason) => {
                    let _ = assistant.update(cx, |assistant, cx| {
                        assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                        assistant.fail_step(exchange_index, step_index, cx);
                    });
                    let _ = reply.send(ToolReply::Refused(String::from(reason)));
                    return;
                }
            };
            let mut replied = false;
            loop {
                cx.background_executor().timer(SPEECH_POLL).await;
                let is_over = assistant.update_in(cx, |assistant, window, cx| {
                    if !assistant.is_running(turn) {
                        if !replied {
                            let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                        }
                        return true;
                    }
                    let step = &mut assistant.exchanges[exchange_index].steps[step_index];
                    let percent = job.percent().min(MAX_SPEECH_PERCENT_RUNNING);
                    if step.percent != Some(percent) {
                        step.percent = Some(percent);
                        cx.notify();
                    }
                    let Some(result) = job.result() else {
                        if !replied && Instant::now() >= deadline {
                            let text = format!(
                                "Speech analysis is {}% complete and still running. Call make_captions again to add captions when recognition finishes.",
                                percent,
                            );
                            let _ = reply.send(ToolReply::Done { text, frames_png: Vec::new() });
                            replied = true;
                        }
                        return false;
                    };
                    if replied {
                        return true;
                    }
                    let prepared = result
                        // The error names a file with its path.
                        .map_err(|_| {
                            anyhow!("The speech of a file could not be recognised: tell the person")
                        })
                        .and_then(|heard| {
                            let project = assistant.session.read(cx).project();
                            let video = project
                                .video(video_id)
                                .ok_or_else(|| anyhow!("The video is not in the project"))?;
                            let captions = captions_from_speech(project, video, &heard);
                            ensure!(
                                !captions.is_empty(),
                                "No speech was heard in these files: do not caption them"
                            );
                            let note = format!(
                                "{} captions are on the video; they replaced {}. Mark their key words with set_caption key_word_indices",
                                captions.len(),
                                video.captions.len()
                            );
                            let operation = video.replace_captions(captions);
                            Ok((operation, Some(note)))
                        });
                    if prepared.is_err() {
                        assistant.fail_step(exchange_index, step_index, cx);
                    }
                    assistant.insert(
                        turn,
                        video_id,
                        prepared,
                        reply.clone(),
                        window,
                        cx,
                    );
                    true
                });
                // Dropping the job cancels the work.
                if is_over.unwrap_or(true) {
                    let _ = assistant.update(cx, |assistant, cx| {
                        assistant.exchanges[exchange_index].steps[step_index].running -= 1;
                        cx.notify();
                    });
                    return;
                }
            }
        })
        .detach();
    }

    /// Checks the video again when it changed after the agent's last check, so that the card
    /// under a finished reply never lists what the reply already fixed.
    pub(super) fn refresh_review(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some(exchange) = self.exchanges.last() else {
            return;
        };
        let Some((checked, _)) = &exchange.review else {
            return;
        };
        let (turn, video_id) = (exchange.turn(), exchange.video_id);
        if exchange.state != TurnState::Done
            || session.video_id() != video_id
            || Arc::ptr_eq(checked, session.project())
        {
            return;
        }
        let (folder, project) = (session.folder().to_owned(), session.project().clone());
        let platforms = cx.global::<Settings>().platforms.clone();
        cx.spawn(async move |assistant, cx| {
            let checked = project.clone();
            let found = cx
                .background_spawn(
                    async move { review::check(&folder, &checked, video_id, &platforms) },
                )
                .await;
            // A failed check leaves the old list, which says to run it again.
            let Ok(findings) = found else {
                return;
            };
            let _ = assistant.update(cx, |assistant, cx| {
                let last = assistant.exchanges.last_mut();
                if let Some(exchange) = last.filter(|exchange| exchange.turn() == turn) {
                    exchange.review = Some((project, findings));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn review(
        &mut self,
        turn: TurnId,
        project: Arc<Project>,
        video_id: VideoId,
        reply: Sender<ToolReply>,
        cx: &mut Context<Self>,
    ) {
        let folder = self.session.read(cx).folder().to_owned();
        let platforms = cx.global::<Settings>().platforms.clone();
        cx.spawn(async move |assistant, cx| {
            let checked = project.clone();
            let found = cx
                .background_spawn(
                    async move { review::check(&folder, &checked, video_id, &platforms) },
                )
                .await;
            let _ = assistant.update(cx, |assistant, cx| {
                if !assistant.is_running(turn) {
                    let _ = reply.send(ToolReply::Refused(STOPPED.into()));
                    return;
                }
                match (found, project.video(video_id)) {
                    (Ok(findings), Some(video)) => {
                        let text = describe_review(video, &findings);
                        if let Some(exchange) = assistant.exchanges.last_mut() {
                            exchange.review = Some((project, findings));
                            cx.notify();
                        }
                        assistant.answer(StepKind::Project, text, Vec::new(), reply, cx);
                    }
                    _ => {
                        let _ = reply.send(ToolReply::Refused(
                            "The video could not be checked. It is empty, or a file is missing: add \
                             clips or tell the person"
                                .into(),
                        ));
                    }
                }
            });
        })
        .detach();
    }
}

/// Waits for the press on the card of an export. The card goes before the agent stops waiting for
/// the call.
async fn is_export_pressed(
    assistant: &WeakEntity<Assistant>,
    card: u64,
    pressed: Receiver<bool>,
    cx: &mut AsyncApp,
) -> bool {
    let deadline = Instant::now() + CREATION_TIMEOUT - REPORT_MARGIN;
    loop {
        // A card that was dropped, by a stop or another video too, takes its sender with it.
        match pressed.try_recv() {
            Ok(is_allowed) => return is_allowed,
            Err(TryRecvError::Disconnected) => return false,
            Err(TryRecvError::Empty) => {}
        }
        let _ = assistant.update(cx, |assistant, cx| {
            let is_late = Instant::now() >= deadline;
            if let Some(exchange) = assistant.exchanges.last_mut().filter(|_| is_late) {
                exchange
                    .permissions
                    .retain(|request| request.request_id != card);
                cx.notify();
            }
        });
        cx.background_executor().timer(CREATION_POLL).await;
    }
}

fn speech_time(micros: i64) -> String {
    let seconds = micros / MICROS_PER_SECOND;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn export_refusal(video: &Video, platforms: &[Platform], limits: &PlatformTable) -> Option<String> {
    let micros = video.frame_rate.frames_to_micros(video.duration());
    platforms.iter().find_map(|&platform| {
        limits.exceeded_export_limit(platform, video).map(|limit| {
            let duration = micros as f64 / MICROS_PER_SECOND as f64;
            format!(
                "{} takes at most {limit} s, and the video is {duration:.3} s long",
                platform.name()
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::{Clip, PlatformChanges};

    #[test]
    fn a_long_video_is_refused_for_reels_but_may_be_split_as_stories() {
        let mut project = Project::new("Export");
        let video = &mut project.videos[0];
        let duration = video.frame_rate.micros_to_frames(2_000_000);
        video.clips.push(Clip::new(MediaId::new(), 0, duration));
        let reels = PlatformChanges {
            max_seconds: Some(1),
            ..PlatformChanges::default()
        };
        let limits = PlatformTable([(Platform::Reels, reels)].into());
        assert_eq!(
            export_refusal(video, &[Platform::Stories, Platform::Reels], &limits).as_deref(),
            Some("Reels takes at most 1 s, and the video is 2.000 s long")
        );
        assert!(export_refusal(video, &[Platform::Stories], &limits).is_none());
    }
}
