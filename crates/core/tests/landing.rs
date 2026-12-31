#![allow(clippy::unwrap_used)]

use editor_core::{
    Clip, ColorAdjustment, Dropped, EffectId, EffectLayer, Landing, LandsOn,
    MAX_ACTIVE_EFFECT_LAYERS, MAX_TRACKS, Media, MediaId, MediaKind, MusicClip, MusicId, Over,
    PlatformTable, Pointed, Project, Refused, StickerKind, TimeBase, Track, TrackKind,
};

const SOURCE_TICKS: i64 = 10_000_000;
const ON_PICTURE: Over = Over::Picture {
    center: Some((250, 700)),
};
const ABOVE_THE_CLIPS: Over = Over::Timeline {
    track: None,
    is_above_main: true,
};

// Sound lands at the dropped time, on the pointed track when it has room.
// GIVEN a video of 300 frames with music at frames 0 to 90 on the first track
// WHEN a sound of 60 frames is dropped on that track at frames 100 and 30
// THEN at 100 it lands on the first track, and at 30 on the second one
// AND once the first track is locked, a drop on it is refused
#[test]
fn a_dropped_sound_lands_where_there_is_room() {
    let mut project = project_with_clips(&[300]);
    let media_id = project.media[0].media_id;
    project.videos[0].music.push(music_on(media_id, 0, 90));
    let sound = Dropped::Sound { length: 60 };
    let on_first = |frame| Pointed {
        frame,
        over: on_row(Some((TrackKind::Music, 0))),
        is_following: false,
    };
    let landed = |project: &Project, frame| {
        let landing = project.landing(&project.videos[0], sound, on_first(frame));
        landing.map(|landing| (landing.start, landing.duration, landing.row().1))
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
            over: Over::Timeline {
                track: None,
                is_above_main: is_over_the_video,
            },
            is_following: false,
        };
        project.landing(&project.videos[0], picture, pointed)
    };
    let clip = Landing {
        on: LandsOn::Track(TrackKind::Main, 0),
        start: 100,
        duration: 60,
        is_cover: false,
        center: None,
    };

    assert_eq!(landed(false), Ok(clip));
    assert_eq!(
        landed(true),
        Ok(Landing {
            on: LandsOn::Track(TrackKind::Overlays, 0),
            start: 90,
            ..clip
        })
    );
}

// A title on the timeline keeps the time it is dropped at; over the video it keeps its length.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN a text style is dropped on the timeline at frames 60, 240 and 290
// THEN the titles are 90 frames at 60, 60 frames at 240 and 30 frames at 270
// AND over the video at frame 290 it is 90 frames at 210
// AND with no clips at all it is refused
#[test]
fn a_dropped_title_starts_and_lasts_by_where_it_is_dropped() {
    let mut project = project_with_clips(&[300]);
    let landed = |project: &Project, frame, is_on_timeline| {
        let over = if is_on_timeline {
            on_row(None)
        } else {
            ON_PICTURE
        };
        let pointed = Pointed {
            frame,
            over,
            is_following: false,
        };
        let landing = project.landing(&project.videos[0], Dropped::Title, pointed);
        landing.map(|landing| (landing.start, landing.duration))
    };
    assert_eq!(landed(&project, 60, true), Ok((60, 90)));
    assert_eq!(landed(&project, 240, true), Ok((240, 60)));
    assert_eq!(landed(&project, 290, true), Ok((270, 30)));
    assert_eq!(landed(&project, 290, false), Ok((210, 90)));

    project.videos[0].clips.clear();
    assert_eq!(landed(&project, 0, true), Err(Refused::NoVideo));
}

// A sound dropped at the very end starts earlier, so that it can be seen.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN a sound of 60 frames is dropped at frame 300
// THEN it starts at frame 270 and lasts 30
// AND a sound of 10 frames dropped there starts at frame 290 and lasts 10
#[test]
fn a_sound_dropped_at_the_end_stays_long_enough_to_see() {
    let project = project_with_clips(&[300]);
    let pointed = Pointed {
        frame: 300,
        over: on_row(None),
        is_following: false,
    };
    let landed = |length| {
        let sound = Dropped::Sound { length };
        let landing = project.landing(&project.videos[0], sound, pointed);
        landing.map(|landing| (landing.start, landing.duration))
    };

    assert_eq!(landed(60), Ok((270, 30)));
    assert_eq!(landed(10), Ok((290, 10)));
}

