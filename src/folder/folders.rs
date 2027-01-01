use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_channel::Sender;
use gtk::gio;
use gtk::gio::prelude::*;

use crate::folder::batching::BatchPolicy;
use crate::folder::cache::LruCache;
use crate::folder::entry::Entry;
use crate::folder::entry_object::EntryObject;
use crate::folder::listing::{directory_stamp, read_directory};
use crate::folder::messages::{DirectoryStamp, Failure, FolderId, FolderMessage};
use crate::folder::monitor::MonitorService;
use crate::folder::workers::WorkerPool;
use crate::places::network;

const MAX_WORKER_THREADS: usize = 8;
const WORKER_IDLE_LIFETIME: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    Loading,
    Ready,
    Failed(String),
}

pub enum FolderEvent<'a> {
    Reset,
    Appended(&'a [EntryObject]),
    Removed(&'a EntryObject),
    Replaced {
        old: &'a EntryObject,
        new: &'a EntryObject,
    },
    StateChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObserverId(u64);

type Observer = Rc<dyn Fn(&FolderEvent)>;

pub struct Folder {
    id: FolderId,
    location: gio::File,
    state: RefCell<LoadState>,
    not_mounted: Cell<bool>,
    generation: Cell<u64>,
    stamp: Cell<Option<DirectoryStamp>>,
    cancellable: RefCell<gio::Cancellable>,
    entries: RefCell<Vec<EntryObject>>,
    positions: RefCell<HashMap<OsString, usize>>,
    observers: RefCell<Vec<(ObserverId, Observer)>>,
    next_observer: Cell<u64>,
    _live: crate::diagnostics::census::FolderCount,
}

impl Folder {
    fn new(id: FolderId, location: gio::File) -> Self {
        Self {
            id,
            location,
            state: RefCell::new(LoadState::Loading),
            not_mounted: Cell::new(false),
            generation: Cell::new(0),
            stamp: Cell::new(None),
            cancellable: RefCell::new(gio::Cancellable::new()),
            entries: RefCell::default(),
            positions: RefCell::default(),
            observers: RefCell::default(),
            next_observer: Cell::new(0),
            _live: Default::default(),
        }
    }

    pub fn location(&self) -> &gio::File {
        &self.location
    }

    pub fn state(&self) -> LoadState {
        self.state.borrow().clone()
    }

    pub fn is_loading(&self) -> bool {
        *self.state.borrow() == LoadState::Loading
    }

    pub fn needs_mount(&self) -> bool {
        self.not_mounted.get() && self.is_failed()
    }

    pub fn entries(&self) -> Ref<'_, Vec<EntryObject>> {
        self.entries.borrow()
    }

    pub fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    pub fn observe(&self, observer: impl Fn(&FolderEvent) + 'static) -> ObserverId {
        let id = ObserverId(self.next_observer.get());
        self.next_observer.set(id.0 + 1);
        self.observers.borrow_mut().push((id, Rc::new(observer)));
        id
    }

    pub fn unobserve(&self, id: ObserverId) {
        self.observers
            .borrow_mut()
            .retain(|(observer, _)| *observer != id);
    }

    fn notify(&self, event: &FolderEvent) {
        let observers: Vec<Observer> = self
            .observers
            .borrow()
            .iter()
            .map(|(_, observer)| Rc::clone(observer))
            .collect();
        for observer in observers {
            observer(event);
        }
    }

    fn set_state(&self, state: LoadState) {
        if self.state.replace(state.clone()) != state {
            self.notify(&FolderEvent::StateChanged);
        }
    }

    fn clear(&self) {
        self.positions.borrow_mut().clear();
        let had_entries = !self.entries.replace(Vec::new()).is_empty();
        if had_entries {
            self.notify(&FolderEvent::Reset);
        }
    }

    fn begin_loading(&self) -> (u64, gio::Cancellable) {
        let cancellable = gio::Cancellable::new();
        self.cancellable.replace(cancellable.clone()).cancel();
        self.generation.set(self.generation.get() + 1);
        self.not_mounted.set(false);
        self.clear();
        self.set_state(LoadState::Loading);
        (self.generation.get(), cancellable)
    }

    fn fail(&self, reason: String, not_mounted: bool) {
        self.not_mounted.set(not_mounted);
        self.cancellable.borrow().cancel();
        self.generation.set(self.generation.get() + 1);
        self.clear();
        self.set_state(LoadState::Failed(reason));
    }

    fn is_failed(&self) -> bool {
        matches!(*self.state.borrow(), LoadState::Failed(_))
    }

    fn position_of(&self, file_name: &OsStr) -> Option<usize> {
        self.positions.borrow().get(file_name).copied()
    }

    fn push(&self, entry: Entry) -> EntryObject {
        let object = EntryObject::new(entry);
        let mut entries = self.entries.borrow_mut();
        self.positions
            .borrow_mut()
            .insert(object.entry().file_name().to_os_string(), entries.len());
        entries.push(object.clone());
        object
    }

    fn replace_at(&self, position: usize, entry: Entry) {
        if *self.entries.borrow()[position].entry() == entry {
            return;
        }
        let new = EntryObject::new(entry);
        let old = std::mem::replace(&mut self.entries.borrow_mut()[position], new.clone());
        self.notify(&FolderEvent::Replaced {
            old: &old,
            new: &new,
        });
    }

    fn add_batch(&self, batch: Vec<Entry>) {
        let mut appended = Vec::with_capacity(batch.len());
        for entry in batch {
            match self.position_of(entry.file_name()) {
                Some(position) => self.replace_at(position, entry),
                None => appended.push(self.push(entry)),
            }
        }
        if !appended.is_empty() {
            self.notify(&FolderEvent::Appended(&appended));
        }
    }

    fn remove(&self, file_name: &OsStr) {
        let Some(position) = self.positions.borrow_mut().remove(file_name) else {
            return;
        };
        let removed = {
            let mut entries = self.entries.borrow_mut();
            let removed = entries.swap_remove(position);
            if let Some(moved) = entries.get(position) {
                self.positions
                    .borrow_mut()
                    .insert(moved.entry().file_name().to_os_string(), position);
            }
            removed
        };
        self.notify(&FolderEvent::Removed(&removed));
    }
}

pub struct FolderCache {
    folders: RefCell<LruCache<String, Rc<Folder>>>,
    by_id: RefCell<HashMap<FolderId, Weak<Folder>>>,
    next_id: Cell<u64>,
    workers: WorkerPool,
    monitor: MonitorService,
    messages: Sender<FolderMessage>,
}

impl FolderCache {
    pub fn new(max_folders: usize, max_entries: usize, messages: Sender<FolderMessage>) -> Self {
        Self {
            folders: RefCell::new(LruCache::new(max_folders, max_entries)),
            by_id: RefCell::default(),
            next_id: Cell::new(0),
            workers: WorkerPool::new(MAX_WORKER_THREADS, WORKER_IDLE_LIFETIME),
            monitor: MonitorService::start(messages.clone()),
            messages,
        }
    }

    pub fn open(&self, location: &gio::File) -> Rc<Folder> {
        let key = location.uri().to_string();
        let cached = self.folders.borrow_mut().get(&key).cloned();
        if let Some(folder) = cached {
            self.revisit(&folder);
            return folder;
        }
        let id = FolderId(self.next_id.get());
        self.next_id.set(id.0 + 1);
        let folder = Rc::new(Folder::new(id, location.clone()));
        self.folders.borrow_mut().insert(key, Rc::clone(&folder), 0);
        self.by_id.borrow_mut().insert(id, Rc::downgrade(&folder));
        self.monitor.watch(id, location);
        self.start_listing(&folder);
        folder
    }

    pub fn set_limits(&self, max_folders: usize, max_entries: usize) {
        self.folders
            .borrow_mut()
            .set_limits(max_folders, max_entries);
        self.trim();
    }

    pub fn reload(&self, folder: &Folder) {
        self.start_listing(folder);
    }

    pub fn trim(&self) {
        let evicted = self.folders.borrow_mut().evict(Self::unused);
        self.forget(evicted);
    }

    /// Drops every folder no tab holds, whatever the limits, and says how many went. A
    /// folder a tab shows, still loading or not, is held by that tab and stays.
    pub fn release_unused(&self) -> usize {
        let evicted = self.folders.borrow_mut().evict_all(Self::unused);
        let dropped = evicted.len();
        self.forget(evicted);
        dropped
    }

    fn unused(folder: &Rc<Folder>) -> bool {
        Rc::strong_count(folder) == 1
    }

    fn forget(&self, evicted: Vec<Rc<Folder>>) {
        for folder in evicted {
            folder.cancellable.borrow().cancel();
            self.monitor.unwatch(folder.id);
            self.by_id.borrow_mut().remove(&folder.id);
        }
    }

    fn start_listing(&self, folder: &Folder) {
        if let Some(unsupported) = network::unsupported(&folder.location) {
            crate::diagnostics::log::warn(
                "folder",
                "cannot list the folder",
                &[
                    ("folder", &folder.id.0),
                    ("uri", &folder.location.uri()),
                    ("reason", &unsupported.logged),
                ],
            );
            folder.fail(unsupported.shown, false);
            return;
        }
        let (generation, cancellable) = folder.begin_loading();
        let id = folder.id;
        let directory = folder.location.clone();
        let messages = self.messages.clone();
        self.workers.spawn(move || {
            let stamp = directory_stamp(&directory);
            let listed = read_directory(
                &directory,
                &cancellable,
                BatchPolicy::default(),
                |entries| {
                    let _ = messages.try_send(FolderMessage::Batch {
                        folder: id,
                        generation,
                        entries,
                    });
                },
            );
            let outcome = listed.map(|()| stamp).map_err(|error| Failure {
                reason: error.message().to_string(),
                not_mounted: error.matches(gio::IOErrorEnum::NotMounted),
            });
            let _ = messages.try_send(FolderMessage::Finished {
                folder: id,
                generation,
                outcome,
            });
        });
    }

    fn revisit(&self, folder: &Folder) {
        match folder.state() {
            LoadState::Loading => {}
            LoadState::Failed(_) => self.start_listing(folder),
            LoadState::Ready => {
                let id = folder.id;
                let generation = folder.generation.get();
                let directory = folder.location.clone();
                let messages = self.messages.clone();
                self.workers.spawn(move || {
                    let _ = messages.try_send(FolderMessage::Revisited {
                        folder: id,
                        generation,
                        stamp: directory_stamp(&directory),
                    });
                });
            }
        }
    }

    fn folder(&self, id: FolderId) -> Option<Rc<Folder>> {
        self.by_id.borrow().get(&id).and_then(Weak::upgrade)
    }

    fn current(&self, id: FolderId, generation: u64) -> Option<Rc<Folder>> {
        self.folder(id)
            .filter(|folder| folder.generation.get() == generation)
    }

    fn update_weight(&self, folder: &Folder) {
        let key = folder.location.uri().to_string();
        self.folders.borrow_mut().set_weight(&key, folder.len());
    }

    pub fn handle(&self, message: FolderMessage) {
        match message {
            FolderMessage::Batch {
                folder,
                generation,
                entries,
            } => {
                if let Some(folder) = self.current(folder, generation) {
                    folder.add_batch(entries);
                    self.update_weight(&folder);
                }
            }
            FolderMessage::Finished {
                folder,
                generation,
                outcome,
            } => {
                if let Some(folder) = self.current(folder, generation) {
                    match outcome {
                        Ok(stamp) => {
                            folder.stamp.set(stamp);
                            folder.set_state(LoadState::Ready);
                        }
                        Err(Failure {
                            reason,
                            not_mounted,
                        }) => {
                            crate::diagnostics::log::warn(
                                "folder",
                                "cannot list the folder",
                                &[
                                    ("folder", &folder.id.0),
                                    ("uri", &folder.location.uri()),
                                    ("reason", &reason),
                                ],
                            );
                            folder.fail(reason, not_mounted);
                        }
                    }
                    self.update_weight(&folder);
                }
                self.trim();
            }
            FolderMessage::Revisited {
                folder,
                generation,
                stamp,
            } => {
                if let Some(folder) = self.current(folder, generation)
                    && !folder.is_loading()
                    && folder.stamp.get() != stamp
                {
                    self.start_listing(&folder);
                }
            }
            FolderMessage::Upserted {
                folder,
                entry,
                stamp,
            } => {
                if let Some(folder) = self.folder(folder).filter(|folder| !folder.is_failed()) {
                    folder.add_batch(vec![entry]);
                    folder.stamp.set(stamp);
                    self.update_weight(&folder);
                }
            }
            FolderMessage::Removed {
                folder,
                file_name,
                stamp,
            } => {
                if let Some(folder) = self.folder(folder).filter(|folder| !folder.is_failed()) {
                    folder.remove(&file_name);
                    folder.stamp.set(stamp);
                    self.update_weight(&folder);
                }
            }
            FolderMessage::Vanished { folder } => {
                if let Some(folder) = self.folder(folder) {
                    folder.fail(
                        crate::locale::tr("This folder no longer exists.").to_string(),
                        false,
                    );
                    self.update_weight(&folder);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::entry::{EntryKind, sample};

    fn folder() -> Folder {
        Folder::new(FolderId(1), gio::File::for_path("/srv/data"))
    }

    fn names(folder: &Folder) -> Vec<String> {
        let mut names: Vec<String> = folder
            .entries()
            .iter()
            .map(|object| object.entry().display_name().into_owned())
            .collect();
        names.sort();
        names
    }

    fn recorded_events(folder: &Folder) -> Rc<RefCell<Vec<String>>> {
        let events = Rc::new(RefCell::new(Vec::new()));
        let recorder = Rc::clone(&events);
        folder.observe(move |event| {
            let name = |object: &EntryObject| object.entry().display_name().into_owned();
            recorder.borrow_mut().push(match event {
                FolderEvent::Reset => "reset".to_string(),
                FolderEvent::Appended(batch) => format!("appended {}", batch.len()),
                FolderEvent::Removed(object) => format!("removed {}", name(object)),
                FolderEvent::Replaced { new, .. } => format!("replaced {}", name(new)),
                FolderEvent::StateChanged => "state".to_string(),
            });
        });
        events
    }

    fn file(name: &str, size: u64) -> Entry {
        sample(name, EntryKind::File, size, 0)
    }

    #[test]
    fn batches_append_and_duplicates_replace() {
        let folder = folder();
        let events = recorded_events(&folder);
        folder.add_batch(vec![file("a", 1), file("b", 1)]);
        folder.add_batch(vec![file("b", 2), file("c", 1)]);
        assert_eq!(names(&folder), ["a", "b", "c"]);
        assert_eq!(*events.borrow(), ["appended 2", "replaced b", "appended 1"]);
    }

    #[test]
    fn unchanged_entries_cause_no_event() {
        let folder = folder();
        folder.add_batch(vec![file("a", 1)]);
        let events = recorded_events(&folder);
        folder.add_batch(vec![file("a", 1)]);
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn removal_keeps_the_name_index_consistent() {
        let folder = folder();
        folder.add_batch(vec![file("a", 1), file("b", 1), file("c", 1)]);
        let events = recorded_events(&folder);
        folder.remove(OsStr::new("a"));
        folder.remove(OsStr::new("missing"));
        assert_eq!(names(&folder), ["b", "c"]);
        assert_eq!(*events.borrow(), ["removed a"]);
        folder.remove(OsStr::new("c"));
        folder.remove(OsStr::new("b"));
        assert_eq!(folder.len(), 0);
        folder.add_batch(vec![file("c", 9)]);
        assert_eq!(names(&folder), ["c"]);
    }

    #[test]
    fn reloading_resets_entries_and_bumps_the_generation() {
        let folder = folder();
        folder.add_batch(vec![file("a", 1)]);
        folder.set_state(LoadState::Ready);
        let events = recorded_events(&folder);
        let first = folder.cancellable.borrow().clone();
        let (generation, _) = folder.begin_loading();
        assert_eq!(generation, 1);
        assert!(first.is_cancelled());
        assert_eq!(folder.len(), 0);
        assert!(folder.is_loading());
        assert_eq!(*events.borrow(), ["reset", "state"]);
    }

    #[test]
    fn failure_drops_entries_and_keeps_the_reason() {
        let folder = folder();
        folder.add_batch(vec![file("a", 1)]);
        folder.fail("Permission denied".to_string(), false);
        assert_eq!(folder.len(), 0);
        assert_eq!(
            folder.state(),
            LoadState::Failed("Permission denied".into())
        );
        assert!(!folder.needs_mount());
    }

    #[test]
    fn an_unmounted_location_asks_for_a_mount_until_it_loads_again() {
        let folder = folder();
        folder.fail("The specified location is not mounted".to_string(), true);
        assert!(folder.needs_mount());
        folder.begin_loading();
        assert!(!folder.needs_mount());
        folder.set_state(LoadState::Ready);
        assert!(!folder.needs_mount());
    }

    #[test]
    fn observers_can_be_removed() {
        let folder = folder();
        let events = Rc::new(Cell::new(0));
        let counter = Rc::clone(&events);
        let observer = folder.observe(move |_| counter.set(counter.get() + 1));
        folder.add_batch(vec![file("a", 1)]);
        folder.unobserve(observer);
        folder.add_batch(vec![file("b", 1)]);
        assert_eq!(events.get(), 1);
    }

    fn pump_until(
        cache: &FolderCache,
        messages: &async_channel::Receiver<FolderMessage>,
        done: impl Fn() -> bool,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out");
            match messages.try_recv() {
                Ok(message) => cache.handle(message),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    #[test]
    fn cache_lists_shares_and_evicts_folders() {
        let root = tempfile::tempdir().unwrap();
        let mut locations = Vec::new();
        for name in ["one", "two", "three"] {
            let path = root.path().join(name);
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("file.txt"), "x").unwrap();
            locations.push(gio::File::for_path(path));
        }
        let (sender, messages) = async_channel::unbounded();
        let cache = FolderCache::new(2, 1000, sender);

        let one = cache.open(&locations[0]);
        pump_until(&cache, &messages, || one.state() == LoadState::Ready);
        assert_eq!(names(&one), ["file.txt"]);
        assert!(Rc::ptr_eq(&one, &cache.open(&locations[0])));

        let two = cache.open(&locations[1]);
        let three = cache.open(&locations[2]);
        pump_until(&cache, &messages, || {
            two.state() == LoadState::Ready && three.state() == LoadState::Ready
        });
        cache.trim();
        assert_eq!(cache.folders.borrow().len(), 3);

        drop(two);
        cache.trim();
        assert_eq!(cache.folders.borrow().len(), 2);
        assert!(Rc::ptr_eq(&one, &cache.open(&locations[0])));
        assert!(Rc::ptr_eq(&three, &cache.open(&locations[2])));
    }

    #[test]
    fn releasing_drops_every_folder_no_tab_holds() {
        let root = tempfile::tempdir().unwrap();
        let mut locations = Vec::new();
        for name in ["shown", "loading", "left", "also_left"] {
            let path = root.path().join(name);
            std::fs::create_dir(&path).unwrap();
            for n in 0..50 {
                std::fs::write(path.join(format!("file{n}")), "x").unwrap();
            }
            locations.push(gio::File::for_path(path));
        }
        let (sender, messages) = async_channel::unbounded();
        let cache = FolderCache::new(24, 120_000, sender);

        let shown = cache.open(&locations[0]);
        let left = cache.open(&locations[2]);
        let also_left = cache.open(&locations[3]);
        pump_until(&cache, &messages, || {
            [&shown, &left, &also_left]
                .iter()
                .all(|folder| folder.state() == LoadState::Ready)
        });
        let observed = shown.observe(|_| {});
        drop(left);
        drop(also_left);
        let loading = cache.open(&locations[1]);
        assert!(loading.is_loading());
        cache.trim();
        assert_eq!(
            cache.folders.borrow().len(),
            4,
            "under budget, trim keeps all"
        );

        assert_eq!(cache.release_unused(), 2);
        assert_eq!(cache.folders.borrow().len(), 2);
        assert!(Rc::ptr_eq(&shown, &cache.open(&locations[0])));
        assert!(Rc::ptr_eq(&loading, &cache.open(&locations[1])));
        pump_until(&cache, &messages, || loading.state() == LoadState::Ready);
        assert_eq!(loading.len(), 50);
        assert_eq!(shown.len(), 50);
        shown.unobserve(observed);

        let reopened = cache.open(&locations[2]);
        assert!(reopened.is_loading(), "a dropped folder is listed again");
        pump_until(&cache, &messages, || reopened.state() == LoadState::Ready);
        assert_eq!(reopened.len(), 50);
        assert_eq!(cache.release_unused(), 0);
    }

    #[test]
    fn revisit_reloads_a_folder_that_changed_unnoticed() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a"), "").unwrap();
        let location = gio::File::for_path(root.path());
        let (sender, messages) = async_channel::unbounded();
        let cache = FolderCache::new(4, 1000, sender);

        let folder = cache.open(&location);
        pump_until(&cache, &messages, || folder.state() == LoadState::Ready);
        folder.stamp.set(Some(DirectoryStamp {
            seconds: 1,
            microseconds: 0,
        }));
        let generation = folder.generation.get();
        cache.open(&location);
        pump_until(&cache, &messages, || {
            folder.generation.get() > generation && folder.state() == LoadState::Ready
        });
        assert_eq!(names(&folder), ["a"]);
    }

    #[test]
    fn missing_folder_fails_with_a_reason() {
        let root = tempfile::tempdir().unwrap();
        let (sender, messages) = async_channel::unbounded();
        let cache = FolderCache::new(4, 1000, sender);
        let folder = cache.open(&gio::File::for_path(root.path().join("absent")));
        pump_until(&cache, &messages, || !folder.is_loading());
        assert!(matches!(folder.state(), LoadState::Failed(reason) if !reason.is_empty()));
    }

    /// Hands the cache its messages, as the window does, until `done`. `nudge` runs while
    /// nothing arrives, because the monitor starts on a thread of its own.
    fn pump(
        cache: &FolderCache,
        messages: &async_channel::Receiver<FolderMessage>,
        mut nudge: impl FnMut(),
        done: impl Fn() -> bool,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "nothing happened");
            match messages.try_recv() {
                Ok(message) => cache.handle(message),
                Err(_) => {
                    nudge();
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
    }

    fn cache() -> (FolderCache, async_channel::Receiver<FolderMessage>) {
        let (sender, messages) = async_channel::unbounded();
        (FolderCache::new(10, 1000, sender), messages)
    }

    #[test]
    fn an_open_folder_follows_what_happens_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shown");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("a"), "1").unwrap();
        let (cache, messages) = cache();
        let folder = cache.open(&gio::File::for_path(&path));
        assert!(folder.is_loading());
        pump(
            &cache,
            &messages,
            || {},
            || folder.state() == LoadState::Ready,
        );
        assert_eq!(names(&folder), ["a"]);

        pump(
            &cache,
            &messages,
            || std::fs::write(path.join("b"), "2").unwrap(),
            || names(&folder) == ["a", "b"],
        );
        std::fs::rename(path.join("a"), path.join("c")).unwrap();
        pump(&cache, &messages, || {}, || names(&folder) == ["b", "c"]);
        std::fs::remove_file(path.join("b")).unwrap();
        pump(&cache, &messages, || {}, || names(&folder) == ["c"]);
        std::fs::remove_dir_all(&path).unwrap();
        pump(&cache, &messages, || {}, || folder.is_failed());
    }

    #[test]
    fn a_missing_folder_fails_and_loads_when_opened_again() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("later");
        let location = gio::File::for_path(&path);
        let (cache, messages) = cache();
        let folder = cache.open(&location);
        pump(&cache, &messages, || {}, || folder.is_failed());
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("a"), "").unwrap();
        assert!(Rc::ptr_eq(&folder, &cache.open(&location)));
        pump(
            &cache,
            &messages,
            || {},
            || folder.state() == LoadState::Ready,
        );
        assert_eq!(names(&folder), ["a"]);
    }

    #[test]
    fn only_folders_no_tab_holds_are_dropped() {
        let root = tempfile::tempdir().unwrap();
        let open = |cache: &FolderCache, name: &str| {
            let path = root.path().join(name);
            std::fs::create_dir_all(&path).unwrap();
            cache.open(&gio::File::for_path(path))
        };
        let (cache, _messages) = cache();
        let held = open(&cache, "held");
        drop(open(&cache, "left"));
        assert_eq!(cache.release_unused(), 1);
        assert!(Rc::ptr_eq(&held, &open(&cache, "held")));

        drop(open(&cache, "one"));
        drop(open(&cache, "two"));
        cache.set_limits(1, 1000);
        assert_eq!(cache.by_id.borrow().len(), 1);
        assert!(cache.folder(held.id).is_some());
    }
}
