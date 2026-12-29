use std::cell::{Cell, RefCell};
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{noop, tr};
use crate::operations::{self, Asker, Kind, Report, Request};
use crate::service::runtime::Runtime;
use crate::ui::picker;
use crate::ui::{conflict, reorder};

const SPRING_DELAY: Duration = Duration::from_millis(800);
const DROPPED_TEXT: &str = noop("Dropped text.txt");

struct LocalDrag {
    files: Vec<gio::File>,
    folders: bool,
    asks: bool,
    drag: Option<gdk::Drag>,
}

type Watcher = Box<dyn Fn(bool) -> bool>;

thread_local! {
    static DRAGGING: RefCell<Option<LocalDrag>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<Watcher>> = const { RefCell::new(Vec::new()) };
    static PINS_BY_DRAG: Cell<bool> = const { Cell::new(true) };
}

fn local_drag<T>(drop: Option<gdk::Drop>, read: impl FnOnce(&LocalDrag) -> T) -> Option<T> {
    let drag = drop?.drag()?;
    DRAGGING.with(|local| {
        local
            .borrow()
            .as_ref()
            .filter(|local| local.drag.as_ref() == Some(&drag))
            .map(read)
    })
}

fn local_files(target: &gtk::DropTarget) -> Option<Vec<gio::File>> {
    local_drag(target.current_drop(), |local| local.files.clone())
}

fn local_asks(target: &gtk::DropTarget) -> bool {
    local_drag(target.current_drop(), |local| local.asks).unwrap_or(false)
}

fn local_folders(target: &gtk::DropTarget) -> Option<Vec<gio::File>> {
    local_drag(target.current_drop(), |local| {
        (local.folders && !local.files.is_empty()).then(|| local.files.clone())
    })
    .flatten()
}

pub fn set_pins_by_drag(allowed: bool) {
    PINS_BY_DRAG.set(allowed);
}

pub fn pins_by_drag() -> bool {
    PINS_BY_DRAG.get()
}

pub fn watch_folder_drags(watch: impl Fn(bool) -> bool + 'static) {
    WATCHERS.with(|watchers| watchers.borrow_mut().push(Box::new(watch)));
}

fn tell_watchers(dragging: bool) {
    WATCHERS.with(|watchers| watchers.borrow_mut().retain(|watch| watch(dragging)));
}

pub enum Payload {
    Files(Vec<gio::File>),
    Text(String),
}

pub fn payload(value: &glib::Value) -> Option<Payload> {
    if let Ok(list) = value.get::<gdk::FileList>() {
        let files = list.files();
        return (!files.is_empty()).then_some(Payload::Files(files));
    }
    let text = value.get::<String>().ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(Payload::Text(trimmed.to_string()))
}

pub fn is_link(text: &str) -> bool {
    let single_line = !text.contains(['\n', ' ']);
    let scheme = ["http://", "https://", "ftp://", "sftp://", "smb://"]
        .iter()
        .any(|scheme| text.starts_with(scheme));
    single_line && scheme && text.len() > 8
}

pub fn is_trash(location: &gio::File) -> bool {
    location
        .uri_scheme()
        .is_some_and(|scheme| scheme == "trash")
}

fn device(file: &gio::File) -> Option<u64> {
    let path = file.path()?;
    std::fs::symlink_metadata(&path).ok().map(|meta| meta.dev())
}

fn remote_root(file: &gio::File) -> Option<String> {
    let uri = file.uri().to_string();
    let scheme_end = uri.find("://")? + 3;
    let host_end = uri[scheme_end..]
        .find('/')
        .map_or(uri.len(), |slash| scheme_end + slash);
    Some(uri[..host_end].to_string())
}

pub fn same_device(sources: &[gio::File], destination: &gio::File) -> bool {
    let Some(first) = sources.first() else {
        return false;
    };
    if is_trash(first) {
        return true;
    }
    match (first.is_native(), destination.is_native()) {
        (true, true) => match (device(first), device(destination)) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        },
        (false, false) => {
            remote_root(first).is_some() && remote_root(first) == remote_root(destination)
        }
        _ => false,
    }
}

