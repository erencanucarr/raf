pub mod mounting;
pub mod network;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::{PLACE_ENTRIES, SidebarConfig};
use crate::locale::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mounted {
    Always,
    Yes,
    No,
}

#[derive(Clone)]
pub enum Target {
    File(gio::File),
    Volume(gio::Volume),
}

/// What a row of the Places section is called in `sidebar.order`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    Entry(&'static str),
    Bookmark(String),
}

impl Slot {
    pub fn name(&self) -> &str {
        match self {
            Slot::Entry(name) => name,
            Slot::Bookmark(folder) => folder,
        }
    }
}

pub struct Place {
    pub label: String,
    pub icon: gio::Icon,
    pub target: Target,
    pub mounted: Mounted,
    /// Set in the Places section only.
    pub slot: Option<Slot>,
}

impl Place {
    fn new(label: &str, icon: &gio::Icon, target: Target, mounted: Mounted) -> Self {
        Self {
            label: label.to_string(),
            icon: icon.clone(),
            target,
            mounted,
            slot: None,
        }
    }

    fn in_slot(self, slot: Slot) -> Self {
        Self {
            slot: Some(slot),
            ..self
        }
    }

    fn folder(label: &str, icon: &str, file: gio::File) -> Self {
        Self::new(
            label,
            &gio::ThemedIcon::new(icon).upcast(),
            Target::File(file),
            Mounted::Always,
        )
    }

    pub fn location(&self) -> Option<gio::File> {
        match &self.target {
            Target::File(file) => Some(file.clone()),
            Target::Volume(volume) => volume.get_mount().map(|mount| mount.root()),
        }
    }

    fn key(&self) -> (String, Option<String>, Mounted, Option<String>) {
        (
            self.label.clone(),
            self.location().map(|file| file.uri().to_string()),
            self.mounted,
            IconExt::to_string(&self.icon).map(|icon| icon.to_string()),
        )
    }
}

pub fn place_of(item: &glib::Object) -> Option<std::cell::Ref<'_, Place>> {
    item.downcast_ref::<glib::BoxedAnyObject>()?
        .try_borrow::<Place>()
        .ok()
}

type Keys = Vec<(String, Option<String>, Mounted, Option<String>)>;

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_EVERY: u32 = 15;

pub struct Places {
    pub places: gio::ListStore,
    pub network: gio::ListStore,
    pub devices: gio::ListStore,
    home: gio::File,
    sidebar: RefCell<SidebarConfig>,
    monitor: gio::VolumeMonitor,
    bookmarks: Option<gio::FileMonitor>,
    mountinfo: RefCell<Option<std::fs::File>>,
    shown: RefCell<[Keys; 3]>,
    pending: Cell<bool>,
    reachable: RefCell<HashMap<PathBuf, bool>>,
    probing: RefCell<HashSet<PathBuf>>,
}

const SPECIAL_FOLDERS: [(glib::UserDirectory, &str, &str); 8] = [
    (
        glib::UserDirectory::Desktop,
        "desktop",
        "user-desktop-symbolic",
    ),
    (
        glib::UserDirectory::Downloads,
        "downloads",
        "folder-download-symbolic",
    ),
    (
        glib::UserDirectory::Templates,
        "templates",
        "folder-templates-symbolic",
    ),
    (
        glib::UserDirectory::PublicShare,
        "public",
        "folder-publicshare-symbolic",
    ),
    (
        glib::UserDirectory::Documents,
        "documents",
        "folder-documents-symbolic",
    ),
    (glib::UserDirectory::Music, "music", "folder-music-symbolic"),
    (
        glib::UserDirectory::Pictures,
        "pictures",
        "folder-pictures-symbolic",
    ),
    (
        glib::UserDirectory::Videos,
        "videos",
        "folder-videos-symbolic",
    ),
];

pub struct LocalMount {
    pub device: PathBuf,
    pub path: PathBuf,
}

