use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::prelude::*;
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

use super::plan::Kind;

pub const MAX_ENTRIES: usize = 200;
const MAX_WALK: u64 = 200_000;
const DAY: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub files: u64,
    pub bytes: u64,
    pub modified: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Trash(Vec<(gio::File, Stamp)>),
    PutBack(Vec<(gio::File, gio::File)>),
    Restore(Vec<gio::File>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub time: i64,
    pub kind: Kind,
    pub items: Vec<gio::File>,
    pub results: Vec<gio::File>,
    pub destination: Option<gio::File>,
    pub count: usize,
    pub step: Option<Step>,
    pub undone: bool,
}

impl Entry {
    pub fn can_undo(&self) -> bool {
        self.step.is_some() && !self.undone
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Missing(String),
    Occupied(String),
    Changed(String),
    NotInTrash(String),
}

pub fn file_path() -> PathBuf {
    crate::diagnostics::log::file_path().with_file_name("history")
}

fn name_of(file: &gio::File) -> String {
    file.basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.uri().to_string())
}

const KINDS: &[(Kind, &str)] = &[
    (Kind::Copy, "copy"),
    (Kind::Move, "move"),
    (Kind::Link, "link"),
    (Kind::Trash, "trash"),
    (Kind::Restore, "restore"),
    (Kind::Return, "return"),
    (Kind::Create, "create"),
    (Kind::Compress, "compress"),
    (Kind::Convert, "convert"),
    (Kind::Extract, "extract"),
    (Kind::Rename, "rename"),
    (Kind::Delete, "delete"),
];

fn kind_name(kind: Kind) -> &'static str {
    KINDS
        .iter()
        .find(|(known, _)| *known == kind)
        .map_or("copy", |(_, name)| name)
}

fn kind_from(name: &str) -> Option<Kind> {
    KINDS
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(kind, _)| *kind)
}

fn uris(files: &[gio::File]) -> Array {
    files.iter().map(|file| file.uri().to_string()).collect()
}

fn files(table: &Table, key: &str) -> Option<Vec<gio::File>> {
    table
        .get(key)?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(gio::File::for_uri))
        .collect()
}

fn stamp_text(stamp: &Stamp) -> String {
    format!("{}:{}:{}", stamp.files, stamp.bytes, stamp.modified)
}

fn stamp_from(text: &str) -> Option<Stamp> {
    let mut parts = text.split(':');
    let stamp = Stamp {
        files: parts.next()?.parse().ok()?,
        bytes: parts.next()?.parse().ok()?,
        modified: parts.next()?.parse().ok()?,
    };
    parts.next().is_none().then_some(stamp)
}

fn entry_table(entry: &Entry) -> Table {
    let mut table = Table::new();
    table["time"] = value(entry.time);
    table["kind"] = value(kind_name(entry.kind));
    table["count"] = value(i64::try_from(entry.count).unwrap_or(i64::MAX));
    table["items"] = value(uris(&entry.items));
    table["results"] = value(uris(&entry.results));
    if let Some(destination) = &entry.destination {
        table["destination"] = value(destination.uri().as_str());
    }
    table["undone"] = value(entry.undone);
    match &entry.step {
        Some(Step::Trash(made)) => {
            table["undo"] = value("trash");
            let made_files: Vec<gio::File> = made.iter().map(|(file, _)| file.clone()).collect();
            table["undo_files"] = value(uris(&made_files));
            table["undo_stamps"] = value(
                made.iter()
                    .map(|(_, stamp)| stamp_text(stamp))
                    .collect::<Array>(),
            );
        }
        Some(Step::PutBack(pairs)) => {
            table["undo"] = value("put-back");
            let originals: Vec<gio::File> = pairs.iter().map(|(from, _)| from.clone()).collect();
            let moved: Vec<gio::File> = pairs.iter().map(|(_, to)| to.clone()).collect();
            table["undo_files"] = value(uris(&originals));
            table["undo_moved"] = value(uris(&moved));
        }
        Some(Step::Restore(originals)) => {
            table["undo"] = value("restore");
            table["undo_files"] = value(uris(originals));
        }
        None => {}
    }
    table
}

fn step_from(table: &Table) -> Option<Option<Step>> {
    let Some(name) = table.get("undo") else {
        return Some(None);
    };
    let step = match name.as_str()? {
        "trash" => {
            let made = files(table, "undo_files")?;
            let stamps: Vec<Stamp> = table
                .get("undo_stamps")?
                .as_array()?
                .iter()
                .map(|item| item.as_str().and_then(stamp_from))
                .collect::<Option<_>>()?;
            if made.len() != stamps.len() {
                return None;
            }
            Step::Trash(made.into_iter().zip(stamps).collect())
        }
        "put-back" => {
            let originals = files(table, "undo_files")?;
            let moved = files(table, "undo_moved")?;
            if originals.len() != moved.len() {
                return None;
            }
            Step::PutBack(originals.into_iter().zip(moved).collect())
        }
        "restore" => Step::Restore(files(table, "undo_files")?),
        _ => return None,
    };
    Some(Some(step))
}

