use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;

use crate::config::{SIDEBAR_ENTRIES, SidebarConfig};
use crate::locale::{fill, heading, noop, tr};
use crate::places::mounting::Removal;
use crate::places::{Mounted, Place, Places, Slot, Target, place_of};
use crate::ui::blur;
use crate::ui::dnd::{self, Edge};
use crate::ui::location::display_location;
use crate::ui::menus;
use crate::ui::picker;
use crate::ui::reorder::{self, Moved};
use crate::ui::smooth;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenIn {
    CurrentTab,
    NewTab,
    /// Where mouse.middle_click_folder says.
    MiddleClick,
}

pub type OpenPlace = Rc<dyn Fn(Target, OpenIn)>;
pub type ConnectServer = Rc<dyn Fn(String)>;
pub type DropOnPlace = Rc<dyn Fn(&Target, Option<Edge>) -> gtk::DropTarget>;
pub type Pin = Rc<dyn Fn(Vec<gio::File>, Option<(gio::File, bool)>)>;

/// What a right-click menu of the sidebar can ask of the window.
#[derive(Clone)]
pub enum Command {
    EmptyTrash,
    /// Hides a place or a section, named as its setting is.
    Hide(&'static str),
    RemoveBookmark(gio::File),
    Unpin(gio::File),
    Mount(gio::Volume),
    Remove(String, Removal),
}

pub struct Handlers {
    pub open: OpenPlace,
    pub connect: ConnectServer,
    pub drops: DropOnPlace,
    pub pin: Pin,
    pub move_place: Moved,
    pub run: Rc<dyn Fn(Command)>,
}

pub struct Sidebar {
    root: gtk::ScrolledWindow,
    lists: Vec<(gtk::ListBox, gio::ListStore)>,
    sections: Vec<(&'static str, gtk::Box, gtk::ListBox)>,
    headings: Vec<(gtk::Label, &'static str)>,
    connect: Option<gtk::MenuButton>,
    current: Rc<RefCell<Option<gio::File>>>,
}

fn is_current(place: &Place, current: Option<&gio::File>) -> bool {
    match (place.location(), current) {
        (Some(location), Some(current)) => location.equal(current),
        _ => false,
    }
}

fn row(place: &Place, current: Option<&gio::File>) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.add_css_class("raf-sidebar-row");
    let icon = gtk::Image::from_gicon(&place.icon);
    let label = gtk::Label::new(Some(&place.label));
    label.set_xalign(0.0);
    label.set_hexpand(true);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    content.append(&icon);
    content.append(&label);
    if place.mounted != Mounted::Always {
        let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        dot.add_css_class("raf-dot");
        if place.mounted == Mounted::Yes {
            dot.add_css_class("mounted");
        }
        dot.set_valign(gtk::Align::Center);
        content.append(&dot);
    }
    let row = gtk::ListBoxRow::new();
    row.set_child(Some(&content));
    let tooltip = match place.location() {
        Some(location) => display_location(&location),
        None => fill(tr("{name} is not mounted"), &[("name", &place.label)]),
    };
    row.set_tooltip_text(Some(&tooltip));
    if is_current(place, current) {
        row.add_css_class("current");
    }
    row
}

pub fn insert_side(y: f64, height: f64) -> Option<bool> {
    if height <= 0.0 {
        return None;
    }
    if y < height / 4.0 {
        Some(false)
    } else if y > height * 3.0 / 4.0 {
        Some(true)
    } else {
        None
    }
}

fn pin_edge(row: &gtk::ListBoxRow, folder: &gio::File, pin: &Pin) -> Edge {
    let measured = row.downgrade();
    let marked = row.downgrade();
    let anchor = folder.clone();
    let pin = Rc::clone(pin);
    Edge {
        side: Rc::new(move |y| {
            let row = measured.upgrade()?;
            insert_side(y, f64::from(row.height()))
        }),
        show: Rc::new(move |after| {
            if let Some(row) = marked.upgrade() {
                reorder::mark(&row, after);
            }
        }),
        pin: Rc::new(move |folders, after| pin(folders, Some((anchor.clone(), after)))),
    }
}

fn pinned_row(
    made: &gtk::ListBoxRow,
    target: &Target,
    drops: &DropOnPlace,
    pin: &Pin,
    on_move: &Moved,
) {
    let Target::File(folder) = target else {
        made.add_controller(drops(target, None));
        return;
    };
    made.add_controller(drops(target, Some(pin_edge(made, folder, pin))));
    reorder::reorderable_when(
        made,
        "sidebar",
        folder.uri().to_string(),
        on_move,
        dnd::pins_by_drag,
    );
}

fn target_at(store: &gio::ListStore, index: i32) -> Option<Target> {
    let item = store.item(u32::try_from(index).ok()?)?;
    let place = place_of(&item)?;
    Some(place.target.clone())
}

fn connect_button(connect: &ConnectServer) -> gtk::MenuButton {
    let entry = gtk::Entry::new();
    entry.set_placeholder_text(Some("sftp://host/folder"));
    entry.set_width_chars(28);
    let popover = gtk::Popover::new();
    popover.set_child(Some(&entry));
    let connect = Rc::clone(connect);
    entry.connect_activate(move |entry| {
        let address = entry.text().trim().to_string();
        if address.is_empty() {
            return;
        }
        entry.set_text("");
        if let Some(popover) = entry.ancestor(gtk::Popover::static_type()) {
            popover
                .downcast_ref::<gtk::Popover>()
                .map(gtk::Popover::popdown);
        }
        connect(address);
    });
    let button = gtk::MenuButton::new();
    button.set_icon_name("list-add-symbolic");
    button.set_tooltip_text(Some(tr("Connect to a server")));
    button.set_has_frame(false);
    button.set_popover(Some(&popover));
    button
}

async fn trash_item_count() -> u32 {
    gio::File::for_uri("trash:///")
        .query_info_future(
            gio::FILE_ATTRIBUTE_TRASH_ITEM_COUNT,
            gio::FileQueryInfoFlags::NONE,
            gtk::glib::Priority::DEFAULT,
        )
        .await
        .map_or(0, |info| {
            info.attribute_uint32(gio::FILE_ATTRIBUTE_TRASH_ITEM_COUNT)
        })
}

fn disable_while_trash_is_empty(button: &gtk::Button) {
    button.set_sensitive(false);
    let button = button.downgrade();
    gtk::glib::spawn_future_local(async move {
        let count = trash_item_count().await;
        if let Some(button) = button.upgrade() {
            button.set_sensitive(count > 0);
        }
    });
}

/// Logs that Empty the trash was chosen in the sidebar, with how much the trash holds.
pub fn log_emptying_trash() {
    gtk::glib::spawn_future_local(async {
        let items = trash_item_count().await;
        crate::diagnostics::log::info("sidebar", "asked to empty the trash", &[("items", &items)]);
    });
}

/// What the menu of a place offers besides opening it. A file picker only chooses files, so
/// it changes nothing: no emptying, hiding, unbookmarking or unmounting from a dialog.
fn commands(picker: bool, section: &str, place: &Place) -> Vec<(&'static str, Command)> {
    const HIDE: &str = noop("Hide from sidebar");
    if picker {
        return Vec::new();
    }
    match (&place.slot, &place.target) {
        (Some(Slot::Entry("trash")), _) => vec![
            (noop("Empty the trash…"), Command::EmptyTrash),
            (HIDE, Command::Hide("trash")),
        ],
        (Some(Slot::Entry(entry)), _) => vec![(HIDE, Command::Hide(entry))],
        (Some(Slot::Bookmark(_)), Target::File(folder)) => vec![(
            noop("Remove bookmark"),
            Command::RemoveBookmark(folder.clone()),
        )],
        (None, Target::File(folder)) if section == "pinned" => {
            vec![(noop("Remove from sidebar"), Command::Unpin(folder.clone()))]
        }
        (_, target) => {
            let mount = match target {
                Target::Volume(volume) if volume.get_mount().is_none() && volume.can_mount() => {
                    Some((noop("Mount"), Command::Mount(volume.clone())))
                }
                _ => None,
            };
            let removals = Removal::choices(target).into_iter().map(|removal| {
                let title = match removal {
                    Removal::Unmount(_) => noop("Unmount"),
                    Removal::Disconnect(_) => noop("Disconnect"),
                    Removal::Eject(_) => noop("Eject"),
                    Removal::PowerOff(_) => noop("Safely remove"),
                };
                (title, Command::Remove(place.label.clone(), removal))
            });
            mount.into_iter().chain(removals).collect()
        }
    }
}

fn menu_at(parent: &impl IsA<gtk::Widget>, x: f64, y: f64) -> (gtk::Popover, gtk::Box) {
    let popover = gtk::Popover::new();
    popover.add_css_class("raf-drop-menu");
    popover.set_parent(parent);
    menus::at_pointer(&popover, x, y);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    popover.set_child(Some(&column));
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        gtk::glib::idle_add_local_once(move || popover.unparent());
    });
    (popover, column)
}

