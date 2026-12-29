use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result, ensure};
use editor_core::{Mask, MediaId, folder_inside};

use super::MASK_SIDE;
use crate::PartFile;

// Another model or refinement makes other masks, so it takes another folder.
const FOLDERS: [&str; 2] = ["cache", "cutout-1"];
const PIXELS: usize = MASK_SIDE * MASK_SIDE;
// Each run is a count and a value, so no honest file is longer.
const MAX_FILE: u64 = 2 * PIXELS as u64;
// Masks of about ten minutes of video, mostly flat, which pack to a few percent.
pub const MAX_CACHE_BYTES: u64 = 512 * 1024 * 1024;

/// The masks of a project, one file for each source frame, made again when one is missing.
///
/// A project from somebody else can hold links under these names, so no level is followed: masks
/// would be written, and old files removed, somewhere else.
pub struct MaskCache {
    project: PathBuf,
}

impl MaskCache {
    pub fn of_project(project: &Path) -> Self {
        Self {
            project: project.to_path_buf(),
        }
    }

    /// The folder of the masks, when it is there and nothing on the way to it is a link.
    fn folder(&self) -> Option<PathBuf> {
        FOLDERS
            .iter()
            .try_fold(self.project.clone(), |parent, name| {
                let folder = parent.join(name);
                is_folder(&folder).then_some(folder)
            })
    }

    /// `None` when there is no mask for this frame, or the file is not a whole one.
    pub fn load(&self, media_id: MediaId, ticks: i64) -> Option<Mask> {
        let media = self.folder()?.join(media_id.to_string());
        let path = media.join(format!("{ticks}.mask"));
        let is_plain = fs::symlink_metadata(&path).is_ok_and(|found| found.is_file());
        if !is_folder(&media) || !is_plain {
            return None;
        }
        let mut runs = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut runs)
            .ok()?;
        let values = unpacked(&runs)?;

        Some(Mask {
            side: MASK_SIDE as u32,
            values,
        })
    }

    pub fn save(&self, media_id: MediaId, ticks: i64, values: &[u8]) -> Result<()> {
        ensure!(values.len() == PIXELS, "the mask has another size");
        let media = self
            .made_folder(&media_id.to_string())
            .context("cannot make the mask folder")?;
        if self.load(media_id, ticks).is_some() {
            return Ok(());
        }
        let path = media.join(format!("{ticks}.mask"));
        // A broken file or a link under this name gives way; removing a link leaves its target.
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(error).context("cannot replace a mask");
            }
            _ => {}
        }
        let mut part = PartFile::create(&path)?;
        part.file().write_all(&packed(values))?;
        part.publish().context("cannot save the mask")
    }

    fn made_folder(&self, media: &str) -> io::Result<PathBuf> {
        FOLDERS
            .iter()
            .copied()
            .chain([media])
            .try_fold(self.project.clone(), |parent, name| {
                folder_inside(&parent, name)
            })
    }

    /// Removes the oldest masks until the cache is within `limit` bytes.
    pub fn trim(&self, limit: u64) {
        let Some(folder) = self.folder() else {
            return;
        };
        // `file_type` and `metadata` of an entry never follow a link.
        let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|media| media.file_type().is_ok_and(|found| found.is_dir()))
            .filter_map(|media| fs::read_dir(media.path()).ok())
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ending| ending == "mask")
            })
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

fn is_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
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