fn unescape_octal(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let code = bytes
            .get(index + 1..index + 4)
            .filter(|digits| {
                bytes[index] == b'\\' && digits.iter().all(|d| (b'0'..=b'7').contains(d))
            })
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                index += 4;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Every mount point in `/proc/self/mountinfo` text, in its order.
pub fn mount_points(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| line.split(' ').nth(4))
        .map(|path| PathBuf::from(unescape_octal(path)))
        .collect()
}

pub fn parse_mountinfo(text: &str) -> Vec<LocalMount> {
    text.lines()
        .filter_map(|line| {
            let (before, after) = line.split_once(" - ")?;
            let fields: Vec<&str> = before.split(' ').collect();
            let root = fields.get(3)?;
            let path = unescape_octal(fields.get(4)?);
            let device = after.split(' ').nth(1)?;
            if *root != "/" || !device.starts_with("/dev/") || !path.starts_with("/mnt/") {
                return None;
            }
            Some(LocalMount {
                device: PathBuf::from(unescape_octal(device)),
                path: PathBuf::from(path),
            })
        })
        .collect()
}

fn device_label(device: &Path) -> Option<String> {
    let device = std::fs::canonicalize(device).ok()?;
    std::fs::read_dir("/dev/disk/by-label")
        .ok()?
        .flatten()
        .find(|link| std::fs::canonicalize(link.path()).ok().as_deref() == Some(device.as_path()))
        .map(|link| unescape_hex(&link.file_name().to_string_lossy()))
}

fn unescape_hex(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let code = bytes
            .get(index + 2..index + 4)
            .filter(|_| bytes[index] == b'\\' && bytes.get(index + 1) == Some(&b'x'))
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                index += 4;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn folder_file(text: &str, home: &gio::File) -> gio::File {
    if text == "~" {
        return home.clone();
    }
    match text.strip_prefix("~/") {
        Some(rest) => home.resolve_relative_path(rest),
        None if text.starts_with('/') => gio::File::for_path(text),
        None => gio::File::for_uri(&network::rewrite_address(text)),
    }
}

pub fn folder_text(file: &gio::File, home: &gio::File) -> String {
    if file.equal(home) {
        return "~".to_string();
    }
    if let Some(rest) = home.relative_path(file) {
        return format!("~/{}", rest.to_string_lossy());
    }
    file.path()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.uri().to_string())
}

/// Where a place stands. A bookmark without a place of its own goes where "bookmarks" is.
fn rank(name: &str, order: &[String]) -> usize {
    let position = |name: &str| order.iter().position(|placed| placed == name);
    position(name)
        .or_else(|| position("bookmarks"))
        .unwrap_or(order.len())
}

pub fn bookmarks_file() -> PathBuf {
    glib::user_config_dir().join("gtk-3.0").join("bookmarks")
}

pub fn parse_bookmarks(text: &str) -> Vec<(String, Option<String>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (uri, label) = match line.split_once(' ') {
                Some((uri, label)) => (uri, Some(label.trim()).filter(|label| !label.is_empty())),
                None => (line, None),
            };
            Some((uri.to_string(), label.map(str::to_string)))
        })
        .collect()
}

/// The bookmarks file without the lines for `folder`; other lines stay as they are.
pub fn without_bookmark(text: &str, folder: &gio::File) -> String {
    text.split_inclusive('\n')
        .filter(|line| !holds(line, folder))
        .collect()
}

fn holds(line: &str, folder: &gio::File) -> bool {
    parse_bookmarks(line)
        .iter()
        .any(|(uri, _)| gio::File::for_uri(uri).equal(folder))
}

/// Whether the bookmarks file `text` has a line for `folder`, however its URI is escaped.
pub fn is_bookmarked(text: &str, folder: &gio::File) -> bool {
    holds(text, folder)
}

