#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use editor_core::{
    Caption, CaptionId, CaptionWord, Clip, Edge, Editor, FrameRate, Media, MediaId, MediaKind,
    MusicClip, MusicId, Operation, Project, SpokenWord, TimeBase, captions_from_speech,
    find_key_words, slow_fast_captions, sound_of_caption,
};

fn project_with_clips(clips: &[(i64, i64, u32)]) -> (Project, MediaId) {
    let mut project = Project::new("Кофе");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: 60_000_000,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips = clips
        .iter()
        .map(|&(source_start, duration, speed_percent)| Clip {
            speed_percent,
            ..Clip::new(media_id, source_start, duration)
        })
        .collect();

    (project, media_id)
}

fn captions(project: &Project, media_id: MediaId, words: &[(i64, i64, &str)]) -> Vec<Caption> {
    let words = words
        .iter()
        .map(|&(start_ms, end_ms, text)| SpokenWord {
            start: start_ms * 1000,
            end: end_ms * 1000,
            text: text.into(),
        })
        .collect();
    let speech = HashMap::from([(media_id, words)]);

    captions_from_speech(project, &project.videos[0], &speech)
}

/// `(start frame on the timeline, text)` of every word.
fn timed_words(captions: &[Caption]) -> Vec<(i64, &str)> {
    captions
        .iter()
        .flat_map(|caption| {
            caption
                .words
                .iter()
                .map(|word| (caption.start + word.start, word.text.as_str()))
        })
        .collect()
}

// Speech becomes captions that break at sentences and pauses.
// GIVEN a 5 s clip and speech with a full stop at 0.9 s and a 1.2 s pause before the last word
// WHEN captions are made from the speech
// THEN there are three, each starting with its first word
// AND every word keeps its own time inside the caption
#[test]
fn captions_break_at_sentence_ends_and_pauses() {
    let (project, media_id) = project_with_clips(&[(0, 150, 100)]);

    let made = captions(
        &project,
        media_id,
        &[
            (0, 400, "Привет"),
            (400, 900, "мир."),
            (1000, 1300, "Это"),
            (2500, 3000, "кофе"),
        ],
    );

    let texts: Vec<(i64, &str)> = made
        .iter()
        .map(|caption| (caption.start, caption.text.as_str()))
        .collect();
    assert_eq!(texts, [(0, "Привет мир."), (30, "Это"), (75, "кофе")]);
    assert_eq!(
        timed_words(&made),
        [(0, "Привет"), (12, "мир."), (30, "Это"), (75, "кофе")]
    );
}

// Word times follow the clips: trim, speed, a source used twice, a word cut at an edge.
// GIVEN one source on the timeline twice: seconds 1 to 2 as they are, then 0 to 2 at double speed
// WHEN captions are made from the speech of the source
// THEN each use has the words its range holds, at the times they are heard
// AND no caption joins the two uses
// AND a word cut by an edge stays where most of it is
#[test]
fn words_are_heard_where_the_clips_play_them() {
    let (project, media_id) = project_with_clips(&[(1_000_000, 30, 100), (0, 30, 200)]);

    let made = captions(
        &project,
        media_id,
        &[
            (200, 600, "раз"),
            (800, 1400, "два"),
            (1400, 1800, "три"),
            (1900, 2300, "мимо"),
        ],
    );

    assert_eq!(
        timed_words(&made),
        [
            (0, "два"),
            (12, "три"),
            (33, "раз"),
            (42, "два"),
            (51, "три")
        ]
    );
    let texts: Vec<&str> = made.iter().map(|caption| caption.text.as_str()).collect();
    assert_eq!(texts, ["два три", "раз два три"]);
}

