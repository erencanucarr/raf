use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{fill, tr};
use crate::operations::{Answer, Choice, Conflict};

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class(class);
    label
}

fn name_of(file: &gio::File) -> String {
    file.basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.uri().to_string())
}

fn moment(seconds: i64) -> String {
    glib::DateTime::from_unix_local(seconds)
        .and_then(|moment| moment.format("%Y-%m-%d %H:%M"))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

fn facts(is_directory: bool, size: u64, modified: i64) -> String {
    if is_directory {
        fill(
            tr("Folder, modified {date}"),
            &[("date", &moment(modified))],
        )
    } else {
        fill(
            tr("{size}, modified {date}"),
            &[
                ("size", &glib::format_size(size)),
                ("date", &moment(modified)),
            ],
        )
    }
}

pub fn title(conflict: &Conflict) -> String {
    let folder = conflict
        .target
        .parent()
        .map(|parent| name_of(&parent))
        .unwrap_or_default();
    let template = if conflict.target_is_directory {
        tr("A folder named “{name}” is already in “{folder}”")
    } else {
        tr("A file named “{name}” is already in “{folder}”")
    };
    fill(
        template,
        &[("name", &name_of(&conflict.target)), ("folder", &folder)],
    )
}

pub fn choice_label(choice: Choice) -> &'static str {
    match choice {
        Choice::Replace => tr("Replace"),
        Choice::Skip => tr("Skip"),
        Choice::KeepBoth => tr("Keep both"),
        Choice::Merge => tr("Merge"),
        Choice::Cancel => tr("Stop"),
    }
}

pub fn ask(
    parent: Option<&gtk::Window>,
    conflict: Conflict,
    cancellable: &gio::Cancellable,
    reply: Box<dyn FnOnce(Answer)>,
) {
    if cancellable.is_cancelled() {
        reply(Answer {
            choice: Choice::Cancel,
            for_all: true,
        });
        return;
    }
    let dialog = gtk::Window::new();
    dialog.set_modal(true);
    dialog.set_transient_for(parent);
    dialog.set_resizable(false);
    dialog.set_title(Some(tr("File already exists")));
    crate::ui::blur::register(&dialog);
    dialog.add_css_class("raf-preferences");
    dialog.add_css_class("raf-confirm");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("raf-confirm-body");
    let heading = label(&title(&conflict), "raf-confirm-title");
    heading.set_max_width_chars(48);
    content.append(&heading);

    let grid = gtk::Grid::new();
    grid.add_css_class("raf-conflict-facts");
    grid.set_column_spacing(16);
    grid.set_row_spacing(6);
    let coming = conflict
        .source
        .parent()
        .map(|parent| {
            fill(
                tr("Coming from “{folder}”"),
                &[("folder", &name_of(&parent))],
            )
        })
        .unwrap_or_else(|| tr("Coming in").to_string());
    let rows = [
        (
            tr("Already there"),
            facts(
                conflict.target_is_directory,
                conflict.target_size,
                conflict.target_modified,
            ),
        ),
        (
            &*coming,
            facts(
                conflict.source_is_directory,
                conflict.source_size,
                conflict.source_modified,
            ),
        ),
    ];
    for (row, (title, text)) in rows.iter().enumerate() {
        grid.attach(&label(title, "raf-confirm-detail"), 0, row as i32, 1, 1);
        grid.attach(&label(text, "raf-conflict-value"), 1, row as i32, 1, 1);
    }
    content.append(&grid);

    let for_all = gtk::CheckButton::with_label(tr("Do this for every conflict"));
    for_all.add_css_class("raf-conflict-all");
    content.append(&for_all);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.add_css_class("raf-confirm-buttons");
    let stop = gtk::Button::with_label(choice_label(Choice::Cancel));
    stop.add_css_class("raf-pref-button");
    buttons.append(&stop);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    buttons.append(&spacer);
    content.append(&buttons);
    dialog.set_child(Some(&content));

    let reply = Rc::new(RefCell::new(Some(reply)));
    let answered = Rc::new(Cell::new(false));
    let choose = {
        let dialog = dialog.downgrade();
        let for_all = for_all.clone();
        let reply = Rc::clone(&reply);
        move |choice: Choice| {
            if answered.replace(true) {
                return;
            }
            let answer = Answer {
                choice,
                for_all: for_all.is_active(),
            };
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
            if let Some(reply) = reply.borrow_mut().take() {
                reply(answer);
            }
        }
    };

    let choices = conflict.choices();
    let mut primary = None;
    for (index, choice) in choices.iter().enumerate() {
        let button = gtk::Button::with_label(choice_label(*choice));
        let last = index + 1 == choices.len();
        button.add_css_class(if last {
            "raf-pref-primary"
        } else {
            "raf-pref-button"
        });
        let chosen = choose.clone();
        let choice = *choice;
        button.connect_clicked(move |_| chosen(choice));
        buttons.append(&button);
        if last {
            primary = Some(button);
        }
    }
    let stopped = choose.clone();
    stop.connect_clicked(move |_| stopped(Choice::Cancel));
    let closed = choose.clone();
    dialog.connect_close_request(move |_| {
        closed(Choice::Cancel);
        glib::Propagation::Proceed
    });
    let keys = gtk::EventControllerKey::new();
    let escaped = choose;
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            escaped(Choice::Cancel);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(keys);
    let shut: glib::SendWeakRef<gtk::Window> = dialog.downgrade().into();
    let handler = cancellable.connect_cancelled(move |_| {
        let shut = shut.clone();
        glib::MainContext::default().invoke(move || {
            if let Some(dialog) = shut.upgrade() {
                dialog.close();
            }
        });
    });
    if let Some(handler) = handler {
        let watched = cancellable.clone();
        let handler = Cell::new(Some(handler));
        dialog.connect_destroy(move |_| {
            if let Some(handler) = handler.take() {
                watched.disconnect_cancelled(handler);
            }
        });
    }
    if let Some(primary) = &primary {
        dialog.set_default_widget(Some(primary));
    }
    dialog.present();
    if let Some(primary) = primary {
        primary.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_file_and_the_folder() {
        let conflict = Conflict {
            source: gio::File::for_path("/a/photo.jpg"),
            target: gio::File::for_path("/home/u/Pictures/photo.jpg"),
            source_is_directory: false,
            target_is_directory: false,
            source_size: 1,
            target_size: 2,
            source_modified: 0,
            target_modified: 0,
            can_merge: true,
        };
        assert_eq!(
            title(&conflict),
            "A file named “photo.jpg” is already in “Pictures”"
        );
        assert_eq!(choice_label(Choice::KeepBoth), "Keep both");
    }
}