/// The bookmarks file with a line for each of `folders` it does not hold yet, in their order,
/// and how many were added. They go beside the line of `anchor` when it is a bookmark, else at
/// the end. The file is shared with other apps, so every other line, label and comment stays
/// byte for byte; the URI is written as GTK writes it (`g_file_get_uri`), so other apps read
/// it and a later removal finds it.
pub fn with_bookmarks(
    text: &str,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> (String, usize) {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let mut added: Vec<&gio::File> = Vec::new();
    for folder in folders {
        let known = lines.iter().any(|line| holds(line, folder))
            || added.iter().any(|other| other.equal(folder));
        if !known {
            added.push(folder);
        }
    }
    if added.is_empty() {
        return (text.to_string(), 0);
    }
    let at = anchor
        .and_then(|(file, after)| {
            lines
                .iter()
                .position(|line| holds(line, file))
                .map(|index| index + usize::from(after))
        })
        .unwrap_or(lines.len());
    // A last line without its newline would otherwise run into the first added one.
    if at == lines.len()
        && let Some(last) = lines.last_mut()
        && !last.ends_with('\n')
    {
        last.push('\n');
    }
    let count = added.len();
    let new = added
        .into_iter()
        .map(|folder| format!("{}\n", folder.uri()));
    lines.splice(at..at, new);
    (lines.concat(), count)
}

fn base_name(file: &gio::File) -> String {
    file.basename()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty() && name != "/")
        .unwrap_or_else(|| file.uri().to_string())
}

impl Places {
    pub fn new(home: &gio::File, sidebar: &SidebarConfig) -> Rc<Self> {
        let bookmarks = gio::File::for_path(bookmarks_file())
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        let this = Rc::new(Self {
            places: gio::ListStore::new::<glib::BoxedAnyObject>(),
            network: gio::ListStore::new::<glib::BoxedAnyObject>(),
            devices: gio::ListStore::new::<glib::BoxedAnyObject>(),
            home: home.clone(),
            sidebar: RefCell::new(sidebar.clone()),
            monitor: gio::VolumeMonitor::get(),
            bookmarks,
            mountinfo: RefCell::new(std::fs::File::open("/proc/self/mountinfo").ok()),
            shown: RefCell::default(),
            pending: Cell::new(false),
            reachable: RefCell::default(),
            probing: RefCell::default(),
        });
        this.follow_changes();
        this.probe_bookmarks();
        this.rebuild();
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(PROBE_EVERY, move || {
            let Some(places) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            places.probe_bookmarks();
            glib::ControlFlow::Continue
        });
        this
    }

    /// The bookmarked folders that have a path: local ones, and GVfs locations through their
    /// FUSE mount. A `stat` on any of them can freeze on a share that is down.
    fn bookmark_paths(&self) -> Vec<PathBuf> {
        if !self.sidebar.borrow().shows("bookmarks") {
            return Vec::new();
        }
        let text = std::fs::read_to_string(bookmarks_file()).unwrap_or_default();
        parse_bookmarks(&text)
            .iter()
            .filter_map(|(uri, _)| gio::File::for_uri(uri).path())
            .collect()
    }

    /// Checks every local bookmark on a thread of its own, so one on an NFS or SSHFS share
    /// that does not answer is hidden instead of freezing the window that draws it.
    fn probe_bookmarks(self: &Rc<Self>) {
        for path in self.bookmark_paths() {
            self.probe(path);
        }
    }

    fn probe(self: &Rc<Self>, path: PathBuf) {
        if !self.probing.borrow_mut().insert(path.clone()) {
            return;
        }
        let (sender, receiver) = async_channel::bounded(1);
        let checked = path.clone();
        let spawned = std::thread::Builder::new()
            .name("raf-probe".to_string())
            .spawn(move || {
                let _ = sender.send_blocking(checked.is_dir());
            });
        if spawned.is_err() {
            self.probing.borrow_mut().remove(&path);
            return;
        }
        let weak = Rc::downgrade(self);
        let waited = path.clone();
        glib::timeout_add_local_once(PROBE_TIMEOUT, move || {
            if let Some(places) = weak.upgrade()
                && places.probing.borrow().contains(&waited)
            {
                places.learn(waited, false);
            }
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = receiver.recv().await.unwrap_or(false);
            if let Some(places) = weak.upgrade() {
                places.probing.borrow_mut().remove(&path);
                places.learn(path, found);
            }
        });
    }

