use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};

use ulid::Ulid;

/// A file being made next to its final name. It is removed unless it is published.
pub struct PartFile {
    file: File,
    part: PathBuf,
    path: PathBuf,
}

impl PartFile {
    /// The name cannot be guessed and nothing that is already there is opened, so a link
    /// planted in the folder never leads a write outside it.
    pub fn create(path: &Path) -> io::Result<Self> {
        let mut part = path.as_os_str().to_owned();
        part.push(format!(".{}.part", Ulid::generate()));
        let part = PathBuf::from(part);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&part)?;

        Ok(Self {
            file,
            part,
            path: path.to_path_buf(),
        })
    }

    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    /// What FFmpeg opens: the file that was just made, not a name somebody can swap for a link.
    #[cfg(target_os = "linux")]
    pub(crate) fn url(&self) -> Option<String> {
        use std::os::fd::AsRawFd;

        Some(format!("file:/proc/self/fd/{}", self.file.as_raw_fd()))
    }

    // shortcut: these systems cannot reopen an open file by a path, so the name is checked and
    // then opened; give FFmpeg our own reader and writer if that gap ever matters.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn url(&self) -> Option<String> {
        let is_plain = fs::symlink_metadata(&self.part).is_ok_and(|found| found.is_file());

        self.part
            .to_str()
            .filter(|_| is_plain)
            .map(|part| format!("file:{part}"))
    }

    /// Gives the file its final name. It never replaces what is there.
    pub fn publish(mut self) -> io::Result<()> {
        match fs::hard_link(&self.part, &self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
            // shortcut: drives without hard links show the file while copying, use atomic no-replace when supported.
            Err(_) => {
                self.file.rewind()?;
                let mut target = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&self.path)?;
                let copied = io::copy(&mut self.file, &mut target);
                drop(target);
                if copied.is_err() {
                    let _ = fs::remove_file(&self.path);
                }
                copied.map(|_| ())
            }
        }
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        // Nothing to do when it is already gone.
        let _ = fs::remove_file(&self.part);
    }
}