pub fn content(files: &[gio::File]) -> gdk::ContentProvider {
    let list = gdk::FileList::from_array(files);
    let paths: Vec<String> = files
        .iter()
        .map(|file| {
            file.path()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| file.uri().to_string())
        })
        .collect();
    let text = glib::Bytes::from_owned(paths.join("\n").into_bytes());
    gdk::ContentProvider::new_union(&[
        gdk::ContentProvider::for_value(&list.to_value()),
        gdk::ContentProvider::for_bytes("text/plain;charset=utf-8", &text),
    ])
}

pub fn drag_source(files: impl Fn(f64, f64) -> Option<Dragged> + 'static) -> gtk::DragSource {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK);
    source.set_button(0);
    let icon: Rc<RefCell<Option<(gio::Icon, usize)>>> = Rc::default();
    let prepared = Rc::clone(&icon);
    source.connect_prepare(move |source, x, y| {
        DRAGGING.with(|drag| drag.replace(None));
        let Dragged {
            files: chosen,
            icon: first_icon,
            folders,
        } = files(x, y)?;
        if chosen.is_empty() {
            return None;
        }
        let asks = source.current_button() == gdk::BUTTON_SECONDARY;
        prepared.replace(Some((first_icon, chosen.len())));
        let provider = content(&chosen);
        DRAGGING.with(|drag| {
            drag.replace(Some(LocalDrag {
                files: chosen,
                folders,
                asks,
                drag: None,
            }))
        });
        Some(provider)
    });
    source.connect_drag_begin(move |_, drag| {
        let folders = DRAGGING.with(|local| {
            let mut local = local.borrow_mut();
            let local = local.as_mut()?;
            local.drag = Some(drag.clone());
            Some(local.folders)
        });
        if folders == Some(true) {
            tell_watchers(true);
        }
        let Some((first_icon, count)) = icon.borrow_mut().take() else {
            return;
        };
        let image = gtk::Image::from_gicon(&first_icon);
        image.set_pixel_size(48);
        let overlay = gtk::Overlay::new();
        overlay.add_css_class("raf-drag-icon");
        overlay.set_child(Some(&image));
        if count > 1 {
            let badge = gtk::Label::new(Some(&count.to_string()));
            badge.add_css_class("raf-drag-count");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::Start);
            overlay.add_overlay(&badge);
        }
        if let Ok(holder) = gtk::DragIcon::for_drag(drag).downcast::<gtk::DragIcon>() {
            holder.set_child(Some(&overlay));
        }
    });
    source.connect_drag_end(|_, _, _| {
        DRAGGING.with(|drag| drag.replace(None));
        tell_watchers(false);
    });
    source
}

pub struct Dragged {
    pub files: Vec<gio::File>,
    pub icon: gio::Icon,
    pub folders: bool,
}

pub type Finished = Rc<dyn Fn(&gio::File, &Report)>;

pub enum Destination {
    Folder(gio::File),
    Volume(gio::Volume),
}

pub struct Edge {
    pub side: Rc<dyn Fn(f64) -> Option<bool>>,
    pub show: Rc<dyn Fn(Option<bool>)>,
    pub pin: Rc<dyn Fn(Vec<gio::File>, bool)>,
}

pub struct Site {
    pub resolve: Rc<dyn Fn() -> Option<Destination>>,
    pub spring: Option<Rc<dyn Fn()>>,
    pub edge: Option<Edge>,
    pub done: Finished,
}

fn lit_widget(widget: &gtk::Widget) -> gtk::Widget {
    let mut current = Some(widget.clone());
    for _ in 0..4 {
        let Some(candidate) = current else {
            break;
        };
        if matches!(candidate.css_name().as_str(), "row" | "child" | "tab") {
            return candidate;
        }
        current = candidate.parent();
    }
    widget.clone()
}

