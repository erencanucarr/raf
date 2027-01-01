use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

use crate::folder::batching::{BatchPolicy, Batcher};
use crate::folder::entry::{ContentType, Entry, EntryKind};
use crate::folder::messages::DirectoryStamp;

const ENTRY_ATTRIBUTES: &str = "standard::name,standard::type,standard::is-hidden,standard::size,standard::fast-content-type,time::modified";
/// For places whose children have names of their own to show: gvfs's trash names an item from
/// another drive after its path there, and recent:// after its URI. Only these ask for it, so
/// listing an ordinary folder costs no more.
const SHOWN_ENTRY_ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,standard::is-hidden,standard::size,standard::fast-content-type,time::modified";
const SHOWN_NAME_SCHEMES: &[&str] = &["trash", "recent"];

fn attributes_for(location: &gio::File) -> &'static str {
    if SHOWN_NAME_SCHEMES
        .iter()
        .any(|scheme| location.has_uri_scheme(scheme))
    {
        SHOWN_ENTRY_ATTRIBUTES
    } else {
        ENTRY_ATTRIBUTES
    }
}

const STAMP_ATTRIBUTES: &str = "time::modified,time::modified-usec";
const UNKNOWN_CONTENT_TYPE: &str = "application/octet-stream";

static CONTENT_TYPES: LazyLock<Mutex<HashMap<String, Arc<ContentType>>>> =
    LazyLock::new(Mutex::default);

fn describe_content_type(name: &str) -> ContentType {
    let icon_names = gio::content_type_get_icon(name)
        .downcast::<gio::ThemedIcon>()
        .map(|icon| icon.names().iter().map(|name| name.to_string()).collect())
        .unwrap_or_default();
    ContentType {
        name: name.into(),
        description: gio::content_type_get_description(name).as_str().into(),
        icon_names,
    }
}

fn interned_content_type(name: &str) -> Arc<ContentType> {
    let mut known = CONTENT_TYPES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = known.get(name) {
        return Arc::clone(existing);
    }
    let interned = Arc::new(describe_content_type(name));
    known.insert(name.to_string(), Arc::clone(&interned));
    interned
}

pub fn entry_from_info(info: &gio::FileInfo) -> Entry {
    let kind = match info.file_type() {
        gio::FileType::Directory => EntryKind::Directory,
        _ => EntryKind::File,
    };
    let content_type = info
        .attribute_string(gio::FILE_ATTRIBUTE_STANDARD_FAST_CONTENT_TYPE)
        .map_or_else(
            || interned_content_type(UNKNOWN_CONTENT_TYPE),
            |content_type| interned_content_type(&content_type),
        );
    let modified = info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED);
    let entry = Entry::new(
        info.name().into_os_string(),
        kind,
        info.is_hidden(),
        u64::try_from(info.size()).unwrap_or(0),
        i64::try_from(modified).unwrap_or(i64::MAX),
        content_type,
    );
    if !info.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_DISPLAY_NAME) {
        return entry;
    }
    entry.shown_as(&info.display_name())
}

pub fn read_directory(
    directory: &gio::File,
    cancellable: &gio::Cancellable,
    policy: BatchPolicy,
    mut deliver: impl FnMut(Vec<Entry>),
) -> Result<(), glib::Error> {
    let enumerator = directory.enumerate_children(
        attributes_for(directory),
        gio::FileQueryInfoFlags::NONE,
        Some(cancellable),
    )?;
    let mut batcher = Batcher::new(policy, Instant::now());
    while let Some(info) = enumerator.next_file(Some(cancellable))? {
        if let Some(batch) = batcher.push(entry_from_info(&info), Instant::now()) {
            deliver(batch);
        }
    }
    if let Some(batch) = batcher.finish() {
        deliver(batch);
    }
    Ok(())
}

pub fn query_entry(file: &gio::File) -> Result<Entry, glib::Error> {
    file.query_info(
        attributes_for(file),
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    )
    .map(|info| entry_from_info(&info))
}

