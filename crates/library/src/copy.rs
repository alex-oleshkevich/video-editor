use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use editor_core::media_path;
use thiserror::Error;

const BUFFER_BYTES: usize = 1024 * 1024;
const BLOCK_BYTES: u64 = 8 * 1024 * 1024;
/// Marks a half-written copy as ours, so only our own leftovers are ever removed.
const PART_EXTENSION: &str = "video-editor-part";

#[derive(Debug, Error)]
pub enum CopyError {
    #[error("the source file is missing")]
    MissingSource,
    #[error("the file leads out of the project folder")]
    Outside,
    #[error("no access to a file or a folder")]
    NoAccess,
    #[error("the disk is full")]
    DiskFull,
    #[error("the copy was cancelled")]
    Cancelled,
    #[error("cannot copy the file: {0}")]
    Io(io::Error),
}

/// Copies one file of a project into `target` and returns where it landed. A taken name gets a
/// number. `on_bytes` hears every written block and returns `false` to cancel.
pub fn copy_out(
    project: &Path,
    file: &Path,
    target: &Path,
    mut on_bytes: impl FnMut(u64) -> bool,
) -> Result<PathBuf, CopyError> {
    let source_path = media_path(project, file).ok_or(CopyError::Outside)?;
    let mut source = File::open(&source_path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => CopyError::MissingSource,
        _ => failure(error),
    })?;
    if !source.metadata().map_err(failure)?.is_file() {
        return Err(CopyError::MissingSource);
    }

    let name = source_path.file_name().ok_or(CopyError::MissingSource)?;
    let (temporary, mut copy) = reserve(target, &temporary_name(name)).map_err(failure)?;
    // Held while we write, so that the sweep of another copy leaves this file alone.
    copy.lock().map_err(failure)?;
    let written = write_all(&mut source, &mut copy, &mut on_bytes).and_then(|()| {
        // Only an empty file of our own is replaced, so no one's file is ever overwritten.
        let (path, _) = reserve(target, name).map_err(failure)?;
        fs::rename(&temporary, &path).map_err(failure)?;
        Ok(path)
    });

    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Copies `source` into `folder` under `name`, or a numbered one, through a part file. So a killed
/// app leaves no half file under a real name, and the next copy into the folder removes the rest.
/// `on_bytes` hears every copied block.
pub fn copy_in(
    source: &Path,
    folder: &Path,
    name: &OsStr,
    mut on_bytes: impl FnMut(u64),
) -> io::Result<PathBuf> {
    remove_leftovers(folder);
    let (temporary, mut part) = reserve(folder, &temporary_name(name))?;
    part.lock()?;
    let copied = copy_blocks(source, &mut part, &mut on_bytes).and_then(|()| {
        let (path, _) = reserve(folder, name)?;
        fs::rename(&temporary, &path)?;
        Ok(path)
    });

    if copied.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    copied
}

fn copy_blocks(source: &Path, part: &mut File, on_bytes: &mut impl FnMut(u64)) -> io::Result<()> {
    let source = File::open(source)?;
    if !source.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    loop {
        // `io::copy` from a limited file still lets the system share or copy blocks itself.
        let count = io::copy(&mut (&source).take(BLOCK_BYTES), part)?;
        if count == 0 {
            return Ok(());
        }
        on_bytes(count);
    }
}

/// Removes the half-written copies that a killed app left in `folder`.
pub fn remove_leftovers(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_ours = entry.file_name().as_encoded_bytes().starts_with(b".")
            && path.extension() == Some(OsStr::new(PART_EXTENSION))
            && entry.file_type().is_ok_and(|kind| kind.is_file());

        if is_ours && File::open(&path).is_ok_and(|file| file.try_lock().is_ok()) {
            let _ = fs::remove_file(&path);
        }
    }
}

fn write_all(
    source: &mut File,
    copy: &mut File,
    on_bytes: &mut impl FnMut(u64) -> bool,
) -> Result<(), CopyError> {
    let mut buffer = vec![0; BUFFER_BYTES];
    loop {
        let count = source.read(&mut buffer).map_err(failure)?;
        if count == 0 {
            return copy.sync_all().map_err(failure);
        }
        copy.write_all(&buffer[..count]).map_err(failure)?;
        if !on_bytes(count as u64) {
            return Err(CopyError::Cancelled);
        }
    }
}

/// A new empty file under `name`, or under `name 2`, `name 3` and so on. Never an existing one.
fn reserve(folder: &Path, name: &OsStr) -> io::Result<(PathBuf, File)> {
    let name = Path::new(name);
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    let mut number = 1;
    loop {
        let path = if number == 1 {
            folder.join(name)
        } else {
            folder.join(format!("{stem} {number}{extension}"))
        };
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    }
}

fn temporary_name(name: &OsStr) -> std::ffi::OsString {
    let mut temporary = std::ffi::OsString::from(".");
    temporary.push(name);
    temporary.push(".");
    temporary.push(PART_EXTENSION);
    temporary
}

fn failure(error: io::Error) -> CopyError {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => CopyError::DiskFull,
        io::ErrorKind::PermissionDenied
        | io::ErrorKind::ReadOnlyFilesystem
        | io::ErrorKind::NotFound => CopyError::NoAccess,
        _ => CopyError::Io(error),
    }
}
