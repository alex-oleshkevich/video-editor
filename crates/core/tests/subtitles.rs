#![allow(clippy::unwrap_used)]

use editor_core::{FrameRate, SubtitleError, SubtitleFormat, read_subtitles, write_subtitles};

const RATE: FrameRate = FrameRate::THIRTY;

// Subtitle files keep their timings and text across export and reimport.
// GIVEN a UTF-16 SRT with out-of-order Russian cues, an empty cue, and a zero-length cue
// WHEN the editor reads it and saves and reads it as SRT and VTT
// THEN the cues are in time order with the same text, frames, and word timing
#[test]
fn subtitles_round_trip() {
    let srt = "2\r\n100:00:00,000 --> 100:00:01,000\r\nПоследний\r\n \r\n1\r\n00:00:01,000 --> 00:00:02,000\r\nПривет мир &lt;\r\n\r\n3\r\n00:00:02,000 --> 00:00:03,000\r\n\r\n4\r\n00:00:03,000 --> 00:00:03,000\r\nSkipped\r\n";
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(srt.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let end = RATE.micros_to_frames(360_002_000_000);
    let (captions, cut) = read_subtitles(&utf16[..], SubtitleFormat::Srt, RATE, end).unwrap();
    assert!(!cut);
    assert_eq!(captions.len(), 2);
    assert_eq!(captions[0].text, "Привет мир &lt;");
    assert_eq!(captions[0].words[1].start, 10);
    assert_eq!(captions[1].start, 10_800_000);

    for (is_vtt, format) in [(false, SubtitleFormat::Srt), (true, SubtitleFormat::Vtt)] {
        let output = write_subtitles(&captions, RATE, is_vtt);
        assert_eq!(output.contains("&amp;lt;"), is_vtt);
        let output = output.replace("\n\n", "\n \n");
        let (mut copied, cut) = read_subtitles(output.as_bytes(), format, RATE, end).unwrap();
        assert!(!cut);
        assert_eq!(copied.len(), captions.len());
        for (copy, original) in copied.iter_mut().zip(&captions) {
            copy.caption_id = original.caption_id;
            assert_eq!(copy, original);
        }
    }
}

// ASS supplies plain captions up to the end of the video.
// GIVEN two UTF-8 BOM ASS cues with styling, one past the end
// WHEN the editor reads them for a video of 45 frames
// THEN one plain cue with a length of 15 frames is kept and the cut is reported
#[test]
fn ass_drops_styles_and_clips_at_video_end() {
    let ass = "\u{feff}[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\an8}<i>Hello, world</i>\nDialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,Skipped";
    let (captions, cut) = read_subtitles(ass.as_bytes(), SubtitleFormat::Ass, RATE, 45).unwrap();
    assert!(cut);
    assert_eq!(captions.len(), 1);
    assert_eq!(captions[0].text, "Hello, world");
    assert_eq!(captions[0].duration, 15);
}

// Invalid subtitle files yield no partial import.
// GIVEN a broken cue, an oversized file, over 2,000 cues, or more than 500 characters in one cue
// WHEN the editor reads it
// THEN it refuses the entire file
#[test]
fn subtitles_refuse_broken_files_and_enforce_caps() {
    let cue = "00:00:00,000 --> 00:00:01,000\nHello\n\n";
    for input in [
        format!("{cue}00:00:02,000 --> broken\nInvalid"),
        format!("{cue}{}", " ".repeat(4 * 1024 * 1024)),
        cue.repeat(2_001),
        cue.replace("Hello", &"я".repeat(501)),
    ] {
        assert!(matches!(
            read_subtitles(input.as_bytes(), SubtitleFormat::Srt, RATE, 30),
            Err(SubtitleError::Invalid)
        ));
    }
    assert!(matches!(
        read_subtitles(
            &b"\xcf\xf0\xe8\xe2\xe5\xf2"[..],
            SubtitleFormat::Srt,
            RATE,
            30
        ),
        Err(SubtitleError::Encoding)
    ));
}
