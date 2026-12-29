use std::cell::Cell;
use std::ffi::OsString;
use std::rc::{Rc, Weak};

use async_channel::{Receiver, Sender};
use gdk_wayland::WaylandToplevel;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::folder::entry::Entry;
use crate::locale::{fill, tr};
use crate::operations::valid_name;
use crate::ui::archive::{buttons, dialog, label};
use crate::ui::edit::stem_length;
use crate::ui::location::short_title;
use crate::ui::tab::Tab;
use crate::ui::window::Window;

const PICKER_CLASS: &str = "raf-picker";
const LONGEST_FILTER: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Files,
    Folders,
    Save,
    SaveInto(Vec<OsString>),
}

pub type Choice = (String, String, Vec<(String, String)>, String);

pub struct Wanted {
    pub mode: Mode,
    pub multiple: bool,
    pub title: String,
    pub parent: String,
    pub modal: bool,
    pub accept_label: Option<String>,
    pub folder: Option<gio::File>,
    pub name: String,
    pub filters: Vec<glib::Variant>,
    pub filter: usize,
    pub choices: Vec<Choice>,
}

pub struct Answer {
    pub uris: Vec<String>,
    pub choices: Vec<(String, String)>,
    pub filter: Option<glib::Variant>,
}

pub struct Call {
    pub wanted: Wanted,
    pub reply: Sender<Answer>,
    pub closed: Receiver<()>,
}

type Chosen = Box<dyn Fn() -> String>;

enum Outcome {
    Nothing,
    Enter(gio::File),
    Take(Vec<gio::File>),
}

fn outcome(mode: &Mode, folder: &gio::File, chosen: &[(gio::File, bool)], name: &str) -> Outcome {
    let mut folders: Vec<gio::File> = chosen
        .iter()
        .filter(|(_, is_directory)| *is_directory)
        .map(|(file, _)| file.clone())
        .collect();
    if folders.is_empty() {
        folders.push(folder.clone());
    }
    let files = match mode {
        Mode::Files => match chosen {
            [] => return Outcome::Nothing,
            [(only, true)] => return Outcome::Enter(only.clone()),
            _ if chosen.iter().any(|(_, is_directory)| *is_directory) => return Outcome::Nothing,
            _ => chosen.iter().map(|(file, _)| file.clone()).collect(),
        },
        Mode::Folders => folders,
        Mode::Save if valid_name(name).is_err() => return Outcome::Nothing,
        Mode::Save => vec![folder.child(name)],
        Mode::SaveInto(names) => names.iter().map(|name| folders[0].child(name)).collect(),
    };
    if files.iter().all(|file| file.path().is_some()) {
        Outcome::Take(files)
    } else {
        Outcome::Nothing
    }
}

fn place_of_drop(
    mode: &Mode,
    multiple: bool,
    dropped: &[gio::File],
    is_folder: bool,
) -> Option<(gio::File, Vec<OsString>)> {
    let first = dropped.first()?;
    let opens = is_folder && matches!(mode, Mode::Files | Mode::Save);
    let Some(parent) = first.parent().filter(|_| !opens) else {
        return Some((first.clone(), Vec::new()));
    };
    if !is_folder && matches!(mode, Mode::Save | Mode::SaveInto(_)) {
        return Some((parent, Vec::new()));
    }
    let names = dropped
        .iter()
        .filter(|file| file.has_parent(Some(&parent)))
        .filter_map(|file| file.basename().map(OsString::from))
        .take(if multiple { usize::MAX } else { 1 })
        .collect();
    Some((parent, names))
}

fn matches(filter: &gtk::FileFilter, entry: &Entry) -> bool {
    let info = gio::FileInfo::new();
    info.set_display_name(&entry.display_name());
    info.set_content_type(&entry.content_type().name);
    filter.match_(&info)
}

