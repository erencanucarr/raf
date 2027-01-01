use std::collections::VecDeque;
use std::time::Instant;

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

use crate::folder::batching::{BatchPolicy, Batcher};
use crate::folder::entry::Entry;
use crate::folder::listing::entry_from_info;

const SEARCH_ATTRIBUTES: &str = "standard::name,standard::type,standard::is-hidden,standard::is-symlink,standard::size,standard::fast-content-type,time::modified";

#[derive(Debug)]
pub struct Found {
    pub entry: Entry,
    pub folder: gio::File,
    pub place: String,
}

pub fn joined(place: &str, name: &str) -> String {
    if place.ends_with('/') {
        format!("{place}{name}")
    } else {
        format!("{place}/{name}")
    }
}

pub fn place_of(root: &gio::File, label: &str, folder: &gio::File) -> Option<String> {
    if folder.equal(root) {
        return Some(label.to_string());
    }
    let relative = root.relative_path(folder)?;
    Some(
        relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .fold(label.to_string(), |place, part| joined(&place, &part)),
    )
}

fn is_cancelled(error: &glib::Error) -> bool {
    error.matches(gio::IOErrorEnum::Cancelled)
}

pub fn walk(
    root: &gio::File,
    label: &str,
    show_hidden: bool,
    matches: impl Fn(&str) -> bool,
    cancellable: &gio::Cancellable,
    mut deliver: impl FnMut(Vec<Found>),
) -> bool {
    let mut pending = VecDeque::from([(root.clone(), label.to_string())]);
    let mut batcher = Batcher::new(BatchPolicy::default(), Instant::now());
    while let Some((folder, place)) = pending.pop_front() {
        if cancellable.is_cancelled() {
            return false;
        }
        let enumerator = match folder.enumerate_children(
            SEARCH_ATTRIBUTES,
            gio::FileQueryInfoFlags::NONE,
            Some(cancellable),
        ) {
            Ok(enumerator) => enumerator,
            Err(error) if is_cancelled(&error) => return false,
            Err(_) => continue,
        };
        loop {
            let info = match enumerator.next_file(Some(cancellable)) {
                Ok(Some(info)) => info,
                Ok(None) => break,
                Err(error) if is_cancelled(&error) => return false,
                Err(_) => break,
            };
            if info.is_hidden() && !show_hidden {
                continue;
            }
            let entry = entry_from_info(&info);
            if entry.is_directory() && !info.is_symlink() {
                let name = entry.display_name().into_owned();
                pending.push_back((folder.child(entry.file_name()), joined(&place, &name)));
            }
            if matches(&entry.display_name()) {
                let found = Found {
                    entry,
                    folder: folder.clone(),
                    place: place.clone(),
                };
                if let Some(batch) = batcher.push(found, Instant::now()) {
                    deliver(batch);
                }
            }
        }
        if let Some(batch) = batcher.due(Instant::now()) {
            deliver(batch);
        }
    }
    if let Some(batch) = batcher.finish() {
        deliver(batch);
    }
    !cancellable.is_cancelled()
}