fn row_menu(
    store: &gio::ListStore,
    section: &'static str,
    open: &OpenPlace,
    run: &Rc<dyn Fn(Command)>,
) -> gtk::GestureClick {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gtk::gdk::BUTTON_SECONDARY);
    let items = store.clone();
    let open = Rc::clone(open);
    let run = Rc::clone(run);
    gesture.connect_pressed(move |gesture, _, x, y| {
        let Some(list) = gesture.widget().and_downcast::<gtk::ListBox>() else {
            return;
        };
        let Some(item) = list
            .row_at_y(y as i32)
            .and_then(|row| u32::try_from(row.index()).ok())
            .and_then(|index| items.item(index))
        else {
            return;
        };
        let Some(place) = place_of(&item) else {
            return;
        };
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let (popover, column) = menu_at(&list, x, y);
        for (title, open_in) in [
            (tr("Open"), OpenIn::CurrentTab),
            (tr("Open in new tab"), OpenIn::NewTab),
        ] {
            let open = Rc::clone(&open);
            let target = place.target.clone();
            column.append(&menus::item(&popover, title, move || {
                open(target.clone(), open_in);
            }));
        }
        let in_picker = picker::is_picker(Some(list.clone().upcast()));
        let commands = commands(in_picker, section, &place);
        if !commands.is_empty() {
            column.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        }
        for (title, command) in commands {
            let empties = matches!(command, Command::EmptyTrash);
            let run = Rc::clone(&run);
            let button = menus::item(&popover, tr(title), move || run(command.clone()));
            if empties {
                disable_while_trash_is_empty(&button);
            }
            column.append(&button);
        }
        popover.popup();
    });
    gesture
}

