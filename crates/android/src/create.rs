use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use editor_core::{
    Clip, DEFAULT_PICTURE_MICROS, Editor, MAX_MEDIA_MICROS, Media, MediaId, MediaKind, Operation,
    Project, TimeBase, save_project,
};
use serde::Deserialize;

use crate::session::first_video;

const MATROSKA_MARK: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];
const MATROSKA_TICKS_PER_SECOND: u32 = 1000;
const LONG_HEADER_BYTES: u64 = 16;
const SHORT_HEADER_BYTES: u64 = 8;
const MAX_BOXES: u32 = 10_000;

/// A file already copied into the project, as the phone measured it.
#[derive(Debug, Deserialize)]
pub struct Source {
    pub file: PathBuf,
    pub name: String,
    pub is_image: bool,
    pub micros: i64,
    /// From `ticks_per_second`, for a video.
    pub ticks_per_second: u32,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub is_hdr: bool,
}

/// Writes a new project with one clip per source, in their order.
pub fn create_project(folder: &Path, name: &str, sources: Vec<Source>) -> Result<()> {
    let mut editor = Editor::new(Project::new(name));
    insert_sources(&mut editor, 0, sources)?;

    save_project(folder, editor.project())?;
    Ok(())
}

/// Puts one clip per source into the first video from `index` on, as one step of the history.
pub fn insert_sources(editor: &mut Editor, index: usize, sources: Vec<Source>) -> Result<()> {
    let video = first_video(editor.project())?;
    let (video_id, frame_rate) = (video.video_id, video.frame_rate);
    let mut operations = Vec::new();

    for (offset, source) in sources.into_iter().enumerate() {
        let media = media(source)?;
        let micros = match media.kind {
            MediaKind::Image => DEFAULT_PICTURE_MICROS,
            _ => media.time_base.ticks_to_micros(media.duration),
        };
        let length = frame_rate.micros_to_frames(micros).max(1);
        let clip = Clip::new(media.media_id, 0, length);

        operations.push(Operation::AddMedia { media });
        operations.push(Operation::InsertClip {
            video_id,
            index: index + offset,
            clip,
        });
    }

    editor.apply(Operation::Batch { operations })?;
    Ok(())
}

fn media(source: Source) -> Result<Media> {
    let (time_base, duration) = if source.is_image {
        (TimeBase::MICROS, 0)
    } else {
        ensure!(source.ticks_per_second > 0, "the video has no clock");
        let time_base = TimeBase {
            numerator: 1,
            denominator: source.ticks_per_second,
        };
        let micros = source.micros.min(MAX_MEDIA_MICROS);
        (time_base, time_base.micros_to_ticks(micros))
    };
    ensure!(source.is_image || duration > 0, "the video has no length");

    Ok(Media {
        media_id: MediaId::new(),
        kind: if source.is_image {
            MediaKind::Image
        } else {
            MediaKind::Video
        },
        name: source.name,
        file: source.file,
        time_base,
        duration,
        width: source.width,
        height: source.height,
        has_audio: source.has_audio,
        is_hdr: source.is_hdr,
        is_generated: false,
        is_removed: false,
    })
}

/// The clock of the video in a file. The desktop counts in it, and Android has no call that tells it.
pub fn ticks_per_second(path: &Path) -> Result<u32> {
    let mut file = File::open(path)?;
    let end = file.seek(SeekFrom::End(0))?;
    let mut boxes = Boxes {
        file,
        left: MAX_BOXES,
    };
    if boxes.read(&(0..end))? == MATROSKA_MARK {
        return Ok(MATROSKA_TICKS_PER_SECOND);
    }

    let mut rest = 0..end;
    let mut movie = boxes.next(&mut rest, b"moov")?.context("not an MP4")?;
    while let Some(mut track) = boxes.next(&mut movie, b"trak")? {
        let Some(media) = boxes.next(&mut track, b"mdia")? else {
            continue;
        };
        let Some(handler) = boxes.next(&mut media.clone(), b"hdlr")? else {
            continue;
        };
        if !boxes.read::<12>(&handler)?.ends_with(b"vide") {
            continue;
        }

        let header = boxes
            .next(&mut media.clone(), b"mdhd")?
            .context("a track has no header")?;
        let [version] = boxes.read(&header)?;
        // Version 1 writes both dates before the clock in 8 bytes instead of 4.
        let clock = header.start + if version == 1 { 20 } else { 12 };
        let ticks = u32::from_be_bytes(boxes.read(&(clock..header.end))?);
        ensure!(ticks > 0, "a track has no clock");
        return Ok(ticks);
    }
    bail!("the file has no video")
}

/// Walks over the boxes of an MP4.
struct Boxes {
    file: File,
    /// A file is hostile: a walk over it ends.
    left: u32,
}

impl Boxes {
    /// What is inside of the next box of a kind. `rest` then starts after that box.
    fn next(&mut self, rest: &mut Range<u64>, kind: &[u8; 4]) -> Result<Option<Range<u64>>> {
        while rest.start < rest.end {
            self.left = self.left.checked_sub(1).context("too many boxes")?;
            let [a, b, c, d, name @ ..]: [u8; 8] = self.read(rest)?;
            let (size, header) = match u32::from_be_bytes([a, b, c, d]) {
                0 => (rest.end - rest.start, SHORT_HEADER_BYTES),
                1 => {
                    let long = rest.start + SHORT_HEADER_BYTES..rest.end;
                    (u64::from_be_bytes(self.read(&long)?), LONG_HEADER_BYTES)
                }
                size => (u64::from(size), SHORT_HEADER_BYTES),
            };
            let start = rest.start;
            let end = start.checked_add(size).context("a box is too long")?;
            ensure!(size >= header && end <= rest.end, "a box is broken");

            rest.start = end;
            if name == *kind {
                return Ok(Some(start + header..end));
            }
        }
        Ok(None)
    }

    /// The first bytes of a part of the file.
    fn read<const COUNT: usize>(&mut self, part: &Range<u64>) -> Result<[u8; COUNT]> {
        ensure!(
            part.start.saturating_add(COUNT as u64) <= part.end,
            "a box is too short"
        );
        let mut bytes = [0; COUNT];
        self.file.seek(SeekFrom::Start(part.start))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}
