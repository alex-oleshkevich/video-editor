//! Whether a MOV or MP4 file says its picture is Apple Log: a `logs` box in the description of
//! the video track, which FFmpeg does not read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const VALUE: &[u8] = b"com.apple.rec2020.apple-log";
/// The boxes that lead to the sample descriptions.
const PATH: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
// The fixed fields of a video sample description, before its own boxes.
const VIDEO_ENTRY_BYTES: u64 = 78;
// A file is hostile: a walk over it ends.
const MAX_BOXES: u32 = 10_000;

pub(crate) fn is_marked(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(length) = file.metadata().map(|metadata| metadata.len()) else {
        return false;
    };
    let mut boxes_left = MAX_BOXES;

    find(&mut file, 0..length, &PATH, &mut boxes_left) == Some(true)
}

struct Header {
    kind: [u8; 4],
    body: std::ops::Range<u64>,
}

/// The box at `at`, when it is whole inside `end`.
fn header(file: &mut File, at: u64, end: u64, boxes_left: &mut u32) -> Option<Header> {
    *boxes_left = boxes_left.checked_sub(1)?;
    let mut fixed = [0; 8];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.read_exact(&mut fixed).ok()?;
    let [size @ .., a, b, c, d] = fixed;
    let (size, header_bytes) = match u32::from_be_bytes(size) {
        0 => (end.checked_sub(at)?, 8),
        1 => {
            let mut large = [0; 8];
            file.read_exact(&mut large).ok()?;
            (u64::from_be_bytes(large), 16)
        }
        size => (u64::from(size), 8),
    };
    let next = at.checked_add(size)?;

    (size >= header_bytes && next <= end).then(|| Header {
        kind: [a, b, c, d],
        body: at + header_bytes..next,
    })
}

fn find(
    file: &mut File,
    inside: std::ops::Range<u64>,
    path: &[&[u8; 4]],
    boxes_left: &mut u32,
) -> Option<bool> {
    let mut at = inside.start;
    while at < inside.end {
        let found = header(file, at, inside.end, boxes_left)?;
        at = found.body.end;
        match path.split_first() {
            Some((&wanted, rest)) if &found.kind == wanted => {
                if find(file, found.body, rest, boxes_left) == Some(true) {
                    return Some(true);
                }
            }
            None if &found.kind == b"stsd" => {
                // Version, flags and the number of entries come first.
                let mut entry_at = found.body.start.checked_add(8)?;
                while entry_at < found.body.end {
                    let entry = header(file, entry_at, found.body.end, boxes_left)?;
                    entry_at = entry.body.end;
                    let boxes = entry.body.start.checked_add(VIDEO_ENTRY_BYTES)?;
                    if boxes < entry.body.end && is_named(file, boxes..entry.body.end, boxes_left) {
                        return Some(true);
                    }
                }
            }
            _ => {}
        }
    }

    Some(false)
}

/// Whether the boxes of one video description hold the mark.
fn is_named(file: &mut File, inside: std::ops::Range<u64>, boxes_left: &mut u32) -> bool {
    let mut at = inside.start;
    while at < inside.end {
        let Some(found) = header(file, at, inside.end, boxes_left) else {
            return false;
        };
        at = found.body.end;
        if &found.kind == b"logs" && found.body.end - found.body.start == VALUE.len() as u64 {
            let mut value = [0; VALUE.len()];
            let is_read = file
                .seek(SeekFrom::Start(found.body.start))
                .and_then(|_| file.read_exact(&mut value));

            return is_read.is_ok() && value == VALUE;
        }
    }

    false
}
