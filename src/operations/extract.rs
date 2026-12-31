// Safety checks for what an archive tool left in a partial folder, before
// anything moves out of it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const MAX_HOPS: usize = 40;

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
        } else {
            use std::os::unix::fs::FileTypeExt;
            if kind.is_block_device() || kind.is_char_device() {
                return Err(format!("{} is a device file", shown(kept, &path)));
            }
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

// Removes a partial folder and everything in it, without following links,
// even when the archive made some folders unreadable.
pub fn clear(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() {
        open_up(path);
        let _ = fs::remove_dir_all(path);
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
    fn setuid_bits_go_and_locked_folders_open() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        fs::create_dir_all(top.join("shut")).unwrap();
        fs::write(top.join("run"), "#!/bin/sh").unwrap();
        fs::set_permissions(top.join("run"), fs::Permissions::from_mode(0o4755)).unwrap();
        fs::set_permissions(top.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        assert!(inspect(&top).is_ok());
        let mode = fs::metadata(top.join("run")).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755);
        fs::set_permissions(top.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        clear(&top);
        assert!(!top.exists());
    }
}