// The files after the first of a drop follow one another to the end of the video.
// GIVEN a video of 300 frames
// WHEN a sound of 60 frames is dropped at frame 225 and two more follow it
// THEN the first takes frames 225 to 285
// AND the second starts at 285 and is cut to 15 frames
// AND the third finds no room
#[test]
fn the_files_after_the_first_follow_it_and_stop_at_the_end() {
    let project = project_with_clips(&[300]);
    let landed = |frame, is_following| {
        let pointed = Pointed {
            frame,
            over: on_row(None),
            is_following,
        };
        let sound = Dropped::Sound { length: 60 };
        let landing = project.landing(&project.videos[0], sound, pointed);
        landing.map(|landing| (landing.start, landing.duration))
    };

    assert_eq!(landed(225, false), Ok((225, 60)));
    assert_eq!(landed(285, true), Ok((285, 15)));
    assert_eq!(landed(300, true), Err(Refused::NoRoom));
}

// Footage covers a jump only once it is known to have no green screen.
// GIVEN a video with a jump at frame 100
// WHEN footage of 600 frames is dropped above the video at frame 90
// THEN with no green screen it covers frames 70 to 130
// AND with one, or before the file is read, it lies from frame 90 to the end
// AND so it does when it follows another file of the drop
#[test]
fn footage_covers_a_jump_only_without_a_green_screen() {
    let project = project_with_clips(&[100, 100]);
    let footage = Dropped::Picture {
        length: 600,
        is_loop: false,
        is_footage: true,
    };
    let pointed = Pointed {
        frame: 90,
        over: Over::Timeline {
            track: None,
            is_above_main: true,
        },
        is_following: false,
    };
    let landed = |dropped| {
        let landing = project.landing(&project.videos[0], dropped, pointed);
        landing.map(|landing| (landing.start, landing.duration, landing.is_cover))
    };

    let screened = |has_screen| landed(footage.with_green_screen(has_screen));
    assert_eq!(screened(Some(false)), Ok((70, 60, true)));
    assert_eq!(screened(Some(true)), Ok((90, 110, false)));
    assert_eq!(screened(None), Ok((90, 110, false)));

    let following = Pointed {
        is_following: true,
        ..pointed
    };
    let landing = project.landing(&project.videos[0], footage, following);
    assert_eq!(landing.map(|landing| landing.is_cover), Ok(false));
}

// A sound has nowhere to go when every music track is taken at that time.
// GIVEN 32 music tracks that all play at frames 0 to 90
// WHEN a sound is dropped at frame 30
// THEN it is refused, and at frame 100 it lands
#[test]
fn a_drop_with_every_track_taken_is_refused() {
    let mut project = project_with_clips(&[300]);
    let media_id = project.media[0].media_id;
    project.videos[0].music = (0..MAX_TRACKS)
        .map(|track| music_on(media_id, track, 90))
        .collect();
    let landed = |frame| {
        let pointed = Pointed {
            frame,
            over: on_row(None),
            is_following: false,
        };
        let sound = Dropped::Sound { length: 60 };
        let landing = project.landing(&project.videos[0], sound, pointed);
        landing.map(|landing| landing.start)
    };

    assert_eq!(landed(30), Err(Refused::NoFreeTrack));
    assert_eq!(landed(100), Ok(100));
}

// A photo or footage let go on the video stays at that point and never becomes a cover.
// GIVEN a video of two clips of 150 frames with a jump between them
// WHEN a photo of 90 frames is let go on the video at frame 100, and footage at frame 140
// THEN the photo lies over the video from frame 100 for 90 frames, centred where it was let go
// AND the footage does not cover the jump
#[test]
fn a_file_let_go_on_the_video_stays_where_it_was_put() {
    let project = project_with_clips(&[150, 150]);
    let landed = |frame, length, is_footage| {
        let picture = Dropped::Picture {
            length,
            is_loop: false,
            is_footage,
        };
        project.landing(&project.videos[0], picture, at(frame, ON_PICTURE))
    };

    assert_eq!(
        landed(100, 90, false),
        Ok(Landing {
            on: LandsOn::Track(TrackKind::Overlays, 0),
            start: 100,
            duration: 90,
            is_cover: false,
            center: Some((250, 700)),
        })
    );
    let footage = landed(140, 60, true).map(|landing| (landing.start, landing.is_cover));
    assert_eq!(footage, Ok((140, false)));
}

