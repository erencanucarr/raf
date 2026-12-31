// Safety checks for what an archive tool left in a partial folder, before
// anything moves out of it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::plan;

const MAX_HOPS: usize = 40;
const TRIES: usize = 1000;
const NAME_ROOM: usize = 200;

static NEXT_PARTIAL: AtomicU64 = AtomicU64::new(0);

fn shortened(name: &str) -> &str {
    let mut end = name.len().min(NAME_ROOM);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

// Every extraction gets a partial folder of its own, claimed with create_dir
// so it can never be one another job is still writing: with a shared name,
// a second "Extract here" of the same archive cleared or moved the first
// one's half-written files.
pub fn make_partial(folder: &Path, name: &str) -> io::Result<PathBuf> {
    for _ in 0..TRIES {
        let number = NEXT_PARTIAL.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!(
            ".{}.{}-{number}.raf-partial",
            shortened(name),
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("no free name for a partial folder"))
}

fn free_name(folder: &Path, wanted: &str, is_directory: bool) -> String {
    let taken = |name: &str| fs::symlink_metadata(folder.join(name)).is_ok();
    if taken(wanted) {
        plan::free_name(wanted, is_directory, taken)
    } else {
        wanted.to_string()
    }
}

// Moves kept into folder as wanted, or the first free name after it, and
// never replaces anything. A check followed by a rename could replace what
// appeared in between, so the name is claimed first by a call that fails
// when it exists: create_dir for a folder, which the rename then fills, and
// hard_link for a file. Free names are looked up without following links,
// so a dangling link counts as taken.
pub fn place(kept: &Path, folder: &Path, wanted: &str) -> io::Result<PathBuf> {
    let is_directory = fs::symlink_metadata(kept)?.is_dir();
    for _ in 0..TRIES {
        let target = folder.join(free_name(folder, wanted, is_directory));
        let claimed = if is_directory {
            fs::create_dir(&target)
        } else {
            fs::hard_link(kept, &target)
        };
        match claimed {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            // Some file systems have no hard links; an empty file of our own
            // holds the name instead, and the rename replaces only that.
            Err(_) if !is_directory => match fs::File::create_new(&target) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
                Ok(_) => {}
            },
            Err(error) => return Err(error),
            Ok(()) if !is_directory => {
                fs::remove_file(kept)?;
                return Ok(target);
            }
            Ok(()) => {}
        }
        return match fs::rename(kept, &target) {
            Ok(()) => Ok(target),
            Err(error) => {
                let _ = if is_directory {
                    fs::remove_dir(&target)
                } else {
                    fs::remove_file(&target)
                };
                Err(error)
            }
        };
    }
    Err(io::Error::other("no free name"))
}

enum Part {
    Up,
    Name(OsString),
}

// The parts of a link target, last part first; None for an absolute target.
fn parts(target: &Path) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    for component in target.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => return None,
            Component::CurDir => {}
            Component::ParentDir => parts.push(Part::Up),
            Component::Normal(name) => parts.push(Part::Name(name.to_os_string())),
        }
    }
    parts.reverse();
    Some(parts)
}

// Follows a link the way the kernel would, one name at a time and through
// any links inside, and says whether it stays inside root.
fn stays_inside(root: &Path, link: &Path) -> bool {
    let Ok(relative) = link.strip_prefix(root) else {
        return false;
    };
    let mut place: Vec<OsString> = relative
        .parent()
        .map(|parent| parent.iter().map(OsString::from).collect())
        .unwrap_or_default();
    let Some(mut pending) = fs::read_link(link).ok().as_deref().and_then(parts) else {
        return false;
    };
    let mut hops = 0;
    while let Some(part) = pending.pop() {
        match part {
            Part::Up => {
                if place.pop().is_none() {
                    return false;
                }
            }
            Part::Name(name) => {
                let candidate = root.join(place.iter().collect::<PathBuf>()).join(&name);
                let is_link = fs::symlink_metadata(&candidate)
                    .is_ok_and(|meta| meta.file_type().is_symlink());
                if !is_link {
                    place.push(name);
                    continue;
                }
                hops += 1;
                if hops > MAX_HOPS {
                    return false;
                }
                let Some(more) = fs::read_link(&candidate).ok().as_deref().and_then(parts) else {
                    return false;
                };
                pending.extend(more);
            }
        }
    }
    true
}