async fn kind_of(file: &gio::File) -> Option<gio::FileType> {
    file.query_info_future(
        "standard::type",
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()
    .map(|info| info.file_type())
}

fn shortened(name: &str) -> String {
    match name.char_indices().nth(LONGEST_FILTER) {
        Some((end, _)) => format!("{}…", name[..end].trim_end()),
        None => name.to_owned(),
    }
}

fn choice_input(row: &gtk::Box, choice: &Choice) -> Chosen {
    let (_, title, options, selected) = choice;
    if options.is_empty() {
        let check = gtk::CheckButton::with_label(title);
        check.set_active(selected == "true");
        row.append(&check);
        return Box::new(move || check.is_active().to_string());
    }
    let names: Vec<&str> = options.iter().map(|(_, name)| name.as_str()).collect();
    let ids: Vec<String> = options.iter().map(|(id, _)| id.clone()).collect();
    let list = gtk::DropDown::from_strings(&names);
    let position = ids.iter().position(|id| id == selected).unwrap_or(0);
    list.set_selected(position as u32);
    row.append(&label(title, "raf-secondary"));
    row.append(&list);
    Box::new(move || {
        ids.get(list.selected() as usize)
            .cloned()
            .unwrap_or_default()
    })
}

fn attach_to_app(window: &gtk::ApplicationWindow, wanted: &Wanted) {
    gtk::WindowGroup::new().add_window(window);
    window.set_modal(wanted.modal);
    if let Some(handle) = wanted.parent.strip_prefix("wayland:") {
        WidgetExt::realize(window);
        if let Some(toplevel) = window.surface().and_downcast::<WaylandToplevel>() {
            toplevel.set_transient_for_exported(handle);
        }
    }
}

fn close_with_request(window: &gtk::ApplicationWindow, closed: Receiver<()>) {
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        if closed.recv().await.is_ok()
            && let Some(window) = window.upgrade()
        {
            window.close();
        }
    });
}

pub fn is_picker(widget: Option<gtk::Widget>) -> bool {
    widget
        .and_then(|widget| widget.root())
        .is_some_and(|root| root.has_css_class(PICKER_CLASS))
}

pub struct Picker {
    window: Weak<Window>,
    mode: Mode,
    multiple: bool,
    filters: Vec<(glib::Variant, gtk::FileFilter)>,
    filter: Cell<usize>,
    choices: Vec<(String, Chosen)>,
    name: gtk::Entry,
    go: gtk::Button,
    reply: Sender<Answer>,
}

impl Picker {
    pub fn attach(window: &Rc<Window>, call: Call) {
        let wanted = call.wanted;
        let widget = window.widget();
        widget.add_css_class(PICKER_CLASS);
        attach_to_app(widget, &wanted);

        let bar = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bar.add_css_class("raf-preferences");
        bar.add_css_class("raf-picker-bar");
        let name = gtk::Entry::new();
        name.set_text(&wanted.name);
        name.set_hexpand(true);
        name.set_activates_default(true);
        let saves = wanted.mode == Mode::Save;
        if saves {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.append(&label(tr("Name"), "raf-secondary"));
            row.append(&name);
            bar.append(&row);
        }
        let options = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let action = match wanted.mode {
            Mode::Files | Mode::Folders => tr("Open"),
            Mode::Save | Mode::SaveInto(_) => tr("Save"),
        };
        let go = buttons(&bar, widget.upcast_ref(), action);
        if let Some(accept_label) = &wanted.accept_label {
            go.set_label(accept_label);
            go.set_use_underline(true);
        }
        if let Some(row) = go.parent().and_downcast::<gtk::Box>() {
            row.prepend(&options);
        }

        let filters: Vec<(glib::Variant, gtk::FileFilter)> = wanted
            .filters
            .into_iter()
            .map(|filter| (filter.clone(), gtk::FileFilter::from_gvariant(&filter)))
            .collect();
        let names: Vec<String> = filters
            .iter()
            .map(|(_, filter)| shortened(&filter.name().unwrap_or_default()))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let list = gtk::DropDown::from_strings(&names);
        list.set_selected(wanted.filter as u32);
        if !names.is_empty() {
            options.append(&list);
        }
        let choices = wanted
            .choices
            .iter()
            .map(|choice| (choice.0.clone(), choice_input(&options, choice)))
            .collect();

        let picker = Rc::new(Self {
            window: Rc::downgrade(window),
            mode: wanted.mode,
            multiple: wanted.multiple,
            filters,
            filter: Cell::new(wanted.filter),
            choices,
            name,
            go,
            reply: call.reply,
        });
        picker.connect_signals(widget, &list);
        close_with_request(widget, call.closed);
        picker.accept_drops(widget);
        if let Some(folder) = wanted.folder {
            window.show_locations(vec![(folder, Vec::new())]);
        }
        window.become_picker(picker, &bar);
        widget.set_title(Some(if wanted.title.is_empty() {
            action
        } else {
            &wanted.title
        }));
    }