// A file let go on the video near the end starts earlier, so that it can be seen.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN a video of 210 frames is let go on the video at frame 299
// THEN it starts at frame 210 and lasts 90 frames
#[test]
fn a_file_let_go_on_the_video_near_the_end_starts_earlier() {
    let project = project_with_clips(&[300]);
    let picture = Dropped::Picture {
        length: 210,
        is_loop: false,
        is_footage: true,
    };
    let landing = project.landing(&project.videos[0], picture, at(299, ON_PICTURE));

    assert_eq!(
        landing.map(|landing| (landing.start, landing.duration)),
        Ok((210, 90))
    );
}

// On the video a sound is refused, and a found moment lies over it.
// GIVEN a video of 300 frames
// WHEN a sound and a found moment of 60 frames are let go on the video at frame 100
// THEN the sound is refused
// AND the moment lies over the video, while on the video's row it joins it
#[test]
fn a_sound_is_refused_on_the_video_and_a_moment_lies_over_it() {
    let project = project_with_clips(&[300]);
    let landed = |dropped, over| {
        let landing = project.landing(&project.videos[0], dropped, at(100, over));
        landing.map(|landing| landing.row().0)
    };
    let sound = Dropped::Sound { length: 60 };
    let moment = Dropped::Moment { length: 60 };

    assert_eq!(landed(sound, ON_PICTURE), Err(Refused::SoundOnVideo));
    assert_eq!(landed(moment, ON_PICTURE), Ok(TrackKind::Overlays));
    assert_eq!(landed(moment, on_row(None)), Ok(TrackKind::Main));
}

// The first pictures of an empty video join it, one after the other.
// GIVEN a video with no clips
// WHEN a photo of 90 frames is let go on the video
// THEN it is the first clip
// AND once it is there, the next file of the drop follows it on the video's row
#[test]
fn pictures_dropped_on_an_empty_video_join_it_in_order() {
    let mut project = project_with_clips(&[]);
    let photo = Dropped::Picture {
        length: 90,
        is_loop: false,
        is_footage: false,
    };
    let landed = |project: &Project, pointed| {
        let landing = project.landing(&project.videos[0], photo, pointed);
        landing.map(|landing| (landing.row().0, landing.start))
    };
    assert_eq!(
        landed(&project, at(0, ON_PICTURE)),
        Ok((TrackKind::Main, 0))
    );

    project.videos[0].clips = project_with_clips(&[90]).videos[0].clips.clone();
    let following = Pointed {
        is_following: true,
        ..at(90, on_row(None))
    };
    assert_eq!(landed(&project, following), Ok((TrackKind::Main, 90)));
}

// The later files of a drop on the video follow the first at the same point.
// GIVEN a video of 300 frames
// WHEN a photo of 90 frames follows another at frame 250, and then at frame 300
// THEN at 250 it is cut to 50 frames at the same point
// AND at 300 there is no room
// AND on a hidden or a locked overlay track it is refused
// AND a click, which points nowhere, still lands on the hidden track
#[test]
fn the_files_after_the_first_follow_it_on_the_video() {
    let mut project = project_with_clips(&[300]);
    let photo = Dropped::Picture {
        length: 90,
        is_loop: false,
        is_footage: false,
    };
    let landed = |project: &Project, frame| {
        let pointed = Pointed {
            is_following: true,
            ..at(frame, ON_PICTURE)
        };
        let landing = project.landing(&project.videos[0], photo, pointed);
        landing.map(|landing| (landing.start, landing.duration, landing.center))
    };
    assert_eq!(landed(&project, 250), Ok((250, 50, Some((250, 700)))));
    assert_eq!(landed(&project, 300), Err(Refused::NoRoom));

    project.videos[0].tracks.overlays = Track {
        is_hidden: true,
        ..Track::default()
    };
    assert_eq!(
        landed(&project, 100),
        Err(Refused::Hidden(TrackKind::Overlays))
    );
    let click = at(100, Over::Picture { center: None });
    let clicked = project.landing(&project.videos[0], photo, click);
    assert_eq!(clicked.map(|landing| landing.center), Ok(None));
    project.videos[0].tracks.overlays = Track {
        is_locked: true,
        ..Track::default()
    };
    assert_eq!(
        landed(&project, 100),
        Err(Refused::Locked(TrackKind::Overlays, 0))
    );
}

