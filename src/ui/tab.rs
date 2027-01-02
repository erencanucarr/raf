use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::actions::{Action, Menu};
use crate::config::settings::{self, Kind as SettingKind};
use crate::config::{Config, Typing, ViewMode, config_file, store};
use crate::diagnostics::timing;
use crate::folder::entry::Entry;
use crate::folder::entry_list::{EntryListModel, Filter};
use crate::folder::entry_object::EntryObject;
use crate::folder::folders::{Folder, FolderEvent, LoadState, ObserverId};
use crate::folder::search::{self, Found};
use crate::folder::sorting::SortSpec;
use crate::locale::{fill, noop, tr, tr_n};
use crate::operations::tools::{self, ARCHIVES, Packed, Source};
use crate::operations::{self, Kind, Report, Request, Secret};
use crate::places::mounting::{Attempt, MOUNT_TIMEOUT, Outcome, outcome_of};
use crate::service::runtime::Runtime;
use crate::service::terminal;
use crate::ui::actions;
use crate::ui::archive;
use crate::ui::band;
use crate::ui::bookmarks;
use crate::ui::clipboard;
use crate::ui::dnd::{self, Destination, Site};
use crate::ui::edit;
use crate::ui::icons::icon_for;
use crate::ui::location::{display_location, short_title};
use crate::ui::menus;
use crate::ui::open_with;
use crate::ui::picker::Picker;
use crate::ui::preview;
use crate::ui::smooth;
use crate::ui::thumbnails;
use crate::ui::typeahead;
use crate::ui::views::{self, ViewHooks};

const LIST_PAGE: &str = "list";
const GRID_PAGE: &str = "grid";
const MESSAGE_PAGE: &str = "message";
const CONNECTING_PAGE: &str = "connecting";
const ARRIVAL_WAIT: Duration = Duration::from_secs(3);
const ZOOM_SAVE_DELAY: Duration = Duration::from_millis(1000);
const LIST_ICON_SIZE: &str = "view.list_icon_size";
const GRID_ICON_SIZE: &str = "view.grid_icon_size";

struct Subscription {
    folder: Rc<Folder>,
    observer: ObserverId,
}

struct Search {
    id: u64,
    text: String,
    wanted: String,
    root: gio::File,
    label: String,
    show_hidden: bool,
    cancellable: gio::Cancellable,
    found: Vec<EntryObject>,
    running: bool,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancellable.cancel();
    }
}

enum SearchMessage {
    Batch(Vec<Found>),
    Finished,
}

pub struct Tab {
    runtime: Rc<Runtime>,
    root: gtk::Box,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    trash_bar: gtk::Box,
    empty_trash: gtk::Button,
    search: RefCell<Option<Search>>,
    next_search: Cell<u64>,
    stack: gtk::Stack,
    column_view: gtk::ColumnView,
    folder_column: gtk::ColumnViewColumn,
    grid_scroller: gtk::ScrolledWindow,
    grid_view: OnceCell<gtk::GridView>,
    message: gtk::Label,
    connecting: gtk::Label,
    connecting_spinner: gtk::Spinner,
    model: EntryListModel,
    selection: gtk::MultiSelection,
    /// How many items would be selected if the rubber band being dragged were let go now.
    band: Cell<Option<u64>>,
    subscription: RefCell<Option<Subscription>>,
    back: RefCell<Vec<gio::File>>,
    forward: RefCell<Vec<gio::File>>,
    view_mode: Cell<ViewMode>,
    pending_selection: RefCell<Vec<OsString>>,
    arrivals_until: Cell<Option<Instant>>,
    hooks: Rc<ViewHooks>,
    wants_focus: Cell<bool>,
    active: Cell<bool>,
    awaits_first_rows: Cell<bool>,
    find_box: gtk::Box,
    find_entry: gtk::Entry,
    filter: RefCell<String>,
    picker: OnceCell<Rc<Picker>>,
    asked_for: RefCell<Vec<OsString>>,
    notice: RefCell<Option<String>>,
    connection: RefCell<Option<gio::Cancellable>>,
    connect_tried: Cell<bool>,
    connect_failure: RefCell<Option<String>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
    zoom_save: RefCell<Option<glib::SourceId>>,
    zoomed_keys: RefCell<Vec<&'static str>>,
    _live: crate::diagnostics::census::TabCount,
}

/// What the trash holds, each with the path where it is kept, so the confirmation can tell
/// which drive it is on.
async fn trash_contents() -> Result<Vec<(gio::File, Option<PathBuf>)>, glib::Error> {
    let trash = gio::File::for_uri("trash:///");
    let attributes = format!(
        "{},{},{}",
        gio::FILE_ATTRIBUTE_STANDARD_NAME,
        gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI,
        gio::FILE_ATTRIBUTE_TRASH_ORIG_PATH
    );
    let children = trash
        .enumerate_children_future(
            &attributes,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            glib::Priority::DEFAULT,
        )
        .await?;
    let mut files = Vec::new();
    loop {
        let batch = children
            .next_files_future(256, glib::Priority::DEFAULT)
            .await?;
        if batch.is_empty() {
            return Ok(files);
        }
        files.extend(batch.iter().map(|info| {
            // The target is the copy in a drive's .Trash folder; the original path is where it
            // came from, which is on the same drive when the target is missing.
            let kept = info
                .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_TARGET_URI)
                .and_then(|uri| gio::File::for_uri(&uri).path())
                .or_else(|| {
                    info.attribute_byte_string(gio::FILE_ATTRIBUTE_TRASH_ORIG_PATH)
                        .map(|path| PathBuf::from(path.as_str()))
                });
            (trash.child(info.name()), kept)
        }));
    }
}

/// Where the trashed items are, by drive, with the drives named.
fn trash_drives(items: &[Option<PathBuf>]) -> Vec<(Option<String>, u64)> {
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mounts = crate::places::mount_points(&mountinfo);
    edit::trash_places(items, &mounts, &glib::home_dir())
        .into_iter()
        .map(|(mount, count)| (mount.as_deref().map(edit::drive_name), count))
        .collect()
}

impl Tab {
    pub fn new(
        runtime: &Rc<Runtime>,
        location: &gio::File,
        view_mode: ViewMode,
        spec: SortSpec,
        show_hidden: bool,
    ) -> Rc<Self> {
        // Start in the folder's own look, so that only one view is built.
        let (view_mode, spec) = if runtime.config().view.remember_folders {
            starting_look(runtime, location)
        } else {
            (view_mode, spec)
        };
        let model = EntryListModel::new(spec, show_hidden);
        let selection = gtk::MultiSelection::new(Some(model.clone()));
        let this: Rc<RefCell<Weak<Tab>>> = Rc::default();
        let hooks = Rc::new(Self::hooks(&this));
        let (column_view, folder_column) = views::build_column_view(runtime, spec, &hooks);
        let list_scroller = gtk::ScrolledWindow::new();
        list_scroller.set_child(Some(&column_view));
        let grid_scroller = gtk::ScrolledWindow::new();
        smooth::attach(&list_scroller);
        smooth::attach(&grid_scroller);
        grid_scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let message = gtk::Label::new(None);
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        message.add_css_class("raf-message");
        let connecting = gtk::Label::new(None);
        connecting.set_wrap(true);
        connecting.set_justify(gtk::Justification::Center);
        connecting.add_css_class("raf-message");
        let connecting_spinner = gtk::Spinner::new();
        connecting_spinner.set_size_request(32, 32);
        let connecting_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
        connecting_page.set_valign(gtk::Align::Center);
        connecting_page.set_halign(gtk::Align::Center);
        connecting_page.append(&connecting_spinner);
        connecting_page.append(&connecting);

        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hexpand(true);
        stack.add_named(&list_scroller, Some(LIST_PAGE));
        stack.add_named(&grid_scroller, Some(GRID_PAGE));
        stack.add_named(&message, Some(MESSAGE_PAGE));
        stack.add_named(&connecting_page, Some(CONNECTING_PAGE));

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_hexpand(true);
        search_entry.set_width_chars(40);
        search_entry.set_placeholder_text(Some(tr("Search here and in every folder below")));
        let search_bar = gtk::SearchBar::new();
        search_bar.add_css_class("raf-search");
        search_bar.set_child(Some(&search_entry));
        search_bar.connect_entry(&search_entry);
        search_bar.set_show_close_button(true);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.set_vexpand(true);
        root.set_hexpand(true);
        root.append(&search_bar);
        let empty_trash = gtk::Button::with_label(tr("Empty the trash…"));
        empty_trash.add_css_class("raf-pref-button");
        empty_trash.set_hexpand(true);
        empty_trash.set_halign(gtk::Align::End);
        let trash_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        trash_bar.add_css_class("raf-trash-bar");
        trash_bar.set_visible(false);
        trash_bar.append(&empty_trash);
        root.append(&trash_bar);
        let find_entry = gtk::Entry::new();
        find_entry.set_width_chars(16);
        find_entry.set_max_width_chars(16);
        let find_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        find_box.add_css_class("raf-find");
        find_box.set_halign(gtk::Align::End);
        find_box.set_valign(gtk::Align::End);
        find_box.set_visible(false);
        find_box.append(&find_entry);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.add_overlay(&find_box);
        root.append(&overlay);

        let tab = Rc::new(Self {
            runtime: Rc::clone(runtime),
            _live: Default::default(),
            root,
            search_bar,
            search_entry,
            trash_bar,
            empty_trash,
            search: RefCell::default(),
            next_search: Cell::new(0),
            stack,
            column_view,
            folder_column,
            grid_scroller,
            grid_view: OnceCell::new(),
            message,
            connecting,
            connecting_spinner,
            model,
            selection,
            band: Cell::new(None),
            subscription: RefCell::default(),
            back: RefCell::default(),
            forward: RefCell::default(),
            view_mode: Cell::new(ViewMode::List),
            pending_selection: RefCell::default(),
            arrivals_until: Cell::new(None),
            hooks,
            wants_focus: Cell::new(false),
            active: Cell::new(true),
            awaits_first_rows: Cell::new(false),
            find_box,
            find_entry,
            filter: RefCell::default(),
            picker: OnceCell::new(),
            asked_for: RefCell::default(),
            notice: RefCell::default(),
            connection: RefCell::default(),
            connect_tried: Cell::new(false),
            connect_failure: RefCell::default(),
            changed: RefCell::default(),
            zoom_save: RefCell::default(),
            zoomed_keys: RefCell::default(),
        });
        this.replace(Rc::downgrade(&tab));
        tab.connect_list_signals();
        tab.connect_search_signals();
        tab.connect_find_signals();
        tab.empty_trash.connect_clicked(glib::clone!(
            #[weak]
            tab,
            move |_| tab.ask_empty_trash()
        ));
        tab.stack.add_controller(tab.empty_view_keys());
        tab.stack.add_controller(tab.zoom_controller());
        tab.accept_drops();
        tab.set_view_mode(view_mode);
        tab.show_folder(location, Vec::new());
        tab
    }

    fn hooks(this: &Rc<RefCell<Weak<Tab>>>) -> ViewHooks {
        let tab = |this: &Rc<RefCell<Weak<Tab>>>| this.borrow().upgrade();
        let listed = Rc::clone(this);
        let dragging = Rc::clone(this);
        let folders = Rc::clone(this);
        let springing = Rc::clone(this);
        let finishing = Rc::clone(this);
        let menus = Rc::clone(this);
        ViewHooks {
            cells: views::Cells::default(),
            menu: Box::new(move |position, widget, point| {
                if let Some(tab) = tab(&menus) {
                    tab.show_menu(position, widget, f64::from(point.x()), f64::from(point.y()));
                }
            }),
            location: Box::new(move || Some(tab(&listed)?.location())),
            drag: Box::new(move |position| tab(&dragging)?.drag_files(position)),
            folder_at: Box::new(move |position| tab(&folders)?.folder_at(position)),
            spring: Box::new(move |folder| {
                if let Some(tab) = tab(&springing) {
                    tab.navigate(&folder);
                }
            }),
            done: Rc::new(move |folder, report| {
                if let Some(tab) = tab(&finishing) {
                    tab.after_operation(folder, report);
                }
            }),
        }
    }