fn shown(root: &Path, path: &Path) -> String {
    let inside = path.strip_prefix(root).unwrap_or(path);
    let name = root.file_name().map(Path::new).unwrap_or(Path::new(""));
    name.join(inside).display().to_string()
}

// Checks everything under kept before it leaves the partial folder: every
// link must stay inside kept, no file may share its data with a file
// outside, and there are no device files. It also drops setuid and setgid
// bits and makes folders usable by their owner.
pub fn inspect(kept: &Path) -> Result<(), String> {
    let mut shared: HashMap<(u64, u64), (u64, u64, PathBuf)> = HashMap::new();
    let mut pending = vec![kept.to_path_buf()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        let kind = meta.file_type();
        let mode = meta.permissions().mode();
        if kind.is_symlink() {
            if path == kept || !stays_inside(kept, &path) {
                return Err(format!("{} points outside the archive", shown(kept, &path)));
            }
        } else if kind.is_dir() {
            if mode & 0o700 != 0o700 {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o700))
                    .map_err(|error| error.to_string())?;
            }
            for entry in fs::read_dir(&path).map_err(|error| error.to_string())? {
                let entry = entry.map_err(|error| error.to_string())?;
                pending.push(entry.path());
            }
        } else if kind.is_file() {
            if mode & 0o6000 != 0 {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode & !0o6000))
                    .map_err(|error| error.to_string())?;
            }
            if meta.nlink() > 1 {
                let seen = shared.entry((meta.dev(), meta.ino())).or_insert((
                    meta.nlink(),
                    0,
                    path.clone(),
                ));
                seen.1 += 1;
            }
        } else if kind.is_block_device()
            || kind.is_char_device()
            || kind.is_fifo()
            || kind.is_socket()
        {
            return Err(format!(
                "{} is a device, pipe or socket",
                shown(kept, &path)
            ));
        }
    }
    if let Some((_, _, path)) = shared.values().find(|(links, seen, _)| seen < links) {
        return Err(format!(
            "{} shares its data with a file outside the archive",
            shown(kept, path)
        ));
    }
    Ok(())
}

fn open_up(folder: &Path) {
    if let Ok(meta) = fs::symlink_metadata(folder) {
        let mode = meta.permissions().mode();
        if meta.is_dir() && mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(folder, fs::Permissions::from_mode(mode | 0o700));
        }
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open_up(&entry.path());
        }
    }
}