// A sticker let go on the video stays at that point, from the playhead for three seconds.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN a sticker is let go on the video at frame 100
// THEN it lies over the video from frame 100 for 90 frames, centred where it was let go
#[test]
fn a_sticker_let_go_on_the_video_stays_where_it_was_put() {
    let project = project_with_clips(&[300]);
    let landing = project.landing(&project.videos[0], Dropped::Sticker, at(100, ON_PICTURE));

    assert_eq!(
        landing,
        Ok(Landing {
            on: LandsOn::Track(TrackKind::Overlays, 0),
            start: 100,
            duration: 90,
            is_cover: false,
            center: Some((250, 700)),
        })
    );
}

// A sticker at the end is cut short and is seen in its last frame at least.
// GIVEN a video of 300 frames
// WHEN a sticker is let go on the video at frames 299 and 295, and added there
// THEN it lasts 1 and 5 frames
// AND it takes 0 and 4 frames to appear
#[test]
fn a_sticker_at_the_end_appears_before_it_goes() {
    let project = project_with_clips(&[300]);
    let video = &project.videos[0];
    let added = |frame| {
        let landing = project.landing(video, Dropped::Sticker, at(frame, ON_PICTURE));
        let landing = landing.unwrap();
        let (_, overlay) = project
            .add_sticker(
                video.video_id,
                StickerKind::Check,
                (landing.start, landing.duration),
                (None, None),
                &PlatformTable::default(),
            )
            .unwrap();
        (
            overlay.start,
            overlay.duration,
            overlay.sticker.unwrap().appear_frames,
        )
    };

    assert_eq!(added(299), (299, 1, 0));
    assert_eq!(added(295), (295, 5, 4));
}

// On the timeline a sticker starts at that moment in the middle of the frame.
// GIVEN a video of two clips of 150 frames with a jump between them
// WHEN a sticker is let go at frame 140 on the video's row, above it and on a music row
// THEN each time it lies over the video from frame 140, centred at 500, 500
// AND it is no cover and no clip of the video
#[test]
fn a_sticker_on_the_timeline_starts_at_that_moment_in_the_middle() {
    let project = project_with_clips(&[150, 150]);
    let rows = [
        on_row(Some((TrackKind::Main, 0))),
        ABOVE_THE_CLIPS,
        on_row(Some((TrackKind::Music, 0))),
    ];

    for over in rows {
        let landing = project.landing(&project.videos[0], Dropped::Sticker, at(140, over));

        assert_eq!(
            landing,
            Ok(Landing {
                on: LandsOn::Track(TrackKind::Overlays, 0),
                start: 140,
                duration: 90,
                is_cover: false,
                center: Some((500, 500)),
            })
        );
    }
}

// A sticker and an effect need a video to stand on.
// GIVEN a video with no clips
// WHEN a sticker or an effect is let go on the video or above the clips
// THEN it is refused
#[test]
fn a_sticker_and_an_effect_need_a_video() {
    let project = project_with_clips(&[]);

    for dropped in [Dropped::Sticker, Dropped::Effect] {
        for over in [ON_PICTURE, ABOVE_THE_CLIPS] {
            let landing = project.landing(&project.videos[0], dropped, at(0, over));

            assert_eq!(landing, Err(Refused::NoVideo));
        }
    }
}

// An effect goes on the clip under the pointer.
// GIVEN a video of clips of 100 and 200 frames
// WHEN an effect is let go on the video at frames 150 and 300, and on the video's row at frame 50
// THEN it goes on the second clip, on the last clip, and on the first one
#[test]
fn an_effect_goes_on_the_clip_under_the_pointer() {
    let project = project_with_clips(&[100, 200]);
    let clips = &project.videos[0].clips;
    let landed = |frame, over| {
        let landing = project.landing(&project.videos[0], Dropped::Effect, at(frame, over));
        landing.map(|landing| (landing.on, landing.start, landing.duration))
    };
    let first = Ok((LandsOn::Clip(clips[0].clip_id), 0, 100));
    let second = Ok((LandsOn::Clip(clips[1].clip_id), 100, 200));

    assert_eq!(landed(150, ON_PICTURE), second);
    assert_eq!(landed(300, ON_PICTURE), second);
    assert_eq!(landed(50, on_row(Some((TrackKind::Main, 0)))), first);
}

