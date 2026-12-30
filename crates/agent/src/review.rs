use editor_core::{Finding, Platform, PlatformRules, Problem, ReviewText, Video};

const MAX_FINDINGS: usize = 20;

pub fn describe_review(video: &Video, findings: &[Finding]) -> String {
    let millis = |frame| video.frame_rate.frames_to_micros(frame) / 1000;
    let checked = "Checked: the start, text under the platform's buttons, caption speed, \
                   loudness and length.";
    if findings.is_empty() {
        return format!("No problems found. {checked}");
    }

    let lines = findings.iter().take(MAX_FINDINGS).enumerate().map(|(index, finding)| {
        let what = match &finding.problem {
            Problem::GeneratedMedia => "This video contains AI-generated media. Turn on the platform's AI label when publishing.".to_owned(),
            Problem::SlowStart { until, speech_unknown } | Problem::StillStart { until, speech_unknown } => {
                let speech = if *speech_unknown { "Speech is unknown." } else { "No speech was found." };
                format!(
                    "No visible hook in the first {} ms. {speech} Fix: add_text a hook from 0, or check the audio before trimming.",
                    millis(*until)
                )
            }
            Problem::TitleCovered {
                title_id,
                platforms,
            } => {
                let (top, bottom) = safe_height(platforms);
                format!(
                    "Title {title_id} is under the buttons of {}. Fix: set_text center_x and \
                     center_y so that all of it stays between {top} and {bottom} thousandths \
                     of the height and away from the sides.",
                    names(platforms)
                )
            }
            Problem::CaptionsCovered { caption_id, platforms } => format!(
                "Caption {caption_id} overlaps the buttons of {}. Fix: set_captions with center_y 720 or less.",
                names(platforms)
            ),
            Problem::StickerPlaceTaken { text, platforms } => {
                let (from, to) = platforms
                    .iter()
                    .find_map(|(_, rules)| rules.sticker_place)
                    .unwrap_or_default();
                let (what, fix) = match text {
                    ReviewText::Title(title_id) => (format!("Title {title_id}"), "set_text"),
                    ReviewText::Caption(caption_id) => {
                        (format!("Caption {caption_id}"), "set_captions")
                    }
                };
                format!(
                    "{what} stands where {} viewers get a poll or a link. Fix: {fix} with \
                     center_y so that all of it is outside {} to {} thousandths of the height.",
                    names(platforms),
                    from * 10,
                    to * 10
                )
            }
            Problem::FastCaption {
                caption_id,
                chars_per_second,
            } => format!(
                "Caption {caption_id} has to be read at {chars_per_second} characters a \
                 second, too fast. Fix: set_caption with fewer words or a later to_ms."
            ),
            Problem::Quiet { lufs } => format!(
                "The sound is quiet, {lufs:.0} LUFS; platforms play about -14. A platform export \
                 evens the whole mix to that, so use set_audio only where a clip or the music \
                 is out of balance."
            ),
            Problem::Loud { lufs } => format!(
                "The sound is loud, {lufs:.0} LUFS; platforms play about -14. Fix: set_audio \
                 with a lower volume_percent on the clips and the music."
            ),
            Problem::UnheardMusic { db } => format!(
                "The music is {db:.0} dB under the speech, too quiet to hear; ducking already \
                 makes it quieter there. Fix: set_audio a higher volume_percent on the music, \
                 60 is usual."
            ),
            Problem::QuietEnd => "The last 2 s are almost silent. Fix: set_audio the music \
                 louder or to a later to_ms, or trim_clip or delete_clips the silent end."
                .to_owned(),
            Problem::SpeechScrap { clip_id } => format!(
                "Clip {clip_id} is under a second of speech cut off from both neighbours. Read the \
                 transcript around it first. delete_clips only if the sentence keeps its meaning \
                 without it, else trim_clip it longer to give it its sentence back. A negation, a \
                 number, a name or a condition is never a scrap."
            ),
            Problem::MusicPastEnd { music_id } => format!(
                "Music {music_id} starts after the end of the video and is not heard. Fix: \
                 delete_sound, and add it again earlier if it is wanted."
            ),
            Problem::TooLong { platforms } => {
                let longest: Vec<String> = platforms
                    .iter()
                    .map(|(platform, rules)| {
                        format!("{} takes {} s", platform.name(), rules.max_seconds)
                    })
                    .collect();
                format!(
                    "The video is {} s long, and {}. Fix: delete_clips, trim_clip, \
                     cut_silence or set_speed.",
                    millis(video.duration()) / 1000,
                    longest.join(", ")
                )
            }
        };
        format!("{}. At {} ms: {what}", index + 1, millis(finding.at))
    });

    let mut text = lines.collect::<Vec<_>>().join("\n");
    if findings.len() > MAX_FINDINGS {
        text.push_str(&format!(
            "\n{} more problems.",
            findings.len() - MAX_FINDINGS
        ));
    }

    format!("{text}\n{checked}")
}

fn names(platforms: &[(Platform, PlatformRules)]) -> String {
    platforms
        .iter()
        .map(|(platform, _)| platform.name())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The part of the height no platform of the list covers.
fn safe_height(platforms: &[(Platform, PlatformRules)]) -> (u32, u32) {
    let top = platforms.iter().map(|(_, rules)| rules.top_percent).max();
    let bottom = platforms
        .iter()
        .map(|(_, rules)| rules.bottom_percent)
        .max();

    (
        top.unwrap_or(0) * 10,
        1000 - bottom.unwrap_or(0).min(100) * 10,
    )
}
