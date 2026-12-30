use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use editor_core::MediaId;
use editor_media::{MASK_SIDE, MaskCache, Matting, UsedRange, make_masks, probe};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("editor-media-{}-{name}", std::process::id()));
        fs::create_dir_all(&folder).expect("temp dir");

        Self(folder)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// GIVEN a saved mask
// WHEN it is loaded, then its file is cut short or claims more pixels than a mask has
// THEN the whole file gives the same mask and a broken one gives none
#[test]
fn a_broken_mask_file_is_no_mask() {
    let temp = TempDir::new("masks");
    let folder = &temp.0;
    let cache = MaskCache::of_project(folder);
    let media_id = MediaId::new();
    let values: Vec<u8> = (0..MASK_SIDE * MASK_SIDE)
        .map(|at| (at / 1000) as u8)
        .collect();
    cache.save(media_id, 7, &values).expect("save");
    assert_eq!(
        cache.load(media_id, 7).map(|mask| mask.values),
        Some(values)
    );

    let path = folder
        .join("cache/cutout-1")
        .join(media_id.to_string())
        .join("7.mask");
    let runs = fs::read(&path).expect("the mask file");
    fs::write(&path, &runs[..runs.len() - 2]).expect("cut short");
    assert!(cache.load(media_id, 7).is_none());
    fs::write(&path, [runs.as_slice(), &[255, 0]].concat()).expect("too long");
    assert!(cache.load(media_id, 7).is_none());
}

// GIVEN a project from somebody else whose mask folder, or the folder of one source, is a link
// WHEN a mask is saved and the cache is trimmed to nothing
// THEN nothing is written through the link and what is behind it stays
#[cfg(unix)]
#[test]
fn a_linked_mask_folder_is_left_alone() {
    let temp = TempDir::new("linked");
    let media_id = MediaId::new();
    let values = left_half();

    for linked in [
        "cache/cutout-1".to_owned(),
        format!("cache/cutout-1/{media_id}"),
    ] {
        let project = temp.0.join(linked.len().to_string());
        let target = project.join("elsewhere");
        let held = [target.join("x.mask"), target.join("sub/x.mask")];
        fs::create_dir_all(target.join("sub")).expect("target");
        for file in &held {
            fs::write(file, "theirs").expect("their file");
        }
        let link = project.join(&linked);
        fs::create_dir_all(link.parent().expect("parent")).expect("parents");
        symlink(&target, &link).expect("link");
        let cache = MaskCache::of_project(&project);

        assert!(cache.save(media_id, 7, &values).is_err());
        cache.trim(0);
        assert!(cache.load(media_id, 7).is_none());
        assert!(held.iter().all(|file| file.is_file()));
        assert_eq!(fs::read_dir(&target).expect("target").count(), 2);
    }
}

/// Keeps the left half of every picture and counts how often it was asked.
struct LeftHalf(usize);

impl Matting for LeftHalf {
    fn mask(&mut self, _rgb: &[u8]) -> Result<Vec<u8>> {
        self.0 += 1;

        Ok(left_half())
    }
}

fn left_half() -> Vec<u8> {
    (0..MASK_SIDE * MASK_SIDE)
        .map(|at| u8::from(at % MASK_SIDE < MASK_SIDE / 2) * u8::MAX)
        .collect()
}

// GIVEN a second of video and a model
// WHEN its masks are made, then asked again, then a cancelled run is started
// THEN every frame has a mask, the model saw about every third one, once, and nothing is redone
#[test]
fn masks_are_made_for_every_frame_and_kept() {
    let folder = TempDir::new("made");
    let path = folder.0.join("clip.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
        ])
        .args([
            "testsrc2=s=320x240:r=30:d=1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
        ])
        .arg(&path)
        .status()
        .expect("the ffmpeg command");
    assert!(status.success());
    let time_base = probe(&path).expect("probe").time_base;
    let cache = MaskCache::of_project(&folder.0);
    let media_id = MediaId::new();
    let ranges = [UsedRange {
        media_id,
        path,
        time_base,
        from: 0,
        to: time_base.micros_to_ticks(970_000),
    }];
    let mut model = LeftHalf(0);
    let run = |is_cancelled, model: &mut LeftHalf| {
        let mut last = 0.0;
        let done = make_masks(
            &cache,
            &ranges,
            model,
            &AtomicBool::new(is_cancelled),
            &mut |progress| last = progress.share,
        )
        .expect("masks");
        (done, last)
    };

    assert_eq!(run(true, &mut model), (false, 0.0));
    assert_eq!(run(false, &mut model), (true, 1.0));
    // Frames 0, 3 and so on to 27, and the last one.
    assert_eq!(model.0, 11);
    let masks = folder.0.join("cache/cutout-1").join(media_id.to_string());
    assert_eq!(fs::read_dir(masks).expect("masks").count(), 30);
    assert_eq!(run(false, &mut model), (true, 1.0));
    assert_eq!(model.0, 11);
}