    fn learn(self: &Rc<Self>, path: PathBuf, reachable: bool) {
        let before = self.reachable.borrow_mut().insert(path, reachable);
        if before != Some(reachable) {
            self.schedule();
        }
    }

    pub fn is_unreachable(&self, file: &gio::File) -> bool {
        file.path()
            .is_some_and(|path| self.reachable.borrow().get(&path) == Some(&false))
    }

    fn follow_changes(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let schedule = move || {
            if let Some(places) = weak.upgrade() {
                places.probe_bookmarks();
                places.schedule();
            }
        };
        let monitor = &self.monitor;
        let again = schedule.clone();
        monitor.connect_volume_added(move |_, _| again());
        let again = schedule.clone();
        monitor.connect_volume_removed(move |_, _| again());
        let again = schedule.clone();
        monitor.connect_volume_changed(move |_, _| again());
        let again = schedule.clone();
        monitor.connect_mount_added(move |_, _| again());
        let again = schedule.clone();
        monitor.connect_mount_removed(move |_, _| again());
        let again = schedule.clone();
        monitor.connect_mount_changed(move |_, _| again());
        if let Some(fd) = self.mountinfo.borrow().as_ref().map(AsRawFd::as_raw_fd) {
            let weak = Rc::downgrade(self);
            glib_unix::unix_fd_add_local(
                fd,
                glib::IOCondition::PRI | glib::IOCondition::ERR,
                move |_, _| {
                    let Some(places) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if let Some(file) = places.mountinfo.borrow_mut().as_mut() {
                        let mut drained = Vec::new();
                        let _ = file.rewind().and_then(|_| file.read_to_end(&mut drained));
                    }
                    places.probe_bookmarks();
                    places.schedule();
                    glib::ControlFlow::Continue
                },
            );
        }
        if let Some(bookmarks) = &self.bookmarks {
            bookmarks.connect_changed(move |_, _, _, _| schedule());
        }
    }