// A voiceover on an audio track is captioned from its own sound.
// GIVEN a 5 s clip and a 1 s voice sound that starts at 1 s and plays its file from 2 s
// AND a second piece of that sound that starts at 2.2 s and plays the file from 3 s
// AND speech in that file at 2.0 s, 2.6 s and 3.0 s, and clip speech at 0.2 s and 1.1 s
// WHEN captions are made from the speech of both
// THEN the words of the voice are heard at 1 s, 1.6 s and 2.2 s of the video
// AND the clip word the voice speaks over is left out
// AND the caption of the first piece ends with its sound, at 2 s, without the word of the second
// AND each voice caption names its piece of sound, and the caption of the clip names none
// AND a caption written over the first piece names it only when the clip is muted
#[test]
fn a_voiceover_is_heard_where_its_sound_plays_it() {
    let (mut project, media_id) = project_with_clips(&[(0, 150, 100)]);
    let voice_id = MediaId::new();
    project.media.push(Media {
        media_id: voice_id,
        kind: MediaKind::Audio,
        name: "voice.wav".into(),
        file: "sources/voice.wav".into(),
        ..project.media[0].clone()
    });
    project.videos[0].music.push(MusicClip {
        music_id: MusicId::new(),
        media_id: voice_id,
        start: 30,
        duration: 30,
        source_start: 2_000_000,
        volume_percent: 100,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
        is_voice: true,
        is_denoised: false,
    });
    let second_piece = MusicClip {
        music_id: MusicId::new(),
        start: 66,
        source_start: 3_000_000,
        ..project.videos[0].music[0].clone()
    };
    project.videos[0].music.push(second_piece);
    let spoken = |start_ms: i64, text: &str| SpokenWord {
        start: start_ms * 1000,
        end: (start_ms + 400) * 1000,
        text: text.into(),
    };
    let speech = HashMap::from([
        (media_id, vec![spoken(200, "клип"), spoken(1100, "мимо")]),
        (
            voice_id,
            vec![
                spoken(2000, "Это"),
                spoken(2600, "кофе"),
                spoken(3000, "тут"),
            ],
        ),
    ]);

    let made = captions_from_speech(&project, &project.videos[0], &speech);

    assert_eq!(
        timed_words(&made),
        [(6, "клип"), (30, "Это"), (48, "кофе"), (66, "тут")]
    );
    let first_piece = &made[1];
    assert_eq!(first_piece.text, "Это кофе");
    assert_eq!(first_piece.start + first_piece.duration, 60);
    let sounds = &project.videos[0].music;
    assert_eq!(made[0].anchor_music_id, None);
    assert_eq!(first_piece.anchor_music_id, Some(sounds[0].music_id));
    assert_eq!(made[2].anchor_music_id, Some(sounds[1].music_id));
    let written = phrase(30, 20, "Это");
    assert_eq!(
        sound_of_caption(&project, &project.videos[0], &written),
        None
    );
    project.videos[0].clips[0].is_muted = true;
    assert_eq!(
        sound_of_caption(&project, &project.videos[0], &written),
        first_piece.anchor_music_id
    );
}

// A sentence too long for one caption is cut in the middle.
// GIVEN a sentence of 48 characters spoken without a pause
// WHEN captions are made
// THEN there are two of about the same length, not one full and one word
#[test]
fn a_long_sentence_is_split_evenly() {
    let (project, media_id) = project_with_clips(&[(0, 150, 100)]);
    let words: Vec<(i64, i64, &str)> = "Today we are brewing coffee with a paper filter."
        .split(' ')
        .zip(0..)
        .map(|(word, index)| (index * 200, (index + 1) * 200, word))
        .collect();

    let made = captions(&project, media_id, &words);

    let texts: Vec<&str> = made.iter().map(|caption| caption.text.as_str()).collect();
    assert_eq!(
        texts,
        ["Today we are brewing", "coffee with a paper filter."]
    );
}

// A caption never holds more than two lines.
// GIVEN words_per_line of 2 and six words in a row
// WHEN captions are made
// THEN the first holds four words and the second two
#[test]
fn words_per_line_limits_a_caption_to_two_lines() {
    let (mut project, media_id) = project_with_clips(&[(0, 150, 100)]);
    project.videos[0].words_per_line = Some(2);

    let made = captions(
        &project,
        media_id,
        &[
            (0, 200, "а"),
            (200, 400, "б"),
            (400, 600, "в"),
            (600, 800, "г"),
            (800, 1000, "д"),
            (1000, 1200, "е"),
        ],
    );

    let texts: Vec<&str> = made.iter().map(|caption| caption.text.as_str()).collect();
    assert_eq!(texts, ["а б в г", "д е"]);
}