// An effect above the clips becomes a layer; where it names neither, it is refused.
// GIVEN a video of 300 frames at 30 frames a second
// WHEN an effect is let go above the clips at frames 60 and 270
// THEN the layers are 90 frames from 60 and 30 frames from 270
// AND below the video's row it is refused
// AND so it is on the video's row before the start and at the end of the video
// AND above the clips before the start
#[test]
fn an_effect_above_the_clips_becomes_a_layer() {
    let project = project_with_clips(&[300]);
    let landed = |frame, over| {
        let landing = project.landing(&project.videos[0], Dropped::Effect, at(frame, over));
        landing.map(|landing| (landing.on, landing.start, landing.duration))
    };
    let layer = LandsOn::Track(TrackKind::Effects, 0);
    let on_video = on_row(Some((TrackKind::Main, 0)));

    assert_eq!(landed(60, ABOVE_THE_CLIPS), Ok((layer, 60, 90)));
    assert_eq!(landed(270, ABOVE_THE_CLIPS), Ok((layer, 270, 30)));
    let below = on_row(Some((TrackKind::Music, 0)));
    assert_eq!(landed(60, below), Err(Refused::NoClip));
    assert_eq!(landed(60, on_row(None)), Err(Refused::NoClip));
    assert_eq!(landed(-1, on_video), Err(Refused::NoClip));
    assert_eq!(landed(-1, ABOVE_THE_CLIPS), Err(Refused::NoClip));
    assert_eq!(landed(300, on_video), Err(Refused::NoClip));
}

// A locked track takes no effect, and a hidden one none over the video.
// GIVEN a video of 300 frames
// WHEN the video's track or the effects track is locked
// THEN an effect on a clip or above the clips is refused
// AND over the video a sticker or an effect is refused while its track is hidden
// AND on the timeline and by a click it still lands there
#[test]
fn locked_and_hidden_tracks_refuse_stickers_and_effects() {
    let mut project = project_with_clips(&[300]);
    let landed = |project: &Project, dropped, over| {
        let landing = project.landing(&project.videos[0], dropped, at(100, over));
        landing.map(|landing| landing.row().0)
    };
    let locked = Track {
        is_locked: true,
        ..Track::default()
    };
    let on_video = on_row(Some((TrackKind::Main, 0)));

    project.videos[0].tracks.main = locked.clone();
    assert_eq!(
        landed(&project, Dropped::Effect, on_video),
        Err(Refused::Locked(TrackKind::Main, 0))
    );
    project.videos[0].tracks.effects = locked;
    assert_eq!(
        landed(&project, Dropped::Effect, ABOVE_THE_CLIPS),
        Err(Refused::Locked(TrackKind::Effects, 0))
    );

    let hidden = Track {
        is_hidden: true,
        ..Track::default()
    };
    project.videos[0].tracks.main = hidden.clone();
    project.videos[0].tracks.overlays = hidden;
    assert_eq!(
        landed(&project, Dropped::Sticker, ON_PICTURE),
        Err(Refused::Hidden(TrackKind::Overlays))
    );
    assert_eq!(
        landed(&project, Dropped::Effect, ON_PICTURE),
        Err(Refused::Hidden(TrackKind::Main))
    );
    assert_eq!(
        landed(&project, Dropped::Sticker, on_video),
        Ok(TrackKind::Overlays)
    );
    assert_eq!(
        landed(&project, Dropped::Effect, on_video),
        Ok(TrackKind::Main)
    );
    let click = Over::Picture { center: None };
    assert_eq!(
        landed(&project, Dropped::Sticker, click),
        Ok(TrackKind::Overlays)
    );
}

