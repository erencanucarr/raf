use gtk::gio;
use gtk::prelude::*;

use crate::config::settings::{Value, is_location};
use crate::config::{config_file, store};
use crate::places::{bookmarks_file, pinned_file, pinned_text, without_bookmark};
use crate::service::runtime::Runtime;
use crate::ui::reorder;

pub fn is_pinned(runtime: &Runtime, folder: &gio::File) -> bool {
    runtime
        .config()
        .sidebar
        .pinned
        .iter()
        .any(|text| pinned_file(text, &runtime.home).equal(folder))
}

pub fn with_pinned(current: &[String], home: &gio::File, folders: &[gio::File]) -> Vec<String> {
    let mut pinned = current.to_vec();
    for folder in folders {
        let present = pinned
            .iter()
            .any(|text| pinned_file(text, home).equal(folder));
        if !present {
            pinned.push(pinned_text(folder, home));
        }
    }
    pinned
}

pub fn without_pinned(current: &[String], home: &gio::File, folders: &[gio::File]) -> Vec<String> {
    current
        .iter()
        .filter(|text| {
            let file = pinned_file(text, home);
            !folders.iter().any(|folder| folder.equal(&file))
        })
        .cloned()
        .collect()
}

pub fn placed(
    current: &[String],
    home: &gio::File,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> Vec<String> {
    let at = anchor
        .and_then(|(file, after)| {
            current
                .iter()
                .position(|text| pinned_file(text, home).equal(file))
                .map(|index| index + usize::from(after))
        })
        .unwrap_or(current.len());
    let mut kept = Vec::new();
    let mut index = at;
    for (position, text) in current.iter().enumerate() {
        let file = pinned_file(text, home);
        if folders.iter().any(|folder| folder.equal(&file)) {
            if position < at {
                index -= 1;
            }
        } else {
            kept.push(text.clone());
        }
    }
    let mut added: Vec<String> = Vec::new();
    for folder in folders {
        let text = pinned_text(folder, home);
        if !added.contains(&text) {
            added.push(text);
        }
    }
    kept.splice(index..index, added);
    kept
}

pub fn place(
    runtime: &Runtime,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> Result<(), String> {
    let config = runtime.config();
    let changed = placed(&config.sidebar.pinned, &runtime.home, folders, anchor);
    if changed == config.sidebar.pinned {
        return Ok(());
    }
    write(changed)
}

pub fn write(pinned: Vec<String>) -> Result<(), String> {
    store::set(
        &config_file(),
        "sidebar.pinned",
        &Value::List(pinned).shown(),
    )
    .map(|_| ())
}

pub fn pin(runtime: &Runtime, folders: &[gio::File]) -> Result<(), String> {
    let config = runtime.config();
    write(with_pinned(&config.sidebar.pinned, &runtime.home, folders))
}

pub fn unpin(runtime: &Runtime, folders: &[gio::File]) -> Result<(), String> {
    let config = runtime.config();
    write(without_pinned(
        &config.sidebar.pinned,
        &runtime.home,
        folders,
    ))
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

pub fn remove_bookmark(folder: &gio::File) -> Result<(), String> {
    let path = bookmarks_file();
    let problem =
        |error: &dyn std::fmt::Display| format!("cannot change {}: {error}", path.display());
    let text = std::fs::read_to_string(&path).map_err(|error| problem(&error))?;
    // GIO writes through a symbolic link, which the file may be when it is kept with other
    // settings, and replaces the file in one step when it is not.
    gio::File::for_path(&path)
        .replace_contents(
            without_bookmark(&text, folder).as_bytes(),
            None,
            false,
            gio::FileCreateFlags::NONE,
            gio::Cancellable::NONE,
        )
        .map(|_| ())
        .map_err(|error| problem(&error))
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
    fn pinning_adds_once_and_unpinning_removes() {
        let home = gio::File::for_path("/home/u");
        let projects = gio::File::for_path("/home/u/Projects");
        let srv = gio::File::for_path("/srv");
        let current = vec!["~/Projects".to_string()];
        assert_eq!(
            with_pinned(&current, &home, &[projects.clone(), srv.clone()]),
            ["~/Projects", "/srv"]
        );
        assert_eq!(
            without_pinned(&current, &home, &[projects]),
            Vec::<String>::new()
        );
        assert_eq!(without_pinned(&current, &home, &[srv]), ["~/Projects"]);
    }

    #[test]
    fn dropped_folders_land_at_the_line_once() {
        let home = gio::File::for_path("/home/u");
        let at = |path: &str| gio::File::for_path(path);
        let current: Vec<String> = ["~/a", "~/b", "~/c"].map(String::from).to_vec();
        let new = at("/srv");
        assert_eq!(
            placed(&current, &home, std::slice::from_ref(&new), None),
            ["~/a", "~/b", "~/c", "/srv"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                std::slice::from_ref(&new),
                Some((&at("/home/u/b"), false))
            ),
            ["~/a", "/srv", "~/b", "~/c"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/home/u/c"), true))
            ),
            ["~/b", "~/c", "~/a"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/c")],
                Some((&at("/home/u/a"), false))
            ),
            ["~/c", "~/a", "~/b"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/b")],
                Some((&at("/home/u/b"), true))
            ),
            current
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/home/u/b"), false))
            ),
            current
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/c"), new.clone(), new],
                Some((&at("/home/u/b"), true))
            ),
            ["~/a", "~/b", "~/c", "/srv"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/gone"), true))
            ),
            ["~/b", "~/c", "~/a"]
        );
    }
}