fn entry_from(table: &Table, id: u64) -> Option<Entry> {
    Some(Entry {
        id,
        time: table.get("time")?.as_integer()?,
        kind: kind_from(table.get("kind")?.as_str()?)?,
        count: usize::try_from(table.get("count")?.as_integer()?).ok()?,
        items: files(table, "items")?,
        results: files(table, "results")?,
        destination: match table.get("destination") {
            Some(item) => Some(gio::File::for_uri(item.as_str()?)),
            None => None,
        },
        undone: table.get("undone")?.as_bool()?,
        step: step_from(table)?,
    })
}

pub fn to_text(entries: &[Entry]) -> String {
    let mut list = ArrayOfTables::new();
    for entry in entries {
        list.push(entry_table(entry));
    }
    let mut document = DocumentMut::new();
    document["entry"] = Item::ArrayOfTables(list);
    document.to_string()
}

pub fn from_text(text: &str, first_id: u64) -> Vec<Entry> {
    let Ok(document) = text.parse::<DocumentMut>() else {
        return Vec::new();
    };
    let Some(list) = document.get("entry").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    list.iter()
        .zip(first_id..)
        .filter_map(|(table, id)| entry_from(table, id))
        .collect()
}

pub fn prune(entries: &mut Vec<Entry>, now: i64, keep_days: i64, cap: usize) {
    let oldest = now.saturating_sub(keep_days.saturating_mul(DAY));
    entries.retain(|entry| entry.time >= oldest);
    let excess = entries.len().saturating_sub(cap);
    entries.drain(..excess);
}

pub fn load(path: &Path, first_id: u64) -> Vec<Entry> {
    match std::fs::read_to_string(path) {
        Ok(text) => from_text(&text, first_id),
        Err(_) => Vec::new(),
    }
}

pub fn save(path: &Path, entries: &[Entry]) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let mut draft = path.as_os_str().to_os_string();
    draft.push(".new");
    let draft = PathBuf::from(draft);
    std::fs::write(&draft, to_text(entries))?;
    std::fs::rename(&draft, path)
}

pub fn forget(path: &Path) {
    let _ = std::fs::remove_file(path);
}

const STAMP_ATTRIBUTES: &str =
    "standard::name,standard::type,standard::size,time::modified,time::modified-usec";

fn walk(file: &gio::File, info: &gio::FileInfo, stamp: &mut Stamp) -> Option<()> {
    stamp.files += 1;
    if stamp.files > MAX_WALK {
        return None;
    }
    let modified = info.modification_date_time().map_or(0, |time| {
        time.to_unix() * 1_000_000 + i64::from(time.microsecond())
    });
    stamp.modified = stamp.modified.max(modified);
    if info.file_type() != gio::FileType::Directory {
        stamp.bytes += u64::try_from(info.size()).unwrap_or(0);
        return Some(());
    }
    let children = file
        .enumerate_children(
            STAMP_ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            None::<&gio::Cancellable>,
        )
        .ok()?;
    let mut found = Vec::new();
    while let Some(child) = children.next_file(None::<&gio::Cancellable>).ok()? {
        found.push(child);
    }
    found.sort_by_key(|child| child.name());
    for child in found {
        walk(&file.child(child.name()), &child, stamp)?;
    }
    Some(())
}

pub fn stamp(file: &gio::File) -> Option<Stamp> {
    let info = file
        .query_info(
            STAMP_ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            None::<&gio::Cancellable>,
        )
        .ok()?;
    let mut stamp = Stamp {
        files: 0,
        bytes: 0,
        modified: 0,
    };
    walk(file, &info, &mut stamp)?;
    Some(stamp)
}

pub fn net(steps: &[(gio::File, gio::File)]) -> Vec<(gio::File, gio::File)> {
    let mut now: Vec<(gio::File, gio::File)> = Vec::new();
    for (from, to) in steps {
        match now.iter_mut().find(|(_, at)| at.equal(from)) {
            Some(slot) => slot.1 = to.clone(),
            None => now.push((from.clone(), to.clone())),
        }
    }
    now.retain(|(original, last)| !original.equal(last));
    now
}

fn exists(file: &gio::File) -> bool {
    file.query_file_type(
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        None::<&gio::Cancellable>,
    ) != gio::FileType::Unknown
}