fn section_menu(section: &'static str, run: &Rc<dyn Fn(Command)>) -> gtk::GestureClick {
    let gesture = gtk::GestureClick::new();
    gesture.set_button(gtk::gdk::BUTTON_SECONDARY);
    let run = Rc::clone(run);
    gesture.connect_pressed(move |gesture, _, x, y| {
        let Some(heading) = gesture.widget() else {
            return;
        };
        // The only item hides the section, which a file picker must not change.
        if picker::is_picker(Some(heading.clone())) {
            return;
        }
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let (popover, column) = menu_at(&heading, x, y);
        let run = Rc::clone(&run);
        column.append(&menus::item(&popover, tr("Hide from sidebar"), move || {
            run(Command::Hide(section));
        }));
        popover.popup();
    });
    gesture
}

impl Sidebar {
    pub fn new(places: &Places, handlers: &Handlers) -> Self {
        let Handlers {
            open,
            connect,
            drops,
            pin,
            move_place,
            run,
        } = handlers;
        let reordering = Rc::clone(pin);
        let on_move: Moved = Rc::new(move |from, to, after| {
            reordering(
                vec![gio::File::for_uri(&from)],
                Some((gio::File::for_uri(&to), after)),
            );
        });
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let current: Rc<RefCell<Option<gio::File>>> = Rc::default();
        let mut lists = Vec::new();
        let mut shown_sections = Vec::new();
        let mut headings = Vec::new();
        let mut connect_button_shown = None;
        let sections = [
            ("places", noop("Places"), &places.places, false),
            ("pinned", noop("Pinned"), &places.pinned, false),
            ("network", noop("Network"), &places.network, true),
            ("devices", noop("Devices"), &places.devices, false),
        ];
        for (section, title, store, can_connect) in sections {
            let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            head.add_css_class("raf-sidebar-heading");
            let label = gtk::Label::new(Some(&heading(title)));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            head.append(&label);
            headings.push((label, title));
            if can_connect {
                let button = connect_button(connect);
                head.append(&button);
                connect_button_shown = Some(button);
            }
            if matches!(section, "network" | "devices") {
                head.add_controller(section_menu(section, run));
            }
            column.append(&head);

            let list = gtk::ListBox::new();
            list.add_css_class("raf-sidebar-list");
            list.set_selection_mode(gtk::SelectionMode::None);
            let shown = Rc::clone(&current);
            let drops = Rc::clone(drops);
            let pinning = (section == "pinned").then(|| (Rc::clone(pin), Rc::clone(&on_move)));
            let move_place = Rc::clone(move_place);
            list.bind_model(Some(store), move |item| match place_of(item) {
                Some(place) => {
                    let made = row(&place, shown.borrow().as_ref());
                    match &pinning {
                        Some((pin, on_move)) => {
                            pinned_row(&made, &place.target, &drops, pin, on_move)
                        }
                        None => made.add_controller(drops(&place.target, None)),
                    }
                    if let Some(slot) = &place.slot {
                        let name = slot.name().to_string();
                        reorder::reorderable(&made, "sidebar-places", name, &move_place);
                    }
                    made.upcast()
                }
                None => gtk::ListBoxRow::new().upcast(),
            });
            let on_open = Rc::clone(open);
            let items = store.clone();
            list.connect_row_activated(move |_, row| {
                if let Some(target) = target_at(&items, row.index()) {
                    on_open(target, OpenIn::CurrentTab);
                }
            });
            let middle = gtk::GestureClick::new();
            middle.set_button(gtk::gdk::BUTTON_MIDDLE);
            let on_open = Rc::clone(open);
            let items = store.clone();
            middle.connect_released(move |gesture, _, _, y| {
                let Some(list) = gesture.widget().and_downcast::<gtk::ListBox>() else {
                    return;
                };
                if let Some(row) = list.row_at_y(y as i32)
                    && let Some(target) = target_at(&items, row.index())
                {
                    on_open(target, OpenIn::MiddleClick);
                }
            });
            list.add_controller(middle);
            list.add_controller(row_menu(store, section, open, run));
            if section == "pinned" {
                let appending = Rc::clone(pin);
                head.add_controller(dnd::pin_target(Rc::new(move |folders| {
                    appending(folders, None)
                })));
                let dragged_heading = head.downgrade();
                let pins = store.clone();
                dnd::watch_folder_drags(move |dragging| {
                    let Some(heading) = dragged_heading.upgrade() else {
                        return false;
                    };
                    heading.set_visible(dragging && dnd::pins_by_drag() || pins.n_items() > 0);
                    true
                });
                let weak_heading = head.downgrade();
                let weak_list = list.downgrade();
                let follow = move |store: &gio::ListStore| {
                    let any = store.n_items() > 0;
                    if let Some(heading) = weak_heading.upgrade() {
                        heading.set_visible(any);
                    }
                    if let Some(list) = weak_list.upgrade() {
                        list.set_visible(any);
                    }
                };
                follow(store);
                let handler = store.connect_items_changed(move |store, _, _, _| follow(store));
                let source = store.clone();
                let handler = std::cell::Cell::new(Some(handler));
                list.connect_destroy(move |_| {
                    if let Some(handler) = handler.take() {
                        source.disconnect(handler);
                    }
                });
            }
            column.append(&list);
            shown_sections.push((section, head.clone(), list.clone()));
            lists.push((list, store.clone()));
        }
        let root = gtk::ScrolledWindow::new();
        root.add_css_class("raf-sidebar");
        blur::mark(&root, blur::Part::Sidebar);
        root.set_hscrollbar_policy(gtk::PolicyType::Never);
        smooth::attach(&root);
        root.set_child(Some(&column));
        Self {
            root,
            lists,
            sections: shown_sections,
            headings,
            connect: connect_button_shown,
            current,
        }
    }