// Correcting a caption's words does not move the others.
// GIVEN a caption "Мелем прямо перед варкой" with a time for every word
// WHEN its text is changed to "Мы мелем свежие зёрна перед варкой"
// THEN "перед" and "варкой" keep their times
// AND the new words share the time of "Мелем прямо"
// AND one undo brings the old words back
#[test]
fn an_edited_text_keeps_the_times_of_unchanged_words() {
    let (project, media_id) = project_with_clips(&[(0, 150, 100)]);
    let video_id = project.videos[0].video_id;
    let caption = captions(
        &project,
        media_id,
        &[
            (0, 500, "Мелем"),
            (500, 1000, "прямо"),
            (1000, 1400, "перед"),
            (1400, 2000, "варкой"),
        ],
    )
    .remove(0);
    let mut editor = Editor::new(project);
    editor
        .apply(Operation::AddCaption {
            video_id,
            caption: caption.clone(),
        })
        .unwrap();

    let edited = Caption {
        text: "Мы мелем свежие зёрна перед варкой".into(),
        ..caption.clone()
    };
    editor
        .apply(Operation::UpdateCaption {
            video_id,
            caption: edited,
        })
        .unwrap();

    let words = &editor.project().videos[0].captions[0].words;
    assert_eq!(words.len(), 6);
    assert_eq!(&words[4..], &caption.words[2..]);
    assert_eq!(words[0].start, 0);
    assert_eq!(words[3].start + words[3].duration, 30);

    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].captions[0], caption);
}

fn word(start: i64, duration: i64, text: &str) -> CaptionWord {
    CaptionWord {
        start,
        duration,
        text: text.into(),
        is_key: false,
    }
}

// The words of a phrase follow its length.
// GIVEN a phrase of 60 frames at frame 30 with words at 0 and 30, each 30 frames long
// WHEN it is moved to frame 60 as it is
// THEN the words keep their times
// AND cut to 40 frames, the words are at 0 and 20, each 20 frames long
// AND with its start alone moved 10 frames on, the second word stays on its sound
#[test]
fn words_follow_the_length_of_their_phrase() {
    let (project, _) = project_with_clips(&[(0, 150, 100)]);
    let video_id = project.videos[0].video_id;
    let caption = Caption {
        words: vec![word(0, 30, "Мелем"), word(30, 30, "кофе")],
        ..phrase(30, 60, "Мелем кофе")
    };
    let mut editor = Editor::new(project);
    editor
        .apply(Operation::AddCaption {
            video_id,
            caption: caption.clone(),
        })
        .unwrap();
    let mut changed = |start, duration| {
        let now = editor.project().videos[0].captions[0].clone();
        let caption = Caption {
            start,
            duration,
            ..now
        };
        editor
            .apply(Operation::UpdateCaption { video_id, caption })
            .unwrap();
        editor.project().videos[0].captions[0].words.clone()
    };

    assert_eq!(changed(60, 60), caption.words);
    assert_eq!(
        changed(60, 40),
        [word(0, 20, "Мелем"), word(20, 20, "кофе")]
    );
    assert_eq!(
        changed(70, 30),
        [word(0, 10, "Мелем"), word(10, 20, "кофе")]
    );
}

// A trim that shortens a phrase loses none of its words.
// GIVEN clips of 30 and 60 frames and a phrase over the second with words at 0, 20 and 40
// WHEN the end of the second clip is trimmed by 30 frames
// THEN the second word ends with the phrase and the third has no frame
// AND a later cut before the phrase moves it and keeps its text and words
#[test]
fn a_trim_keeps_the_words_past_the_end_of_their_phrase() {
    let (project, _) = project_with_clips(&[(0, 30, 100), (0, 60, 100)]);
    let video_id = project.videos[0].video_id;
    let clip_id = project.videos[0].clips[1].clip_id;
    let caption = Caption {
        words: vec![word(0, 20, "раз"), word(20, 20, "два"), word(40, 20, "три")],
        ..phrase(30, 60, "раз два три")
    };
    let mut editor = Editor::new(project);
    editor
        .apply(Operation::AddCaption { video_id, caption })
        .unwrap();
    let trimmed = [word(0, 20, "раз"), word(20, 10, "два"), word(30, 0, "три")];

    editor
        .apply(Operation::TrimClip {
            video_id,
            clip_id,
            edge: Edge::End,
            by: -30,
        })
        .unwrap();
    assert_eq!(editor.project().videos[0].captions[0].words, trimmed);

    editor
        .apply(Operation::CutRanges {
            video_id,
            ranges: vec![(0, 10)],
        })
        .unwrap();
    let moved = &editor.project().videos[0].captions[0];
    assert_eq!((moved.start, moved.text.as_str()), (20, "раз два три"));
    assert_eq!(moved.words, trimmed);
}

