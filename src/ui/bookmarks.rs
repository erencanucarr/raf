use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::prelude::*;
use toml_edit::DocumentMut;

use crate::config::settings::{Value, is_location};
use crate::config::{PLACE_ENTRIES, config_file, store};
use crate::diagnostics::log;
use crate::places::{
    bookmarks_file, folder_file, folder_text, is_bookmarked, with_bookmarks, without_bookmark,
};
use crate::service::runtime::Runtime;
use crate::ui::reorder;

/// Whether every one of `folders` is in the GTK bookmarks file.
pub fn all_bookmarked(folders: &[gio::File]) -> bool {
    let text = std::fs::read_to_string(bookmarks_file()).unwrap_or_default();
    folders.iter().all(|folder| is_bookmarked(&text, folder))
}

/// Adds the folders that are not bookmarks yet to the bookmarks file at `path`, beside
/// `anchor` when that is a bookmark, and gives how many it added.
pub fn add_to(
    path: &Path,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> Result<usize, gtk::glib::Error> {
    // The last read is the one written, so its count is the one that holds after a retry.
    let added = std::cell::Cell::new(0);
    rewrite(&gio::File::for_path(path), |text| {
        let (changed, count) = with_bookmarks(text, folders, anchor);
        added.set(count);
        changed
    })?;
    Ok(added.get())
}

/// Bookmarks `folders`, from the folder menu or a drop in the sidebar. `anchor` is the place
/// a drop landed beside, named as in `sidebar.order`, and whether after it; the folders then
/// take their place there, as a bookmark already in the file moves there too.
pub fn add_bookmarks(
    runtime: &Runtime,
    folders: &[gio::File],
    anchor: Option<(&str, bool)>,
) -> Result<usize, String> {
    let path = bookmarks_file();
    let beside = anchor
        .filter(|(name, _)| !PLACE_ENTRIES.contains(name))
        .map(|(name, after)| (folder_file(name, &runtime.home), after));
    let added = add_to(
        &path,
        folders,
        beside.as_ref().map(|(file, after)| (file, *after)),
    )
    .map_err(|error| format!("cannot change {}: {error}", path.display()))?;
    let Some((to, after)) = anchor else {
        return Ok(added);
    };
    let order = runtime.places.order();
    let bookmarks = runtime.places.bookmarks();
    let mut changed = order.clone();
    let (mut to, mut after) = (to.to_string(), after);
    for folder in folders {
        let name = folder_text(folder, &runtime.home);
        if name == to || !bookmarks.contains(&name) {
            continue;
        }
        changed = reordered(&changed, &bookmarks, &name, &to, after);
        // The next one goes after this one, so the folders keep the order they were dragged in.
        (to, after) = (name, true);
    }
    if changed != order {
        store::set(
            &config_file(),
            "sidebar.order",
            &Value::List(changed).shown(),
        )?;
    }
    Ok(added)
}

/// Takes `folders` out of the bookmarks file, and out of `sidebar.order` where they had a
/// place of their own, which would otherwise linger for folders that are gone.
pub fn remove_bookmarks(runtime: &Runtime, folders: &[gio::File]) -> Result<(), String> {
    let path = bookmarks_file();
    rewrite(&gio::File::for_path(&path), |text| {
        folders.iter().fold(text.to_string(), |text, folder| {
            without_bookmark(&text, folder)
        })
    })
    .map_err(|error| format!("cannot change {}: {error}", path.display()))?;
    let bookmarks = runtime.places.bookmarks();
    let before = runtime.places.order();
    let mut order = before.clone();
    for folder in folders {
        let removed = folder_text(folder, &runtime.home);
        if let Some(changed) = without_removed(&order, &bookmarks, &removed) {
            order = changed;
        }
    }
    if order == before {
        return Ok(());
    }
    store::set(&config_file(), "sidebar.order", &Value::List(order).shown()).map(|_| ())
}

/// What the retired `sidebar.pinned` held, read straight from the file: the setting is no
/// longer known, so the config reader skips it.
struct OldPins {
    folders: Vec<String>,
    /// Items that are not folders. The old setting refused them too, so they never showed.
    skipped: usize,
}

/// `None` when neither retired key is in `text`.
fn old_pins(text: &str) -> Option<OldPins> {
    // A file with a syntax error cannot be edited anyway; `raf config check` reports it, and
    // the move runs on the next start once it is fixed.
    let document: DocumentMut = text.parse().ok()?;
    let sidebar = document.get("sidebar")?;
    let pinned = sidebar.get("pinned");
    if pinned.is_none() && sidebar.get("drag_to_pin").is_none() {
        return None;
    }
    let items: Vec<&toml_edit::Value> = match pinned.and_then(|item| item.as_array()) {
        Some(array) => array.iter().collect(),
        None => pinned
            .and_then(|item| item.as_value())
            .into_iter()
            .collect(),
    };
    let folders: Vec<String> = items
        .iter()
        .filter_map(|item| item.as_str())
        .filter(|text| is_location(text))
        .map(str::to_string)
        .collect();
    Some(OldPins {
        skipped: items.len() - folders.len(),
        folders,
    })
}

/// What `move_pins` did.
#[derive(Debug, PartialEq, Eq)]
pub struct Moved {
    /// Folders added to the bookmarks; ones already there are not counted.
    pub added: usize,
    pub skipped: usize,
}

/// Where Raf notes that the pins were moved: its state folder, beside the history.
pub fn marker_file() -> PathBuf {
    log::file_path().with_file_name("pins-migrated")
}

/// Moves the folders of the retired `sidebar.pinned` in `config` to the bookmarks file at
/// `bookmarks`, in order and skipping ones already there, then writes `marker` so it runs
/// once. `None` when the marker is there or there is nothing to move.
///
/// config.toml is only read: it may be written by Home Manager, which Raf cannot change, or be
/// a symbolic link into a dotfiles repository that a rewrite would turn into a plain file. The
/// old keys stay with a warning until the user deletes them. Without the marker, a bookmark
/// removed since would come back on every start.
pub fn move_pins(
    config: &Path,
    bookmarks: &Path,
    marker: &Path,
    home: &gio::File,
) -> Result<Option<Moved>, String> {
    if marker.exists() {
        return Ok(None);
    }
    let Some(pins) = old_pins(&store::read(config)?) else {
        return Ok(None);
    };
    let folders: Vec<gio::File> = pins
        .folders
        .iter()
        .map(|text| folder_file(text, home))
        .collect();
    let added = if folders.is_empty() {
        0
    } else {
        add_to(bookmarks, &folders, None)
            .map_err(|error| format!("cannot change {}: {error}", bookmarks.display()))?
    };
    // No marker when the bookmarks could not be written, so the next start tries again.
    let note = format!(
        "The folders of sidebar.pinned were moved to {}.\n",
        bookmarks.display()
    );
    store::write(marker, &note)
        .map_err(|error| format!("the folders are bookmarks now, but {error}"))?;
    Ok(Some(Moved {
        added,
        skipped: pins.skipped,
    }))
}

/// Runs `move_pins` on the user's files once the service starts, and logs what it did.
pub fn migrate_pins(home: &gio::File) {
    let bookmarks = bookmarks_file();
    match move_pins(&config_file(), &bookmarks, &marker_file(), home) {
        Ok(None) => {}
        Ok(Some(moved)) => log::info(
            "sidebar",
            "moved pinned folders to the bookmarks",
            &[
                ("migrated", &moved.added),
                ("skipped", &moved.skipped),
                ("file", &bookmarks.display()),
            ],
        ),
        Err(reason) => log::error(
            "sidebar",
            "cannot finish moving pinned folders to the bookmarks",
            &[("reason", &reason)],
        ),
    }
}

/// Gives the longest run of bookmarks that is in the order of the bookmarks file back to
/// "bookmarks", so the setting names only the folders that were moved, and a new bookmark
/// shows up beside the others.
fn gathered(mut order: Vec<String>, bookmarks: &[String]) -> Vec<String> {
    let listed: Vec<Option<usize>> = order
        .iter()
        .map(|name| bookmarks.iter().position(|bookmark| bookmark == name))
        .collect();
    let mut longest = 0..0;
    let mut start = 0;
    for (index, at) in listed.iter().enumerate() {
        if at.is_none() {
            start = index + 1;
            continue;
        }
        if index > start && listed[index - 1] > *at {
            start = index;
        }
        if index + 1 - start > longest.len() {
            longest = start..index + 1;
        }
    }
    if !longest.is_empty() {
        order.splice(longest, ["bookmarks".to_string()]);
    }
    order
}

/// The places with `from` next to `to`. Both are names from `sidebar.order` or bookmarks.
pub fn reordered(
    order: &[String],
    bookmarks: &[String],
    from: &str,
    to: &str,
    after: bool,
) -> Vec<String> {
    let mut each: Vec<String> = Vec::new();
    for name in order {
        if name == "bookmarks" && !bookmarks.is_empty() {
            for bookmark in bookmarks {
                if !order.contains(bookmark) && !each.contains(bookmark) {
                    each.push(bookmark.clone());
                }
            }
        } else if !is_location(name) || bookmarks.contains(name) {
            each.push(name.clone());
        }
    }
    gathered(reorder::moved(&each, from, to, after), bookmarks)
}

pub fn move_place(runtime: &Runtime, from: &str, to: &str, after: bool) -> Result<(), String> {
    let order = runtime.places.order();
    let changed = reordered(&order, &runtime.places.bookmarks(), from, to, after);
    if changed == order {
        return Ok(());
    }
    store::set(
        &config_file(),
        "sidebar.order",
        &Value::List(changed).shown(),
    )
    .map(|_| ())
}

/// Turns off the setting that shows a place or a section.
pub fn hide(entry: &str) -> Result<(), String> {
    store::set(&config_file(), &format!("sidebar.{entry}"), "false").map(|_| ())
}

/// `sidebar.order` without a bookmark that was just removed, or `None` when the order did not
/// name it. `reordered` already leaves out folders that are not bookmarks.
pub fn without_removed(
    order: &[String],
    bookmarks: &[String],
    removed: &str,
) -> Option<Vec<String>> {
    if !order.iter().any(|name| name == removed) {
        return None;
    }
    Some(reordered(order, bookmarks, removed, removed, false))
}

/// Rewrites `file` with what `change` makes of its text. The etag of the read makes GIO refuse
/// the write when another app changed the file in between; then the file is read again once,
/// and a second clash is an error rather than losing the other app's change.
fn rewrite(file: &gio::File, change: impl Fn(&str) -> String) -> Result<(), gtk::glib::Error> {
    let mut retried = false;
    loop {
        let (bytes, etag): (Vec<u8>, Option<String>) = match file
            .load_contents(gio::Cancellable::NONE)
        {
            Ok((bytes, etag)) => (bytes.to_vec(), etag.map(String::from)),
            // No bookmarks yet: the first one creates the file, and its folder with it.
            Err(error) if error.matches(gio::IOErrorEnum::NotFound) => {
                if let Some(parent) = file.parent()
                    && let Err(error) = parent.make_directory_with_parents(gio::Cancellable::NONE)
                    && !error.matches(gio::IOErrorEnum::Exists)
                {
                    return Err(error);
                }
                (Vec::new(), None)
            }
            Err(error) => return Err(error),
        };
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            gtk::glib::Error::new(gio::IOErrorEnum::InvalidData, &error.to_string())
        })?;
        let changed = change(text);
        if changed == text {
            return Ok(());
        }
        // GIO writes through a symbolic link, which the file may be when it is kept with other
        // settings, and replaces the file in one step when it is not.
        let written = file.replace_contents(
            changed.as_bytes(),
            etag.as_deref(),
            false,
            gio::FileCreateFlags::NONE,
            gio::Cancellable::NONE,
        );
        match written {
            Err(error) if !retried && error.matches(gio::IOErrorEnum::WrongEtag) => retried = true,
            other => return other.map(|_| ()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_bookmarks_move_among_each_other() {
        let list =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        let order = list(&["home", "music", "bookmarks", "trash"]);
        let marks = list(&["~/a", "~/b", "~/c", "~/d"]);
        let go = |order: &[String], from, to, after| reordered(order, &marks, from, to, after);

        assert_eq!(
            go(&order, "trash", "home", true),
            ["home", "trash", "music", "bookmarks"]
        );
        let raised = go(&order, "~/c", "home", true);
        assert_eq!(raised, ["home", "~/c", "music", "bookmarks", "trash"]);
        assert_eq!(go(&raised, "~/c", "~/d", false), order);
        assert_eq!(
            go(&order, "trash", "~/b", false),
            ["home", "music", "~/a", "trash", "bookmarks"]
        );
        assert_eq!(
            go(&order, "~/d", "~/a", false),
            ["home", "music", "~/d", "bookmarks", "trash"]
        );
        assert_eq!(
            go(&order, "home", "~/d", true),
            ["music", "bookmarks", "home", "trash"]
        );
        assert_eq!(go(&order, "~/a", "~/a", true), order);
        assert_eq!(
            reordered(&raised, &[], "trash", "home", false),
            ["trash", "home", "music", "bookmarks"]
        );
    }

    #[test]
    fn a_removed_bookmark_leaves_the_order() {
        let list =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        let order = list(&["home", "~/c", "music", "bookmarks", "trash"]);
        assert_eq!(
            without_removed(&order, &list(&["~/a", "~/b"]), "~/c"),
            Some(list(&["home", "music", "bookmarks", "trash"]))
        );
        assert_eq!(without_removed(&order, &list(&["~/c"]), "~/a"), None);
        assert_eq!(
            without_removed(&list(&["~/c", "home"]), &[], "~/c"),
            Some(list(&["home"]))
        );
    }

    fn scratch(name: &str, text: &str) -> (std::path::PathBuf, gio::File) {
        let dir = std::env::temp_dir().join(format!("raf-pins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bookmarks");
        std::fs::write(&path, text).unwrap();
        (dir, gio::File::for_path(&path))
    }

    /// What another app does: writes the file and moves its time, so the etag differs even
    /// when both writes land within the same microsecond.
    fn changed_by_another_app(file: &gio::File, text: &str, seconds: u64) {
        let path = file.path().unwrap();
        std::fs::write(&path, text).unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + seconds);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[test]
    fn a_change_by_another_app_in_between_is_kept() {
        let (dir, file) = scratch("kept", "file:///a A\nfile:///b\n");
        let reads = std::cell::Cell::new(0);
        rewrite(&file, |text| {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                changed_by_another_app(&file, "file:///a A\nfile:///b\nfile:///c C\n", 1);
            }
            without_bookmark(text, &gio::File::for_uri("file:///b"))
        })
        .unwrap();
        assert_eq!(reads.get(), 2);
        let (bytes, _) = file.load_contents(gio::Cancellable::NONE).unwrap();
        assert_eq!(&bytes[..], b"file:///a A\nfile:///c C\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_clash_is_an_error_and_writes_nothing() {
        let (dir, file) = scratch("clash", "file:///a\nfile:///b\n");
        let reads = std::cell::Cell::new(0);
        let error = rewrite(&file, |text| {
            reads.set(reads.get() + 1);
            changed_by_another_app(&file, "file:///a\nfile:///b\nfile:///d\n", reads.get());
            without_bookmark(text, &gio::File::for_uri("file:///b"))
        })
        .unwrap_err();
        assert!(error.matches(gio::IOErrorEnum::WrongEtag));
        assert_eq!(reads.get(), 2);
        let (bytes, _) = file.load_contents(gio::Cancellable::NONE).unwrap();
        assert_eq!(&bytes[..], b"file:///a\nfile:///b\nfile:///d\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn adding_keeps_other_lines_and_labels_and_skips_duplicates() {
        let original = "# kept by GTK\nfile:///srv/a%20b Media\nsftp://h/x Server data\n";
        let (dir, file) = scratch("add", original);
        let path = file.path().unwrap();
        let folders = [
            gio::File::for_path("/srv/a b"),
            gio::File::for_path("/srv/c d"),
            gio::File::for_uri("sftp://h/x"),
            gio::File::for_path("/srv/c d"),
        ];
        assert_eq!(add_to(&path, &folders, None).unwrap(), 1);
        let expected = format!("{original}file:///srv/c%20d\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        assert_eq!(add_to(&path, &folders, None).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);

        // The first bookmark makes the file, and the gtk-3.0 folder it lives in.
        let fresh = dir.join("gtk-3.0").join("bookmarks");
        add_to(&fresh, &folders[1..2], None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&fresh).unwrap(),
            "file:///srv/c%20d\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_addition_keeps_a_change_by_another_app_in_between() {
        let (dir, file) = scratch("add-kept", "file:///a A\n");
        let reads = std::cell::Cell::new(0);
        rewrite(&file, |text| {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                changed_by_another_app(&file, "file:///a A\nfile:///b B\n", 1);
            }
            with_bookmarks(text, &[gio::File::for_path("/c")], None).0
        })
        .unwrap();
        assert_eq!(reads.get(), 2);
        let (bytes, _) = file.load_contents(gio::Cancellable::NONE).unwrap();
        assert_eq!(&bytes[..], b"file:///a A\nfile:///b B\nfile:///c\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    const OLD_CONFIG: &str = "# my settings\n[view]\ndefault = \"grid\"\n\n[sidebar]\nwidth = 200\npinned = [\"~/p\", \"/srv/a b\", \"~/dup\", \"~/p\", 1]\ndrag_to_pin = false\n";

    #[test]
    fn pins_move_to_the_bookmarks_once_and_the_config_is_left_alone() {
        let (dir, file) = scratch("move", "");
        let bookmarks = file.path().unwrap();
        let home = gio::File::for_path(dir.join("home"));
        let dup = home.child("dup").uri();
        std::fs::write(&bookmarks, format!("{dup} Dup\n")).unwrap();
        // A config kept in a dotfiles folder and linked into place must stay a link.
        let kept = dir.join("dotfiles.toml");
        std::fs::write(&kept, OLD_CONFIG).unwrap();
        let config = dir.join("config.toml");
        std::os::unix::fs::symlink(&kept, &config).unwrap();
        let marker = dir.join("state").join("pins-migrated");

        assert_eq!(
            move_pins(&config, &bookmarks, &marker, &home),
            Ok(Some(Moved {
                added: 2,
                skipped: 1
            }))
        );
        let moved = format!("{dup} Dup\n{}\nfile:///srv/a%20b\n", home.child("p").uri());
        assert_eq!(std::fs::read_to_string(&bookmarks).unwrap(), moved);
        assert!(marker.exists());
        assert!(config.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), OLD_CONFIG);

        // A bookmark removed since stays removed.
        std::fs::write(&bookmarks, format!("{dup} Dup\n")).unwrap();
        assert_eq!(move_pins(&config, &bookmarks, &marker, &home), Ok(None));
        assert_eq!(
            std::fs::read_to_string(&bookmarks).unwrap(),
            format!("{dup} Dup\n")
        );
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), OLD_CONFIG);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_move_leaves_no_marker_and_tries_again() {
        let (dir, _) = scratch("move-fails", "");
        // A folder where the bookmarks file should be cannot be read or replaced.
        let blocked = dir.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, OLD_CONFIG).unwrap();
        let marker = dir.join("pins-migrated");
        let home = gio::File::for_path(dir.join("home"));
        assert!(move_pins(&config, &blocked, &marker, &home).is_err());
        assert!(!marker.exists());
        assert_eq!(std::fs::read_to_string(&config).unwrap(), OLD_CONFIG);

        let bookmarks = dir.join("bookmarks");
        let moved = move_pins(&config, &bookmarks, &marker, &home).unwrap();
        assert_eq!(moved.map(|moved| moved.added), Some(3));
        assert!(marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_config_without_pins_moves_nothing_and_leaves_no_marker() {
        let (dir, file) = scratch("move-none", "");
        let bookmarks = file.path().unwrap();
        let config = dir.join("config.toml");
        let marker = dir.join("pins-migrated");
        let home = gio::File::for_path("/home/u");
        std::fs::write(&config, "[sidebar]\nwidth = 200\n").unwrap();
        assert_eq!(move_pins(&config, &bookmarks, &marker, &home), Ok(None));
        let absent = dir.join("absent.toml");
        assert_eq!(move_pins(&absent, &bookmarks, &marker, &home), Ok(None));
        assert!(!marker.exists());

        std::fs::write(
            &config,
            "sidebar = { drag_to_pin = true, pinned = [\"/a\"] }\n",
        )
        .unwrap();
        let moved = move_pins(&config, &bookmarks, &marker, &home).unwrap();
        assert_eq!(moved.map(|moved| moved.added), Some(1));
        assert_eq!(std::fs::read_to_string(&bookmarks).unwrap(), "file:///a\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