fn sources_of(target: &gtk::DropTarget) -> Option<Vec<gio::File>> {
    local_files(target).or_else(|| match target.value().as_ref().and_then(payload) {
        Some(Payload::Files(files)) => Some(files),
        _ => None,
    })
}

fn offered(target: &gtk::DropTarget) -> gdk::DragAction {
    target
        .current_drop()
        .map_or(gdk::DragAction::all(), |drop| drop.actions())
}

fn settle(wanted: gdk::DragAction, offered: gdk::DragAction) -> gdk::DragAction {
    if offered.contains(wanted) {
        return wanted;
    }
    [
        gdk::DragAction::COPY,
        gdk::DragAction::MOVE,
        gdk::DragAction::LINK,
    ]
    .into_iter()
    .find(|action| offered.contains(*action))
    .unwrap_or(gdk::DragAction::empty())
}

struct Hover {
    lit: RefCell<Option<gtk::Widget>>,
    spring: Cell<Option<glib::SourceId>>,
    same_device: Cell<Option<bool>>,
    place: RefCell<Option<String>>,
}

fn place_of(destination: Option<&Destination>) -> Option<String> {
    match destination? {
        Destination::Folder(folder) => Some(folder.uri().to_string()),
        Destination::Volume(volume) => Some(format!("volume:{}", volume.name())),
    }
}

impl Hover {
    fn clear(&self) {
        self.place.replace(None);
        if let Some(widget) = self.lit.take() {
            widget.remove_css_class("raf-drop-into");
        }
        if let Some(timer) = self.spring.take() {
            timer.remove();
        }
        self.same_device.set(None);
    }
}

fn wanted_kind(target: &gtk::DropTarget, folder: &gio::File, hover: &Hover) -> Option<Kind> {
    let Some(sources) = sources_of(target) else {
        return Some(Kind::Copy);
    };
    let same = match hover.same_device.get() {
        Some(same) => same,
        None => {
            let same = same_device(&sources, folder);
            hover.same_device.set(Some(same));
            same
        }
    };
    let kind = operations::chosen_kind(target.current_event_state(), same, is_trash(folder));
    operations::can_drop_into(&sources, folder, kind).then_some(kind)
}

fn action_for(
    target: &gtk::DropTarget,
    destination: Option<Destination>,
    hover: &Hover,
) -> gdk::DragAction {
    let kind = match destination {
        Some(Destination::Folder(folder)) => wanted_kind(target, &folder, hover),
        Some(Destination::Volume(_)) => Some(Kind::Copy),
        None => None,
    };
    match kind {
        Some(_) if local_asks(target) => settle(gdk::DragAction::MOVE, offered(target)),
        Some(kind) => settle(operations::drag_action(kind), offered(target)),
        None => gdk::DragAction::empty(),
    }
}

fn may_drop(files: &[gio::File], folder: &gio::File) -> bool {
    operations::can_drop_into(files, folder, Kind::Move)
        || operations::only_in(files, folder) && !files.is_empty()
}

fn pin_side(target: &gtk::DropTarget, site: &Site, y: f64) -> Option<bool> {
    if !pins_by_drag() {
        return None;
    }
    let edge = site.edge.as_ref()?;
    local_folders(target)?;
    (edge.side)(y)
}

fn pin_hover(
    target: &gtk::DropTarget,
    site: &Site,
    hover: &Hover,
    y: f64,
) -> Option<gdk::DragAction> {
    let edge = site.edge.as_ref()?;
    let side = pin_side(target, site, y);
    (edge.show)(side);
    side?;
    hover.clear();
    Some(settle(gdk::DragAction::LINK, offered(target)))
}