    fn connect_signals(self: &Rc<Self>, window: &gtk::ApplicationWindow, filters: &gtk::DropDown) {
        self.go.connect_clicked(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |_| picker.accept()
        ));
        self.name.connect_changed(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |_| picker.refresh()
        ));
        filters.connect_selected_notify(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |filters| {
                picker.filter.set(filters.selected() as usize);
                if let Some(window) = picker.window.upgrade() {
                    window.refilter();
                }
            }
        ));
        window.connect_close_request(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                picker.reply.close();
                glib::Propagation::Proceed
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(|keys, key, _, _| {
            if key != gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(window) = keys.widget().and_downcast::<gtk::Window>() {
                window.close();
            }
            glib::Propagation::Stop
        });
        window.add_controller(keys);
    }

    fn accept_drops(self: &Rc<Self>, window: &gtk::ApplicationWindow) {
        let target = gtk::DropTarget::new(
            gdk::FileList::static_type(),
            gdk::DragAction::COPY | gdk::DragAction::LINK,
        );
        target.set_propagation_phase(gtk::PropagationPhase::Capture);
        target.connect_accept(|_, drop| drop.formats().contains_type(gdk::FileList::static_type()));
        target.connect_enter(|_, _, _| gdk::DragAction::COPY);
        target.connect_motion(|_, _, _| gdk::DragAction::COPY);
        target.connect_drop(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            #[upgrade_or]
            false,
            move |_, value, _, _| {
                let Ok(dropped) = value.get::<gdk::FileList>() else {
                    return false;
                };
                picker.show_dropped(dropped.files());
                true
            }
        ));
        window.add_controller(target);
    }

    fn show_dropped(self: &Rc<Self>, dropped: Vec<gio::File>) {
        let picker = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(first) = dropped.first() else {
                return;
            };
            let is_folder = kind_of(first).await == Some(gio::FileType::Directory);
            let Some(picker) = picker.upgrade() else {
                return;
            };
            let place = place_of_drop(&picker.mode, picker.multiple, &dropped, is_folder);
            if let (Some((folder, names)), Some(tab)) = (place, picker.tab()) {
                let hidden = |name: &OsString| name.as_encoded_bytes().starts_with(b".");
                if names.iter().any(hidden) {
                    tab.set_show_hidden(true);
                }
                tab.navigate_and_select(&folder, names);
                if picker.mode == Mode::Save {
                    tab.leave_focus();
                    picker.name.grab_focus_without_selecting();
                }
            }
        });
    }

    fn tab(&self) -> Option<Rc<Tab>> {
        self.window.upgrade()?.current_tab()
    }

    fn outcome(&self) -> Outcome {
        match self.tab() {
            Some(tab) if !tab.has_failed() => outcome(
                &self.mode,
                &tab.location(),
                &tab.selected_entries(),
                &self.name.text(),
            ),
            _ => Outcome::Nothing,
        }
    }

    pub fn refresh(&self) {
        let nothing = matches!(self.outcome(), Outcome::Nothing);
        self.go.set_sensitive(!nothing);
    }

    pub fn focus_name(&self) {
        if self.mode != Mode::Save {
            return;
        }
        if let Some(tab) = self.tab() {
            tab.leave_focus();
        }
        self.name.grab_focus();
        let stem = stem_length(&self.name.text(), false);
        self.name.select_region(0, stem as i32);
    }

    pub fn is_multiple(&self) -> bool {
        self.multiple
    }

    pub fn shows(&self, entry: &Entry) -> bool {
        match self.mode {
            _ if entry.is_directory() => true,
            Mode::Folders => false,
            _ => self
                .filters
                .get(self.filter.get())
                .is_none_or(|(_, filter)| matches(filter, entry)),
        }
    }

    pub fn open(self: &Rc<Self>, file: &gio::File) {
        match (&self.mode, file.basename()) {
            (Mode::Files, _) => self.accept(),
            (Mode::Save, Some(name)) => self.name.set_text(&name.to_string_lossy()),
            _ => {}
        }
    }

    fn accept(self: &Rc<Self>) {
        match self.outcome() {
            Outcome::Nothing => {}
            Outcome::Enter(folder) => {
                if let Some(tab) = self.tab() {
                    tab.navigate(&folder);
                }
            }
            Outcome::Take(files) if matches!(self.mode, Mode::Save | Mode::SaveInto(_)) => {
                self.save(files);
            }
            Outcome::Take(files) => self.finish(&files),
        }
    }

    fn save(self: &Rc<Self>, files: Vec<gio::File>) {
        let picker = Rc::clone(self);
        glib::spawn_future_local(async move {
            let mut taken = Vec::new();
            for file in &files {
                match kind_of(file).await {
                    Some(gio::FileType::Directory) => {
                        if let Some(tab) = picker.tab() {
                            tab.show_notice(already_there(
                                tr("A folder named “{name}” is already in “{folder}”"),
                                file,
                            ));
                        }
                        return;
                    }
                    Some(_) => taken.push(file.clone()),
                    None => {}
                }
            }
            if taken.is_empty() {
                picker.finish(&files);
            } else {
                picker.ask_replace(&taken, files);
            }
        });
    }

    fn ask_replace(self: &Rc<Self>, taken: &[gio::File], files: Vec<gio::File>) {
        let Some(parent) = self.window.upgrade() else {
            return;
        };
        let (window, content) = dialog(
            Some(parent.widget().upcast_ref()),
            tr("File already exists"),
        );
        window.set_destroy_with_parent(true);
        let first = already_there(
            tr("A file named “{name}” is already in “{folder}”"),
            &taken[0],
        );
        let text = if taken.len() > 1 {
            fill(
                tr("{first} (and {count} more)"),
                &[("first", &first), ("count", &(taken.len() - 1))],
            )
        } else {
            first
        };
        let text = label(&text, "raf-confirm-detail");
        text.set_wrap(true);
        text.set_max_width_chars(48);
        content.append(&text);
        let go = buttons(&content, &window, tr("Replace"));
        let closing = window.downgrade();
        go.connect_clicked(glib::clone!(
            #[weak(rename_to = picker)]
            self,
            move |_| {
                if let Some(window) = closing.upgrade() {
                    window.close();
                }
                picker.finish(&files);
            }
        ));
        window.set_default_widget(None::<&gtk::Widget>);
        window.present();
        if let Some(cancel) = go.prev_sibling() {
            cancel.grab_focus();
        }
    }

    fn finish(&self, files: &[gio::File]) {
        let uris = files
            .iter()
            .filter_map(|file| glib::filename_to_uri(file.path()?, None).ok())
            .map(String::from)
            .collect();
        let choices = self
            .choices
            .iter()
            .map(|(id, chosen)| (id.clone(), chosen()))
            .collect();
        let filter = self.filters.get(self.filter.get());
        let _ = self.reply.try_send(Answer {
            uris,
            choices,
            filter: filter.map(|(filter, _)| filter.clone()),
        });
        if let Some(window) = self.window.upgrade() {
            window.widget().close();
        }
    }
}