pub async fn look_up(file: &gio::File) -> Option<Entry> {
    file.query_info_future(
        SEARCH_ATTRIBUTES,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()
    .map(|info| entry_from_info(&info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::typeahead::{contains_loosely, loosened};
    use std::fs;

    fn search(
        root: &std::path::Path,
        text: &str,
        show_hidden: bool,
        cancellable: &gio::Cancellable,
    ) -> (Vec<(String, String)>, bool) {
        let wanted = loosened(text);
        let mut found = Vec::new();
        let finished = walk(
            &gio::File::for_path(root),
            "root",
            show_hidden,
            |name| contains_loosely(name, &wanted),
            cancellable,
            |batch| {
                found.extend(
                    batch
                        .into_iter()
                        .map(|item| (item.place, item.entry.display_name().into_owned())),
                )
            },
        );
        found.sort();
        (found, finished)
    }

    fn tree() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("Photos/İzmir 2024")).unwrap();
        fs::create_dir_all(root.join(".cache/photos")).unwrap();
        fs::write(root.join("photo list.txt"), "").unwrap();
        fs::write(root.join("Photos/beach.PNG"), "").unwrap();
        fs::write(root.join("Photos/İzmir 2024/PHOTO-1.jpg"), "").unwrap();
        fs::write(root.join("Photos/.photo-hidden"), "").unwrap();
        fs::write(root.join(".cache/photos/thumb.png"), "").unwrap();
        fs::write(root.join("notes.md"), "").unwrap();
        directory
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(place, name)| (place.to_string(), name.to_string()))
            .collect()
    }

    #[test]
    fn finds_names_in_every_subfolder_ignoring_case() {
        let directory = tree();
        let (found, finished) = search(directory.path(), "photo", false, &gio::Cancellable::new());
        assert!(finished);
        assert_eq!(
            found,
            pairs(&[
                ("root", "Photos"),
                ("root", "photo list.txt"),
                ("root/Photos/İzmir 2024", "PHOTO-1.jpg"),
            ])
        );
    }

    #[test]
    fn hidden_names_count_only_when_shown() {
        let directory = tree();
        let (found, _) = search(directory.path(), "png", false, &gio::Cancellable::new());
        assert_eq!(found, pairs(&[("root/Photos", "beach.PNG")]));
        let (found, _) = search(directory.path(), "png", true, &gio::Cancellable::new());
        assert_eq!(
            found,
            pairs(&[
                ("root/.cache/photos", "thumb.png"),
                ("root/Photos", "beach.PNG"),
            ])
        );
    }

    #[test]
    fn turkish_letters_match_as_in_the_typing_filter() {
        let directory = tree();
        let (found, _) = search(directory.path(), "izmir", false, &gio::Cancellable::new());
        assert_eq!(found, pairs(&[("root/Photos", "İzmir 2024")]));
    }

    #[test]
    fn linked_folders_are_listed_but_not_entered() {
        let directory = tree();
        std::os::unix::fs::symlink(directory.path(), directory.path().join("Photos/loop")).unwrap();
        let (found, finished) = search(directory.path(), "o", false, &gio::Cancellable::new());
        assert!(finished);
        assert!(found.contains(&("root/Photos".to_string(), "loop".to_string())));
        assert!(found.iter().all(|(place, _)| !place.contains("loop")));
    }

    #[test]
    fn unreadable_folders_are_skipped() {
        let directory = tree();
        let locked = directory.path().join("Locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("photo.png"), "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read_dir(&locked).is_ok();
        let (found, finished) = search(directory.path(), "photo", false, &gio::Cancellable::new());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(finished);
        assert!(found.contains(&("root".to_string(), "photo list.txt".to_string())));
        if !readable {
            assert!(found.iter().all(|(place, _)| place != "root/Locked"));
        }
    }

    #[test]
    fn a_missing_folder_finds_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (found, finished) = search(
            &directory.path().join("absent"),
            "a",
            true,
            &gio::Cancellable::new(),
        );
        assert!(finished);
        assert!(found.is_empty());
    }

    #[test]
    fn a_cancelled_search_stops_without_results() {
        let directory = tree();
        let cancellable = gio::Cancellable::new();
        cancellable.cancel();
        let (found, finished) = search(directory.path(), "photo", false, &cancellable);
        assert!(!finished);
        assert!(found.is_empty());
    }

    #[test]
    fn cancelling_midway_ends_a_running_search() {
        let directory = tempfile::tempdir().unwrap();
        let mut folder = directory.path().to_path_buf();
        for depth in 0..200 {
            folder.push(format!("level{depth}"));
        }
        fs::create_dir_all(&folder).unwrap();
        let cancellable = gio::Cancellable::new();
        let root = gio::File::for_path(directory.path());
        let delivered = std::sync::atomic::AtomicUsize::new(0);
        let finished = walk(
            &root,
            "root",
            false,
            |_| {
                if delivered.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 3 {
                    cancellable.cancel();
                }
                true
            },
            &cancellable,
            |_| {},
        );
        assert!(!finished);
        assert!(delivered.load(std::sync::atomic::Ordering::SeqCst) < 10);
    }

    #[test]
    fn places_read_from_the_searched_folder_down() {
        let root = gio::File::for_path("/home/user/Documents");
        assert_eq!(
            place_of(&root, "Documents", &root.child("a").child("b")).as_deref(),
            Some("Documents/a/b")
        );
        assert_eq!(
            place_of(&root, "Documents", &root).as_deref(),
            Some("Documents")
        );
        assert_eq!(
            place_of(&root, "Documents", &gio::File::for_path("/tmp")),
            None
        );
        assert_eq!(joined("/", "etc"), "/etc");
    }

    #[test]
    fn a_found_file_is_looked_up_until_it_is_gone() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a");
        std::fs::write(&path, "abc").unwrap();
        let file = gio::File::for_path(&path);
        let context = glib::MainContext::new();
        let look = || {
            context
                .with_thread_default(|| context.block_on(look_up(&file)))
                .unwrap()
        };
        assert!(look().is_some());
        std::fs::remove_file(&path).unwrap();
        assert!(look().is_none());
    }
}