pub fn pin_target(pin: Rc<dyn Fn(Vec<gio::File>)>) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(
        gdk::FileList::static_type(),
        gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK,
    );
    target.connect_accept(|_, drop| {
        pins_by_drag() && local_drag(Some(drop.clone()), |local| local.folders).unwrap_or(false)
    });
    let light = |target: &gtk::DropTarget, on: bool| {
        if let Some(widget) = target.widget() {
            if on {
                widget.add_css_class("raf-drop-into");
            } else {
                widget.remove_css_class("raf-drop-into");
            }
        }
    };
    let hover = move |target: &gtk::DropTarget| {
        light(target, true);
        settle(gdk::DragAction::LINK, offered(target))
    };
    target.connect_enter(move |target, _, _| hover(target));
    target.connect_motion(move |target, _, _| settle(gdk::DragAction::LINK, offered(target)));
    target.connect_leave(move |target| light(target, false));
    target.connect_drop(move |target, _, _, _| {
        light(target, false);
        let Some(folders) = local_folders(target) else {
            return false;
        };
        pin(folders);
        true
    });
    target
}

fn hover_over(target: &gtk::DropTarget, site: &Rc<Site>, hover: &Rc<Hover>) -> gdk::DragAction {
    hover.clear();
    let destination = (site.resolve)();
    hover.place.replace(place_of(destination.as_ref()));
    let action = action_for(target, destination, hover);
    if action.is_empty() {
        return action;
    }
    if let Some(widget) = target.widget() {
        let lit = lit_widget(&widget);
        lit.add_css_class("raf-drop-into");
        hover.lit.replace(Some(lit));
    }
    if let Some(spring) = site.spring.clone() {
        let waiting = Rc::downgrade(hover);
        let timer = glib::timeout_add_local_once(SPRING_DELAY, move || {
            if let Some(hover) = waiting.upgrade() {
                hover.spring.take();
            }
            spring();
        });
        hover.spring.set(Some(timer));
    }
    action
}