pub fn directory_stamp(directory: &gio::File) -> Option<DirectoryStamp> {
    let info = directory
        .query_info(
            STAMP_ATTRIBUTES,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .ok()?;
    Some(DirectoryStamp {
        seconds: info.attribute_uint64(gio::FILE_ATTRIBUTE_TIME_MODIFIED),
        microseconds: info.attribute_uint32(gio::FILE_ATTRIBUTE_TIME_MODIFIED_USEC),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn list(directory: &std::path::Path, policy: BatchPolicy) -> Vec<Vec<Entry>> {
        let mut batches = Vec::new();
        read_directory(
            &gio::File::for_path(directory),
            &gio::Cancellable::new(),
            policy,
            |batch| batches.push(batch),
        )
        .unwrap();
        batches
    }

    #[test]
    fn only_places_with_names_of_their_own_ask_for_display_names() {
        assert_eq!(
            attributes_for(&gio::File::for_uri("trash:///")),
            SHOWN_ENTRY_ATTRIBUTES
        );
        assert_eq!(
            attributes_for(&gio::File::for_path("/tmp")),
            ENTRY_ATTRIBUTES
        );

        // What gvfs's trash gives for an item from another drive.
        let info = gio::FileInfo::new();
        info.set_name("\\mnt\\usb\\.Trash-1000\\files\\drv1.txt");
        info.set_display_name("drv1.txt");
        info.set_file_type(gio::FileType::Regular);
        let entry = entry_from_info(&info);
        assert_eq!(entry.display_name(), "drv1.txt");
        assert_eq!(
            entry.file_name(),
            "\\mnt\\usb\\.Trash-1000\\files\\drv1.txt"
        );
        let plain = gio::FileInfo::new();
        plain.set_name("Notes.txt");
        assert_eq!(entry_from_info(&plain).display_name(), "Notes.txt");
    }

    #[test]
    fn lists_files_folders_and_hidden_entries() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("notes.txt"), "hello").unwrap();
        fs::write(directory.path().join(".secret"), "").unwrap();
        fs::create_dir(directory.path().join("Pictures")).unwrap();

        let mut entries: Vec<Entry> = list(directory.path(), BatchPolicy::default())
            .into_iter()
            .flatten()
            .collect();
        entries.sort_by(|a, b| a.file_name().cmp(b.file_name()));

        let names: Vec<_> = entries.iter().map(|entry| entry.display_name()).collect();
        assert_eq!(names, [".secret", "Pictures", "notes.txt"]);
        assert!(entries[0].is_hidden());
        assert!(entries[1].is_directory());
        assert!(!entries[1].is_hidden());
        assert!(!entries[2].is_directory());
        assert_eq!(entries[2].size(), 5);
        assert!(entries[2].modified() > 0);
        assert!(!entries[2].content_type().name.is_empty());
        assert_eq!(&*entries[1].content_type().name, "inode/directory");
    }

    #[test]
    fn delivers_in_batches_without_losing_entries() {
        let directory = tempfile::tempdir().unwrap();
        for number in 0..100 {
            fs::write(directory.path().join(format!("file{number}")), "").unwrap();
        }
        let policy = BatchPolicy {
            first_size: 8,
            max_size: 32,
            ..BatchPolicy::default()
        };
        let batches = list(directory.path(), policy);
        assert!(batches.len() >= 4);
        assert!(batches[0].len() <= 8);
        assert!(batches.iter().all(|batch| batch.len() <= 32));
        assert_eq!(batches.iter().map(Vec::len).sum::<usize>(), 100);
    }

    #[test]
    fn missing_folder_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let missing = gio::File::for_path(directory.path().join("absent"));
        let outcome = read_directory(
            &missing,
            &gio::Cancellable::new(),
            BatchPolicy::default(),
            |_| {},
        );
        assert!(outcome.unwrap_err().matches(gio::IOErrorEnum::NotFound));
    }

    #[test]
    fn cancelled_listing_stops_with_an_error() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("a"), "").unwrap();
        let cancellable = gio::Cancellable::new();
        cancellable.cancel();
        let outcome = read_directory(
            &gio::File::for_path(directory.path()),
            &cancellable,
            BatchPolicy::default(),
            |_| {},
        );
        assert!(outcome.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
    }

    #[test]
    fn content_types_share_one_allocation() {
        let first = interned_content_type("text/x-raf-test");
        let second = interned_content_type("text/x-raf-test");
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn stamp_changes_when_the_folder_changes() {
        let directory = tempfile::tempdir().unwrap();
        let folder = gio::File::for_path(directory.path());
        let before = directory_stamp(&folder).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(directory.path().join("new"), "").unwrap();
        assert_ne!(directory_stamp(&folder).unwrap(), before);
        assert!(directory_stamp(&folder.child("absent")).is_none());
    }
}
