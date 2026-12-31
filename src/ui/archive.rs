use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{fill, tr, tr_n};
use crate::operations::tools::{self, Archive, Source};
use crate::operations::{Request, Secret};

pub type Start = Rc<dyn Fn(Request)>;

pub(super) fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class(class);
    label
}

pub(super) fn dialog(parent: Option<&gtk::Window>, title: &str) -> (gtk::Window, gtk::Box) {
    let window = gtk::Window::new();
    window.set_modal(true);
    window.set_transient_for(parent);
    window.set_resizable(false);
    window.set_title(Some(title));
    crate::ui::blur::register(&window);
    window.add_css_class("raf-preferences");
    window.add_css_class("raf-confirm");
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("raf-confirm-body");
    content.append(&label(title, "raf-confirm-title"));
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
    (window, content)
}

pub(super) fn buttons(content: &gtk::Box, window: &gtk::Window, action: &str) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.add_css_class("raf-confirm-buttons");
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);
    let cancel = gtk::Button::with_label(tr("Cancel"));
    cancel.add_css_class("raf-pref-button");
    let closing = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    row.append(&cancel);
    let go = gtk::Button::with_label(action);
    go.add_css_class("raf-pref-primary");
    row.append(&go);
    content.append(&row);
    window.set_default_widget(Some(&go));
    go
}

pub fn archive_base(
    chosen: &[(gio::File, bool)],
    folder: &gio::File,
    after_folder: bool,
) -> String {
    let names: Vec<String> = chosen
        .iter()
        .filter_map(|(file, is_directory)| {
            let name = file.basename()?.to_string_lossy().into_owned();
            Some(if *is_directory {
                name
            } else {
                tools::stem(&name).to_string()
            })
        })
        .collect();
    let folder_name = folder
        .basename()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| after_folder && !name.is_empty() && name != "/");
    tools::archive_name(&names, folder_name.as_deref().unwrap_or(tr("Archive")))
}

pub fn typed_archive_name(typed: &str, fallback: &str) -> String {
    let cleaned = typed.trim().replace('/', "-");
    match cleaned.as_str() {
        "" | "." | ".." => fallback.to_string(),
        _ => cleaned,
    }
}