pub fn drop_target(runtime: &Rc<Runtime>, site: Site) -> gtk::DropTarget {
    let target = gtk::DropTarget::new(
        glib::Type::INVALID,
        gdk::DragAction::COPY | gdk::DragAction::MOVE | gdk::DragAction::LINK,
    );
    target.set_types(&[gdk::FileList::static_type(), glib::Type::STRING]);
    target.set_preload(true);
    let site = Rc::new(site);
    let hover = Rc::new(Hover {
        lit: RefCell::default(),
        spring: Cell::default(),
        same_device: Cell::default(),
        place: RefCell::default(),
    });

    let accepting = Rc::clone(&site);
    target.connect_accept(move |target, drop| {
        if picker::is_picker(target.widget()) || reorder::is_reorder(drop) {
            return false;
        }
        let folders = local_drag(Some(drop.clone()), |local| local.folders).unwrap_or(false);
        if accepting.edge.is_some() && folders && pins_by_drag() {
            return true;
        }
        match (accepting.resolve)() {
            Some(Destination::Folder(folder)) => {
                local_files(target).is_none_or(|files| may_drop(&files, &folder))
            }
            Some(Destination::Volume(_)) => true,
            None => false,
        }
    });

    let entering = Rc::clone(&site);
    let entered = Rc::clone(&hover);
    target.connect_enter(move |target, _, y| {
        pin_hover(target, &entering, &entered, y)
            .unwrap_or_else(|| hover_over(target, &entering, &entered))
    });

    let moving = Rc::clone(&site);
    let moved = Rc::clone(&hover);
    target.connect_motion(move |target, _, y| {
        if let Some(action) = pin_hover(target, &moving, &moved, y) {
            return action;
        }
        let destination = (moving.resolve)();
        if place_of(destination.as_ref()) != *moved.place.borrow() {
            return hover_over(target, &moving, &moved);
        }
        action_for(target, destination, &moved)
    });

    let leaving = Rc::clone(&hover);
    let left = Rc::clone(&site);
    target.connect_leave(move |_| {
        leaving.clear();
        if let Some(edge) = &left.edge {
            (edge.show)(None);
        }
    });

    let runtime = Rc::clone(runtime);
    let dropped_hover = Rc::clone(&hover);
    target.connect_drop(move |target, value, x, y| {
        let modifiers = target.current_event_state();
        let same = dropped_hover.same_device.get();
        dropped_hover.clear();
        if let Some(edge) = &site.edge {
            (edge.show)(None);
            if let Some(after) = pin_side(target, &site, y)
                && let Some(folders) = local_folders(target)
            {
                (edge.pin)(folders, after);
                return true;
            }
            if let Some(Destination::Folder(folder)) = (site.resolve)()
                && local_files(target).is_some_and(|files| !may_drop(&files, &folder))
            {
                return false;
            }
        }
        let Some(payload) = payload(value) else {
            return false;
        };
        let Some(widget) = target.widget() else {
            return false;
        };
        let asks = local_asks(target);
        let offered = offered(target);
        let destination = (site.resolve)();
        let done = Rc::clone(&site.done);
        let runtime = Rc::clone(&runtime);
        let into = move |folder: gio::File| {
            let kind = match &payload {
                Payload::Files(files) => {
                    let same = same.unwrap_or_else(|| same_device(files, &folder));
                    let kind = operations::chosen_kind(modifiers, same, is_trash(&folder));
                    let action = settle(operations::drag_action(kind), offered);
                    operations::kind_of_action(action, is_trash(&folder))
                }
                Payload::Text(_) => Some(Kind::Copy),
            };
            let Some(kind) = kind else {
                return;
            };
            let shown = widget.root().is_some();
            if shown && asks && matches!(payload, Payload::Files(_)) && !is_trash(&folder) {
                choose(&widget, x, y, &runtime, payload, folder, done);
            } else {
                perform(&widget, &runtime, payload, folder, kind, done);
            }
        };
        match destination {
            Some(Destination::Folder(folder)) => {
                into(folder);
                true
            }
            Some(Destination::Volume(volume)) => {
                mount_then(&volume, target.widget(), into);
                true
            }
            None => false,
        }
    });
    target
}

fn mount_then(
    volume: &gio::Volume,
    widget: Option<gtk::Widget>,
    then: impl FnOnce(gio::File) + 'static,
) {
    if let Some(mount) = volume.get_mount() {
        return then(mount.root());
    }
    let parent = widget
        .and_then(|widget| widget.root())
        .and_downcast::<gtk::Window>();
    let operation = gtk::MountOperation::new(parent.as_ref());
    let mounted = volume.clone();
    volume.mount(
        gio::MountMountFlags::NONE,
        Some(&operation),
        gio::Cancellable::NONE,
        move |result| {
            if result.is_ok()
                && let Some(mount) = mounted.get_mount()
            {
                then(mount.root());
            }
        },
    );
}

pub fn asker(widget: &gtk::Widget) -> Asker {
    let weak = widget.downgrade();
    Rc::new(move |conflict, cancellable, reply| {
        let parent = weak
            .upgrade()
            .and_then(|widget| widget.root())
            .and_downcast::<gtk::Window>();
        conflict::ask(parent.as_ref(), conflict, &cancellable, reply);
    })
}

pub fn request_for(payload: Payload, folder: &gio::File, kind: Kind) -> Request {
    match payload {
        Payload::Files(files) if kind == Kind::Trash => Request::trash(files),
        Payload::Files(files) => Request::new(kind, files, folder),
        Payload::Text(text) if is_link(&text) => {
            Request::new(Kind::Copy, vec![gio::File::for_uri(&text)], folder)
        }
        Payload::Text(text) => Request::create(folder, tr(DROPPED_TEXT), text.into_bytes()),
    }
}