// One more effect layer is refused where the limits of a project are reached.
// GIVEN as many layers as may play at once, all on frames 40 to 50
// WHEN a layer of frames 0 to 90 is let go above the clips
// THEN it is refused, and one that starts at frame 50 lands
// AND with 1000 layers in all it is refused anywhere
#[test]
fn a_layer_over_the_limits_is_refused() {
    let mut project = project_with_clips(&[30_000]);
    project.videos[0].effects = (0..MAX_ACTIVE_EFFECT_LAYERS)
        .map(|_| layer_on(40, 10))
        .collect();
    let landed = |project: &Project, frame| {
        let pointed = at(frame, ABOVE_THE_CLIPS);
        let landing = project.landing(&project.videos[0], Dropped::Effect, pointed);
        landing.map(|landing| landing.start)
    };
    assert_eq!(landed(&project, 0), Err(Refused::TooManyLayers));
    assert_eq!(landed(&project, 50), Ok(50));

    project.videos[0].effects = (0..1000).map(|place| layer_on(place * 10, 10)).collect();
    assert_eq!(landed(&project, 20_000), Err(Refused::TooManyLayers));
}

// A transition goes on the nearest cut, whatever the row of the timeline.
// GIVEN a video of three clips of 100 frames
// WHEN a transition is let go at frames 130, 160 and 299, on any row
// THEN it goes after the first, the second and the second clip
// AND at frame 150, between two cuts, after the first one
#[test]
fn a_transition_goes_on_the_nearest_cut() {
    let project = project_with_clips(&[100, 100, 100]);
    let clips = &project.videos[0].clips;
    let rows = [
        on_row(Some((TrackKind::Main, 0))),
        on_row(Some((TrackKind::Music, 0))),
        ABOVE_THE_CLIPS,
    ];
    let first = Landing {
        on: LandsOn::CutAfter(clips[0].clip_id),
        start: 100,
        duration: 0,
        is_cover: false,
        center: None,
    };
    let second = Landing {
        on: LandsOn::CutAfter(clips[1].clip_id),
        start: 200,
        ..first
    };

    for over in rows {
        let landed =
            |frame| project.landing(&project.videos[0], Dropped::Transition, at(frame, over));

        assert_eq!(landed(130), Ok(first));
        assert_eq!(landed(160), Ok(second));
        assert_eq!(landed(299), Ok(second));
        assert_eq!(landed(150), Ok(first));
    }
}

// A transition needs a cut under a timeline pointer, on a track that takes edits.
// GIVEN videos of two clips, of one and of none
// WHEN a transition is let go over the video, on the head of a row, or with one or no clip
// THEN it is refused
// AND once the video's track is locked, the cut refuses it
#[test]
fn a_transition_without_a_cut_is_refused() {
    let mut project = project_with_clips(&[100, 100]);
    let landed = |project: &Project, frame, over| {
        let pointed = at(frame, over);
        let landing = project.landing(&project.videos[0], Dropped::Transition, pointed);
        landing.map(|landing| landing.start)
    };
    let on_video = on_row(Some((TrackKind::Main, 0)));

    assert_eq!(landed(&project, 100, ON_PICTURE), Err(Refused::NoCut));
    assert_eq!(landed(&project, -1, on_video), Err(Refused::NoCut));
    for clips in [&[100][..], &[]] {
        let short = project_with_clips(clips);
        assert_eq!(landed(&short, 0, on_video), Err(Refused::NoCut));
    }

    project.videos[0].tracks.main.is_locked = true;
    assert_eq!(
        landed(&project, 100, on_video),
        Err(Refused::Locked(TrackKind::Main, 0))
    );
}

fn layer_on(start: i64, duration: i64) -> EffectLayer {
    EffectLayer {
        effect_id: EffectId::new(),
        start,
        duration,
        kind: None,
        strength_percent: 70,
        filter: None,
        color: ColorAdjustment::default(),
        keyframes: Vec::new(),
    }
}

fn at(frame: i64, over: Over) -> Pointed {
    Pointed {
        frame,
        over,
        is_following: false,
    }
}

fn on_row(track: Option<(TrackKind, u32)>) -> Over {
    Over::Timeline {
        track,
        is_above_main: false,
    }
}

fn music_on(media_id: MediaId, track: u32, duration: i64) -> MusicClip {
    MusicClip {
        music_id: MusicId::new(),
        media_id,
        start: 0,
        duration,
        source_start: 0,
        volume_percent: 80,
        fade_in: 0,
        fade_out: 0,
        track,
        is_ducked: false,
        is_voice: false,
        is_denoised: false,
        keyframes: Vec::new(),
        anchor_clip_id: None,
    }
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