fn trashed_originals() -> HashSet<PathBuf> {
    let mut found = HashSet::new();
    let Ok(children) = gio::File::for_uri("trash:///").enumerate_children(
        "trash::orig-path",
        gio::FileQueryInfoFlags::NONE,
        None::<&gio::Cancellable>,
    ) else {
        return found;
    };
    while let Ok(Some(info)) = children.next_file(None::<&gio::Cancellable>) {
        if let Some(path) = info.attribute_byte_string("trash::orig-path") {
            found.insert(PathBuf::from(path.as_str()));
        }
    }
    found
}

pub fn check(step: &Step) -> Result<(), Problem> {
    check_with(step, &mut None)
}

pub fn check_with(step: &Step, trashed: &mut Option<HashSet<PathBuf>>) -> Result<(), Problem> {
    match step {
        Step::Trash(made) => {
            for (file, recorded) in made {
                if !exists(file) {
                    return Err(Problem::Missing(name_of(file)));
                }
                if stamp(file).as_ref() != Some(recorded) {
                    return Err(Problem::Changed(name_of(file)));
                }
            }
        }
        Step::PutBack(pairs) => {
            let forward: Vec<(gio::File, gio::File)> = pairs.iter().rev().cloned().collect();
            let moves = net(&forward);
            for (original, moved) in &moves {
                if !exists(moved) {
                    return Err(Problem::Missing(name_of(moved)));
                }
                let refilled = moves.iter().any(|(_, other)| other.equal(original));
                if !refilled && exists(original) {
                    return Err(Problem::Occupied(name_of(original)));
                }
            }
        }
        Step::Restore(originals) => {
            for original in originals {
                if exists(original) {
                    return Err(Problem::Occupied(name_of(original)));
                }
            }
            let trashed = trashed.get_or_insert_with(trashed_originals);
            for original in originals {
                let inside = original.path().is_some_and(|path| trashed.contains(&path));
                if !inside {
                    return Err(Problem::NotInTrash(name_of(original)));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u64, time: i64, kind: Kind, step: Option<Step>) -> Entry {
        Entry {
            id,
            time,
            kind,
            items: vec![gio::File::for_path("/home/u/a b.txt")],
            results: vec![gio::File::for_path("/home/u/Documents/a b.txt")],
            destination: Some(gio::File::for_path("/home/u/Documents")),
            count: 1,
            step,
            undone: false,
        }
    }

    #[test]
    fn entries_survive_a_round_trip() {
        let stamp = Stamp {
            files: 3,
            bytes: 1234,
            modified: 1_700_000_000_123_456,
        };
        let entries = vec![
            entry(
                0,
                100,
                Kind::Copy,
                Some(Step::Trash(vec![(gio::File::for_path("/tmp/x"), stamp)])),
            ),
            entry(
                1,
                200,
                Kind::Move,
                Some(Step::PutBack(vec![(
                    gio::File::for_path("/tmp/a"),
                    gio::File::for_path("/tmp/b"),
                )])),
            ),
            entry(
                2,
                300,
                Kind::Trash,
                Some(Step::Restore(vec![gio::File::for_path("/tmp/ç ş")])),
            ),
            Entry {
                destination: None,
                undone: true,
                ..entry(3, 400, Kind::Delete, None)
            },
        ];
        let back = from_text(&to_text(&entries), 0);
        assert_eq!(to_text(&back), to_text(&entries));
        assert_eq!(
            back.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
    }

    #[test]
    fn a_broken_file_reads_as_empty_and_bad_entries_are_skipped() {
        assert!(from_text("this is [not toml", 0).is_empty());
        assert!(from_text("entry = 3\n", 0).is_empty());
        assert!(from_text("", 0).is_empty());
        let mixed = format!(
            "{}\n[[entry]]\ntime = \"soon\"\n\n[[entry]]\nkind = \"fly\"\n",
            to_text(&[entry(0, 5, Kind::Rename, None)])
        );
        let read = from_text(&mixed, 0);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].kind, Kind::Rename);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("history");
        std::fs::write(&path, b"\xff\xfe garbage").unwrap();
        assert!(load(&path, 0).is_empty());
        assert!(load(&folder.path().join("missing"), 0).is_empty());
    }

    #[test]
    fn saving_replaces_the_file_whole() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("raf").join("history");
        let entries = vec![entry(0, 5, Kind::Copy, None)];
        save(&path, &entries).unwrap();
        save(&path, &entries).unwrap();
        assert_eq!(to_text(&load(&path, 0)), to_text(&entries));
        assert!(!folder.path().join("raf").join("history.new").exists());
        forget(&path);
        assert!(!path.exists());
    }

    #[test]
    fn pruning_keeps_the_newest_within_the_days() {
        let now = 100 * DAY;
        let mut entries: Vec<Entry> = (0..300)
            .map(|index| entry(index, now - 300 + index as i64, Kind::Copy, None))
            .collect();
        entries.insert(0, entry(999, now - 8 * DAY, Kind::Copy, None));
        prune(&mut entries, now, 7, MAX_ENTRIES);
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!(entries.first().unwrap().id, 100);
        assert_eq!(entries.last().unwrap().id, 299);
        prune(&mut entries, now + 7 * DAY - 150, 7, MAX_ENTRIES);
        assert!(entries.iter().all(|entry| entry.id >= 150));
    }

    #[test]
    fn stamps_see_changes_inside_folders() {
        let folder = tempfile::tempdir().unwrap();
        let tree = folder.path().join("tree");
        std::fs::create_dir_all(tree.join("inner")).unwrap();
        std::fs::write(tree.join("inner").join("a"), b"one").unwrap();
        let file = gio::File::for_path(&tree);
        let before = stamp(&file).unwrap();
        assert_eq!(before.files, 3);
        assert_eq!(before.bytes, 3);
        assert_eq!(stamp(&file), Some(before));
        std::fs::write(tree.join("inner").join("a"), b"one two").unwrap();
        assert_ne!(stamp(&file), Some(before));
        assert_eq!(
            stamp(&gio::File::for_path(folder.path().join("none"))),
            None
        );
    }

    #[test]
    fn a_batch_of_renames_counts_by_its_net_effect() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str| gio::File::for_path(folder.path().join(name));
        let steps = vec![
            (at("a"), at(".a.raf-rename")),
            (at("b"), at("a")),
            (at(".a.raf-rename"), at("b")),
            (at("c"), at("d")),
            (at("e"), at(".e.raf-rename")),
            (at(".e.raf-rename"), at("e")),
        ];
        let moves = net(&steps);
        let names: Vec<(String, String)> = moves
            .iter()
            .map(|(from, to)| (name_of(from), name_of(to)))
            .collect();
        assert_eq!(
            names,
            [
                ("a".to_string(), "b".to_string()),
                ("b".to_string(), "a".to_string()),
                ("c".to_string(), "d".to_string()),
            ]
        );
        for name in ["a", "b", "d"] {
            std::fs::write(folder.path().join(name), name).unwrap();
        }
        let mut back = steps.clone();
        back.reverse();
        let step = Step::PutBack(back);
        assert_eq!(check(&step), Ok(()));
        std::fs::write(folder.path().join("c"), b"new").unwrap();
        assert_eq!(check(&step), Err(Problem::Occupied("c".into())));
        std::fs::remove_file(folder.path().join("c")).unwrap();
        std::fs::remove_file(folder.path().join("b")).unwrap();
        assert_eq!(check(&step), Err(Problem::Missing("b".into())));
    }

    #[test]
    fn undo_is_refused_when_things_moved_or_changed() {
        let folder = tempfile::tempdir().unwrap();
        let made = folder.path().join("made.txt");
        std::fs::write(&made, b"copy").unwrap();
        let made_file = gio::File::for_path(&made);
        let recorded = stamp(&made_file).unwrap();
        let trash = Step::Trash(vec![(made_file.clone(), recorded)]);
        assert_eq!(check(&trash), Ok(()));
        std::fs::write(&made, b"edited since").unwrap();
        assert_eq!(check(&trash), Err(Problem::Changed("made.txt".into())));
        std::fs::remove_file(&made).unwrap();
        assert_eq!(check(&trash), Err(Problem::Missing("made.txt".into())));

        let original = gio::File::for_path(folder.path().join("a.txt"));
        let moved = gio::File::for_path(folder.path().join("b.txt"));
        let back = Step::PutBack(vec![(original.clone(), moved.clone())]);
        assert_eq!(check(&back), Err(Problem::Missing("b.txt".into())));
        std::fs::write(folder.path().join("b.txt"), b"x").unwrap();
        assert_eq!(check(&back), Ok(()));
        std::fs::write(folder.path().join("a.txt"), b"y").unwrap();
        assert_eq!(check(&back), Err(Problem::Occupied("a.txt".into())));

        let restore = Step::Restore(vec![original.clone()]);
        assert_eq!(check(&restore), Err(Problem::Occupied("a.txt".into())));
        let gone = gio::File::for_path(folder.path().join("never-trashed"));
        assert_eq!(
            check(&Step::Restore(vec![gone])),
            Err(Problem::NotInTrash("never-trashed".into()))
        );
    }
}