// rm from coreutils walks a tree without keeping a descriptor open for every
// level, so it still works where remove_dir_all runs out of descriptors on
// an archive nested thousands of folders deep.
fn remove_with_rm(path: &Path) -> bool {
    std::process::Command::new("rm")
        .arg("-rf")
        .arg("--")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

// Removes a partial folder and everything in it, without following links,
// even when the archive made some folders unreadable.
pub fn clear(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        open_up(path);
        if fs::remove_dir_all(path).is_err() && !remove_with_rm(path) {
            crate::diagnostics::log::warn(
                "operations",
                "cannot remove a partial folder",
                &[("path", &path.display())],
            );
        }
    } else {
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn links_inside_pass_and_links_outside_fail() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        fs::create_dir_all(top.join("x/y")).unwrap();
        fs::write(top.join("x/y/file"), "a").unwrap();
        symlink("x/y/file", top.join("near")).unwrap();
        symlink("../y", top.join("x/y/self")).unwrap();
        symlink("missing", top.join("dangling")).unwrap();
        assert!(inspect(&top).is_ok());

        symlink("../../outside", top.join("x/far")).unwrap();
        let problem = inspect(&top).unwrap_err();
        assert!(problem.contains("top/x/far"), "{problem}");
        fs::remove_file(top.join("x/far")).unwrap();

        symlink("/etc/passwd", top.join("absolute")).unwrap();
        assert!(inspect(&top).is_err());
        fs::remove_file(top.join("absolute")).unwrap();
        assert!(inspect(&top).is_ok());
    }

    #[test]
    fn links_through_other_links_are_followed() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        fs::create_dir_all(top.join("x")).unwrap();
        symlink("x", top.join("b")).unwrap();
        symlink("..", top.join("x/up")).unwrap();
        assert!(inspect(&top).is_ok());
        // Read as text this stays inside, but b/up is top itself, so the
        // last .. leaves it.
        symlink("b/up/..", top.join("sneaky")).unwrap();
        assert!(inspect(&top).is_err());
        fs::remove_file(top.join("sneaky")).unwrap();
        symlink("loop", top.join("loop")).unwrap();
        assert!(inspect(&top).is_err());
    }

    #[test]
    fn a_lone_link_and_outside_hard_links_are_refused() {
        let root = tempfile::tempdir().unwrap();
        symlink(".", root.path().join("alone")).unwrap();
        assert!(inspect(&root.path().join("alone")).is_err());
        let top = root.path().join("top");
        fs::create_dir(&top).unwrap();
        fs::write(top.join("a"), "a").unwrap();
        fs::hard_link(top.join("a"), top.join("b")).unwrap();
        assert!(inspect(&top).is_ok());
        fs::hard_link(top.join("a"), root.path().join("outside")).unwrap();
        assert!(inspect(&top).unwrap_err().contains("outside the archive"));
    }

    #[test]
    fn pipes_and_sockets_are_refused() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        fs::create_dir(&top).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(top.join("socket")).unwrap();
        assert!(inspect(&top).unwrap_err().contains("pipe or socket"));
    }

    #[test]
    fn every_partial_folder_is_new() {
        let root = tempfile::tempdir().unwrap();
        let first = make_partial(root.path(), "a.zip").unwrap();
        let second = make_partial(root.path(), "a.zip").unwrap();
        assert_ne!(first, second);
        for path in [&first, &second] {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(plan::is_partial(&name), "{name}");
            assert!(name.starts_with(".a.zip."), "{name}");
        }
        let long = "é".repeat(200);
        assert!(make_partial(root.path(), &long).is_ok());
    }

    #[test]
    fn placing_never_replaces_and_skips_dangling_links() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("out");
        fs::create_dir(&folder).unwrap();
        symlink("nowhere", folder.join("photos")).unwrap();
        fs::create_dir(folder.join("photos (1)")).unwrap();
        let kept = root.path().join("kept");
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("a.jpg"), "a").unwrap();
        let placed = place(&kept, &folder, "photos").unwrap();
        assert_eq!(placed, folder.join("photos (2)"));
        assert_eq!(fs::read_to_string(placed.join("a.jpg")).unwrap(), "a");
        assert!(!kept.exists());
        fs::write(folder.join("notes.txt"), "mine").unwrap();
        let file = root.path().join("notes.txt");
        fs::write(&file, "theirs").unwrap();
        let placed = place(&file, &folder, "notes.txt").unwrap();
        assert_eq!(placed, folder.join("notes (1).txt"));
        assert_eq!(
            fs::read_to_string(folder.join("notes.txt")).unwrap(),
            "mine"
        );
        assert!(!file.exists());
    }

    #[test]
    fn deep_trees_are_cleared() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        let mut deep = top.clone();
        for _ in 0..1500 {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        clear(&top);
        assert!(!top.exists());
        fs::create_dir_all(top.join("a/b")).unwrap();
        assert!(remove_with_rm(&top));
        assert!(!top.exists());
    }

    #[test]
    fn setuid_bits_go_and_locked_folders_open() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        fs::create_dir_all(top.join("shut")).unwrap();
        fs::write(top.join("run"), "#!/bin/sh").unwrap();
        // The Nix build sandbox refuses to set setuid bits at all, so there the test can only
        // check the locked folder.
        let setuid =
            fs::set_permissions(top.join("run"), fs::Permissions::from_mode(0o4755)).is_ok();
        fs::set_permissions(top.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        assert!(inspect(&top).is_ok());
        if setuid {
            let mode = fs::metadata(top.join("run")).unwrap().permissions().mode();
            assert_eq!(mode & 0o7777, 0o755);
        }
        fs::set_permissions(top.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        clear(&top);
        assert!(!top.exists());
    }
}