fn already_there(text: &str, file: &gio::File) -> String {
    let folder = file.parent().map(|parent| short_title(&parent));
    fill(
        text,
        &[
            ("name", &short_title(file)),
            ("folder", &folder.unwrap_or_default()),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> gio::File {
        gio::File::for_path(path)
    }

    fn chosen(entries: &[(&str, bool)]) -> Vec<(gio::File, bool)> {
        entries
            .iter()
            .map(|(path, is_directory)| (file(path), *is_directory))
            .collect()
    }

    fn dropped(
        mode: &Mode,
        multiple: bool,
        paths: &[&str],
        is_folder: bool,
    ) -> (String, Vec<OsString>) {
        let files: Vec<gio::File> = paths.iter().map(|path| file(path)).collect();
        let (folder, names) = place_of_drop(mode, multiple, &files, is_folder).unwrap();
        (folder.uri().to_string(), names)
    }

    fn told(outcome: Outcome) -> String {
        let path = |file: &gio::File| file.path().unwrap().display().to_string();
        match outcome {
            Outcome::Nothing => "nothing".to_owned(),
            Outcome::Enter(folder) => format!("enter {}", path(&folder)),
            Outcome::Take(files) => {
                let paths: Vec<String> = files.iter().map(path).collect();
                format!("take {}", paths.join(" "))
            }
        }
    }

    #[test]
    fn opening_files_takes_files_and_enters_a_single_folder() {
        let picked = |entries: &[(&str, bool)]| {
            let home = file("/home/u");
            told(outcome(&Mode::Files, &home, &chosen(entries), ""))
        };
        assert_eq!(picked(&[]), "nothing");
        assert_eq!(
            picked(&[("/srv/a", false), ("/srv/b", false)]),
            "take /srv/a /srv/b"
        );
        assert_eq!(picked(&[("/srv/Music", true)]), "enter /srv/Music");
        assert_eq!(
            picked(&[("/srv/Music", true), ("/srv/a", false)]),
            "nothing"
        );
    }

    #[test]
    fn choosing_a_folder_takes_the_selected_or_the_shown_one() {
        let picked = |entries: &[(&str, bool)]| {
            let home = file("/home/u");
            told(outcome(&Mode::Folders, &home, &chosen(entries), ""))
        };
        assert_eq!(picked(&[]), "take /home/u");
        assert_eq!(picked(&[("/home/u/a.txt", false)]), "take /home/u");
        assert_eq!(picked(&[("/home/u/Music", true)]), "take /home/u/Music");
    }

    #[test]
    fn saving_needs_a_usable_name_and_a_folder_with_a_path() {
        let named = |folder: &gio::File, name| told(outcome(&Mode::Save, folder, &[], name));
        assert_eq!(named(&file("/home/u"), "a.txt"), "take /home/u/a.txt");
        for name in ["", " ", "..", "a/b"] {
            assert_eq!(named(&file("/home/u"), name), "nothing");
        }
        assert_eq!(named(&gio::File::for_uri("trash:///"), "a.txt"), "nothing");
    }

    #[test]
    fn saving_several_files_keeps_their_names() {
        let mode = Mode::SaveInto(vec!["a.txt".into(), "b.txt".into()]);
        let music = chosen(&[("/srv/Music", true)]);
        assert_eq!(
            told(outcome(&mode, &file("/srv"), &music, "")),
            "take /srv/Music/a.txt /srv/Music/b.txt"
        );
    }

    #[test]
    fn only_long_filter_names_are_shortened() {
        assert_eq!(
            shortened("Resimler (*.png *.jpg)"),
            "Resimler (*.png *.jpg)"
        );
        let exact = "ğ".repeat(LONGEST_FILTER);
        assert_eq!(shortened(&exact), exact);
        assert_eq!(shortened(&format!("{exact} *.png")), format!("{exact}…"));
    }

    #[test]
    fn a_dropped_folder_is_opened_for_files_and_selected_for_folders() {
        let paths = ["/home/u/Music"];
        for mode in [Mode::Files, Mode::Save] {
            let (folder, names) = dropped(&mode, false, &paths, true);
            assert_eq!((folder.as_str(), names.len()), ("file:///home/u/Music", 0));
        }
        for mode in [Mode::Folders, Mode::SaveInto(Vec::new())] {
            let (folder, names) = dropped(&mode, false, &paths, true);
            assert_eq!(folder, "file:///home/u");
            assert_eq!(names, ["Music"]);
        }
        let (folder, names) = dropped(&Mode::Folders, false, &["/"], true);
        assert_eq!((folder.as_str(), names.len()), ("file:///", 0));
    }

    #[test]
    fn a_dropped_file_is_selected_but_only_shows_its_folder_while_saving() {
        let paths = ["/srv/a.txt", "/srv/b.txt", "/tmp/c.txt"];
        for mode in [Mode::Files, Mode::Folders] {
            let (folder, names) = dropped(&mode, false, &paths, false);
            assert_eq!(folder, "file:///srv");
            assert_eq!(names, ["a.txt"]);
        }
        let (_, names) = dropped(&Mode::Files, true, &paths, false);
        assert_eq!(names, ["a.txt", "b.txt"]);
        for mode in [Mode::Save, Mode::SaveInto(Vec::new())] {
            let (folder, names) = dropped(&mode, false, &paths, false);
            assert_eq!((folder.as_str(), names.len()), ("file:///srv", 0));
        }
    }
}