    fn accept_drops(self: &Rc<Self>) {
        for area in [
            self.stack.child_by_name(LIST_PAGE),
            Some(self.grid_scroller.clone().upcast()),
        ]
        .into_iter()
        .flatten()
        {
            area.add_controller(self.background_menu());
            area.add_controller(self.background_click());
            let weak = Rc::downgrade(self);
            area.add_controller(dnd::drop_target(
                &self.runtime,
                Site {
                    resolve: Rc::new(move || {
                        let tab = weak.upgrade()?;
                        (!tab.has_failed()).then(|| Destination::Folder(tab.location()))
                    }),
                    spring: None,
                    edge: None,
                    done: Rc::clone(&self.hooks.done),
                },
            ));
        }
    }

    // A click on empty space selects nothing. It acts on release: a press that
    // turns into a rubber band cancels the click, so the band keeps what it
    // selected.
    fn background_click(self: &Rc<Self>) -> gtk::GestureClick {
        let gesture = gtk::GestureClick::new();
        gesture.set_button(gdk::BUTTON_PRIMARY);
        let weak = Rc::downgrade(self);
        gesture.connect_released(move |gesture, _, x, y| {
            let (Some(tab), Some(area)) = (weak.upgrade(), gesture.widget()) else {
                return;
            };
            if !views::is_empty_space(&area, x, y) {
                return;
            }
            if !keeps_selection(gesture.current_event_state()) {
                tab.selection.unselect_all();
            }
            tab.leave_find();
        });
        gesture
    }

    fn background_menu(self: &Rc<Self>) -> gtk::GestureClick {
        let gesture = gtk::GestureClick::new();
        gesture.set_button(gdk::BUTTON_SECONDARY);
        let weak = Rc::downgrade(self);
        gesture.connect_released(move |gesture, _, x, y| {
            let (Some(tab), Some(widget)) = (weak.upgrade(), gesture.widget()) else {
                return;
            };
            gesture.set_state(gtk::EventSequenceState::Claimed);
            tab.selection.unselect_all();
            tab.leave_find();
            if widget.root().and_then(|root| root.focus()).is_none() {
                tab.request_focus();
            }
            let popover = gtk::Popover::new();
            popover.add_css_class("raf-drop-menu");
            popover.set_parent(&widget);
            menus::at_pointer(&popover, x, y);
            let item = |title: &str, run: Box<dyn Fn()>| menus::item(&popover, title, run);
            let making = Rc::downgrade(&tab);
            let new_folder = item(
                tr("New folder"),
                Box::new(move || {
                    if let Some(tab) = making.upgrade() {
                        tab.new_folder();
                    }
                }),
            );
            let making = Rc::downgrade(&tab);
            let new_file = item(
                tr("New file"),
                Box::new(move || {
                    if let Some(tab) = making.upgrade() {
                        tab.new_file();
                    }
                }),
            );
            new_folder.set_sensitive(false);
            new_file.set_sensitive(false);
            if !tab.has_failed() {
                let location = tab.location();
                let enabling = [new_folder.downgrade(), new_file.downgrade()];
                glib::spawn_future_local(async move {
                    let writable = location
                        .query_info_future(
                            gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE,
                            gio::FileQueryInfoFlags::NONE,
                            glib::Priority::DEFAULT,
                        )
                        .await
                        .is_ok_and(|info| can_write(&info));
                    for button in enabling.iter().filter_map(glib::WeakRef::upgrade) {
                        button.set_sensitive(writable);
                    }
                });
            }
            let pasting = Rc::downgrade(&tab);
            let paste = item(
                tr("Paste"),
                Box::new(move || {
                    if let Some(tab) = pasting.upgrade() {
                        tab.paste();
                    }
                }),
            );
            paste.set_sensitive(clipboard::holds_files(&widget.clipboard()));
            let source = widget.downgrade();
            let terminal = item(
                tr("Open in terminal"),
                Box::new(move || {
                    if let Some(widget) = source.upgrade() {
                        let _ = widget.activate_action("win.open-terminal", None);
                    }
                }),
            );
            let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
            column.append(&new_folder);
            column.append(&new_file);
            column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            column.append(&paste);
            if tab.runtime.config().terminal.menu {
                column.append(&terminal);
            }
            let pages = menus::pages();
            pages.add_named(&column, Some("main"));
            if tab.picker.get().is_none() && !tab.has_failed() {
                let location = tab.location();
                let here = [(location.clone(), "inode/directory".to_string())];
                if let Some(link) =
                    tab.actions_link(&here, &location, Menu::Folder, &pages, &popover)
                {
                    column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
                    column.append(&link);
                }
            }
            popover.set_child(Some(&pages));
            popover.connect_closed(|popover| {
                let popover = popover.clone();
                glib::idle_add_local_once(move || popover.unparent());
            });
            popover.popup();
        });
        gesture
    }

    fn drag_files(&self, position: u32) -> Option<dnd::Dragged> {
        let dragged = self.model.entry_at(position)?;
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let chosen = self.selection.selection();
        let entries: Vec<_> = (0..chosen.size())
            .filter_map(|index| self.model.entry_at(chosen.nth(index as u32)))
            .collect();
        let folders = entries.iter().all(|object| object.entry().is_directory());
        let files = entries.iter().map(|object| self.file_of(object)).collect();
        Some(dnd::Dragged {
            files,
            icon: icon_for(dragged.entry().content_type()),
            folders,
        })
    }

    pub fn selected_entries(&self) -> Vec<(gio::File, bool)> {
        let chosen = self.selection.selection();
        (0..chosen.size())
            .filter_map(|index| self.model.entry_at(chosen.nth(index as u32)))
            .map(|object| (self.file_of(&object), object.entry().is_directory()))
            .collect()
    }

    fn selected_types(&self) -> Vec<String> {
        let chosen = self.selection.selection();
        (0..chosen.size())
            .filter_map(|index| self.model.entry_at(chosen.nth(index as u32)))
            .map(|object| object.entry().content_type().name.to_string())
            .collect()
    }