// Another frame rate keeps every word inside its phrase.
// GIVEN a phrase at frame 2, 7 frames long at 30 frames per second, with words of 4 and 3 frames
// WHEN the video is put on 24 frames per second
// THEN the phrase is 5 frames long and its words take 3 and 2 of them
#[test]
fn another_frame_rate_keeps_the_words_inside_their_phrase() {
    let (project, _) = project_with_clips(&[(0, 30, 100)]);
    let video_id = project.videos[0].video_id;
    let caption = Caption {
        words: vec![word(0, 4, "раз"), word(4, 3, "два")],
        ..phrase(2, 7, "раз два")
    };
    let mut editor = Editor::new(project);
    editor
        .apply(Operation::AddCaption { video_id, caption })
        .unwrap();
    let rate = FrameRate {
        numerator: 24,
        denominator: 1,
    };

    let project = editor.project().with_frame_rate(video_id, rate);

    let made = &project.videos[0].captions[0];
    assert_eq!(made.duration, 5);
    assert_eq!(made.words, [word(0, 3, "раз"), word(3, 2, "два")]);
}

// Word times stay on the sound when the clip under them changes.
// GIVEN a caption with words at frames 0 and 30 of a clip
// WHEN the clip is played at double speed
// THEN the words are at frames 0 and 15
#[test]
fn word_times_follow_the_speed_of_their_clip() {
    let (project, media_id) = project_with_clips(&[(0, 150, 100)]);
    let video_id = project.videos[0].video_id;
    let clip_id = project.videos[0].clips[0].clip_id;
    let caption = captions(
        &project,
        media_id,
        &[(0, 500, "Мелем"), (1000, 1500, "кофе")],
    );
    assert_eq!(timed_words(&caption), [(0, "Мелем"), (30, "кофе")]);
    let mut editor = Editor::new(project);
    for caption in caption {
        editor
            .apply(Operation::AddCaption { video_id, caption })
            .unwrap();
    }

    editor
        .apply(Operation::SetClipSpeed {
            video_id,
            clip_id,
            speed_percent: 200,
        })
        .unwrap();

    let made = &editor.project().videos[0].captions;
    assert_eq!(timed_words(made), [(0, "Мелем"), (15, "кофе")]);
}

// The height and the words per line of the captions are one step, and only sane values go in.
// GIVEN a vertical video without a height for its captions
// WHEN the height is set to 720 and the words per line to 2
// THEN one undo brings back a project without the two fields
// AND a height of 1001 is refused
#[test]
fn caption_settings_are_one_step_and_checked() {
    let project = Project::new("Кофе");
    let video_id = project.videos[0].video_id;
    let before = serde_json::to_value(&project).unwrap();
    let mut editor = Editor::new(project);
    let settings = |center_y| Operation::SetCaptionSettings {
        video_id,
        words_per_line: Some(2),
        center_y: Some(center_y),
        key_look: Default::default(),
    };

    editor.apply(settings(720)).unwrap();
    assert_eq!(editor.project().videos[0].caption_center_y, Some(720));
    editor.undo(video_id);
    assert_eq!(serde_json::to_value(&**editor.project()).unwrap(), before);
    assert!(editor.apply(settings(1001)).is_err());
}

