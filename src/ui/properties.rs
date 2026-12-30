use std::cell::Cell;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::folder::usage::{self, Tally};
use crate::locale::{fill, tr, tr_n};
use crate::ui::location::display_location;

const ATTRIBUTES: &str = "standard::display-name,standard::type,standard::content-type,standard::size,standard::is-symlink,standard::symlink-target,time::modified,unix::mode,owner::user,owner::group";

enum Counting {
    Running(Tally),
    Done(Tally),
}

/// The mode as `ls -l` writes it, without the type letter, then in octal:
/// `rwxr-xr-x (755)`.
pub fn permissions_text(mode: u32) -> String {
    let bit = |mask: u32, letter: char| if mode & mask != 0 { letter } else { '-' };
    let special = |execute: u32, special: u32, on: char, off: char| match (
        mode & execute != 0,
        mode & special != 0,
    ) {
        (true, true) => on,
        (false, true) => off,
        (true, false) => 'x',
        (false, false) => '-',
    };
    let text: String = [
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(0o100, 0o4000, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(0o010, 0o2000, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(0o001, 0o1000, 't', 'T'),
    ]
    .into_iter()
    .collect();
    let octal = if mode & 0o7000 != 0 {
        format!("{:04o}", mode & 0o7777)
    } else {
        format!("{:03o}", mode & 0o777)
    };
    format!("{text} ({octal})")
}

fn items_text(count: u64) -> String {
    fill(
        tr_n("{count} item", "{count} items", count),
        &[("count", &count)],
    )
}

pub fn tally_text(tally: Tally, inside: bool, running: bool) -> String {
    let count = if inside {
        tally.items.saturating_sub(1)
    } else {
        tally.items
    };
    let values: [(&str, &dyn std::fmt::Display); 2] = [
        ("size", &glib::format_size(tally.bytes)),
        ("items", &items_text(count)),
    ];
    let mut text = fill(
        if running {
            tr("Counting… {size}, {items}")
        } else {
            tr("{size}, {items}")
        },
        &values,
    );
    if !running && tally.unreadable > 0 {
        text.push_str(&fill(
            tr(" ({count} could not be read)"),
            &[("count", &tally.unreadable)],
        ));
    }
    text
}

/// The size in a readable unit, with the exact bytes when the unit rounds them. Below a
/// kilobyte GLib already shows the bytes.
fn file_size_text(size: u64) -> String {
    if size < 1000 {
        return glib::format_size(size).to_string();
    }
    fill(
        tr("{size} ({bytes} bytes)"),
        &[("size", &glib::format_size(size)), ("bytes", &size)],
    )
}

fn name_of(file: &gio::File) -> String {
    file.basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_location(file))
}

fn value(text: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_width_chars(34);
    label.set_max_width_chars(48);
    label.set_selectable(true);
    label.set_focusable(false);
    label.add_css_class("raf-conflict-value");
    label
}

struct Facts {
    grid: gtk::Grid,
    rows: Cell<i32>,
}

impl Facts {
    fn new() -> Self {
        let grid = gtk::Grid::new();
        grid.add_css_class("raf-conflict-facts");
        grid.add_css_class("raf-properties");
        grid.set_column_spacing(16);
        grid.set_row_spacing(6);
        Self {
            grid,
            rows: Cell::new(0),
        }
    }

    fn row(&self, title: &str, text: &str) -> gtk::Label {
        let row = self.rows.get();
        self.rows.set(row + 1);
        let title = gtk::Label::new(Some(title));
        title.set_xalign(0.0);
        title.set_yalign(0.0);
        title.add_css_class("raf-confirm-detail");
        let shown = value(text);
        self.grid.attach(&title, 0, row, 1, 1);
        self.grid.attach(&shown, 1, row, 1, 1);
        shown
    }
}

fn moment(time: &glib::DateTime) -> String {
    time.to_local()
        .and_then(|local| local.format("%Y-%m-%d %H:%M:%S"))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

fn count_in_background(
    files: Vec<gio::File>,
    label: &gtk::Label,
    inside: bool,
) -> gio::Cancellable {
    let cancellable = gio::Cancellable::new();
    let (sender, receiver) = async_channel::unbounded();
    let stopping = cancellable.clone();
    let spawned = std::thread::Builder::new()
        .name("raf-properties".to_string())
        .spawn(move || {
            let running = sender.clone();
            let counted = usage::tally(&files, &stopping, |tally| {
                let _ = running.send_blocking(Counting::Running(tally));
            });
            if let Some(tally) = counted {
                let _ = sender.send_blocking(Counting::Done(tally));
            }
        });
    if spawned.is_err() {
        label.set_text(tr("Unknown"));
        return cancellable;
    }
    label.set_text(&tally_text(Tally::default(), inside, true));
    let shown = label.downgrade();
    glib::spawn_future_local(async move {
        while let Ok(message) = receiver.recv().await {
            let Some(label) = shown.upgrade() else {
                return;
            };
            match message {
                Counting::Running(tally) => label.set_text(&tally_text(tally, inside, true)),
                Counting::Done(tally) => label.set_text(&tally_text(tally, inside, false)),
            }
        }
    });
    cancellable
}

fn fill_one(facts: &Facts, file: &gio::File, info: &gio::FileInfo) -> Option<gtk::Label> {
    let is_directory = info.file_type() == gio::FileType::Directory;
    let kind = info
        .content_type()
        .map(|content_type| gio::content_type_get_description(&content_type).to_string())
        .unwrap_or_else(|| tr("Unknown").to_string());
    facts.row(tr("Type"), &kind);
    if info.is_symlink()
        && let Some(target) = info.symlink_target()
    {
        facts.row(tr("Link to"), &target.to_string_lossy());
    }
    let location = file
        .parent()
        .map(|parent| display_location(&parent))
        .unwrap_or_default();
    facts.row(tr("Location"), &location);
    let size = if is_directory {
        Some(facts.row(tr("Size"), ""))
    } else {
        let bytes = u64::try_from(info.size()).unwrap_or(0);
        facts.row(tr("Size"), &file_size_text(bytes));
        None
    };
    if let Some(time) = info.modification_date_time() {
        facts.row(tr("Modified"), &moment(&time));
    }
    if info.has_attribute("unix::mode") {
        let mode = info.attribute_uint32("unix::mode");
        facts.row(tr("Permissions"), &permissions_text(mode));
    }
    if let Some(user) = info.attribute_string("owner::user") {
        facts.row(tr("Owner"), &user);
    }
    if let Some(group) = info.attribute_string("owner::group") {
        facts.row(tr("Group"), &group);
    }
    size
}

fn close_button(content: &gtk::Box, window: &gtk::Window) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("raf-confirm-buttons");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);
    let close = gtk::Button::with_label(tr("Close"));
    close.add_css_class("raf-pref-primary");
    let closing = window.downgrade();
    close.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    row.append(&close);
    content.append(&row);
    window.set_default_widget(Some(&close));
    close
}

