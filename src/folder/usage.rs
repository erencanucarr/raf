use std::time::{Duration, Instant};

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

const ATTRIBUTES: &str = "standard::name,standard::type,standard::size,unix::device";
const REPORT_EVERY: Duration = Duration::from_millis(150);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub items: u64,
    pub bytes: u64,
    pub unreadable: u64,
}

fn is_cancelled(error: &glib::Error) -> bool {
    error.matches(gio::IOErrorEnum::Cancelled)
}

fn device(info: &gio::FileInfo) -> u32 {
    info.attribute_uint32("unix::device")
}

fn add(tally: &mut Tally, info: &gio::FileInfo) {
    tally.items += 1;
    if info.file_type() != gio::FileType::Directory {
        tally.bytes += u64::try_from(info.size()).unwrap_or(0);
    }
}

/// Counts the items and the bytes of files in `roots` and everything below them,
/// without following links or entering other drives. `progress` hears the running total now and then.
/// Returns `None` when `cancellable` stops it.
pub fn tally(
    roots: &[gio::File],
    cancellable: &gio::Cancellable,
    mut progress: impl FnMut(Tally),
) -> Option<Tally> {
    let mut tally = Tally::default();
    let mut pending = Vec::new();
    for root in roots {
        match root.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancellable),
        ) {
            Ok(info) => {
                add(&mut tally, &info);
                if info.file_type() == gio::FileType::Directory {
                    pending.push((root.clone(), device(&info)));
                }
            }
            Err(error) if is_cancelled(&error) => return None,
            Err(_) => tally.unreadable += 1,
        }
    }
    let mut reported = Instant::now();
    while let Some((folder, drive)) = pending.pop() {
        if cancellable.is_cancelled() {
            return None;
        }
        let children = match folder.enumerate_children(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancellable),
        ) {
            Ok(children) => children,
            Err(error) if is_cancelled(&error) => return None,
            Err(_) => {
                tally.unreadable += 1;
                continue;
            }
        };
        loop {
            match children.next_file(Some(cancellable)) {
                Ok(Some(info)) => {
                    add(&mut tally, &info);
                    if info.file_type() == gio::FileType::Directory && device(&info) == drive {
                        pending.push((folder.child(info.name()), drive));
                    }
                }
                Ok(None) => break,
                Err(error) if is_cancelled(&error) => return None,
                Err(_) => {
                    tally.unreadable += 1;
                    break;
                }
            }
        }
        if reported.elapsed() >= REPORT_EVERY {
            reported = Instant::now();
            progress(tally);
        }
    }
    Some(tally)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tally_counts_everything_below_without_following_links() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(tree.join("inner/deeper")).unwrap();
        std::fs::write(tree.join("a"), b"12345").unwrap();
        std::fs::write(tree.join("inner/b"), b"123").unwrap();
        std::fs::write(tree.join("inner/deeper/c"), b"").unwrap();
        std::os::unix::fs::symlink(root.path(), tree.join("loop")).unwrap();
        let cancellable = gio::Cancellable::new();
        let counted = tally(&[gio::File::for_path(&tree)], &cancellable, |_| {}).unwrap();
        assert_eq!(counted.items, 7);
        assert_eq!(counted.unreadable, 0);
        assert!(counted.bytes >= 8);

        let files = [
            gio::File::for_path(tree.join("a")),
            gio::File::for_path(tree.join("inner/b")),
            gio::File::for_path(tree.join("none")),
        ];
        let counted = tally(&files, &cancellable, |_| {}).unwrap();
        assert_eq!(
            counted,
            Tally {
                items: 2,
                bytes: 8,
                unreadable: 1
            }
        );

        cancellable.cancel();
        assert_eq!(
            tally(&[gio::File::for_path(&tree)], &cancellable, |_| {}),
            None
        );
    }
}
