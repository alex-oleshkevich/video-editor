use std::fs;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result, ensure};
use editor_core::{Mask, MediaId};

use super::MASK_SIDE;
use crate::PartFile;

// Another model or refinement makes other masks, so it takes another folder.
const FOLDER: &str = "cache/cutout-1";
const PIXELS: usize = MASK_SIDE * MASK_SIDE;
// Each run is a count and a value, so no honest file is longer.
const MAX_FILE: u64 = 2 * PIXELS as u64;
// Masks of about ten minutes of video, mostly flat, which pack to a few percent.
pub const MAX_CACHE_BYTES: u64 = 512 * 1024 * 1024;

/// The masks of a project, one file for each source frame, made again when one is missing.
pub struct MaskCache {
    folder: PathBuf,
}

impl MaskCache {
    pub fn of_project(project: &Path) -> Self {
        Self {
            folder: project.join(FOLDER),
        }
    }

    fn path(&self, media_id: MediaId, ticks: i64) -> PathBuf {
        self.folder
            .join(media_id.to_string())
            .join(format!("{ticks}.mask"))
    }

    pub fn has(&self, media_id: MediaId, ticks: i64) -> bool {
        self.path(media_id, ticks).is_file()
    }

    /// `None` when there is no mask for this frame, or the file is not a whole one.
    pub fn load(&self, media_id: MediaId, ticks: i64) -> Option<Mask> {
        let file = fs::File::open(self.path(media_id, ticks)).ok()?;
        let mut runs = Vec::new();
        file.take(MAX_FILE + 1).read_to_end(&mut runs).ok()?;
        let values = unpacked(&runs)?;

        Some(Mask {
            side: MASK_SIDE as u32,
            values,
        })
    }

    pub fn save(&self, media_id: MediaId, ticks: i64, values: &[u8]) -> Result<()> {
        ensure!(values.len() == PIXELS, "the mask has another size");
        let path = self.path(media_id, ticks);
        if path.is_file() {
            return Ok(());
        }
        let folder = path.parent().context("the mask has no folder")?;
        fs::create_dir_all(folder).context("cannot make the mask folder")?;
        let mut part = PartFile::create(&path)?;
        part.file().write_all(&packed(values))?;
        part.publish().context("cannot save the mask")
    }

    /// Removes the oldest masks until the cache is within `limit` bytes.
    pub fn trim(&self, limit: u64) {
        let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|media| fs::read_dir(media.path()).ok())
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let found = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((found.modified().ok()?, found.len(), entry.path()))
            })
            .collect();
        files.sort_by_key(|file| file.0);

        let mut held: u64 = files.iter().map(|file| file.1).sum();
        for (_, size, path) in files {
            if held <= limit {
                break;
            }
            if fs::remove_file(path).is_ok() {
                held -= size;
            }
        }
    }
}

/// Run lengths: a mask is flat almost everywhere.
fn packed(values: &[u8]) -> Vec<u8> {
    values
        .chunk_by(|a, b| a == b)
        .flat_map(|run| run.chunks(usize::from(u8::MAX)))
        .flat_map(|run| [run.len() as u8, run[0]])
        .collect()
}

fn unpacked(runs: &[u8]) -> Option<Vec<u8>> {
    let mut values = Vec::with_capacity(PIXELS);
    let (pairs, rest) = runs.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    for &[count, value] in pairs {
        if values.len() + usize::from(count) > PIXELS {
            return None;
        }
        values.resize(values.len() + usize::from(count), value);
    }

    (values.len() == PIXELS).then_some(values)
}