pub fn perform(
    widget: &gtk::Widget,
    runtime: &Rc<Runtime>,
    payload: Payload,
    folder: gio::File,
    kind: Kind,
    done: Finished,
) {
    let request = request_for(payload, &folder, kind);
    runtime
        .operations
        .start(request, asker(widget), move |report| done(&folder, report));
}

fn choose(
    widget: &gtk::Widget,
    x: f64,
    y: f64,
    runtime: &Rc<Runtime>,
    payload: Payload,
    folder: gio::File,
    done: Finished,
) {
    let popover = gtk::Popover::new();
    popover.add_css_class("raf-drop-menu");
    popover.set_has_arrow(false);
    popover.set_parent(widget);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    popover.set_child(Some(&column));
    let payload = Rc::new(RefCell::new(Some(payload)));
    for (title, kind) in [
        (tr("Move here"), Some(Kind::Move)),
        (tr("Copy here"), Some(Kind::Copy)),
        (tr("Link here"), Some(Kind::Link)),
        (tr("Cancel"), None),
    ] {
        let button = gtk::Button::with_label(title);
        button.set_has_frame(false);
        if let Some(label) = button.child().and_downcast::<gtk::Label>() {
            label.set_xalign(0.0);
        }
        let payload = Rc::clone(&payload);
        let popover_ref = popover.downgrade();
        let widget = widget.clone();
        let runtime = Rc::clone(runtime);
        let folder = folder.clone();
        let done = Rc::clone(&done);
        button.connect_clicked(move |_| {
            if let Some(popover) = popover_ref.upgrade() {
                popover.popdown();
            }
            if let (Some(kind), Some(payload)) = (kind, payload.borrow_mut().take()) {
                perform(
                    &widget,
                    &runtime,
                    payload,
                    folder.clone(),
                    kind,
                    Rc::clone(&done),
                );
            }
        });
        column.append(&button);
    }
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_single_urls() {
        assert!(is_link("https://example.org/file.zip"));
        assert!(is_link("sftp://host/folder/a.txt"));
        assert!(!is_link("hello world"));
        assert!(!is_link("https://a.org/x\nhttps://b.org/y"));
        assert!(!is_link("file:///home/u/a.txt"));
    }

    #[test]
    fn devices_compare_by_mount_and_remotes_by_host() {
        let root = tempfile::tempdir().unwrap();
        let inside = gio::File::for_path(root.path().join("a"));
        std::fs::write(root.path().join("a"), "x").unwrap();
        assert!(same_device(&[inside], &gio::File::for_path(root.path())));
        let remote = gio::File::for_uri("sftp://host/home/u/a.txt");
        assert!(same_device(
            std::slice::from_ref(&remote),
            &gio::File::for_uri("sftp://host/srv")
        ));
        assert!(!same_device(
            &[remote],
            &gio::File::for_uri("sftp://other/srv")
        ));
        assert!(same_device(
            &[gio::File::for_uri("trash:///a")],
            &gio::File::for_path("/tmp")
        ));
        assert!(!same_device(&[], &gio::File::for_path("/tmp")));
    }

    #[test]
    fn text_becomes_a_download_or_a_new_file() {
        let folder = gio::File::for_path("/tmp/x");
        let download = request_for(
            Payload::Text("https://e.org/a.zip".into()),
            &folder,
            Kind::Copy,
        );
        assert_eq!(download.kind, Kind::Copy);
        assert_eq!(download.sources[0].uri(), "https://e.org/a.zip");
        let note = request_for(Payload::Text("some words".into()), &folder, Kind::Copy);
        assert_eq!(note.kind, Kind::Create);
        assert_eq!(note.text.unwrap().0, DROPPED_TEXT);
        let trashed = request_for(Payload::Files(vec![folder.clone()]), &folder, Kind::Trash);
        assert_eq!(trashed.kind, Kind::Trash);
        assert!(settle(gdk::DragAction::MOVE, gdk::DragAction::COPY) == gdk::DragAction::COPY);
        assert!(is_trash(&gio::File::for_uri("trash:///")));
    }
}