    pub fn apply(&self, sidebar: &SidebarConfig) {
        for (section, heading, list) in &self.sections {
            let visible = match *section {
                "places" => SIDEBAR_ENTRIES
                    .iter()
                    .filter(|entry| !matches!(**entry, "network" | "devices"))
                    .any(|entry| sidebar.shows(entry)),
                "pinned" => !sidebar.pinned.is_empty() && list.row_at_index(0).is_some(),
                other => sidebar.shows(other),
            };
            heading.set_visible(visible);
            list.set_visible(visible);
        }
    }

    pub fn retranslate(&self) {
        for (label, title) in &self.headings {
            label.set_text(&heading(title));
        }
        if let Some(button) = &self.connect {
            button.set_tooltip_text(Some(tr("Connect to a server")));
        }
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.root
    }

    pub fn show_location(&self, location: &gio::File) {
        self.current.replace(Some(location.clone()));
        for (list, store) in &self.lists {
            for index in 0..store.n_items() {
                let Some(row) = i32::try_from(index).ok().and_then(|i| list.row_at_index(i)) else {
                    continue;
                };
                let matches = store
                    .item(index)
                    .and_then(|item| {
                        place_of(&item).map(|place| is_current(&place, Some(location)))
                    })
                    .unwrap_or(false);
                if matches {
                    row.add_css_class("current");
                } else {
                    row.remove_css_class("current");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_place_offers_what_can_be_done_with_it() {
        let titles = |section: &str, slot: Option<Slot>| -> Vec<&'static str> {
            let place = Place {
                label: "x".to_string(),
                icon: gio::ThemedIcon::new("folder-symbolic").upcast(),
                target: Target::File(gio::File::for_path("/home/u/x")),
                mounted: Mounted::Always,
                slot,
            };
            commands(false, section, &place)
                .into_iter()
                .map(|(title, _)| title)
                .collect()
        };
        assert_eq!(
            titles("places", Some(Slot::Entry("music"))),
            ["Hide from sidebar"]
        );
        assert_eq!(
            titles("places", Some(Slot::Entry("trash"))),
            ["Empty the trash…", "Hide from sidebar"]
        );
        assert_eq!(
            titles("places", Some(Slot::Bookmark("~/x".to_string()))),
            ["Remove bookmark"]
        );
        assert_eq!(titles("pinned", None), ["Remove from sidebar"]);
    }

    #[test]
    fn a_file_picker_only_opens_places() {
        let place = |slot: Option<Slot>, target: Target| Place {
            label: "x".to_string(),
            icon: gio::ThemedIcon::new("folder-symbolic").upcast(),
            target,
            mounted: Mounted::Always,
            slot,
        };
        let folder = || Target::File(gio::File::for_path("/home/u/x"));
        for (section, shown) in [
            ("places", place(Some(Slot::Entry("trash")), folder())),
            ("places", place(Some(Slot::Entry("music")), folder())),
            (
                "places",
                place(Some(Slot::Bookmark("~/x".to_string())), folder()),
            ),
            ("pinned", place(None, folder())),
        ] {
            assert!(!commands(false, section, &shown).is_empty());
            assert!(commands(true, section, &shown).is_empty());
        }
    }

    #[test]
    fn row_edges_insert_and_the_middle_drops_into() {
        assert_eq!(insert_side(2.0, 32.0), Some(false));
        assert_eq!(insert_side(7.9, 32.0), Some(false));
        assert_eq!(insert_side(8.0, 32.0), None);
        assert_eq!(insert_side(16.0, 32.0), None);
        assert_eq!(insert_side(24.0, 32.0), None);
        assert_eq!(insert_side(30.0, 32.0), Some(true));
        assert_eq!(insert_side(5.0, 0.0), None);
    }
}
