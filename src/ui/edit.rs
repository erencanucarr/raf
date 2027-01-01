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

pub fn ask_empty_trash(parent: Option<&gtk::Window>, files: Vec<gio::File>, start: Start) {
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
    fn the_stem_is_selected_without_the_extension() {
        assert_eq!(stem_length("photo.jpg", false), 5);
        assert_eq!(stem_length("backup.tar.gz", false), 6);
        assert_eq!(stem_length(".bashrc", false), 7);
        assert_eq!(stem_length("notes", false), 5);
        assert_eq!(stem_length("çay.txt", false), 3);
        assert_eq!(stem_length("my.folder", true), 9);
    }
}