pub fn ask_password(
    parent: Option<&gtk::Window>,
    files: Vec<gio::File>,
    name: String,
    folder: gio::File,
    start: Start,
) {
    let (window, content) = dialog(parent, tr("Compress with a password"));
    let formats: Vec<Archive> = [Archive::SevenZip, Archive::Zip]
        .into_iter()
        .filter(|format| tools::can_compress(*format, true))
        .collect();
    let chosen = Rc::new(Cell::new(
        formats.first().copied().unwrap_or(Archive::SevenZip),
    ));
    let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    kinds.add_css_class("linked");
    kinds.add_css_class("raf-archive-kinds");
    let mut first: Option<gtk::ToggleButton> = None;
    for format in &formats {
        let toggle = gtk::ToggleButton::with_label(format.extension());
        toggle.set_group(first.as_ref());
        toggle.set_active(first.is_none());
        let picked = Rc::clone(&chosen);
        let format = *format;
        toggle.connect_toggled(move |toggle| {
            if toggle.is_active() {
                picked.set(format);
            }
        });
        kinds.append(&toggle);
        first.get_or_insert(toggle);
    }
    content.append(&kinds);
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_placeholder_text(Some(tr("Password")));
    password.add_css_class("raf-archive-entry");
    let again = gtk::PasswordEntry::new();
    again.set_show_peek_icon(true);
    again.set_placeholder_text(Some(tr("Repeat the password")));
    again.add_css_class("raf-archive-entry");
    content.append(&password);
    content.append(&again);
    let mismatch = label(tr("The passwords are not the same."), "raf-confirm-detail");
    mismatch.set_visible(false);
    content.append(&mismatch);
    let go = buttons(&content, &window, tr("Compress"));
    go.set_sensitive(false);
    if formats.is_empty() {
        let missing = label(
            tr("Compressing with a password needs 7-Zip."),
            "raf-confirm-detail",
        );
        content.insert_child_after(&missing, Some(&kinds));
    }

    let check = {
        let password = password.clone();
        let again = again.clone();
        let mismatch = mismatch.clone();
        let go = go.downgrade();
        let usable = !formats.is_empty();
        move || {
            let first = password.text();
            let second = again.text();
            let same = first == second;
            mismatch.set_visible(!second.is_empty() && !same);
            if let Some(go) = go.upgrade() {
                go.set_sensitive(usable && !first.is_empty() && same);
            }
        }
    };
    let checking = check.clone();
    password.connect_changed(move |_| checking());
    again.connect_changed(move |_| check());

    let run = {
        let window = window.downgrade();
        let password = password.clone();
        let again = again.clone();
        let go = go.downgrade();
        move || {
            if !go.upgrade().is_some_and(|go| go.is_sensitive()) {
                return;
            }
            let secret = Secret(password.text().to_string());
            password.set_text("");
            again.set_text("");
            start(Request::compress(
                files.clone(),
                &folder,
                chosen.get(),
                &name,
                Some(secret),
            ));
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    };
    let run = Rc::new(run);
    let clicked = Rc::clone(&run);
    go.connect_clicked(move |_| clicked());
    let activated = Rc::clone(&run);
    again.connect_activate(move |_| activated());
    let moved = again.downgrade();
    password.connect_activate(move |_| {
        if let Some(again) = moved.upgrade() {
            again.grab_focus();
        }
    });
    window.present();
    password.grab_focus();
}

pub type Unlock = Rc<dyn Fn(Secret)>;

pub fn locked_title(files: &[gio::File]) -> String {
    match files {
        [one] => fill(
            tr("{name} has a password"),
            &[(
                "name",
                &one.basename()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )],
        ),
        _ => fill(
            tr_n(
                "{count} archive has a password",
                "{count} archives have a password",
                files.len() as u64,
            ),
            &[("count", &files.len())],
        ),
    }
}

pub fn ask_extract_password(
    parent: Option<&gtk::Window>,
    files: &[gio::File],
    retry: bool,
    unlock: Unlock,
) {
    let (window, content) = dialog(parent, &locked_title(files));
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_placeholder_text(Some(tr("Password")));
    password.add_css_class("raf-archive-entry");
    content.append(&password);
    if retry {
        content.append(&label(
            tr("That password did not work."),
            "raf-confirm-detail",
        ));
    }
    let go = buttons(&content, &window, tr("Extract"));
    go.set_sensitive(false);
    let enabling = go.downgrade();
    password.connect_changed(move |password| {
        if let Some(go) = enabling.upgrade() {
            go.set_sensitive(!password.text().is_empty());
        }
    });
    let run = {
        let window = window.downgrade();
        let password = password.clone();
        let go = go.downgrade();
        move || {
            if !go.upgrade().is_some_and(|go| go.is_sensitive()) {
                return;
            }
            let secret = Secret(password.text().to_string());
            password.set_text("");
            unlock(secret);
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    };
    let run = Rc::new(run);
    let clicked = Rc::clone(&run);
    go.connect_clicked(move |_| clicked());
    password.connect_activate(move |_| run());
    window.present();
    password.grab_focus();
}

pub fn convert_title(files: &[gio::File]) -> String {
    match files {
        [one] => fill(
            tr("Convert {name}"),
            &[(
                "name",
                &one.basename()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )],
        ),
        _ => fill(
            tr_n(
                "Convert {count} file",
                "Convert {count} files",
                files.len() as u64,
            ),
            &[("count", &files.len())],
        ),
    }
}

fn output_text(files: &[gio::File], folder: &gio::File, source: Source, format: &str) -> String {
    let name = files
        .first()
        .and_then(|file| file.basename())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let shown = match source {
        Source::Pdf => format!("{} …", tools::page_name(&name, 1, format)),
        _ => tools::converted_name(&name, format),
    };
    let place = folder
        .path()
        .map(|path| path.join(&shown).to_string_lossy().into_owned())
        .unwrap_or(shown);
    if files.len() > 1 {
        fill(
            tr("{first} and the others next to it"),
            &[("first", &place)],
        )
    } else {
        place
    }
}

pub fn ask_convert(
    parent: Option<&gtk::Window>,
    files: Vec<gio::File>,
    folder: gio::File,
    source: Source,
    start: Start,
) {
    let (window, content) = dialog(parent, &convert_title(&files));
    window.add_css_class("raf-convert");
    let formats = tools::targets(source);
    let list = gtk::ListBox::new();
    list.add_css_class("raf-convert-list");
    list.set_selection_mode(gtk::SelectionMode::Single);
    for format in formats {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        let icon = if *format == "pdf" {
            "x-office-document-symbolic"
        } else {
            "image-x-generic-symbolic"
        };
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&label(tools::format_label(format), "raf-convert-format"));
        list.append(&row);
    }
    if let Some(row) = list.row_at_index(0) {
        list.select_row(Some(&row));
    }
    content.append(&list);
    let strip = gtk::CheckButton::with_label(tr("Remove metadata"));
    strip.add_css_class("raf-conflict-all");
    strip.set_visible(source == Source::Image);
    content.append(&strip);
    let output = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    output.add_css_class("raf-convert-output");
    output.append(&label(tr("Output"), "raf-confirm-detail"));
    let path = label("", "raf-conflict-value");
    path.set_wrap(true);
    path.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    path.set_max_width_chars(40);
    output.append(&path);
    content.append(&output);
    let go = buttons(&content, &window, tr("Convert"));

    let chosen = move |list: &gtk::ListBox| {
        list.selected_row()
            .and_then(|row| formats.get(row.index() as usize).copied())
    };
    let show = {
        let files = files.clone();
        let folder = folder.clone();
        let path = path.clone();
        move |list: &gtk::ListBox| {
            if let Some(format) = chosen(list) {
                path.set_text(&output_text(&files, &folder, source, format));
            }
        }
    };
    show(&list);
    list.connect_row_selected(move |list, _| show(list));

    let run = {
        let window = window.downgrade();
        let list = list.clone();
        let strip = strip.clone();
        move || {
            let Some(format) = chosen(&list) else {
                return;
            };
            let removing = source == Source::Image && strip.is_active();
            start(Request::convert(
                files.clone(),
                &folder,
                source,
                format,
                removing,
            ));
            if let Some(window) = window.upgrade() {
                window.close();
            }
        }
    };
    let run = Rc::new(run);
    let clicked = Rc::clone(&run);
    go.connect_clicked(move |_| clicked());
    let activated = Rc::clone(&run);
    list.connect_row_activated(move |_, _| activated());
    window.present();
    if let Some(row) = list.row_at_index(0) {
        row.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_items_take_the_name_of_their_folder() {
        let photos = gio::File::for_path("/home/user/Holiday");
        let one = [(photos.child("beach.jpg"), false)];
        let two = [(photos.child("a.jpg"), false), (photos.child("trip"), true)];
        assert_eq!(archive_base(&one, &photos, true), "beach");
        assert_eq!(archive_base(&two, &photos, true), "Holiday");
        assert_eq!(archive_base(&two, &photos, false), "Archive");
        assert_eq!(
            archive_base(&two, &gio::File::for_path("/"), true),
            "Archive"
        );
    }

    #[test]
    fn a_typed_name_wins_unless_it_is_empty() {
        assert_eq!(typed_archive_name("  Trip 2026 ", "Holiday"), "Trip 2026");
        assert_eq!(typed_archive_name("a/b", "Holiday"), "a-b");
        assert_eq!(typed_archive_name("   ", "Holiday"), "Holiday");
        assert_eq!(typed_archive_name("..", "Holiday"), "Holiday");
    }

    #[test]
    fn password_titles_name_the_archive() {
        assert_eq!(
            locked_title(&[gio::File::for_path("/p/photos.zip")]),
            "photos.zip has a password"
        );
        let two = [
            gio::File::for_path("/p/a.7z"),
            gio::File::for_path("/p/b.7z"),
        ];
        assert_eq!(locked_title(&two), "2 archives have a password");
    }

    #[test]
    fn titles_and_outputs_name_the_result() {
        let one = vec![gio::File::for_path("/p/photo.png")];
        assert_eq!(convert_title(&one), "Convert photo.png");
        let two = vec![
            gio::File::for_path("/p/a.png"),
            gio::File::for_path("/p/b.png"),
        ];
        assert_eq!(convert_title(&two), "Convert 2 files");
        let folder = gio::File::for_path("/p");
        assert_eq!(
            output_text(&one, &folder, Source::Image, "jpg"),
            "/p/photo (converted).jpg"
        );
        assert_eq!(
            output_text(
                &[gio::File::for_path("/p/doc.pdf")],
                &folder,
                Source::Pdf,
                "png"
            ),
            "/p/doc (page 1).png …"
        );
    }
}