    fn show_menu(self: &Rc<Self>, position: u32, widget: &gtk::Widget, x: f64, y: f64) {
        if !self.selection.is_selected(position) {
            self.selection.select_item(position, true);
        }
        let chosen = self.selected_entries();
        let folders: Vec<gio::File> = chosen
            .iter()
            .filter(|(_, is_directory)| *is_directory)
            .map(|(file, _)| file.clone())
            .collect();
        let only_folders = !chosen.is_empty() && folders.len() == chosen.len();

        let popover = gtk::Popover::new();
        popover.add_css_class("raf-drop-menu");
        popover.set_parent(widget);
        menus::at_pointer(&popover, x, y);
        let pages = menus::pages();
        let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
        pages.add_named(&column, Some("main"));
        popover.set_child(Some(&pages));
        let button_in = |column: &gtk::Box, title: &str, run: Box<dyn Fn()>| {
            column.append(&menus::item(&popover, title, run));
        };
        let add = |title: &str, run: Box<dyn Fn()>| button_in(&column, title, run);

        let weak = Rc::downgrade(self);
        let opened = self.opened_at(position);
        add(
            tr("Open"),
            Box::new(move || {
                if let (Some(tab), Some(opened)) = (weak.upgrade(), opened.clone()) {
                    tab.open(opened);
                }
            }),
        );
        if self.picker.get().is_none() && !chosen.is_empty() {
            let weak = Rc::downgrade(self);
            let pages = open_with::Pages {
                stack: pages.downgrade(),
                popover: popover.downgrade(),
                failed: Rc::new(move |problem| {
                    if let Some(tab) = weak.upgrade() {
                        tab.show_notice(problem);
                    }
                }),
            };
            let chosen = open_with::Chosen {
                files: chosen.iter().map(|(file, _)| file.clone()).collect(),
                types: self.selected_types(),
            };
            if let Some(row) = pages.add(chosen) {
                column.append(&row);
            }
        }
        if let [folder] = folders.as_slice()
            && only_folders
        {
            let uri = folder.uri().to_string();
            let source = widget.downgrade();
            add(
                tr("Open in new tab"),
                Box::new(move || {
                    if let Some(widget) = source.upgrade() {
                        let _ = widget.activate_action("win.open-in-tab", Some(&uri.to_variant()));
                    }
                }),
            );
            if self.runtime.config().terminal.menu && terminal::local_folder(folder).is_some() {
                let uri = folder.uri().to_string();
                let source = widget.downgrade();
                add(
                    tr("Open in terminal"),
                    Box::new(move || {
                        if let Some(widget) = source.upgrade() {
                            let _ = widget
                                .activate_action("win.open-terminal-in", Some(&uri.to_variant()));
                        }
                    }),
                );
            }
        }
        // The bookmarks file is shared with every app, and a file picker only chooses files.
        if only_folders && self.picker.get().is_none() {
            let all_bookmarked = bookmarks::all_bookmarked(&folders);
            let weak = Rc::downgrade(self);
            let title = if all_bookmarked {
                tr("Remove bookmark")
            } else {
                tr("Add to bookmarks")
            };
            add(
                title,
                Box::new(move || {
                    let Some(tab) = weak.upgrade() else {
                        return;
                    };
                    let count = folders.len();
                    let outcome = if all_bookmarked {
                        bookmarks::remove_bookmarks(&tab.runtime, &folders).map(|()| {
                            crate::diagnostics::log::info(
                                "sidebar",
                                "removed bookmarks",
                                &[("folders", &count)],
                            );
                        })
                    } else {
                        bookmarks::add_bookmarks(&tab.runtime, &folders, None).map(|added| {
                            crate::diagnostics::log::info(
                                "sidebar",
                                "added bookmarks",
                                &[("folders", &count), ("added", &added)],
                            );
                        })
                    };
                    if let Err(problem) = outcome {
                        tab.show_notice(problem);
                    }
                }),
            );
        }
        column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        for (title, action) in [
            (tr("Cut"), "win.cut"),
            (tr("Copy"), "win.copy"),
            (tr("Paste"), "win.paste"),
        ] {
            let source = widget.downgrade();
            add(
                title,
                Box::new(move || {
                    if let Some(widget) = source.upgrade() {
                        let _ = widget.activate_action(action, None);
                    }
                }),
            );
        }
        if let Some(button) = column.last_child() {
            button.set_sensitive(clipboard::holds_files(&widget.clipboard()));
        }
        if !chosen.is_empty() {
            let weak = Rc::downgrade(self);
            add(
                tr("Copy path"),
                Box::new(move || {
                    if let Some(tab) = weak.upgrade() {
                        tab.copy_paths();
                    }
                }),
            );
            let weak = Rc::downgrade(self);
            add(
                tr("Rename"),
                Box::new(move || {
                    if let Some(tab) = weak.upgrade() {
                        tab.rename_selected();
                    }
                }),
            );
        }
        let weak = Rc::downgrade(self);
        add(
            tr("Move to the trash"),
            Box::new(move || {
                if let Some(tab) = weak.upgrade() {
                    tab.trash_selected();
                }
            }),
        );
        let weak = Rc::downgrade(self);
        add(
            tr("Delete permanently…"),
            Box::new(move || {
                if let Some(tab) = weak.upgrade() {
                    tab.delete_selected();
                }
            }),
        );
        if let Some(button) = column.last_child() {
            button.add_css_class("raf-danger");
        }
        let files: Vec<gio::File> = chosen.iter().map(|(file, _)| file.clone()).collect();
        let local = self.location().path().is_some();
        let actions_link = if self.picker.get().is_none() && !files.is_empty() {
            let typed: Vec<(gio::File, String)> =
                files.iter().cloned().zip(self.selected_types()).collect();
            self.actions_link(
                &typed,
                &self.folder_for(&files),
                Menu::Items,
                &pages,
                &popover,
            )
        } else {
            None
        };
        if !files.is_empty() && local {
            column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let compress = gtk::Box::new(gtk::Orientation::Vertical, 2);
            let back = menus::link(tr("Compress"), "pan-start-symbolic", true);
            let returning = pages.downgrade();
            back.connect_clicked(move |_| {
                if let Some(pages) = returning.upgrade() {
                    pages.set_visible_child_name("main");
                }
            });
            compress.append(&back);
            let folder = self.folder_for(&files);
            let name = archive::archive_base(
                &chosen,
                &folder,
                self.runtime.config().compress.name_after_folder,
            );
            let naming = gtk::Entry::new();
            naming.add_css_class("raf-archive-name");
            naming.set_text(&name);
            naming.set_placeholder_text(Some(&name));
            naming.set_tooltip_text(Some(tr("Archive name")));
            naming.update_property(&[gtk::accessible::Property::Label(tr("Archive name"))]);
            compress.append(&naming);
            compress.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let typed = {
                let naming = naming.downgrade();
                let name = name.clone();
                Rc::new(move || {
                    naming
                        .upgrade()
                        .map(|naming| archive::typed_archive_name(&naming.text(), &name))
                        .unwrap_or_else(|| name.clone())
                })
            };
            let mut first_format: Option<glib::WeakRef<gtk::Button>> = None;
            for format in ARCHIVES {
                let weak = Rc::downgrade(self);
                let files = files.clone();
                let folder = folder.clone();
                let typed = typed.clone();
                let available = tools::can_compress(format, false);
                button_in(
                    &compress,
                    format.extension(),
                    Box::new(move || {
                        if let Some(tab) = weak.upgrade() {
                            tab.start_operation(Request::compress(
                                files.clone(),
                                &folder,
                                format,
                                &typed(),
                                None,
                            ));
                        }
                    }),
                );
                if let Some(button) = compress.last_child() {
                    button.set_sensitive(available);
                    if available && first_format.is_none() {
                        first_format = button
                            .downcast_ref::<gtk::Button>()
                            .map(|button| button.downgrade());
                    }
                }
            }
            compress.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            if let Some(first) = first_format.and_then(|button| button.upgrade()) {
                let first = first.downgrade();
                naming.connect_activate(move |_| {
                    if let Some(first) = first.upgrade() {
                        first.emit_clicked();
                    }
                });
            }
            let password_name = typed.clone();
            let weak = Rc::downgrade(self);
            let protected = files.clone();
            let protected_folder = folder.clone();
            button_in(
                &compress,
                tr("With a password…"),
                Box::new(move || {
                    if let Some(tab) = weak.upgrade() {
                        let starter = Rc::downgrade(&tab);
                        archive::ask_password(
                            tab.parent_window().as_ref(),
                            protected.clone(),
                            password_name(),
                            protected_folder.clone(),
                            Rc::new(move |request| {
                                if let Some(tab) = starter.upgrade() {
                                    tab.start_operation(request);
                                }
                            }),
                        );
                    }
                }),
            );
            pages.add_named(&compress, Some("compress"));
            let open = menus::link(tr("Compress"), "pan-end-symbolic", false);
            let focusing = naming.downgrade();
            let opening = pages.downgrade();
            open.connect_clicked(move |_| {
                if let Some(pages) = opening.upgrade() {
                    pages.set_visible_child_name("compress");
                }
                if let Some(naming) = focusing.upgrade() {
                    naming.grab_focus();
                }
            });
            column.append(&open);

            if let Some(formats) = self.extractable(&chosen) {
                let available = formats.iter().all(|format| tools::can_extract(*format));
                let weak = Rc::downgrade(self);
                let here = files.clone();
                let here_folder = folder.clone();
                add(
                    tr("Extract here"),
                    Box::new(move || {
                        if let Some(tab) = weak.upgrade() {
                            tab.extract(here.clone(), &here_folder, None);
                        }
                    }),
                );
                offer_if(&column, available);
                let weak = Rc::downgrade(self);
                let chosen_files = files.clone();
                let start_folder = folder.clone();
                add(
                    tr("Extract to…"),
                    Box::new(move || {
                        if let Some(tab) = weak.upgrade() {
                            tab.extract_to(chosen_files.clone(), &start_folder);
                        }
                    }),
                );
                offer_if(&column, available);
            }

            if let Some(source) = self.convertible(&chosen) {
                let weak = Rc::downgrade(self);
                let folder = folder.clone();
                add(
                    tr("Convert…"),
                    Box::new(move || {
                        if let Some(tab) = weak.upgrade() {
                            let starter = Rc::downgrade(&tab);
                            archive::ask_convert(
                                tab.parent_window().as_ref(),
                                files.clone(),
                                folder.clone(),
                                source,
                                Rc::new(move |request| {
                                    if let Some(tab) = starter.upgrade() {
                                        tab.start_operation(request);
                                    }
                                }),
                            );
                        }
                    }),
                );
                if let Some(button) = column.last_child() {
                    button.set_sensitive(tools::can_convert(source));
                }
            }
        }
        if let Some(link) = actions_link {
            if !local {
                column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            }
            column.append(&link);
        }
        if !chosen.is_empty() {
            column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
            let weak = Rc::downgrade(self);
            add(
                tr("Properties"),
                Box::new(move || {
                    if let Some(tab) = weak.upgrade() {
                        tab.show_properties();
                    }
                }),
            );
        }
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || popover.unparent());
        });
        popover.popup();
    }

    /// The Actions page for `files` with their content types, and the row that opens it.
    fn actions_link(
        self: &Rc<Self>,
        files: &[(gio::File, String)],
        folder: &gio::File,
        menu: Menu,
        pages: &gtk::Stack,
        popover: &gtk::Popover,
    ) -> Option<gtk::Button> {
        let (chosen, types) = actions::Chosen::of(files, folder, menu)?;
        let found = actions::matching(&self.runtime.actions(), &chosen, &types);
        let weak = Rc::downgrade(self);
        let start = Rc::new(move |action: &Action| {
            let Some(tab) = weak.upgrade() else {
                return;
            };
            let notifying = Rc::downgrade(&tab);
            actions::run(
                action,
                &chosen,
                &tab.runtime.config().terminal.command,
                &tab.stack,
                Rc::new(move |notice| {
                    if let Some(tab) = notifying.upgrade() {
                        tab.show_notice(notice);
                    }
                }),
            );
        });
        actions::page(pages, popover, found, start)
    }

    fn convertible(&self, chosen: &[(gio::File, bool)]) -> Option<Source> {
        if chosen.iter().any(|(_, is_directory)| *is_directory) {
            return None;
        }
        let selection = self.selection.selection();
        let mut sources = (0..selection.size())
            .filter_map(|index| self.model.entry_at(selection.nth(index as u32)))
            .filter(|object| self.file_of(object).path().is_some())
            .map(|object| tools::source_of(&object.entry().content_type().name));
        let first = sources.next()??;
        sources.all(|other| other == Some(first)).then_some(first)
    }

    fn extractable(&self, chosen: &[(gio::File, bool)]) -> Option<Vec<Packed>> {
        if chosen.iter().any(|(_, is_directory)| *is_directory) {
            return None;
        }
        let selection = self.selection.selection();
        let formats: Option<Vec<Packed>> = (0..selection.size())
            .filter_map(|index| self.model.entry_at(selection.nth(index as u32)))
            .map(|object| {
                let file = self.file_of(&object);
                file.path()?;
                let name = file.basename()?.to_string_lossy().into_owned();
                tools::packed_of(&name, &object.entry().content_type().name)
            })
            .collect();
        formats.filter(|formats| !formats.is_empty())
    }

    fn extract(
        self: &Rc<Self>,
        files: Vec<gio::File>,
        folder: &gio::File,
        password: Option<Secret>,
    ) {
        let retry = password.is_some();
        let destination = folder.clone();
        self.start_then(
            Request::extract(files, folder, password),
            move |tab, report| {
                if report.locked.is_empty() {
                    return;
                }
                let locked = report.locked.clone();
                let weak = Rc::downgrade(tab);
                archive::ask_extract_password(
                    tab.parent_window().as_ref(),
                    &report.locked,
                    retry,
                    Rc::new(move |secret| {
                        if let Some(tab) = weak.upgrade() {
                            tab.extract(locked.clone(), &destination, Some(secret));
                        }
                    }),
                );
            },
        );
    }

    fn extract_to(self: &Rc<Self>, files: Vec<gio::File>, folder: &gio::File) {
        let dialog = gtk::FileDialog::builder()
            .title(tr("Extract to"))
            .modal(true)
            .initial_folder(folder)
            .build();
        let weak = Rc::downgrade(self);
        dialog.select_folder(
            self.parent_window().as_ref(),
            None::<&gio::Cancellable>,
            move |chosen| {
                if let (Ok(chosen), Some(tab)) = (chosen, weak.upgrade()) {
                    tab.extract(files, &chosen, None);
                }
            },
        );
    }

    fn parent_window(&self) -> Option<gtk::Window> {
        self.stack.root().and_downcast::<gtk::Window>()
    }

    fn start_operation(self: &Rc<Self>, request: Request) {
        self.start_then(request, |_, _| {});
    }

    fn start_then(
        self: &Rc<Self>,
        request: Request,
        then: impl FnOnce(&Rc<Self>, &Report) + 'static,
    ) {
        // A new operation makes an earlier problem old news; leaving it in the status bar would
        // read as if this one failed too.
        if self.notice.replace(None).is_some() {
            self.notify_changed();
        }
        let folder = request
            .destination
            .clone()
            .unwrap_or_else(|| self.location());
        let done = Rc::clone(&self.hooks.done);
        let sources = request.sources.clone();
        let weak = Rc::downgrade(self);
        self.runtime.operations.start(
            request,
            dnd::asker(self.stack.upcast_ref()),
            move |report| {
                done(&folder, report);
                if let Some(tab) = weak.upgrade() {
                    tab.recheck_found(sources.clone());
                    then(&tab, report);
                }
            },
        );
    }

    pub fn new_folder(self: &Rc<Self>) {
        self.make_new(true);
    }

    pub fn new_file(self: &Rc<Self>) {
        self.make_new(false);
    }

    fn make_new(self: &Rc<Self>, is_directory: bool) {
        if self.has_failed() {
            return;
        }
        let folder = self.location();
        let request = if is_directory {
            Request::create_folder(&folder, tr("New folder"))
        } else {
            Request::create(&folder, tr("New file"), Vec::new())
        };
        self.start_then(request, move |tab, report| {
            if let ([made], true) = (report.created.as_slice(), report.failures.is_empty()) {
                edit::ask_rename(
                    tab.parent_window().as_ref(),
                    made.clone(),
                    is_directory,
                    tab.starter(),
                );
            }
        });
    }

    pub fn copy_paths(&self) {
        let files = self.selected_files();
        if files.is_empty() {
            return;
        }
        clipboard::put_text(&self.stack.clipboard(), &clipboard::path_text(&files));
        let count = files.len() as u64;
        self.show_notice(fill(
            tr_n("Copied {count} path", "Copied {count} paths", count),
            &[("count", &count)],
        ));
    }

    pub fn show_properties(&self) {
        let files = self.selected_files();
        if !files.is_empty() {
            crate::ui::properties::show(self.parent_window().as_ref(), files);
        }
    }

    fn starter(self: &Rc<Self>) -> archive::Start {
        let weak = Rc::downgrade(self);
        Rc::new(move |request| {
            if let Some(tab) = weak.upgrade() {
                tab.start_operation(request);
            }
        })
    }

    fn selected_files(&self) -> Vec<gio::File> {
        self.selected_entries()
            .into_iter()
            .map(|(file, _)| file)
            .collect()
    }

    pub fn rename_selected(self: &Rc<Self>) {
        match self.selected_entries().as_slice() {
            [] => {}
            [(file, is_directory)] => edit::ask_rename(
                self.parent_window().as_ref(),
                file.clone(),
                *is_directory,
                self.starter(),
            ),
            chosen => crate::ui::bulk::ask_rename_all(
                self.parent_window().as_ref(),
                chosen.to_vec(),
                self.starter(),
            ),
        }
    }

    pub fn trash_selected(self: &Rc<Self>) {
        let files = self.selected_files();
        if files.is_empty() {
            return;
        }
        // Items already in the trash cannot go to the trash again; the only way on is to
        // delete them, so Delete asks for that instead of failing with "not supported".
        if files.iter().all(|file| file.has_uri_scheme("trash")) {
            edit::ask_delete(self.parent_window().as_ref(), files, self.starter());
            return;
        }
        self.start_operation(Request::trash(files));
    }

    pub fn delete_selected(self: &Rc<Self>) {
        let files = self.selected_files();
        if !files.is_empty() {
            edit::ask_delete(self.parent_window().as_ref(), files, self.starter());
        }
    }

    pub fn ask_empty_trash(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = trash_contents().await;
            let Some(tab) = weak.upgrade() else {
                return;
            };
            match found {
                Ok(files) if files.is_empty() => {}
                Ok(found) => {
                    let (files, kept): (Vec<gio::File>, Vec<Option<PathBuf>>) =
                        found.into_iter().unzip();
                    let drives = trash_drives(&kept);
                    let parent = tab.parent_window();
                    edit::ask_empty_trash(parent.as_ref(), files, &drives, tab.starter());
                }
                Err(error) => tab.show_notice(error.message().to_string()),
            }
        });
    }

    fn refresh_trash_bar(&self) {
        let trash = self
            .folder()
            .filter(|folder| folder.location().equal(&gio::File::for_uri("trash:///")));
        self.trash_bar.set_visible(
            self.picker.get().is_none() && trash.as_ref().is_some_and(|folder| folder.len() > 0),
        );
        self.empty_trash
            .set_sensitive(trash.is_some_and(|folder| !folder.is_loading()));
    }

    pub fn copy_selected(&self, cut: bool) {
        let files = self.selected_files();
        if files.is_empty() {
            return;
        }
        clipboard::put(&self.stack.clipboard(), &files, cut);
        let count = files.len() as u64;
        let notice = if cut {
            tr_n("Cut {count} item", "Cut {count} items", count)
        } else {
            tr_n("Copied {count} item", "Copied {count} items", count)
        };
        self.show_notice(fill(notice, &[("count", &count)]));
    }

    pub fn paste(self: &Rc<Self>) {
        let board = self.stack.clipboard();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some((files, cut)) = clipboard::take(&board).await else {
                return;
            };
            let Some(tab) = weak.upgrade() else {
                return;
            };
            let folder = tab.location();
            let kind = if cut { Kind::Move } else { Kind::Copy };
            if !operations::can_drop_into(&files, &folder, kind) {
                tab.show_notice(tr("A folder cannot go inside itself").to_string());
                return;
            }
            if cut {
                if operations::only_in(&files, &folder) {
                    return;
                }
                let _ = board.set_content(None::<&gtk::gdk::ContentProvider>);
            }
            tab.start_operation(Request::new(kind, files, &folder));
        });
    }

    fn folder_at(&self, position: u32) -> Option<gio::File> {
        let object = self.model.entry_at(position)?;
        object.entry().is_directory().then(|| self.file_of(&object))
    }

    pub fn after_operation(self: &Rc<Self>, folder: &gio::File, report: &Report) {
        let focus = self.stack.root().and_then(|root| root.focus());
        let strayed = focus
            .is_none_or(|widget| !widget.is_ancestor(&self.stack) && !widget.is::<gtk::Text>());
        if strayed && self.active.get() && self.stack.is_mapped() {
            self.request_focus();
        }
        if self.is_searching() {
            let touched = report
                .created
                .iter()
                .chain(report.moved.iter().flat_map(|(from, to)| [from, to]))
                .chain(report.trashed.iter())
                .chain(report.restored.iter())
                .cloned()
                .collect();
            self.recheck_found(touched);
        } else if folder.equal(&self.location()) {
            let names: Vec<OsString> = report
                .created
                .iter()
                .chain(report.moved.iter().map(|(_, to)| to))
                .chain(report.restored.iter())
                .filter(|file| file.parent().is_some_and(|parent| parent.equal(folder)))
                .filter_map(|file| file.basename().map(OsString::from))
                .collect();
            if !names.is_empty() {
                self.select_arrivals(names);
            }
        }
        if let Some(first) = report.failures.first() {
            let more = report.failures.len() - 1;
            let notice = if more > 0 {
                fill(
                    tr("{first} (and {count} more)"),
                    &[("first", first), ("count", &more)],
                )
            } else {
                first.clone()
            };
            self.show_notice(notice);
        }
    }

    pub fn select_arrivals(&self, names: Vec<OsString>) {
        self.selection.unselect_all();
        self.pending_selection.replace(names);
        self.arrivals_until.set(Some(Instant::now() + ARRIVAL_WAIT));
        self.select_pending();
    }

    fn connect_list_signals(self: &Rc<Self>) {
        self.column_view.connect_activate(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |_, position| tab.activate(position)
        ));
        self.column_view.add_controller(self.key_controller());
        if let Some(sorter) = self.column_view.sorter() {
            sorter.connect_changed(glib::clone!(
                #[weak(rename_to = tab)]
                self,
                move |_, _| tab.adopt_column_sort()
            ));
        }
        let mut child = self.column_view.first_child();
        while let Some(widget) = child {
            if widget.is::<gtk::ListBase>() {
                self.follow_band(&widget, || 1);
            }
            child = widget.next_sibling();
        }
        self.selection.connect_selection_changed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |_, position, count| {
                tab.keep_one_selected(position, count);
                tab.notice.replace(None);
                tab.notify_changed();
            }
        ));
    }

    fn follow_band(self: &Rc<Self>, list: &gtk::Widget, across: impl Fn() -> u32 + 'static) {
        let hooks = Rc::clone(&self.hooks);
        let shown_in = list.downgrade();
        let items = move || {
            let list = shown_in.upgrade();
            list.map_or_else(Vec::new, |list| hooks.cells.of(&list))
        };
        let changed = glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |count: Option<u64>| {
                // A picker for one file keeps one, however many the band covers.
                let most = if tab.picks_one() { 1 } else { u64::MAX };
                tab.band.set(count.map(|count| count.min(most)));
                tab.notify_changed();
            }
        );
        band::follow(list, &self.selection, items, across, changed);
    }

    fn key_controller(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| tab.handle_key(key, modifiers)
        ));
        keys
    }

    fn empty_view_keys(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                if tab.stack.has_focus() {
                    tab.handle_key(key, modifiers)
                } else {
                    glib::Propagation::Proceed
                }
            }
        ));
        keys
    }

    fn zoom_controller(self: &Rc<Self>) -> gtk::EventControllerScroll {
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        scroll.connect_scroll(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |scroll, _, dy| {
                if !tab.runtime.config().view.wheel_zoom
                    || !scroll
                        .current_event_state()
                        .contains(gdk::ModifierType::CONTROL_MASK)
                {
                    return glib::Propagation::Proceed;
                }
                tab.zoom(-dy as i32);
                glib::Propagation::Stop
            }
        ));
        scroll
    }

    fn zoom(self: &Rc<Self>, steps: i32) {
        let mut config = (*self.runtime.config()).clone();
        let view_mode = self.view_mode.get();
        let size = match view_mode {
            ViewMode::List => &mut config.view.list_icon_size,
            ViewMode::Grid => &mut config.view.grid_icon_size,
        };
        let (key, zoomed) = zoomed_icon_size(view_mode, *size, steps);
        if zoomed == *size {
            return;
        }
        *size = zoomed;
        self.runtime.replace_config(config);
        let _ = self.stack.activate_action("app.restyle", None);
        {
            let mut keys = self.zoomed_keys.borrow_mut();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let save = glib::timeout_add_local_once(
            ZOOM_SAVE_DELAY,
            glib::clone!(
                #[strong(rename_to = tab)]
                self,
                move || tab.save_zoom()
            ),
        );
        if let Some(earlier) = self.zoom_save.replace(Some(save)) {
            earlier.remove();
        }
    }

    fn save_zoom(&self) {
        self.zoom_save.take();
        let config = self.runtime.config();
        for key in self.zoomed_keys.take() {
            let size = match key {
                LIST_ICON_SIZE => config.view.list_icon_size,
                _ => config.view.grid_icon_size,
            };
            if let Err(problem) = store::set(&config_file(), key, &size.to_string()) {
                self.show_notice(problem);
            }
        }
    }

    fn grid_view(self: &Rc<Self>) -> &gtk::GridView {
        self.grid_view.get_or_init(|| {
            let grid = views::build_grid_view(&self.runtime, &self.hooks);
            grid.connect_activate(glib::clone!(
                #[weak(rename_to = tab)]
                self,
                move |_, position| tab.activate(position)
            ));
            grid.add_controller(self.key_controller());
            self.grid_scroller.set_child(Some(&grid));
            let across = grid.downgrade();
            self.follow_band(grid.upcast_ref(), move || {
                across.upgrade().map_or(1, |grid| grid.max_columns())
            });
            grid
        })
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn connect_changed(&self, callback: impl Fn() + 'static) {
        self.changed.replace(Some(Rc::new(callback)));
    }

    fn notify_changed(&self) {
        self.refresh_trash_bar();
        let callback = self.changed.borrow().clone();
        if let Some(callback) = callback {
            callback();
        }
    }

    fn folder(&self) -> Option<Rc<Folder>> {
        self.subscription
            .borrow()
            .as_ref()
            .map(|subscription| Rc::clone(&subscription.folder))
    }

    pub fn location(&self) -> gio::File {
        self.folder().map_or_else(
            || self.runtime.home.clone(),
            |folder| folder.location().clone(),
        )
    }

    pub fn view_mode(&self) -> ViewMode {
        self.view_mode.get()
    }

    pub fn sort_spec(&self) -> SortSpec {
        self.model.sort_spec()
    }

    pub fn show_hidden(&self) -> bool {
        self.model.show_hidden()
    }

    pub fn is_loading(&self) -> bool {
        self.is_connecting() || self.folder().is_some_and(|folder| folder.is_loading())
    }

    fn is_connecting(&self) -> bool {
        self.connection.borrow().is_some()
    }

    pub fn has_failed(&self) -> bool {
        self.folder()
            .is_some_and(|folder| matches!(folder.state(), LoadState::Failed(_)))
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.borrow().is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.borrow().is_empty()
    }

    pub fn can_go_up(&self) -> bool {
        self.location().has_parent(gio::File::NONE)
    }

    pub fn title(&self) -> String {
        short_title(&self.location())
    }

    pub fn status_text(&self) -> String {
        if let Some(notice) = self.notice.borrow().as_ref() {
            return notice.clone();
        }
        let shown = self.model.n_items();
        let selected = self
            .band
            .get()
            .unwrap_or_else(|| self.selection.selection().size());
        let values: [(&str, &dyn std::fmt::Display); 2] =
            [("count", &shown), ("selected", &selected)];
        if let Some(search) = self.search.borrow().as_ref() {
            let text = if search.running {
                tr_n(
                    "Searching… {count} item found · Esc goes back",
                    "Searching… {count} items found · Esc goes back",
                    shown.into(),
                )
            } else {
                tr_n(
                    "{count} item found for “{text}” · Esc goes back",
                    "{count} items found for “{text}” · Esc goes back",
                    shown.into(),
                )
            };
            return fill(text, &[("count", &shown), ("text", &search.text.as_str())]);
        }
        let filter = self.filter.borrow();
        if !filter.is_empty() {
            let text = tr_n(
                "{count} item matches “{filter}” · Esc shows all",
                "{count} items match “{filter}” · Esc shows all",
                shown.into(),
            );
            return fill(text, &[("count", &shown), ("filter", &filter.as_str())]);
        }
        let text = match self.folder().map(|folder| folder.state()) {
            Some(LoadState::Failed(_)) => return String::new(),
            Some(LoadState::Loading) => tr_n(
                "Loading… {count} item",
                "Loading… {count} items",
                shown.into(),
            ),
            _ if selected > 0 => tr_n(
                "{selected} of {count} item selected",
                "{selected} of {count} items selected",
                shown.into(),
            ),
            _ => tr_n("{count} item", "{count} items", shown.into()),
        };
        fill(text, &values)
    }

    fn unsubscribe(&self) {
        if let Some(subscription) = self.subscription.take() {
            subscription.folder.unobserve(subscription.observer);
        }
    }

    fn show_folder(self: &Rc<Self>, location: &gio::File, selection: Vec<OsString>) {
        self.drop_search();
        self.unsubscribe();
        self.stop_connecting();
        let folder = self.runtime.folders.open(location);
        self.filter.borrow_mut().clear();
        self.asked_for.replace(selection.clone());
        if self.model.is_filtered() {
            self.model.set_filter(self.shown_filter(), &[]);
        }
        self.stack.set_focusable(false);
        let observer = folder.observe(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |event| tab.handle_folder_event(event)
        ));
        self.subscription.replace(Some(Subscription {
            folder: Rc::clone(&folder),
            observer,
        }));
        let (view_mode, spec) = self.look_for(location);
        self.model
            .configure(spec, self.show_hidden(), &folder.entries());
        views::show_sort(&self.column_view, spec);
        if view_mode != self.view_mode() {
            self.set_view_mode(view_mode);
        }
        self.runtime.folders.trim();

        self.pending_selection.replace(selection);
        self.close_find();
        self.notice.replace(None);
        self.wants_focus.set(true);
        self.awaits_first_rows.set(timing::is_enabled());
        self.mark_first_rows();
        if !folder.is_loading() {
            self.mark_loaded();
        }
        self.refresh_page();
        self.select_pending();
        self.focus_view();
        self.notify_changed();
    }

    fn mark_first_rows(&self) {
        if self.awaits_first_rows.get() && self.model.n_items() > 0 {
            self.awaits_first_rows.set(false);
            timing::mark("first-rows-inserted");
            timing::mark_after_next_paint(&self.stack, "first-rows-frame".to_string());
        }
    }

    fn mark_loaded(&self) {
        if timing::is_enabled() {
            timing::mark(&format!("load-complete-{}", self.model.n_items()));
            timing::mark_after_next_paint(
                &self.stack,
                format!("load-complete-frame-{}", self.model.n_items()),
            );
        }
    }

    fn handle_folder_event(self: &Rc<Self>, event: &FolderEvent) {
        if self.is_searching() && !matches!(event, FolderEvent::StateChanged) {
            return;
        }
        match event {
            FolderEvent::Reset => self.model.reset(&[]),
            FolderEvent::Appended(batch) => {
                self.model.append(batch);
                self.mark_first_rows();
                self.select_pending();
                self.focus_view();
            }
            FolderEvent::Removed(object) => self.model.remove(object),
            FolderEvent::Replaced { old, new } => {
                self.model.remove(old);
                self.model.append(std::slice::from_ref(*new));
            }
            FolderEvent::StateChanged => {
                self.connect_failure.replace(None);
                self.connect_if_unmounted();
                self.refresh_page();
                let awaiting = self
                    .arrivals_until
                    .get()
                    .is_some_and(|until| Instant::now() < until);
                if !self.is_loading() && !awaiting {
                    self.pending_selection.borrow_mut().clear();
                    self.mark_loaded();
                }
            }
        }
        self.notify_changed();
    }

    fn stop_connecting(&self) {
        if let Some(cancellable) = self.connection.take() {
            cancellable.cancel();
        }
        self.connect_tried.set(false);
        self.connect_failure.replace(None);
    }

    fn connect_if_unmounted(self: &Rc<Self>) {
        let Some(folder) = self.folder() else {
            return;
        };
        if !self.runtime.config().network.auto_connect
            || !folder.needs_mount()
            || self.connect_tried.get()
            || self.is_connecting()
        {
            return;
        }
        let Some(window) = self.parent_window() else {
            return;
        };
        self.connect_tried.set(true);
        let attempt = Attempt::start(
            &window,
            MOUNT_TIMEOUT,
            self.runtime.config().network.own_dialogs,
        );
        let (operation, cancellable) = (attempt.operation.clone(), attempt.cancellable.clone());
        self.connection.replace(Some(cancellable.clone()));
        let tab = Rc::downgrade(self);
        let started = cancellable.clone();
        folder.location().mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&operation),
            Some(&cancellable),
            move |result| {
                let timed_out = attempt.finish();
                if let Some(tab) = tab.upgrade() {
                    tab.finish_connecting(&started, outcome_of(&result, timed_out));
                }
            },
        );
    }

    fn finish_connecting(&self, started: &gio::Cancellable, outcome: Outcome) {
        let current = self
            .connection
            .borrow()
            .as_ref()
            .is_some_and(|cancellable| cancellable == started);
        if !current {
            return;
        }
        self.connection.replace(None);
        let address = display_location(&self.location());
        let values: [(&str, &dyn std::fmt::Display); 1] = [("address", &address)];
        let what = noop("Could not connect to {address}");
        let waited = noop("no answer after {seconds} s");
        let seconds = MOUNT_TIMEOUT.as_secs();
        let (logged, shown) = match outcome {
            Outcome::Connected => {
                if let Some(folder) = self.folder() {
                    self.wants_focus.set(true);
                    self.runtime.folders.reload(&folder);
                }
                self.refresh_page();
                self.notify_changed();
                return;
            }
            Outcome::Cancelled => {
                let cancelled = noop("Connecting to {address} was cancelled.");
                (fill(cancelled, &values), fill(tr(cancelled), &values))
            }
            Outcome::TimedOut => (
                format!(
                    "{}: {}",
                    fill(what, &values),
                    fill(waited, &[("seconds", &seconds)])
                ),
                format!(
                    "{}: {}",
                    fill(tr(what), &values),
                    fill(tr(waited), &[("seconds", &seconds)])
                ),
            ),
            Outcome::Failed(reason) => (
                format!("{}: {reason}", fill(what, &values)),
                format!("{}: {reason}", fill(tr(what), &values)),
            ),
        };
        crate::diagnostics::log::warn("mount", &logged, &[("uri", &address)]);
        self.connect_failure.replace(Some(shown));
        self.refresh_page();
        self.notify_changed();
    }

    fn refresh_page(&self) {
        let connecting = self.is_connecting();
        self.connecting_spinner.set_spinning(connecting);
        if connecting {
            let address = display_location(&self.location());
            self.connecting.set_text(&fill(
                tr("Connecting to {address}…"),
                &[("address", &address)],
            ));
            self.stack.set_visible_child_name(CONNECTING_PAGE);
            return;
        }
        let failure = match self.folder().map(|folder| folder.state()) {
            Some(LoadState::Failed(reason)) => {
                Some(self.connect_failure.borrow().clone().unwrap_or(reason))
            }
            _ => None,
        };
        let page = match (&failure, self.view_mode.get()) {
            (Some(_), _) => MESSAGE_PAGE,
            (None, ViewMode::List) => LIST_PAGE,
            (None, ViewMode::Grid) => GRID_PAGE,
        };
        self.message
            .set_text(failure.as_deref().unwrap_or_default());
        self.stack.set_visible_child_name(page);
    }

    fn scroll_to(&self, position: u32, flags: gtk::ListScrollFlags) {
        match (self.view_mode.get(), self.grid_view.get()) {
            (ViewMode::Grid, Some(grid)) => grid.scroll_to(position, flags, None),
            _ => self.column_view.scroll_to(position, None, flags, None),
        }
    }

    fn select_pending(&self) {
        let wanted = self.pending_selection.take();
        if wanted.is_empty() {
            return;
        }
        let nothing_selected_yet = self.selection.selection().is_empty();
        let mut missing = Vec::new();
        let mut focused = !nothing_selected_yet;
        for file_name in wanted {
            match self.model.position_of_name(&file_name) {
                Some(position) if !focused => {
                    focused = true;
                    let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
                    self.scroll_to(position, flags);
                }
                Some(position) => {
                    self.selection.select_item(position, false);
                }
                None => missing.push(file_name),
            }
        }
        let awaiting = self
            .arrivals_until
            .get()
            .is_some_and(|until| Instant::now() < until);
        if self.is_loading() || awaiting {
            self.pending_selection.replace(missing);
        }
    }

    pub fn focus_view(&self) {
        if !self.wants_focus.get() || !self.stack.is_mapped() {
            return;
        }
        let focused = match (self.view_mode.get(), self.grid_view.get()) {
            (ViewMode::Grid, Some(grid)) => grid.grab_focus(),
            _ => self
                .column_view
                .last_child()
                .is_some_and(|rows| rows.grab_focus()),
        };
        if focused && self.model.n_items() > 0 {
            self.wants_focus.set(false);
        }
    }

    pub fn set_active(&self, active: bool) {
        self.active.set(active);
        if !active {
            self.wants_focus.set(false);
        }
    }

    pub fn request_focus(&self) {
        self.wants_focus.set(true);
        self.focus_view();
    }

    pub fn leave_focus(&self) {
        self.wants_focus.set(false);
    }

    pub fn choose_view_mode(self: &Rc<Self>, mode: ViewMode) {
        if mode == self.view_mode() {
            return;
        }
        self.set_view_mode(mode);
        if self.remembers_looks() {
            self.runtime.looks.set_view(&self.location(), mode);
        }
    }

    /// Whether a view or sorting chosen now belongs to the folder. Choices
    /// made while a search is open are about the results, not the folder.
    fn remembers_looks(&self) -> bool {
        self.runtime.config().view.remember_folders && !self.is_searching()
    }

    fn look_for(&self, location: &gio::File) -> (ViewMode, SortSpec) {
        if self.runtime.config().view.remember_folders {
            starting_look(&self.runtime, location)
        } else {
            (self.view_mode(), self.sort_spec())
        }
    }

    fn set_view_mode(self: &Rc<Self>, mode: ViewMode) {
        match mode {
            ViewMode::List => {
                if let Some(grid) = self.grid_view.get() {
                    grid.set_model(None::<&gtk::MultiSelection>);
                }
                self.column_view.set_model(Some(&self.selection));
            }
            ViewMode::Grid => {
                self.column_view.set_model(None::<&gtk::MultiSelection>);
                self.grid_view().set_model(Some(&self.selection));
            }
        }
        self.view_mode.set(mode);
        self.refresh_page();
        crate::service::memory::release_soon();
        self.request_focus();
        self.notify_changed();
    }

    fn reconfigure(self: &Rc<Self>, spec: SortSpec, show_hidden: bool) {
        let found = self.search.borrow().as_ref().map(|search| {
            (
                search.found.clone(),
                search.show_hidden,
                search.text.clone(),
            )
        });
        let folder = self.folder();
        match (&found, &folder) {
            (Some((found, _, _)), _) => self.model.configure(spec, show_hidden, found),
            (None, Some(folder)) => self.model.configure(spec, show_hidden, &folder.entries()),
            (None, None) => self.model.configure(spec, show_hidden, &[]),
        }
        if let Some((_, searched_hidden, text)) = found
            && searched_hidden != show_hidden
        {
            self.start_search(&text);
        }
        self.notify_changed();
    }

    pub fn set_show_hidden(self: &Rc<Self>, show_hidden: bool) {
        self.reconfigure(self.model.sort_spec(), show_hidden);
        if self.is_searching() {
            self.search_entry.grab_focus();
            self.search_entry.set_position(-1);
        } else {
            self.request_focus();
        }
    }

    pub fn apply_config(self: &Rc<Self>, previous: &Config, current: &Config) {
        thumbnails::set_shown(current.view.thumbnails);
        if previous.view.typing != current.view.typing {
            self.close_find();
            if !self.filter.borrow().is_empty() {
                self.clear_filter();
            }
        }
        let (view_mode, spec) = starting_look(&self.runtime, &self.location());
        if previous.view.default != current.view.default {
            self.set_view_mode(view_mode);
        }
        let listing_changed = previous.sort_spec() != current.sort_spec()
            || previous.view.show_hidden != current.view.show_hidden;
        if listing_changed {
            self.reconfigure(spec, current.view.show_hidden);
            views::show_sort(&self.column_view, spec);
        }
    }

    fn adopt_column_sort(self: &Rc<Self>) {
        let Some((key, order)) = views::chosen_sort(&self.column_view) else {
            return;
        };
        let spec = SortSpec {
            key,
            order,
            ..self.model.sort_spec()
        };
        if spec != self.model.sort_spec() {
            self.reconfigure(spec, self.model.show_hidden());
            self.request_focus();
            if self.remembers_looks() {
                self.runtime.looks.set_sort(&self.location(), key, order);
            }
            if !self.runtime.config().sort.keep_scroll {
                return;
            }
            let view = &self.column_view;
            if let Some(adjustment) = view.vadjustment() {
                let value = adjustment.value();
                view.measure(gtk::Orientation::Vertical, view.width());
                view.size_allocate(&gdk::Rectangle::new(0, 0, view.width(), view.height()), -1);
                adjustment.set_value(value);
            }
        }
    }

    fn name_within(&self, location: &gio::File) -> Vec<OsString> {
        let current = self.location();
        match (current.parent(), current.basename()) {
            (Some(parent), Some(name)) if parent.equal(location) => vec![name.into_os_string()],
            _ => Vec::new(),
        }
    }

    pub fn navigate(self: &Rc<Self>, location: &gio::File) {
        self.navigate_and_select(location, self.name_within(location));
    }

    pub fn navigate_and_select(self: &Rc<Self>, location: &gio::File, selection: Vec<OsString>) {
        let current = self.location();
        if !current.equal(location) {
            self.back.borrow_mut().push(current);
            self.forward.borrow_mut().clear();
        }
        self.show_folder(location, selection);
    }

    pub fn replace_location(self: &Rc<Self>, location: &gio::File, selection: Vec<OsString>) {
        let unchanged = self.look_for(location) == (self.view_mode(), self.sort_spec());
        if selection.is_empty() && self.location().equal(location) && unchanged {
            return;
        }
        self.show_folder(location, selection);
    }

    pub fn go_back(self: &Rc<Self>) {
        let Some(previous) = self.back.borrow_mut().pop() else {
            return;
        };
        self.forward.borrow_mut().push(self.location());
        let selection = self.name_within(&previous);
        self.show_folder(&previous, selection);
    }

    pub fn go_forward(self: &Rc<Self>) {
        let Some(next) = self.forward.borrow_mut().pop() else {
            return;
        };
        self.back.borrow_mut().push(self.location());
        self.show_folder(&next, Vec::new());
    }

    pub fn go_up(self: &Rc<Self>) {
        if let Some(parent) = self.location().parent() {
            self.navigate(&parent);
        }
    }

    pub fn reload(&self) {
        if self.is_connecting() {
            return;
        }
        self.connect_tried.set(false);
        self.connect_failure.replace(None);
        if let Some(folder) = self.folder() {
            self.wants_focus.set(true);
            self.runtime.folders.reload(&folder);
        }
    }

    pub fn retranslate(&self) {
        self.search_entry
            .set_placeholder_text(Some(tr("Search here and in every folder below")));
        self.empty_trash.set_label(tr("Empty the trash…"));
        self.label_find();
        views::retranslate(&self.column_view);
    }

    pub fn show_notice(&self, notice: String) {
        self.notice.replace(Some(notice));
        self.notify_changed();
    }

    fn activate(self: &Rc<Self>, position: u32) {
        if let Some(opened) = self.opened_at(position) {
            self.open(opened);
        }
    }

    fn opened_at(&self, position: u32) -> Option<(gio::File, bool, String)> {
        let object = self.model.entry_at(position)?;
        let entry = object.entry();
        Some((
            self.file_of(&object),
            entry.is_directory(),
            entry.display_name().into_owned(),
        ))
    }

    fn open(self: &Rc<Self>, (target, is_directory, name): (gio::File, bool, String)) {
        if is_directory {
            self.navigate(&target);
            return;
        }
        if let Some(picker) = self.picker.get() {
            picker.open(&target);
            return;
        }
        let launch_context = gdk::Display::default().map(|display| display.app_launch_context());
        if let Some(context) = &launch_context {
            crate::service::renderer::restore_launch_environment(context);
            crate::service::scope::watch_launches(context);
        }
        gio::AppInfo::launch_default_for_uri_async(
            &target.uri(),
            launch_context.as_ref(),
            gio::Cancellable::NONE,
            glib::clone!(
                #[weak(rename_to = tab)]
                self,
                move |outcome| {
                    if let Err(error) = outcome {
                        tab.show_notice(fill(
                            tr("Could not open {name}: {reason}"),
                            &[("name", &name), ("reason", &error.message())],
                        ));
                    }
                }
            ),
        );
    }

    fn connect_find_signals(self: &Rc<Self>) {
        self.find_entry.connect_changed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |entry| {
                if !tab.find_box.is_visible() {
                    return;
                }
                if tab.filters_typing() {
                    tab.filter.replace(entry.text().trim_start().to_string());
                    tab.apply_filter();
                } else {
                    tab.find(&entry.text());
                }
                // An empty box would eat the next Backspace, which should go up a folder.
                if entry.text().is_empty() {
                    tab.close_find();
                }
            }
        ));
        self.find_entry.connect_activate(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |_| {
                let chosen = tab.selection.selection();
                if tab.filter.borrow().is_empty() {
                    tab.close_find();
                }
                if !chosen.is_empty() {
                    tab.activate(chosen.minimum());
                }
            }
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                match key {
                    gdk::Key::Escape => {
                        tab.close_find();
                        if !tab.filter.borrow().is_empty() {
                            tab.clear_filter();
                        }
                    }
                    gdk::Key::Down | gdk::Key::KP_Down => tab.step_find(typeahead::Step::Next),
                    gdk::Key::Up | gdk::Key::KP_Up => tab.step_find(typeahead::Step::Previous),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            }
        ));
        self.find_entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |focus| {
                // Closing moves the focus, which GTK does not allow while it is moving it.
                let focus = focus.clone();
                glib::idle_add_local_once(move || {
                    if !focus.contains_focus() {
                        tab.dismiss_find();
                    }
                });
            }
        ));
        self.find_entry.add_controller(focus);
    }

    fn open_find(self: &Rc<Self>, character: char) {
        self.wants_focus.set(false);
        self.find_entry.set_text(&character.to_string());
        self.show_find_box();
        self.find_entry.grab_focus_without_selecting();
        self.find_entry.set_position(-1);
        self.step_find(typeahead::Step::Next);
    }

    fn open_filter(self: &Rc<Self>, text: &str) {
        self.wants_focus.set(false);
        self.show_find_box();
        self.find_entry.grab_focus_without_selecting();
        self.find_entry.set_text(text);
        self.find_entry.set_position(-1);
    }

    fn show_find_box(&self) {
        self.label_find();
        self.find_box.set_visible(true);
        // The box floats over the files; shrinking them by its height keeps the last row and
        // the selected match from hiding under it.
        let (_, height, _, _) = self.find_box.measure(gtk::Orientation::Vertical, -1);
        self.stack.set_margin_bottom(height);
    }

    /// Names the box after what typing does, for screen readers and as its placeholder.
    fn label_find(&self) {
        let label = if self.filters_typing() {
            tr("Filter")
        } else {
            tr("Find by name")
        };
        self.find_entry.set_placeholder_text(Some(label));
        self.find_entry
            .update_property(&[gtk::accessible::Property::Label(label)]);
    }

    /// Closes the box unless it holds a filter, which stays in force until Esc.
    fn dismiss_find(&self) {
        if self.filter.borrow().is_empty() {
            self.close_find();
        }
    }

    fn close_find(&self) {
        if !self.find_box.is_visible() {
            return;
        }
        let had_focus = self.find_focus().is_some();
        self.find_box.set_visible(false);
        self.stack.set_margin_bottom(0);
        self.find_entry.set_text("");
        if had_focus {
            self.request_focus();
            let chosen = self.selection.selection();
            if !chosen.is_empty() {
                self.scroll_to(chosen.minimum(), gtk::ListScrollFlags::FOCUS);
            }
        }
    }

    fn leave_find(&self) {
        if self.find_focus().is_some() {
            self.request_focus();
        }
        self.dismiss_find();
    }

    fn find_focus(&self) -> Option<gtk::Widget> {
        let focus = self.find_entry.root()?.focus()?;
        focus.is_ancestor(&self.find_entry).then_some(focus)
    }

    fn find(&self, typed: &str) {
        self.select_found(typeahead::next_match(
            self.model.n_items() as usize,
            |index| self.model.sort_key_at(index),
            typed,
            self.chosen_index(),
        ));
    }

    fn step_find(self: &Rc<Self>, step: typeahead::Step) {
        let count = self.model.n_items() as usize;
        let current = self.chosen_index();
        self.select_found(if self.filters_typing() {
            typeahead::step(count, current, step)
        } else {
            typeahead::step_match(
                count,
                |index| self.model.sort_key_at(index),
                &self.find_entry.text(),
                current,
                step,
            )
        });
    }

    fn chosen_index(&self) -> Option<usize> {
        let chosen = self.selection.selection();
        (!chosen.is_empty()).then(|| chosen.minimum() as usize)
    }

    fn select_found(&self, found: Option<usize>) {
        if let Some(position) = found.and_then(|index| u32::try_from(index).ok()) {
            // Without FOCUS, so that the keys keep going to the entry.
            self.scroll_to(position, gtk::ListScrollFlags::SELECT);
        }
    }

    fn handle_key(
        self: &Rc<Self>,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let chord = gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK;
        if modifiers.intersects(chord) {
            return glib::Propagation::Proceed;
        }
        if key == gdk::Key::Escape {
            return self.escape();
        }
        let searching = self.is_searching() || self.search_bar.is_search_mode();
        if self.filters_typing() {
            return self.handle_filter_key(key);
        }
        if key == gdk::Key::BackSpace {
            if !searching {
                self.go_up();
            }
            return glib::Propagation::Stop;
        }
        match key.to_unicode() {
            Some(character)
                if !character.is_control()
                    && !character.is_whitespace()
                    && self.model.n_items() > 0 =>
            {
                self.open_find(character);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn handle_filter_key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        let mut text = self.filter.borrow().clone();
        if key == gdk::Key::BackSpace {
            if text.pop().is_some() {
                self.open_filter(&text);
            } else {
                self.go_up();
            }
            return glib::Propagation::Stop;
        }
        match key.to_unicode() {
            Some(character)
                if !character.is_control() && !(text.is_empty() && character.is_whitespace()) =>
            {
                text.push(character);
                self.open_filter(&text);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn escape(self: &Rc<Self>) -> glib::Propagation {
        self.close_find();
        let state = Escaping {
            filtered: self.filters_typing() && !self.filter.borrow().is_empty(),
            searching: self.is_searching() || self.search_bar.is_search_mode(),
            picking: self.picker.get().is_some(),
            selected: !self.selection.selection().is_empty(),
        };
        match escape_step(state) {
            Escape::ClearFilter => self.clear_filter(),
            Escape::CloseSearch => self.close_search(),
            Escape::Deselect => {
                self.selection.unselect_all();
            }
            Escape::PassOn => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn chosen_name(&self) -> Option<OsString> {
        let chosen = self.selection.selection();
        if chosen.is_empty() {
            return None;
        }
        let object = self.model.entry_at(chosen.minimum())?;
        Some(object.entry().file_name().to_os_string())
    }

    fn shown_filter(&self) -> Option<Filter> {
        let wanted = typeahead::loosened(&self.filter.borrow());
        let is_typed = !wanted.is_empty();
        let typed = move |entry: &Entry| {
            wanted.is_empty() || typeahead::contains_loosely(&entry.display_name(), &wanted)
        };
        if let Some(picker) = self.picker.get() {
            let picker = Rc::clone(picker);
            let asked_for = self.asked_for.borrow().clone();
            return Some(Rc::new(move |entry| {
                let asked = asked_for.iter().any(|name| name == entry.file_name());
                (asked || picker.shows(entry)) && typed(entry)
            }));
        }
        is_typed.then(|| Rc::new(typed) as Filter)
    }

    pub fn refilter(&self) {
        let filter = self.shown_filter();
        if let Some(search) = self.search.borrow().as_ref() {
            self.model.set_filter(filter, &search.found);
            return;
        }
        match self.folder() {
            Some(folder) => self.model.set_filter(filter, &folder.entries()),
            None => self.model.set_filter(filter, &[]),
        }
    }

    pub fn set_picker(&self, picker: &Rc<Picker>) {
        let _ = self.picker.set(Rc::clone(picker));
        self.refresh_trash_bar();
    }

    fn picks_one(&self) -> bool {
        self.picker
            .get()
            .is_some_and(|picker| !picker.is_multiple())
    }

    fn keep_one_selected(&self, position: u32, count: u32) {
        if self.picks_one() && self.selection.selection().size() > 1 {
            let added = (position..position + count).find(|at| self.selection.is_selected(*at));
            if let Some(added) = added {
                self.selection.select_item(added, true);
            }
        }
    }

    fn apply_filter(&self) {
        if self.is_searching() {
            return;
        }
        let typing = self.find_focus().is_some();
        let kept = self.chosen_name();
        self.refilter();
        let position = kept
            .and_then(|name| self.model.position_of_name(&name))
            .or((self.model.n_items() > 0).then_some(0));
        match position {
            Some(position) => {
                let mut flags = gtk::ListScrollFlags::SELECT;
                if !typing {
                    flags |= gtk::ListScrollFlags::FOCUS;
                }
                self.scroll_to(position, flags);
                self.stack.set_focusable(false);
            }
            None => {
                self.stack.set_focusable(true);
                if !typing {
                    self.stack.grab_focus();
                }
            }
        }
        self.notify_changed();
    }

    fn clear_filter(&self) {
        self.filter.borrow_mut().clear();
        self.apply_filter();
    }

    fn file_of(&self, object: &EntryObject) -> gio::File {
        match object.place() {
            Some(place) => place.folder.child(object.entry().file_name()),
            None => self.location().child(object.entry().file_name()),
        }
    }

    fn folder_for(&self, files: &[gio::File]) -> gio::File {
        let location = self.location();
        if !self.is_searching() {
            return location;
        }
        let mut parents = files.iter().map(|file| file.parent());
        match parents.next().flatten() {
            Some(first)
                if parents.all(|parent| parent.is_some_and(|parent| parent.equal(&first))) =>
            {
                first
            }
            _ => location,
        }
    }

    fn filters_typing(&self) -> bool {
        self.runtime.config().view.typing == Typing::Filter && !self.search_bar.is_search_mode()
    }

    pub fn is_searching(&self) -> bool {
        self.search.borrow().is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.is_loading()
            || self
                .search
                .borrow()
                .as_ref()
                .is_some_and(|search| search.running)
    }

    fn connect_search_signals(self: &Rc<Self>) {
        self.search_entry.connect_search_changed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |entry| {
                if tab.search_bar.is_search_mode() {
                    tab.start_search(&entry.text());
                }
            }
        ));
        self.search_entry.connect_activate(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            move |_| tab.enter_results()
        ));
        self.search_bar
            .connect_search_mode_enabled_notify(glib::clone!(
                #[weak(rename_to = tab)]
                self,
                move |bar| {
                    if !bar.is_search_mode() {
                        tab.end_search();
                    }
                }
            ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = tab)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Down && tab.model.n_items() > 0 {
                    tab.enter_results();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        self.search_entry.add_controller(keys);
    }

    pub fn open_search(&self) {
        self.search_bar.set_search_mode(true);
        self.search_entry.grab_focus();
        self.search_entry.select_region(0, -1);
    }

    fn close_search(&self) {
        self.search_bar.set_search_mode(false);
        self.end_search();
    }

    fn drop_search(&self) -> bool {
        let had = self.search.take().is_some();
        if self.search_bar.is_search_mode() {
            self.search_bar.set_search_mode(false);
        }
        if !self.search_entry.text().is_empty() {
            self.search_entry.set_text("");
        }
        views::show_folder_column(&self.column_view, &self.folder_column, false);
        crate::service::memory::release_soon();
        had
    }

    fn end_search(&self) {
        if self.drop_search() {
            self.show_folder_entries();
        }
        self.request_focus();
        self.notify_changed();
    }

    fn show_folder_entries(&self) {
        match self.folder() {
            Some(folder) => self.model.reset(&folder.entries()),
            None => self.model.reset(&[]),
        }
    }

    fn start_search(self: &Rc<Self>, text: &str) {
        let text = text.trim();
        let wanted = typeahead::loosened(text);
        if wanted.is_empty() {
            if self.search.take().is_some() {
                views::show_folder_column(&self.column_view, &self.folder_column, false);
                self.show_folder_entries();
                self.notify_changed();
            }
            return;
        }
        let id = self.next_search.get() + 1;
        self.next_search.set(id);
        let root = self.location();
        let label = short_title(&root);
        let show_hidden = self.model.show_hidden();
        let cancellable = gio::Cancellable::new();
        self.search.replace(Some(Search {
            id,
            text: text.to_string(),
            wanted: wanted.clone(),
            root: root.clone(),
            label: label.clone(),
            show_hidden,
            cancellable: cancellable.clone(),
            found: Vec::new(),
            running: true,
        }));
        self.filter.borrow_mut().clear();
        self.close_find();
        self.notice.replace(None);
        self.model.set_filter(self.shown_filter(), &[]);
        views::show_folder_column(&self.column_view, &self.folder_column, true);
        let (sender, receiver) = async_channel::unbounded();
        let started = std::thread::Builder::new()
            .name("raf-search".into())
            .spawn(move || {
                search::walk(
                    &root,
                    &label,
                    show_hidden,
                    |name| typeahead::contains_loosely(name, &wanted),
                    &cancellable,
                    |batch| {
                        let _ = sender.send_blocking(SearchMessage::Batch(batch));
                    },
                );
                let _ = sender.send_blocking(SearchMessage::Finished);
            });
        if started.is_err() {
            self.finish_search(id);
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(message) = receiver.recv().await {
                let Some(tab) = weak.upgrade() else {
                    break;
                };
                if !tab.is_current_search(id) {
                    break;
                }
                match message {
                    SearchMessage::Batch(found) => tab.add_found(found),
                    SearchMessage::Finished => tab.finish_search(id),
                }
            }
        });
        self.notify_changed();
    }

    fn is_current_search(&self, id: u64) -> bool {
        self.search
            .borrow()
            .as_ref()
            .is_some_and(|search| search.id == id)
    }

    fn add_found(&self, found: Vec<Found>) {
        let objects: Vec<EntryObject> = found
            .into_iter()
            .map(|item| EntryObject::found(item.entry, item.folder, item.place))
            .collect();
        if let Some(search) = self.search.borrow_mut().as_mut() {
            search.found.extend(objects.iter().cloned());
        }
        self.model.append(&objects);
        self.notify_changed();
    }

    fn finish_search(&self, id: u64) {
        if let Some(search) = self
            .search
            .borrow_mut()
            .as_mut()
            .filter(|search| search.id == id)
        {
            search.running = false;
        }
        self.notify_changed();
    }

    fn enter_results(&self) {
        if self.model.n_items() == 0 {
            return;
        }
        let chosen = self.selection.selection();
        let position = if chosen.is_empty() {
            0
        } else {
            chosen.minimum()
        };
        self.request_focus();
        let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
        self.scroll_to(position, flags);
    }

    fn recheck_found(self: &Rc<Self>, files: Vec<gio::File>) {
        let Some((id, root)) = self
            .search
            .borrow()
            .as_ref()
            .map(|search| (search.id, search.root.clone()))
        else {
            return;
        };
        let files: Vec<gio::File> = files
            .into_iter()
            .filter(|file| file.has_prefix(&root))
            .collect();
        if files.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut looked = Vec::with_capacity(files.len());
            for file in files {
                let entry = search::look_up(&file).await;
                looked.push((file, entry));
            }
            if let Some(tab) = weak.upgrade() {
                tab.settle_found(id, looked);
            }
        });
    }

    fn settle_found(&self, id: u64, looked: Vec<(gio::File, Option<Entry>)>) {
        let mut removed = Vec::new();
        let mut added = Vec::new();
        {
            let mut current = self.search.borrow_mut();
            let Some(search) = current.as_mut().filter(|search| search.id == id) else {
                return;
            };
            for (file, entry) in looked {
                let present = search.found.iter().position(|object| {
                    object.place().is_some_and(|place| {
                        place.folder.child(object.entry().file_name()).equal(&file)
                    })
                });
                let kept = entry.filter(|entry| {
                    (search.show_hidden || !entry.is_hidden())
                        && typeahead::contains_loosely(&entry.display_name(), &search.wanted)
                });
                match (present, kept) {
                    (Some(position), None) => removed.push(search.found.remove(position)),
                    (None, Some(entry)) => {
                        let Some(folder) = file.parent() else {
                            continue;
                        };
                        let Some(place) = search::place_of(&search.root, &search.label, &folder)
                        else {
                            continue;
                        };
                        added.push(EntryObject::found(entry, folder, place));
                    }
                    _ => {}
                }
            }
            search.found.extend(added.iter().cloned());
        }
        for object in &removed {
            self.model.remove(object);
        }
        self.model.append(&added);
        let positions: Vec<u32> = (0..self.model.n_items())
            .filter(|position| {
                self.model
                    .entry_at(*position)
                    .is_some_and(|object| added.contains(&object))
            })
            .collect();
        if let Some((first, rest)) = positions.split_first() {
            self.selection.unselect_all();
            let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
            self.scroll_to(*first, flags);
            for position in rest {
                self.selection.select_item(*position, false);
            }
        }
        self.notify_changed();
    }

    pub fn preview(self: &Rc<Self>, keys: preview::Keys) {
        let chosen = self.selection.selection();
        if chosen.is_empty() {
            return;
        }
        preview::show(
            self.parent_window().as_ref(),
            Box::new(PreviewSource(Rc::downgrade(self))),
            chosen.minimum(),
            keys,
        );
    }

    fn preview_item(&self, position: u32) -> Option<preview::Item> {
        let object = self.model.entry_at(position)?;
        let entry = object.entry();
        Some(preview::Item {
            file: self.file_of(&object),
            name: entry.display_name().into_owned(),
            is_directory: entry.is_directory(),
            content_type: Arc::clone(entry.content_type()),
            size: entry.size(),
            modified: entry.modified(),
        })
    }
}

struct PreviewSource(Weak<Tab>);

impl preview::Source for PreviewSource {
    fn count(&self) -> u32 {
        self.0.upgrade().map_or(0, |tab| tab.model.n_items())
    }

    fn item(&self, position: u32) -> Option<preview::Item> {
        self.0.upgrade()?.preview_item(position)
    }

    fn select(&self, position: u32) {
        if let Some(tab) = self.0.upgrade() {
            let flags = gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT;
            tab.scroll_to(position, flags);
        }
    }

    fn open(&self, position: u32) {
        if let Some(tab) = self.0.upgrade() {
            tab.activate(position);
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(cancellable) = self.connection.take() {
            cancellable.cancel();
        }
        self.unsubscribe();
    }
}

/// The view and sorting a folder opens with: its remembered ones, or the
/// configured defaults.
fn can_write(info: &gio::FileInfo) -> bool {
    !info.has_attribute(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE)
        || info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE)
}

fn starting_look(runtime: &Runtime, location: &gio::File) -> (ViewMode, SortSpec) {
    let config = runtime.config();
    let looks = &runtime.looks;
    let mut spec = config.sort_spec();
    if let Some((key, order)) = looks.sort(location) {
        (spec.key, spec.order) = (key, order);
    }
    (looks.view(location).unwrap_or(config.view.default), spec)
}

#[derive(Clone, Copy, Default)]
struct Escaping {
    filtered: bool,
    searching: bool,
    picking: bool,
    selected: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Escape {
    ClearFilter,
    CloseSearch,
    Deselect,
    PassOn,
}

// Each Escape undoes one thing: a typed filter, then a search, then the
// selection. The file picker leaves the selection to its own Escape, which
// closes the window.
fn escape_step(state: Escaping) -> Escape {
    if state.filtered {
        Escape::ClearFilter
    } else if state.searching {
        Escape::CloseSearch
    } else if state.selected && !state.picking {
        Escape::Deselect
    } else {
        Escape::PassOn
    }
}

// Ctrl or Shift held on a click in empty space keeps the selection, so a
// Ctrl-click that misses a file does not lose the others.
fn keeps_selection(modifiers: gdk::ModifierType) -> bool {
    modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
}

fn zoomed_icon_size(view_mode: ViewMode, size: i32, steps: i32) -> (&'static str, i32) {
    let (key, step) = match view_mode {
        ViewMode::List => (LIST_ICON_SIZE, 4),
        ViewMode::Grid => (GRID_ICON_SIZE, 16),
    };
    let wanted = size.saturating_add(steps.saturating_mul(step));
    let zoomed = match settings::find(key).map(|setting| setting.kind) {
        Some(SettingKind::Int { min, max }) => wanted.clamp(min as i32, max as i32),
        _ => wanted,
    };
    (key, zoomed)
}

// Greys out the menu entry just added when no installed program can do it.
fn offer_if(column: &gtk::Box, available: bool) {
    if let Some(button) = column.last_child() {
        button.set_sensitive(available);
        if !available {
            button.set_tooltip_text(Some(tr(
                "No program that can extract this archive is installed",
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{act, on_screen, wait};

    #[test]
    fn zooming_steps_the_icon_size_of_the_view() {
        assert_eq!(
            zoomed_icon_size(ViewMode::List, 20, 1),
            (LIST_ICON_SIZE, 24)
        );
        assert_eq!(
            zoomed_icon_size(ViewMode::List, 20, -2),
            (LIST_ICON_SIZE, 12)
        );
        assert_eq!(
            zoomed_icon_size(ViewMode::Grid, 64, 1),
            (GRID_ICON_SIZE, 80)
        );
        assert_eq!(
            zoomed_icon_size(ViewMode::Grid, 64, -1),
            (GRID_ICON_SIZE, 48)
        );
    }

    #[test]
    fn escape_clears_the_filter_then_closes_the_search_then_deselects() {
        let selected = Escaping {
            selected: true,
            ..Escaping::default()
        };
        let searching = Escaping {
            searching: true,
            ..selected
        };
        let filtered = Escaping {
            filtered: true,
            ..selected
        };
        assert_eq!(escape_step(filtered), Escape::ClearFilter);
        assert_eq!(escape_step(searching), Escape::CloseSearch);
        assert_eq!(escape_step(selected), Escape::Deselect);
        assert_eq!(escape_step(Escaping::default()), Escape::PassOn);
    }

    #[test]
    fn escape_in_the_picker_leaves_the_selection_to_the_window() {
        let picking = Escaping {
            picking: true,
            selected: true,
            ..Escaping::default()
        };
        assert_eq!(escape_step(picking), Escape::PassOn);
        let filtered = Escaping {
            filtered: true,
            ..picking
        };
        assert_eq!(escape_step(filtered), Escape::ClearFilter);
    }

    #[test]
    fn ctrl_or_shift_keeps_the_selection_on_a_click_in_empty_space() {
        use gdk::ModifierType as M;
        assert!(keeps_selection(M::CONTROL_MASK));
        assert!(keeps_selection(M::SHIFT_MASK));
        assert!(keeps_selection(M::CONTROL_MASK | M::SHIFT_MASK));
        assert!(!keeps_selection(M::empty()));
        assert!(!keeps_selection(M::BUTTON1_MASK | M::LOCK_MASK));
    }

    #[test]
    fn zooming_stays_inside_the_allowed_sizes() {
        assert_eq!(zoomed_icon_size(ViewMode::List, 12, -1).1, 12);
        assert_eq!(zoomed_icon_size(ViewMode::List, 64, 3).1, 64);
        assert_eq!(zoomed_icon_size(ViewMode::Grid, 24, -1).1, 24);
        assert_eq!(zoomed_icon_size(ViewMode::Grid, 250, 1).1, 256);
        assert_eq!(zoomed_icon_size(ViewMode::Grid, 64, i32::MAX).1, 256);
    }

    #[test]
    fn searching_and_hidden_files_change_what_is_shown() {
        on_screen(
            module_path!(),
            "searching_and_hidden_files_change_what_is_shown",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
                for name in ["report", "other", ".hidden", "inner/report 2"] {
                    std::fs::write(files.join(name), "").unwrap();
                }
            },
            |context, window, files| {
                let _ = files;
                let tab = window.current_tab().unwrap();
                let shown = || -> Vec<String> {
                    let mut names: Vec<String> = (0..tab.model.n_items())
                        .filter_map(|position| tab.model.item(position))
                        .filter_map(|item| item.downcast::<EntryObject>().ok())
                        .map(|object| object.entry().file_name().to_string_lossy().into_owned())
                        .collect();
                    names.sort();
                    names
                };
                assert_eq!(shown(), ["inner", "other", "report"]);
                act(window, "toggle-hidden");
                assert_eq!(shown(), [".hidden", "inner", "other", "report"]);
                act(window, "toggle-hidden");

                act(window, "search");
                tab.search_entry.set_text("report");
                wait(context, || {
                    shown() == ["report", "report 2"] && !tab.is_busy()
                });
                assert!(tab.is_searching());
                tab.close_search();
                assert!(!tab.is_searching());
                assert_eq!(shown(), ["inner", "other", "report"]);

                tab.open_find('o');
                assert_eq!(tab.chosen_name(), Some(OsString::from("other")));
                tab.close_find();
                tab.filter.replace("oth".to_string());
                tab.apply_filter();
                assert_eq!(shown(), ["other"]);
                tab.clear_filter();
                assert_eq!(shown(), ["inner", "other", "report"]);
            },
        );
    }

    #[test]
    fn the_find_box_stays_open_until_the_focus_leaves_it() {
        on_screen(
            module_path!(),
            "the_find_box_stays_open_until_the_focus_leaves_it",
            |files| {
                for name in ["apple", "avocado"] {
                    std::fs::write(files.join(name), "").unwrap();
                }
            },
            |context, window, _| {
                let tab = window.current_tab().unwrap();
                tab.open_find('a');
                assert!(tab.find_focus().is_some());
                // Longer than the five seconds after which the box used to close by itself.
                let waited = Rc::new(Cell::new(false));
                let done = Rc::clone(&waited);
                glib::timeout_add_local_once(Duration::from_secs(6), move || done.set(true));
                wait(context, || waited.get());
                assert!(tab.find_box.is_visible());
                assert!(tab.find_focus().is_some());
                tab.request_focus();
                wait(context, || !tab.find_box.is_visible());
            },
        );
    }

    #[test]
    fn backspace_after_emptying_the_find_box_goes_up_a_folder() {
        on_screen(
            module_path!(),
            "backspace_after_emptying_the_find_box_goes_up_a_folder",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
                for name in ["one", "other"] {
                    std::fs::write(files.join("inner").join(name), "").unwrap();
                }
            },
            |context, window, files| {
                let tab = window.current_tab().unwrap();
                let top = gio::File::for_path(files);
                let inner = top.child("inner");
                for typing in [Typing::Select, Typing::Filter] {
                    let mut config = (*tab.runtime.config()).clone();
                    config.view.typing = typing;
                    tab.runtime.replace_config(config);
                    tab.navigate(&inner);
                    wait(context, || {
                        tab.location().equal(&inner) && !tab.is_loading()
                    });
                    tab.request_focus();
                    tab.handle_key(gdk::Key::o, gdk::ModifierType::empty());
                    assert!(tab.find_box.is_visible());
                    assert!(tab.find_focus().is_some());
                    // What Backspace in the box does to its only letter.
                    tab.find_entry.set_text("");
                    assert!(!tab.find_box.is_visible(), "{typing:?}");
                    assert!(tab.find_focus().is_none(), "{typing:?}");
                    assert!(tab.filter.borrow().is_empty());
                    tab.handle_key(gdk::Key::BackSpace, gdk::ModifierType::empty());
                    wait(context, || tab.location().equal(&top) && !tab.is_loading());
                }
            },
        );
    }
}
