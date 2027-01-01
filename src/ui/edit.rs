use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::archive::{Start, buttons, dialog, label};
use crate::locale::{fill, tr, tr_n};
use crate::operations::{Request, valid_name};

pub fn stem_length(name: &str, is_directory: bool) -> usize {
    let characters = name.chars().count();
    if is_directory {
        return characters;
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => {
            let stem = &name[..dot];
            let stem = stem.strip_suffix(".tar").unwrap_or(stem);
            stem.chars().count()
        }
        _ => characters,
    }
}

pub fn ask_rename(parent: Option<&gtk::Window>, file: gio::File, is_directory: bool, start: Start) {
    let current = file
        .basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (window, content) = dialog(parent, tr("Rename"));
    let entry = gtk::Entry::new();
    entry.set_text(&current);
    entry.set_activates_default(true);
    entry.set_width_chars(40);
    content.append(&entry);
    let problem = label("", "raf-pref-error");
    problem.set_visible(false);
    content.append(&problem);
    let go = buttons(&content, &window, tr("Rename"));

    let checking = go.downgrade();
    let shown = problem.downgrade();
    entry.connect_changed(move |entry| {
        let (Some(go), Some(problem)) = (checking.upgrade(), shown.upgrade()) else {
            return;
        };
        let usable = valid_name(&entry.text()).is_ok();
        go.set_sensitive(usable);
        problem.set_text(if usable {
            ""
        } else {
            tr("This name cannot be used.")
        });
        problem.set_visible(!usable);
    });

    let reading = entry.downgrade();
    let closing = window.downgrade();
    go.connect_clicked(move |_| {
        let Some(entry) = reading.upgrade() else {
            return;
        };
        let name = entry.text().to_string();
        if valid_name(&name).is_err() {
            return;
        }
        if name != current {
            start(Request::rename(&file, &name));
        }
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });

    window.present();
    entry.grab_focus();
    let selected = stem_length(&entry.text(), is_directory) as i32;
    let selecting = entry.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(entry) = selecting.upgrade() {
            entry.select_region(0, selected);
        }
    });
}

pub fn ask_delete(parent: Option<&gtk::Window>, files: Vec<gio::File>, start: Start) {
    let count = files.len() as u64;
    let (window, content) = dialog(parent, tr("Delete permanently?"));
    let what = match files.as_slice() {
        [only] => fill(
            tr("{name} will be deleted."),
            &[(
                "name",
                &only
                    .basename()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )],
        ),
        _ => fill(
            tr_n(
                "{count} item will be deleted.",
                "{count} items will be deleted.",
                count,
            ),
            &[("count", &count)],
        ),
    };
    let what = label(&what, "raf-confirm-detail");
    what.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    what.set_max_width_chars(48);
    content.append(&what);
    content.append(&label(
        tr("It does not go to the trash, and this cannot be undone."),
        "raf-confirm-detail",
    ));
    confirm_delete(&window, &content, tr("Delete"), files, start);
}

/// The longest of `mounts` that holds `path`.
fn mount_of<'m>(path: &Path, mounts: &'m [PathBuf]) -> Option<&'m PathBuf> {
    mounts
        .iter()
        .filter(|mount| path.starts_with(mount))
        .max_by_key(|mount| mount.as_os_str().len())
}

/// How many trashed items are on each drive, given where each one is kept. `None` stands for
/// the drive of the home folder, whose trash is the usual one, and comes first; an item whose
/// place is unknown is counted there.
pub fn trash_places(
    items: &[Option<PathBuf>],
    mounts: &[PathBuf],
    home: &Path,
) -> Vec<(Option<PathBuf>, u64)> {
    let home_mount = mount_of(home, mounts);
    let mut places: Vec<(Option<PathBuf>, u64)> = vec![(None, 0)];
    for item in items {
        let mount = item
            .as_deref()
            .and_then(|path| mount_of(path, mounts))
            .filter(|mount| Some(*mount) != home_mount)
            .cloned();
        match places.iter_mut().find(|(place, _)| *place == mount) {
            Some((_, count)) => *count += 1,
            None => places.push((mount, 1)),
        }
    }
    places.retain(|(_, count)| *count > 0);
    // Home first, as `None` sorts before any drive.
    places.sort();
    places
}