    fn schedule(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(places) = weak.upgrade() {
                places.pending.set(false);
                places.rebuild();
            }
        });
    }

    fn rebuild(&self) {
        let lists = [
            (&self.places, self.list_places()),
            (&self.network, self.list_network()),
            (&self.devices, self.list_devices()),
        ];
        let mut shown = self.shown.borrow_mut();
        for (index, (store, places)) in lists.into_iter().enumerate() {
            let keys: Keys = places.iter().map(Place::key).collect();
            if shown[index] == keys {
                continue;
            }
            shown[index] = keys;
            let items: Vec<glib::BoxedAnyObject> =
                places.into_iter().map(glib::BoxedAnyObject::new).collect();
            store.splice(0, store.n_items(), &items);
        }
    }

    pub fn relabel(&self) {
        self.rebuild();
    }

    pub fn set_sidebar(self: &Rc<Self>, sidebar: &SidebarConfig) {
        if *self.sidebar.borrow() == *sidebar {
            return;
        }
        self.sidebar.replace(sidebar.clone());
        self.probe_bookmarks();
        self.rebuild();
    }

    /// The configured order, with folders spelled as `folder_text` spells them.
    pub fn order(&self) -> Vec<String> {
        let sidebar = self.sidebar.borrow();
        sidebar
            .order
            .iter()
            .map(|name| {
                if PLACE_ENTRIES.contains(&name.as_str()) {
                    name.clone()
                } else {
                    folder_text(&folder_file(name, &self.home), &self.home)
                }
            })
            .collect()
    }

    /// The bookmarked folders, in the order of the bookmarks file.
    pub fn bookmarks(&self) -> Vec<String> {
        let text = std::fs::read_to_string(bookmarks_file()).unwrap_or_default();
        parse_bookmarks(&text)
            .iter()
            .map(|(uri, _)| folder_text(&gio::File::for_uri(uri), &self.home))
            .collect()
    }

    fn list_places(&self) -> Vec<Place> {
        let sidebar = self.sidebar.borrow();
        let mut places = Vec::new();
        if sidebar.shows("home") {
            places.push(
                Place::folder(tr("Home"), "user-home-symbolic", self.home.clone())
                    .in_slot(Slot::Entry("home")),
            );
        }
        let mut seen: Vec<PathBuf> = self.home.path().into_iter().collect();
        for (directory, entry, icon) in SPECIAL_FOLDERS {
            let Some(path) = glib::user_special_dir(directory) else {
                continue;
            };
            if seen.contains(&path) || !path.is_dir() {
                continue;
            }
            if sidebar.shows(entry) {
                let file = gio::File::for_path(&path);
                places
                    .push(Place::folder(&base_name(&file), icon, file).in_slot(Slot::Entry(entry)));
            }
            seen.push(path);
        }
        if sidebar.shows("bookmarks") {
            let text = std::fs::read_to_string(bookmarks_file()).unwrap_or_default();
            for (uri, label) in parse_bookmarks(&text) {
                let file = gio::File::for_uri(&uri);
                let path = file.path();
                if path.as_ref().is_some_and(|path| seen.contains(path))
                    || self.is_unreachable(&file)
                {
                    continue;
                }
                let icon = if file.is_native() {
                    "folder-symbolic"
                } else {
                    "folder-remote-symbolic"
                };
                let label = label.unwrap_or_else(|| base_name(&file));
                let slot = Slot::Bookmark(folder_text(&file, &self.home));
                places.push(Place::folder(&label, icon, file).in_slot(slot));
                seen.extend(path);
            }
        }
        if sidebar.shows("trash") {
            places.push(
                Place::folder(
                    tr("Trash"),
                    "user-trash-symbolic",
                    gio::File::for_uri("trash:///"),
                )
                .in_slot(Slot::Entry("trash")),
            );
        }
        let order = self.order();
        places.sort_by_key(|place| {
            place
                .slot
                .as_ref()
                .map_or(order.len(), |slot| rank(slot.name(), &order))
        });
        places
    }

    fn list_network(&self) -> Vec<Place> {
        if !self.sidebar.borrow().shows("network") {
            return Vec::new();
        }
        self.monitor
            .mounts()
            .into_iter()
            .filter(|mount| mount.volume().is_none() && !mount.is_shadowed())
            .filter(|mount| !mount.root().is_native())
            .map(|mount| {
                Place::new(
                    &mount.name(),
                    &mount.symbolic_icon(),
                    Target::File(mount.root()),
                    Mounted::Yes,
                )
            })
            .collect()
    }

    fn list_devices(&self) -> Vec<Place> {
        if !self.sidebar.borrow().shows("devices") {
            return Vec::new();
        }
        let is_root = |mount: &gio::Mount| mount.root().path().as_deref() == Some(Path::new("/"));
        let mut devices = vec![Place::folder(
            &glib::host_name(),
            "drive-harddisk-symbolic",
            gio::File::for_path("/"),
        )];
        for volume in self.monitor.volumes() {
            let mount = volume.get_mount().filter(|mount| !mount.is_shadowed());
            if mount.as_ref().is_some_and(is_root) {
                continue;
            }
            let mounted = if mount.is_some() {
                Mounted::Yes
            } else {
                Mounted::No
            };
            devices.push(Place::new(
                &volume.name(),
                &volume.symbolic_icon(),
                Target::Volume(volume.clone()),
                mounted,
            ));
        }
        for mount in self.monitor.mounts() {
            if mount.volume().is_some() || mount.is_shadowed() || is_root(&mount) {
                continue;
            }
            if !mount.root().is_native() {
                continue;
            }
            devices.push(Place::new(
                &mount.name(),
                &mount.symbolic_icon(),
                Target::File(mount.root()),
                Mounted::Yes,
            ));
        }
        let shown: Vec<PathBuf> = devices
            .iter()
            .filter_map(|place| place.location()?.path())
            .collect();
        let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        for mount in parse_mountinfo(&text) {
            if shown.contains(&mount.path) {
                continue;
            }
            let label = device_label(&mount.device).unwrap_or_else(|| {
                mount.path.file_name().map_or_else(
                    || mount.path.display().to_string(),
                    |name| name.to_string_lossy().into_owned(),
                )
            });
            devices.push(Place::new(
                &label,
                &gio::ThemedIcon::new("drive-harddisk-symbolic").upcast(),
                Target::File(gio::File::for_path(&mount.path)),
                Mounted::Yes,
            ));
        }
        devices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_follow_the_configured_order() {
        let order = ["trash", "~/b", "bookmarks", "home"].map(String::from);
        let mut places = ["home", "~/a", "~/b", "~/c", "trash"];
        places.sort_by_key(|name| rank(name, &order));
        assert_eq!(places, ["trash", "~/b", "~/a", "~/c", "home"]);
    }

    #[test]
    fn removing_a_bookmark_keeps_every_other_line() {
        let text = "# mine\nfile:///srv/a%20b Media\n\nfile:///srv/c\nsftp://h/x X";
        assert_eq!(
            without_bookmark(text, &gio::File::for_path("/srv/a b")),
            "# mine\n\nfile:///srv/c\nsftp://h/x X"
        );
        assert_eq!(
            without_bookmark(text, &gio::File::for_uri("sftp://h/x")),
            "# mine\nfile:///srv/a%20b Media\n\nfile:///srv/c\n"
        );
        assert_eq!(without_bookmark(text, &gio::File::for_path("/srv")), text);
    }

    #[test]
    fn bookmarked_folders_round_trip_through_home() {
        let home = gio::File::for_path("/home/u");
        let inside = gio::File::for_path("/home/u/Projects/raf");
        assert_eq!(folder_text(&inside, &home), "~/Projects/raf");
        assert_eq!(folder_text(&home, &home), "~");
        assert_eq!(folder_text(&gio::File::for_path("/srv"), &home), "/srv");
        assert_eq!(folder_file("~/Projects/raf", &home).path(), inside.path());
        assert_eq!(folder_file("~", &home).path(), home.path());
        assert_eq!(folder_file("sftp://h/x", &home).uri(), "sftp://h/x");
    }

    #[test]
    fn bookmarks_keep_uris_and_labels() {
        let text = "file:///home/user/Projects\n\nfile:///srv/media Media  \n# note\nsftp://host/data Server data\n";
        assert_eq!(
            parse_bookmarks(text),
            vec![
                ("file:///home/user/Projects".to_string(), None),
                ("file:///srv/media".to_string(), Some("Media".to_string())),
                (
                    "sftp://host/data".to_string(),
                    Some("Server data".to_string())
                ),
            ]
        );
    }

    #[test]
    fn mountinfo_keeps_whole_devices_under_mnt() {
        let text = "\
22 1 254:0 / / rw,relatime shared:1 - ext4 /dev/mapper/root rw
23 22 254:0 /nix/store /nix/store ro shared:2 - ext4 /dev/mapper/root rw
24 22 8:1 / /boot rw - vfat /dev/sda1 rw
25 22 8:17 / /mnt/870evo rw,relatime shared:5 - ntfs3 /dev/sdb1 rw
26 22 8:33 / /mnt/my\\040disk rw - ext4 /dev/sdc1 rw
27 22 0:40 / /mnt/share rw - nfs server:/export rw
28 22 8:17 /sub /mnt/bound rw - ntfs3 /dev/sdb1 rw
";
        let mounts = parse_mountinfo(text);
        let paths: Vec<&str> = mounts.iter().map(|m| m.path.to_str().unwrap()).collect();
        assert_eq!(paths, ["/mnt/870evo", "/mnt/my disk"]);
        assert_eq!(mounts[0].device, PathBuf::from("/dev/sdb1"));
        let points = mount_points(text);
        assert_eq!(points.len(), 7);
        assert_eq!(points[0], PathBuf::from("/"));
        assert_eq!(points[4], PathBuf::from("/mnt/my disk"));
    }

    #[test]
    fn labels_decode_escaped_bytes() {
        assert_eq!(unescape_hex("870\\x20EVO\\x201"), "870 EVO 1");
        assert_eq!(unescape_hex("plain"), "plain");
    }

    #[test]
    fn empty_bookmarks_give_nothing() {
        assert!(parse_bookmarks("").is_empty());
        assert!(parse_bookmarks("\n  \n").is_empty());
    }

    #[test]
    fn the_sidebar_lists_folders_and_hides_unreachable_bookmarks() {
        use crate::config::Config;
        use crate::testing::{isolated, wait, with_default_loop};
        let Some(home) = isolated(
            module_path!(),
            "the_sidebar_lists_folders_and_hides_unreachable_bookmarks",
            |root, _| {
                for folder in ["Downloads", "marked", "second", "config/gtk-3.0"] {
                    std::fs::create_dir_all(root.join(folder)).unwrap();
                }
                std::fs::write(
                    root.join("config/user-dirs.dirs"),
                    "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n",
                )
                .unwrap();
            },
        ) else {
            return;
        };
        let uri = |name: &str| gio::File::for_path(home.join(name)).uri();
        let marked = format!(
            "{} Mine\n{}\n{} Gone\n",
            uri("marked"),
            uri("Downloads"),
            uri("gone")
        );
        std::fs::write(bookmarks_file(), &marked).unwrap();
        let sidebar = |text: &str| Config::read(&format!("[sidebar]\n{text}")).0.sidebar;
        let labels = |store: &gio::ListStore| -> Vec<String> {
            store
                .iter::<glib::Object>()
                .map(|item| place_of(&item.unwrap()).unwrap().label.clone())
                .collect()
        };
        with_default_loop(|context| {
            let places = Places::new(
                &gio::File::for_path(&home),
                &sidebar("trash = false\norder = [\"downloads\", \"home\"]\n"),
            );
            // A bookmark that does not answer leaves the sidebar once the probe says so.
            wait(context, || {
                labels(&places.places) == ["Downloads", "Home", "Mine"]
            });
            assert!(places.is_unreachable(&gio::File::for_path(home.join("gone"))));

            std::fs::create_dir(home.join("gone")).unwrap();
            let more = format!("{marked}{} Second\n", uri("second"));
            std::fs::write(bookmarks_file(), more).unwrap();
            wait(context, || {
                labels(&places.places) == ["Downloads", "Home", "Mine", "Gone", "Second"]
            });

            places.set_sidebar(&sidebar("home = false\nbookmarks = false\n"));
            assert_eq!(labels(&places.places), ["Downloads", "Trash"]);
        });
    }

    #[test]
    fn adding_bookmarks_keeps_every_other_line() {
        let text = "# mine\nfile:///srv/a%20b Media\n\nsftp://h/x X";
        let at = |path: &str| gio::File::for_path(path);
        let (added, count) = with_bookmarks(
            text,
            &[at("/srv/a b"), at("/srv/new dir"), at("/srv/new dir")],
            None,
        );
        assert_eq!(count, 1);
        assert_eq!(
            added,
            "# mine\nfile:///srv/a%20b Media\n\nsftp://h/x X\nfile:///srv/new%20dir\n"
        );
        let (beside, _) = with_bookmarks(
            text,
            &[gio::File::for_uri("sftp://h/y")],
            Some((&at("/srv/a b"), true)),
        );
        assert_eq!(
            beside,
            "# mine\nfile:///srv/a%20b Media\nsftp://h/y\n\nsftp://h/x X"
        );
        let (before, _) = with_bookmarks(text, &[at("/c")], Some((&at("/srv/a b"), false)));
        assert_eq!(
            before,
            "# mine\nfile:///c\nfile:///srv/a%20b Media\n\nsftp://h/x X"
        );
        assert_eq!(
            with_bookmarks(text, &[at("/srv/a b")], None),
            (text.to_string(), 0)
        );
        assert_eq!(with_bookmarks("", &[at("/a")], None).0, "file:///a\n");
        assert!(is_bookmarked(text, &gio::File::for_uri("sftp://h/x")));
        assert!(!is_bookmarked(text, &at("/srv")));
    }
}
