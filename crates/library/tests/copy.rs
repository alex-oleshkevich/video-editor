use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use editor_library::{CopyError, copy_in, copy_out, remove_leftovers};
use ulid::Ulid;

/// A project with `sources/clip.mp4`, and an empty folder to copy into.
fn folders() -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let root = std::env::temp_dir().join(format!("lt-home-copy-{}", Ulid::generate()));
    let project = root.join("project");
    let target = root.join("target");
    fs::create_dir_all(project.join("sources"))?;
    fs::create_dir_all(&target)?;
    fs::write(project.join("sources/clip.mp4"), "new")?;
    Ok((root, project, target))
}

// A copy never overwrites a file that is already there.
// GIVEN a target folder that holds "clip.mp4" with the text "old"
// WHEN "sources/clip.mp4" with the text "new" is copied there
// THEN the copy is "clip 2.mp4"
// AND "clip.mp4" still holds "old" and no temporary file is left
#[test]
fn a_taken_name_gets_a_number() -> Result<(), Box<dyn Error>> {
    let (root, project, target) = folders()?;
    fs::write(target.join("clip.mp4"), "old")?;

    let copy = copy_out(&project, Path::new("sources/clip.mp4"), &target, |_| true)?;

    assert_eq!(copy, target.join("clip 2.mp4"));
    assert_eq!(fs::read_to_string(&copy)?, "new");
    assert_eq!(fs::read_to_string(target.join("clip.mp4"))?, "old");
    assert_eq!(fs::read_dir(&target)?.count(), 2);

    fs::remove_dir_all(root)?;
    Ok(())
}

// A project cannot hand out a file that is not inside it.
// GIVEN a file beside the project, and a link to it at "sources/link.mp4"
// WHEN the link or "../secret" is copied
// THEN the copy is refused and the target stays empty
#[cfg(unix)]
#[test]
fn a_link_or_a_path_out_of_the_project_is_refused() -> io::Result<()> {
    let (root, project, target) = folders()?;
    fs::write(root.join("secret"), "private")?;
    std::os::unix::fs::symlink(root.join("secret"), project.join("sources/link.mp4"))?;

    for file in ["sources/link.mp4", "../secret"] {
        let copied = copy_out(&project, Path::new(file), &target, |_| true);
        assert!(matches!(copied, Err(CopyError::Outside)), "{file}");
    }
    assert_eq!(fs::read_dir(&target)?.count(), 0);

    fs::remove_dir_all(root)
}

// Only the leftovers of this app are removed from a folder of the person.
// GIVEN a half-written copy of ours, another one still being written, and a "film.mp4.part"
// WHEN the leftovers are removed
// THEN only the first is gone
#[test]
fn only_our_own_abandoned_part_files_are_removed() -> io::Result<()> {
    let (root, _, target) = folders()?;
    let abandoned = target.join(".a.mp4.video-editor-part");
    let written = target.join(".b.mp4.video-editor-part");
    let foreign = target.join("film.mp4.part");
    fs::write(&abandoned, "half")?;
    fs::write(&written, "half")?;
    fs::write(&foreign, "theirs")?;
    let writer = fs::File::open(&written)?;
    writer.lock()?;

    remove_leftovers(&target);

    assert!(!abandoned.exists());
    assert!(written.exists() && foreign.exists());

    fs::remove_dir_all(root)
}

// A file brought into a project never replaces another, and leaves no part behind.
// GIVEN a folder that holds "clip.mp4" with "old", and a half-copied file of a killed app
// WHEN a file with "new" is brought in as "clip.mp4"
// THEN it lands as "clip 2.mp4" and "clip.mp4" still holds "old"
// AND the half-copied file is gone
#[test]
fn a_file_brought_in_overwrites_nothing_and_sweeps_leftovers() -> io::Result<()> {
    let (root, project, target) = folders()?;
    fs::write(target.join("clip.mp4"), "old")?;
    fs::write(target.join(".big.mp4.video-editor-part"), "half")?;

    let copy = copy_in(
        &project.join("sources/clip.mp4"),
        &target,
        "clip.mp4".as_ref(),
        |_| {},
    )?;

    assert_eq!(copy, target.join("clip 2.mp4"));
    assert_eq!(fs::read_to_string(&copy)?, "new");
    assert_eq!(fs::read_to_string(target.join("clip.mp4"))?, "old");
    assert_eq!(fs::read_dir(&target)?.count(), 2);

    fs::remove_dir_all(root)
}