/// One line per drive for the confirmation, or `None` when every item is on one drive: then
/// the total says it all, as before.
pub fn trash_detail(places: &[(Option<String>, u64)]) -> Option<String> {
    if places.len() < 2 {
        return None;
    }
    let lines: Vec<String> = places
        .iter()
        .map(|(drive, count)| match drive {
            None => fill(
                tr_n(
                    "{count} item in your home folder",
                    "{count} items in your home folder",
                    *count,
                ),
                &[("count", count)],
            ),
            Some(drive) => fill(
                tr_n(
                    "{count} item on {drive}",
                    "{count} items on {drive}",
                    *count,
                ),
                &[("count", count), ("drive", drive)],
            ),
        })
        .collect();
    Some(lines.join("\n"))
}

/// What a mount point is called: its name in the file manager's Devices, else its folder.
pub fn drive_name(mount: &Path) -> String {
    gio::VolumeMonitor::get()
        .mounts()
        .into_iter()
        .find(|known| known.root().path().as_deref() == Some(mount))
        .map(|known| known.name().to_string())
        .or_else(|| {
            mount
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| mount.display().to_string())
}

/// Asks before emptying the trash. gvfs's trash holds the trash of every mounted drive, so
/// `places` says where the items are when there is more than one drive.
pub fn ask_empty_trash(
    parent: Option<&gtk::Window>,
    files: Vec<gio::File>,
    places: &[(Option<String>, u64)],
    start: Start,
) {
    let count = files.len() as u64;
    let (window, content) = dialog(parent, tr("Empty the trash?"));
    content.append(&label(
        &fill(
            tr_n(
                "{count} item will be deleted.",
                "{count} items will be deleted.",
                count,
            ),
            &[("count", &count)],
        ),
        "raf-confirm-detail",
    ));
    if let Some(detail) = trash_detail(places) {
        content.append(&label(&detail, "raf-confirm-detail"));
    }
    content.append(&label(tr("This cannot be undone."), "raf-confirm-detail"));
    confirm_delete(&window, &content, tr("Empty"), files, start);
}

fn confirm_delete(
    window: &gtk::Window,
    content: &gtk::Box,
    action: &str,
    files: Vec<gio::File>,
    start: Start,
) {
    let go = buttons(content, window, action);
    let files = Rc::new(files);
    let closing = window.downgrade();
    go.connect_clicked(move |_| {
        start(Request::delete(files.as_ref().clone()));
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    window.set_default_widget(None::<&gtk::Widget>);
    window.present();
    if let Some(cancel) = go.prev_sibling() {
        cancel.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashed_items_are_counted_per_drive() {
        let paths = |items: &[&str]| -> Vec<PathBuf> { items.iter().map(PathBuf::from).collect() };
        let mounts = paths(&["/", "/home", "/mnt/870evo", "/mnt/usb"]);
        let home = Path::new("/home/u");
        let at = |path: &str| Some(PathBuf::from(path));
        let items = [
            at("/mnt/usb/.Trash-1000/files/d"),
            at("/home/u/.local/share/Trash/files/a"),
            at("/mnt/870evo/.Trash-1000/files/b"),
            None,
            at("/mnt/870evo/.Trash-1000/files/c"),
        ];
        assert_eq!(
            trash_places(&items, &mounts, home),
            [(None, 2), (at("/mnt/870evo"), 2), (at("/mnt/usb"), 1)]
        );
        assert_eq!(
            trash_places(&items[2..3], &mounts, home),
            [(at("/mnt/870evo"), 1)]
        );
        // A home on the root drive counts the root drive's trash as its own.
        let root_home = trash_places(&items[1..2], &paths(&["/", "/mnt/870evo"]), home);
        assert_eq!(root_home, [(None, 1)]);
    }

    #[test]
    fn the_trash_detail_names_each_drive_only_when_there_are_several() {
        let drive = |name: &str| Some(name.to_string());
        assert_eq!(trash_detail(&[(None, 3)]), None);
        assert_eq!(trash_detail(&[(drive("870evo"), 3)]), None);
        assert_eq!(
            trash_detail(&[(None, 1), (drive("870evo"), 2), (drive("USB"), 1)]).as_deref(),
            Some("1 item in your home folder\n2 items on 870evo\n1 item on USB")
        );
    }

    #[test]
    fn the_stem_is_selected_without_the_extension() {
        assert_eq!(stem_length("photo.jpg", false), 5);
        assert_eq!(stem_length("backup.tar.gz", false), 6);
        assert_eq!(stem_length(".bashrc", false), 7);
        assert_eq!(stem_length("notes", false), 5);
        assert_eq!(stem_length("çay.txt", false), 3);
        assert_eq!(stem_length("my.folder", true), 9);
    }
}