// Key words are picked by a plain rule in Russian and in English: numbers, names inside a
// sentence and long words said once.
// GIVEN the phrases "Мы мелем 18 грамм для Анны" and "Then we pour it carefully into Napoli cups"
// WHEN the key words are picked
// THEN they are "18" and "Анны", and "carefully" and "Napoli"
// AND picking again changes nothing
#[test]
fn key_words_are_numbers_names_and_long_words() {
    let phrase = |text: &str| Caption {
        caption_id: CaptionId::new(),
        start: 0,
        duration: 90,
        text: text.into(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    };
    let marked = find_key_words(&[
        phrase("Мы мелем 18 грамм для Анны"),
        phrase("Then we pour it carefully into Napoli cups"),
    ]);

    assert_eq!(marked[0].key_words(), [2, 5]);
    assert_eq!(marked[1].key_words(), [4, 6]);
    assert!(find_key_words(&marked).is_empty());
}

fn phrase(start: i64, duration: i64, text: &str) -> Caption {
    Caption {
        caption_id: CaptionId::new(),
        start,
        duration,
        text: text.into(),
        look: None,
        style: None,
        words: Vec::new(),
        anchor_music_id: None,
    }
}

// Captions that are too fast to read get more time, and no word changes.
// GIVEN a 24-character caption of 1 second with a second of free time after it
// AND a 24-character caption of 1 second right before a short caption of 2 seconds
// WHEN the fast captions are slowed
// THEN the first is held longer and the second is joined with its neighbour
// AND one undo brings the three captions back
#[test]
fn a_fast_caption_takes_the_free_time_or_joins_its_neighbour() {
    let (mut project, _) = project_with_clips(&[(0, 300, 100)]);
    let text = "abcdefghijk abcdefghijkl";
    project.videos[0].captions = vec![
        phrase(0, 30, text),
        phrase(90, 30, text),
        phrase(120, 60, "и всё"),
    ];
    let before = project.videos[0].captions.clone();
    let video_id = project.videos[0].video_id;
    let mut editor = Editor::new(project);

    let operations = slow_fast_captions(&editor.project().videos[0], None);
    editor.apply(Operation::Batch { operations }).unwrap();

    let captions = &editor.project().videos[0].captions;
    let texts: Vec<&str> = captions
        .iter()
        .map(|caption| caption.text.as_str())
        .collect();
    assert_eq!(texts, [text, "abcdefghijk abcdefghijkl и всё"]);
    assert!(captions[0].duration > 30 && captions[0].duration <= 90);
    assert_eq!((captions[1].start, captions[1].duration), (90, 90));
    editor.undo(video_id);
    assert_eq!(editor.project().videos[0].captions, before);
}

// A fast caption that neither helps is left as it is.
// GIVEN two 24-character captions of 1 second each, back to back, at the end of a 2-second video
// WHEN the fast captions are slowed
// THEN nothing is changed
#[test]
fn a_passage_too_fast_as_a_whole_is_left_alone() {
    let (mut project, _) = project_with_clips(&[(0, 60, 100)]);
    let text = "abcdefghijk abcdefghijkl";
    project.videos[0].captions = vec![phrase(0, 30, text), phrase(30, 30, text)];

    assert!(slow_fast_captions(&project.videos[0], None).is_empty());
}

// A split cuts a phrase between words, and every word stays where it was heard.
// GIVEN a phrase of three words at 0, 0.4 and 1 s, the second one a key word
// WHEN it is split at frame 27, close to the third word
// THEN the parts are "Привет мой" and "кофе", and the second starts at frame 30
// AND every word keeps its frame on the timeline and its mark
// AND a join of the two parts gives the phrase back, unless the second is of another sound
#[test]
fn a_split_keeps_the_words_and_a_join_undoes_it() {
    let (project, media_id) = project_with_clips(&[(0, 150, 100)]);
    let made = captions(
        &project,
        media_id,
        &[(0, 400, "Привет"), (400, 900, "мой"), (1000, 1300, "кофе")],
    );
    let phrase = made[0].with_key_words(&[1]);

    let (first, second) = phrase.split(27).unwrap();

    assert_eq!(
        (first.text.as_str(), second.text.as_str(), second.start),
        ("Привет мой", "кофе", 30)
    );
    assert_eq!(first.start + first.duration, second.start);
    assert_eq!(
        timed_words(&[first.clone(), second.clone()]),
        timed_words(std::slice::from_ref(&phrase))
    );
    assert_eq!(first.key_words(), [1]);
    assert_eq!(first.joined(&second), Some(phrase));
    let of_a_voice = Caption {
        anchor_music_id: Some(MusicId::new()),
        ..second
    };
    assert_eq!(first.joined(&of_a_voice), None);
}
