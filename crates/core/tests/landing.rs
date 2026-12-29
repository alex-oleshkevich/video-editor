#![allow(clippy::unwrap_used)]

use editor_core::{
    Clip, Dropped, Landing, Media, MediaId, MediaKind, MusicClip, MusicId, Pointed, Project,
    Refused, TimeBase, Track, TrackKind,
};

const SOURCE_TICKS: i64 = 10_000_000;

// Sound lands at the dropped time, on the pointed track when it has room.
// GIVEN a video of 300 frames with music at frames 0 to 90 on the first track
// WHEN a sound of 60 frames is dropped on that track at frames 100 and 30
// THEN at 100 it lands on the first track, and at 30 on the second one
// AND once the first track is locked, a drop on it is refused
#[test]
fn a_dropped_sound_lands_where_there_is_room() {
    let mut project = project_with_clips(&[300]);
    let media_id = project.media[0].media_id;
    project.videos[0].music.push(MusicClip {
        music_id: MusicId::new(),
        media_id,
        start: 0,
        duration: 90,
        source_start: 0,
        volume_percent: 80,
        fade_in: 0,
        fade_out: 0,
        track: 0,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    });
    let sound = Dropped::Sound { length: 60 };
    let on_first = |frame| Pointed {
        frame,
        track: Some((TrackKind::Music, 0)),
        is_over_the_video: false,
    };
    let landed = |project: &Project, frame| {
        let landing = project.landing(&project.videos[0], sound, on_first(frame));
        landing.map(|landing| (landing.start, landing.duration, landing.track))
    };
    assert_eq!(landed(&project, 100), Ok((100, 60, 0)));
    assert_eq!(landed(&project, 30), Ok((30, 60, 1)));

    let locked = Track {
        is_locked: true,
        ..Track::default()
    };
    project.videos[0].tracks.music = vec![locked];
    assert_eq!(
        landed(&project, 100),
        Err(Refused::Locked(TrackKind::Music, 0))
    );
}

// A video joins the video at the nearest cut, or lies over it when dropped above.
// GIVEN a video of two clips of 100 frames
// WHEN a video of 60 frames is dropped at frame 90 on the video's row and above it
// THEN on the row it is a clip at the cut, frame 100
// AND above it lies over the video from frame 90
#[test]
fn a_dropped_video_lands_on_the_row_it_was_let_go_on() {
    let mut project = project_with_clips(&[100, 100]);
    // The second clip goes on where the first ends, so there is no jump to cover.
    project.videos[0].clips[1].source_start = 4_333_333;
    let picture = Dropped::Picture {
        length: 60,
        is_loop: false,
        is_footage: true,
    };
    let landed = |is_over_the_video| {
        let pointed = Pointed {
            frame: 90,
            track: None,
            is_over_the_video,
        };
        project.landing(&project.videos[0], picture, pointed)
    };
    let clip = Landing {
        kind: TrackKind::Main,
        track: 0,
        start: 100,
        duration: 60,
        is_cover: false,
    };

    assert_eq!(landed(false), Ok(clip));
    assert_eq!(
        landed(true),
        Ok(Landing {
            kind: TrackKind::Overlays,
            start: 90,
            ..clip
        })
    );
}

// A title starts where it is dropped and keeps its three seconds near the end.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN a text style is dropped at frames 60 and 290
// THEN the titles start at frames 60 and 210 and last 90 frames
// AND with no clips at all it is refused
#[test]
fn a_dropped_title_keeps_its_length() {
    let mut project = project_with_clips(&[300]);
    let landed = |project: &Project, frame| {
        let pointed = Pointed {
            frame,
            track: None,
            is_over_the_video: false,
        };
        let landing = project.landing(&project.videos[0], Dropped::Title, pointed);
        landing.map(|landing| (landing.start, landing.duration))
    };
    assert_eq!(landed(&project, 60), Ok((60, 90)));
    assert_eq!(landed(&project, 290), Ok((210, 90)));

    project.videos[0].clips.clear();
    assert_eq!(landed(&project, 0), Err(Refused::NoVideo));
}

fn project_with_clips(durations: &[i64]) -> Project {
    let mut project = Project::new("Кофе");
    let media_id = MediaId::new();
    project.media.push(Media {
        media_id,
        kind: MediaKind::Video,
        name: "coffee.mp4".into(),
        file: "sources/coffee.mp4".into(),
        time_base: TimeBase::MICROS,
        duration: SOURCE_TICKS,
        width: 1080,
        height: 1920,
        has_audio: true,
        is_hdr: false,
        is_generated: false,
        is_removed: false,
    });
    project.videos[0].clips = durations
        .iter()
        .map(|duration| Clip::new(media_id, 1_000_000, *duration))
        .collect();

    project
}