fn stop_when_closed(window: &gtk::Window, cancellable: gio::Cancellable) {
    let stopping = cancellable.clone();
    window.connect_close_request(move |_| {
        stopping.cancel();
        glib::Propagation::Proceed
    });
    window.connect_destroy(move |_| cancellable.cancel());
}

fn open(
    parent: Option<&gtk::Window>,
    heading: &str,
    title: &str,
) -> (gtk::Window, gtk::Box, Facts) {
    let window = gtk::Window::new();
    window.set_transient_for(parent);
    window.set_destroy_with_parent(true);
    window.set_resizable(false);
    window.set_title(Some(title));
    crate::ui::blur::register(&window);
    window.add_css_class("raf-preferences");
    window.add_css_class("raf-confirm");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("raf-confirm-body");
    let title = gtk::Label::new(Some(heading));
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    title.set_max_width_chars(48);
    title.add_css_class("raf-confirm-title");
    content.append(&title);
    let facts = Facts::new();
    content.append(&facts.grid);
    window.set_child(Some(&content));
    let keys = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            if let Some(window) = closing.upgrade() {
                window.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    (window, content, facts)
}

fn present(window: &gtk::Window, content: &gtk::Box) {
    let close = close_button(content, window);
    window.present();
    close.grab_focus();
}

pub fn outermost(files: &[gio::File]) -> Vec<gio::File> {
    files
        .iter()
        .filter(|file| !files.iter().any(|other| file.has_prefix(other)))
        .cloned()
        .collect()
}

pub fn show(parent: Option<&gtk::Window>, files: Vec<gio::File>) {
    match files.as_slice() {
        [] => {}
        [only] => {
            let file = only.clone();
            let parent = parent.map(|parent| parent.downgrade());
            let had_parent = parent.is_some();
            glib::spawn_future_local(async move {
                let info = file
                    .query_info_future(
                        ATTRIBUTES,
                        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                        glib::Priority::DEFAULT,
                    )
                    .await;
                let parent = parent.and_then(|parent| parent.upgrade());
                if had_parent && parent.is_none() {
                    return;
                }
                let name = name_of(&file);
                let title = fill(tr("{name} Properties"), &[("name", &name)]);
                let (window, content, facts) = open(parent.as_ref(), &name, &title);
                match info {
                    Ok(info) => {
                        if let Some(size) = fill_one(&facts, &file, &info) {
                            let counting = count_in_background(vec![file], &size, true);
                            stop_when_closed(&window, counting);
                        }
                    }
                    Err(error) => {
                        facts.row(tr("Location"), &display_location(&file));
                        facts.row(tr("Problem"), error.message());
                    }
                }
                present(&window, &content);
            });
        }
        many => {
            let count = many.len() as u64;
            let title = fill(
                tr_n(
                    "Properties of {count} item",
                    "Properties of {count} items",
                    count,
                ),
                &[("count", &count)],
            );
            let (window, content, facts) = open(parent, &items_text(count), &title);
            let parents: Vec<Option<gio::File>> = many.iter().map(gio::File::parent).collect();
            if let Some(Some(first)) = parents.first()
                && parents
                    .iter()
                    .all(|parent| parent.as_ref().is_some_and(|parent| parent.equal(first)))
            {
                facts.row(tr("Location"), &display_location(first));
            }
            let size = facts.row(tr("Size"), "");
            let counting = count_in_background(outermost(many), &size, false);
            stop_when_closed(&window, counting);
            present(&window, &content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_read_like_ls_and_in_octal() {
        assert_eq!(permissions_text(0o755), "rwxr-xr-x (755)");
        assert_eq!(permissions_text(0o100644), "rw-r--r-- (644)");
        assert_eq!(permissions_text(0o40700), "rwx------ (700)");
        assert_eq!(permissions_text(0o4755), "rwsr-xr-x (4755)");
        assert_eq!(permissions_text(0o2644), "rw-r-Sr-- (2644)");
        assert_eq!(permissions_text(0o1777), "rwxrwxrwt (1777)");
        assert_eq!(permissions_text(0), "--------- (000)");
    }

    #[test]
    fn items_inside_other_chosen_folders_are_counted_once() {
        let a = gio::File::for_path("/tmp/a");
        let inner = gio::File::for_path("/tmp/a/b/c");
        let ab = gio::File::for_path("/tmp/ab");
        let kept = outermost(&[inner, a.clone(), ab.clone()]);
        assert_eq!(kept.len(), 2);
        assert!(kept[0].equal(&a) && kept[1].equal(&ab));
    }

    #[test]
    fn small_files_show_their_bytes_once() {
        assert_eq!(file_size_text(6), glib::format_size(6).to_string());
        assert!(file_size_text(4096).contains("4096"));
    }

    #[test]
    fn a_folder_counts_what_is_inside_it() {
        let tally = Tally {
            items: 4,
            bytes: 2048,
            unreadable: 0,
        };
        let size = glib::format_size(2048);
        assert_eq!(tally_text(tally, true, false), format!("{size}, 3 items"));
        assert_eq!(
            tally_text(tally, false, true),
            format!("Counting… {size}, 4 items")
        );
        let one = Tally {
            items: 2,
            bytes: 0,
            unreadable: 1,
        };
        assert_eq!(
            tally_text(one, true, false),
            format!("{}, 1 item (1 could not be read)", glib::format_size(0))
        );
    }
}
