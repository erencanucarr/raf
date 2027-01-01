use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::extract;
use super::plan::{self, Kind};
use super::rename;
use super::tools::{self, Archive, Placement, Source};
use crate::locale::{fill, tr};

const ATTRIBUTES: &str = "standard::name,standard::type,standard::size,time::modified";
const REPORT_EVERY: Duration = Duration::from_millis(100);

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Secret(..)")
    }
}

#[derive(Debug, Clone)]
pub enum Task {
    Compress {
        format: Archive,
        name: String,
        password: Option<Secret>,
    },
    Convert {
        source: Source,
        format: &'static str,
        strip: bool,
    },
    Extract {
        password: Option<Secret>,
    },
    Folder,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub kind: Kind,
    pub sources: Vec<gio::File>,
    pub destination: Option<gio::File>,
    pub returns: Vec<(gio::File, gio::File)>,
    pub text: Option<(String, Vec<u8>)>,
    pub task: Option<Task>,
}

impl Request {
    pub fn new(kind: Kind, sources: Vec<gio::File>, destination: &gio::File) -> Self {
        Self {
            kind,
            sources,
            destination: Some(destination.clone()),
            returns: Vec::new(),
            text: None,
            task: None,
        }
    }

    pub fn trash(sources: Vec<gio::File>) -> Self {
        Self {
            kind: Kind::Trash,
            sources,
            destination: None,
            returns: Vec::new(),
            text: None,
            task: None,
        }
    }

    pub fn restore(originals: Vec<gio::File>) -> Self {
        Self {
            kind: Kind::Restore,
            sources: originals,
            destination: None,
            returns: Vec::new(),
            text: None,
            task: None,
        }
    }

    pub fn put_back(returns: Vec<(gio::File, gio::File)>) -> Self {
        Self {
            kind: Kind::Return,
            sources: returns.iter().map(|(from, _)| from.clone()).collect(),
            destination: None,
            returns,
            text: None,
            task: None,
        }
    }

    pub fn compress(
        sources: Vec<gio::File>,
        destination: &gio::File,
        format: Archive,
        name: &str,
        password: Option<Secret>,
    ) -> Self {
        Self {
            kind: Kind::Compress,
            sources,
            destination: Some(destination.clone()),
            returns: Vec::new(),
            text: None,
            task: Some(Task::Compress {
                format,
                name: name.to_string(),
                password,
            }),
        }
    }

    pub fn convert(
        sources: Vec<gio::File>,
        destination: &gio::File,
        source: Source,
        format: &'static str,
        strip: bool,
    ) -> Self {
        Self {
            kind: Kind::Convert,
            sources,
            destination: Some(destination.clone()),
            returns: Vec::new(),
            text: None,
            task: Some(Task::Convert {
                source,
                format,
                strip,
            }),
        }
    }

    pub fn extract(
        sources: Vec<gio::File>,
        destination: &gio::File,
        password: Option<Secret>,
    ) -> Self {
        Self {
            kind: Kind::Extract,
            sources,
            destination: Some(destination.clone()),
            returns: Vec::new(),
            text: None,
            task: Some(Task::Extract { password }),
        }
    }

    pub fn rename(file: &gio::File, name: &str) -> Self {
        Self {
            kind: Kind::Rename,
            sources: vec![file.clone()],
            destination: file.parent(),
            returns: Vec::new(),
            text: Some((name.to_string(), Vec::new())),
            task: None,
        }
    }

    pub fn rename_all(renames: Vec<(gio::File, String)>) -> Self {
        let returns: Vec<(gio::File, gio::File)> = renames
            .iter()
            .filter_map(|(file, name)| Some((file.clone(), file.parent()?.child(name))))
            .collect();
        Self {
            kind: Kind::Rename,
            sources: returns.iter().map(|(from, _)| from.clone()).collect(),
            destination: renames.first().and_then(|(file, _)| file.parent()),
            returns,
            text: None,
            task: None,
        }
    }

    pub fn delete(sources: Vec<gio::File>) -> Self {
        Self {
            kind: Kind::Delete,
            sources,
            destination: None,
            returns: Vec::new(),
            text: None,
            task: None,
        }
    }

    pub fn create(destination: &gio::File, name: &str, contents: Vec<u8>) -> Self {
        Self {
            kind: Kind::Create,
            sources: Vec::new(),
            destination: Some(destination.clone()),
            returns: Vec::new(),
            text: Some((name.to_string(), contents)),
            task: None,
        }
    }

    pub fn create_folder(destination: &gio::File, name: &str) -> Self {
        Self {
            task: Some(Task::Folder),
            ..Self::create(destination, name, Vec::new())
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Replace,
    Skip,
    KeepBoth,
    Merge,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct Conflict {
    pub source: gio::File,
    pub target: gio::File,
    pub source_is_directory: bool,
    pub target_is_directory: bool,
    pub source_size: u64,
    pub target_size: u64,
    pub source_modified: i64,
    pub target_modified: i64,
    pub can_merge: bool,
}

impl Conflict {
    pub fn choices(&self) -> &'static [Choice] {
        match (self.source_is_directory, self.target_is_directory) {
            (true, true) if self.can_merge => &[Choice::Skip, Choice::KeepBoth, Choice::Merge],
            (true, true) => &[Choice::Skip, Choice::KeepBoth],
            (false, false) => &[Choice::Skip, Choice::KeepBoth, Choice::Replace],
            _ => &[Choice::Skip, Choice::KeepBoth],
        }
    }

    fn is_between_folders(&self) -> bool {
        self.source_is_directory && self.target_is_directory
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    pub choice: Choice,
    pub for_all: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub current: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub created: Vec<gio::File>,
    pub moved: Vec<(gio::File, gio::File)>,
    pub trashed: Vec<gio::File>,
    pub restored: Vec<gio::File>,
    pub failures: Vec<String>,
    pub cancelled: bool,
    // Archives that did not open because they need a password (or the one
    // given was wrong). The window asks for one and extracts them again.
    pub locked: Vec<gio::File>,
}

pub trait Host {
    fn progress(&mut self, progress: &Progress);
    fn ask(&mut self, conflict: Conflict) -> Answer;
}

struct Reporter<'h> {
    host: &'h mut dyn Host,
    progress: Progress,
    file_base: u64,
    last: Option<Instant>,
}

impl Reporter<'_> {
    fn send(&mut self, force: bool) {
        let due = self.last.is_none_or(|last| last.elapsed() >= REPORT_EVERY);
        if force || due {
            self.last = Some(Instant::now());
            self.host.progress(&self.progress);
        }
    }

    fn start_file(&mut self, name: String) {
        self.file_base = self.progress.bytes_done;
        self.progress.current = name;
        self.send(false);
    }

    fn file_bytes(&mut self, copied: i64) {
        self.progress.bytes_done = self.file_base + copied.max(0) as u64;
        self.send(false);
    }

    fn finish_file(&mut self, size: u64) {
        self.progress.bytes_done = self.file_base + size;
        self.progress.files_done += 1;
        self.send(false);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    New,
    Replace,
    Merge,
}

struct Entry {
    file: gio::File,
    name: String,
    is_directory: bool,
    size: u64,
    modified: i64,
}

fn describe(file: &gio::File, info: &gio::FileInfo) -> Entry {
    Entry {
        file: file.clone(),
        name: info.name().to_string_lossy().into_owned(),
        is_directory: info.file_type() == gio::FileType::Directory,
        size: info.size().max(0) as u64,
        modified: info.attribute_uint64("time::modified") as i64,
    }
}

fn failure(file: &gio::File, error: &glib::Error) -> String {
    let name = file
        .basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.uri().to_string());
    format!("{name}: {}", error.message())
}

fn name_of(file: &gio::File) -> String {
    file.basename()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn is_cancelled(error: &glib::Error) -> bool {
    error.matches(gio::IOErrorEnum::Cancelled)
}

fn falls_back_to_copy(error: &glib::Error) -> bool {
    error.matches(gio::IOErrorEnum::NotSupported)
        || error.matches(gio::IOErrorEnum::WouldRecurse)
        || error.matches(gio::IOErrorEnum::WouldMerge)
}

/// Whether deleting `file`, of type `kind`, first deletes what is inside it. Not in the trash:
/// it deletes a trashed folder whole and refuses to delete anything inside one, so emptying a
/// trashed folder first would fail on its first entry.
fn empties_first(kind: gio::FileType, file: &gio::File) -> bool {
    kind == gio::FileType::Directory && !file.has_uri_scheme("trash")
}

struct Run<'h> {
    reporter: Reporter<'h>,
    cancellable: gio::Cancellable,
    file_rule: Option<Choice>,
    folder_rule: Option<Choice>,
    can_merge: bool,
    report: Report,
}

pub fn valid_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("a name cannot be empty".to_string());
    }
    if name == "." || name == ".." {
        return Err(format!("{name}: this name is reserved"));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(format!("{name}: a name cannot contain /"));
    }
    Ok(())
}

pub fn run(request: &Request, host: &mut dyn Host, cancellable: &gio::Cancellable) -> Report {
    let mut work = Run {
        reporter: Reporter {
            host,
            progress: Progress::default(),
            file_base: 0,
            last: None,
        },
        cancellable: cancellable.clone(),
        file_rule: None,
        folder_rule: None,
        can_merge: request.kind != Kind::Restore,
        report: Report::default(),
    };
    work.execute(request);
    work.reporter.send(true);
    if cancellable.is_cancelled() {
        work.report.cancelled = true;
    }
    work.report
}

impl Run<'_> {
    fn info(&self, file: &gio::File) -> Result<gio::FileInfo, glib::Error> {
        file.query_info(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
        )
    }

    fn stopped(&self) -> bool {
        self.cancellable.is_cancelled()
    }

    fn fail(&mut self, file: &gio::File, error: &glib::Error) {
        if !is_cancelled(error) {
            self.report.failures.push(failure(file, error));
        }
    }

    fn execute(&mut self, request: &Request) {
        match request.kind {
            Kind::Trash => self.trash_all(&request.sources),
            Kind::Delete => self.delete_all(&request.sources),
            Kind::Rename if request.text.is_none() => self.rename_batch(&request.returns),
            Kind::Rename => {
                if let (Some(source), Some((name, _))) = (request.sources.first(), &request.text) {
                    self.rename(source, name);
                }
            }
            Kind::Restore => self.restore_all(&request.sources),
            Kind::Return => self.return_all(&request.returns),
            Kind::Compress | Kind::Convert | Kind::Extract => {
                if let (Some(folder), Some(task)) = (&request.destination, &request.task) {
                    self.external(task, &request.sources, folder);
                }
            }
            Kind::Create => {
                if let (Some(folder), Some((name, contents))) =
                    (&request.destination, &request.text)
                {
                    if matches!(request.task, Some(Task::Folder)) {
                        self.make_folder(folder, name);
                    } else {
                        self.create(folder, name, contents);
                    }
                }
            }
            Kind::Copy | Kind::Move | Kind::Link => {
                let Some(folder) = request.destination.clone() else {
                    return;
                };
                let mut entries = Vec::new();
                for source in &request.sources {
                    let info = match self.info(source) {
                        Ok(info) => info,
                        Err(error) => {
                            self.fail(source, &error);
                            continue;
                        }
                    };
                    let entry = describe(source, &info);
                    let inside = if entry.is_directory {
                        plan::is_really_within(&folder, source)
                    } else {
                        plan::is_within(&folder, source)
                    };
                    if request.kind != Kind::Link && inside {
                        self.report
                            .failures
                            .push(format!("{}: a folder cannot go inside itself", entry.name));
                        continue;
                    }
                    entries.push(entry);
                }
                if request.kind != Kind::Link {
                    self.measure(&entries);
                } else {
                    self.reporter.progress.files_total = entries.len() as u64;
                }
                for entry in entries {
                    if self.stopped() {
                        break;
                    }
                    match request.kind {
                        Kind::Copy => {
                            let created = self.copy_into(&entry, &folder);
                            self.report.created.extend(created);
                        }
                        Kind::Move => self.move_into(&entry, &folder),
                        _ => self.link_into(&entry, &folder),
                    }
                }
            }
        }
    }

    fn measure(&mut self, entries: &[Entry]) {
        for entry in entries {
            if self.stopped() {
                return;
            }
            self.measure_entry(&entry.file, entry.is_directory, entry.size);
        }
        self.reporter.send(true);
    }

    fn measure_entry(&mut self, file: &gio::File, is_directory: bool, size: u64) {
        if !is_directory {
            self.reporter.progress.files_total += 1;
            self.reporter.progress.bytes_total += size;
            return;
        }
        let Ok(children) = self.children(file) else {
            return;
        };
        for child in children {
            self.measure_entry(&child.file, child.is_directory, child.size);
        }
    }

    fn children(&self, folder: &gio::File) -> Result<Vec<Entry>, glib::Error> {
        let enumerator = folder.enumerate_children(
            ATTRIBUTES,
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
        )?;
        let mut entries = Vec::new();
        while let Some(info) = enumerator.next_file(Some(&self.cancellable))? {
            let entry = describe(&folder.child(info.name()), &info);
            if !plan::is_partial(&entry.name) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    fn children_or_fail(&mut self, folder: &gio::File) -> Vec<Entry> {
        match self.children(folder) {
            Ok(children) => children,
            Err(error) => {
                self.fail(folder, &error);
                Vec::new()
            }
        }
    }

    fn resolve(&mut self, entry: &Entry, folder: &gio::File) -> Option<(gio::File, Mode)> {
        let target = folder.child(&entry.name);
        let Ok(existing) = self.info(&target) else {
            return Some((target, Mode::New));
        };
        let existing = describe(&target, &existing);
        let conflict = Conflict {
            source: entry.file.clone(),
            target: target.clone(),
            source_is_directory: entry.is_directory,
            target_is_directory: existing.is_directory,
            source_size: entry.size,
            target_size: existing.size,
            source_modified: entry.modified,
            target_modified: existing.modified,
            can_merge: self.can_merge,
        };
        let allowed = conflict.choices();
        let rule = if conflict.is_between_folders() {
            self.folder_rule
        } else {
            self.file_rule
        };
        let choice = match rule.filter(|choice| allowed.contains(choice)) {
            Some(choice) => choice,
            None => {
                let answer = self.reporter.host.ask(conflict.clone());
                if answer.for_all {
                    if conflict.is_between_folders() {
                        self.folder_rule = Some(answer.choice);
                    } else {
                        self.file_rule = Some(answer.choice);
                    }
                }
                answer.choice
            }
        };
        match choice {
            Choice::Skip => None,
            Choice::Cancel => {
                self.cancellable.cancel();
                None
            }
            Choice::Replace if allowed.contains(&Choice::Replace) => Some((target, Mode::Replace)),
            Choice::Merge if allowed.contains(&Choice::Merge) => Some((target, Mode::Merge)),
            _ => Some((
                self.free_target(folder, &entry.name, entry.is_directory),
                Mode::New,
            )),
        }
    }

    fn fresh_target(&self, folder: &gio::File, name: &str) -> gio::File {
        let wanted = folder.child(name);
        if wanted.query_exists(Some(&self.cancellable)) {
            self.free_target(folder, name, false)
        } else {
            wanted
        }
    }

    fn free_target(&self, folder: &gio::File, name: &str, is_directory: bool) -> gio::File {
        let name = plan::free_name(name, is_directory, |candidate| {
            folder
                .child(candidate)
                .query_exists(Some(&self.cancellable))
        });
        folder.child(name)
    }

    fn copy_into(&mut self, entry: &Entry, folder: &gio::File) -> Vec<gio::File> {
        let resolved = if entry
            .file
            .parent()
            .is_some_and(|parent| parent.equal(folder))
        {
            Some((
                self.free_target(folder, &entry.name, entry.is_directory),
                Mode::New,
            ))
        } else {
            self.resolve(entry, folder)
        };
        let Some((target, mode)) = resolved else {
            self.skip(entry);
            return Vec::new();
        };
        self.copy_to(entry, &target, mode)
    }

    fn skip(&mut self, entry: &Entry) {
        let mut sizes = (0, 0);
        self.count(&entry.file, entry.is_directory, entry.size, &mut sizes);
        self.reporter.progress.files_done += sizes.0;
        self.reporter.progress.bytes_done += sizes.1;
        self.reporter.send(false);
    }

    fn count(&self, file: &gio::File, is_directory: bool, size: u64, sizes: &mut (u64, u64)) {
        if !is_directory {
            sizes.0 += 1;
            sizes.1 += size;
            return;
        }
        for child in self.children(file).unwrap_or_default() {
            self.count(&child.file, child.is_directory, child.size, sizes);
        }
    }

    fn copy_to(&mut self, entry: &Entry, target: &gio::File, mode: Mode) -> Vec<gio::File> {
        if entry.is_directory {
            return self.copy_folder(entry, target, mode);
        }
        match self.copy_file(entry, target, mode == Mode::Replace) {
            Ok(()) => vec![target.clone()],
            Err(error) => {
                self.fail(&entry.file, &error);
                Vec::new()
            }
        }
    }

    fn partial_for(target: &gio::File) -> Option<gio::File> {
        let parent = target.parent()?;
        let name = target.basename()?;
        Some(parent.child(plan::partial_name(&name.to_string_lossy())))
    }

    fn copy_file(
        &mut self,
        entry: &Entry,
        target: &gio::File,
        replace: bool,
    ) -> Result<(), glib::Error> {
        let partial = Self::partial_for(target).unwrap_or_else(|| target.clone());
        self.reporter.start_file(entry.name.clone());
        let cancellable = self.cancellable.clone();
        let reporter = &mut self.reporter;
        let copied = entry.file.copy(
            &partial,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS
                | gio::FileCopyFlags::ALL_METADATA
                | gio::FileCopyFlags::OVERWRITE,
            Some(&cancellable),
            Some(&mut |done, _| reporter.file_bytes(done)),
        );
        let placed = copied.and_then(|()| {
            let mut flags =
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE;
            if replace {
                flags |= gio::FileCopyFlags::OVERWRITE;
            }
            partial.move_(target, flags, None::<&gio::Cancellable>, None)
        });
        match placed {
            Ok(()) => {
                self.reporter.finish_file(entry.size);
                Ok(())
            }
            Err(error) => {
                let _ = partial.delete(None::<&gio::Cancellable>);
                Err(error)
            }
        }
    }

    fn copy_folder(&mut self, entry: &Entry, target: &gio::File, mode: Mode) -> Vec<gio::File> {
        if mode == Mode::Merge {
            let mut created = Vec::new();
            for child in self.children_or_fail(&entry.file) {
                if self.stopped() {
                    break;
                }
                created.extend(self.copy_into(&child, target));
            }
            return created;
        }
        let Some(partial) = Self::partial_for(target) else {
            return Vec::new();
        };
        remove_tree(&partial);
        if let Err(error) = partial.make_directory(Some(&self.cancellable)) {
            self.fail(&entry.file, &error);
            return Vec::new();
        }
        let children = match self.children(&entry.file) {
            Ok(children) => children,
            Err(error) => {
                self.fail(&entry.file, &error);
                remove_tree(&partial);
                return Vec::new();
            }
        };
        for child in children {
            if self.stopped() {
                break;
            }
            let inner = partial.child(&child.name);
            self.copy_to(&child, &inner, Mode::New);
        }
        if self.stopped() {
            remove_tree(&partial);
            return Vec::new();
        }
        let _ = entry.file.copy_attributes(
            &partial,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
            None::<&gio::Cancellable>,
        );
        match partial.move_(
            target,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            None::<&gio::Cancellable>,
            None,
        ) {
            Ok(()) => vec![target.clone()],
            Err(error) => {
                self.fail(&entry.file, &error);
                remove_tree(&partial);
                Vec::new()
            }
        }
    }

    fn move_into(&mut self, entry: &Entry, folder: &gio::File) {
        if entry
            .file
            .parent()
            .is_some_and(|parent| parent.equal(folder))
        {
            self.skip(entry);
            return;
        }
        let Some((target, mode)) = self.resolve(entry, folder) else {
            self.skip(entry);
            return;
        };
        if mode == Mode::Merge {
            for child in self.children_or_fail(&entry.file) {
                if self.stopped() {
                    return;
                }
                self.move_into(&child, &target);
            }
            if self.children(&entry.file).is_ok_and(|left| left.is_empty()) {
                let _ = entry.file.delete(None::<&gio::Cancellable>);
            }
            return;
        }
        let mut flags =
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE;
        if mode == Mode::Replace {
            flags |= gio::FileCopyFlags::OVERWRITE;
        }
        self.reporter.start_file(entry.name.clone());
        match entry
            .file
            .move_(&target, flags, Some(&self.cancellable), None)
        {
            Ok(()) => {
                self.report.moved.push((entry.file.clone(), target.clone()));
                let mut sizes = (0, 0);
                self.count(&target, entry.is_directory, entry.size, &mut sizes);
                self.reporter.progress.files_done += sizes.0;
                self.reporter.progress.bytes_done = self.reporter.file_base + sizes.1;
                self.reporter.send(false);
            }
            Err(error) if falls_back_to_copy(&error) => {
                let failures_before = self.report.failures.len();
                let copied = self.copy_to(entry, &target, mode);
                let complete = self.report.failures.len() == failures_before && !self.stopped();
                if complete && !copied.is_empty() {
                    match delete_tree(&entry.file) {
                        Ok(()) => self.report.moved.push((entry.file.clone(), target)),
                        Err(error) => {
                            self.fail(&entry.file, &error);
                            self.report.created.extend(copied);
                        }
                    }
                } else {
                    self.report.created.extend(copied);
                }
            }
            Err(error) => self.fail(&entry.file, &error),
        }
    }

    fn link_into(&mut self, entry: &Entry, folder: &gio::File) {
        let same_folder = entry
            .file
            .parent()
            .is_some_and(|parent| parent.equal(folder));
        let resolved = if same_folder {
            Some((
                self.free_target(folder, &entry.name, entry.is_directory),
                Mode::New,
            ))
        } else {
            self.resolve(entry, folder)
        };
        let Some((target, mode)) = resolved else {
            self.reporter.progress.files_done += 1;
            return;
        };
        let value = entry
            .file
            .path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.file.uri().to_string());
        let Some(partial) = Self::partial_for(&target) else {
            return;
        };
        let _ = partial.delete(None::<&gio::Cancellable>);
        let mut flags =
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE;
        if mode == Mode::Replace {
            flags |= gio::FileCopyFlags::OVERWRITE;
        }
        let linked = partial
            .make_symbolic_link(&value, Some(&self.cancellable))
            .and_then(|()| partial.move_(&target, flags, None::<&gio::Cancellable>, None));
        match linked {
            Ok(()) => self.report.created.push(target),
            Err(error) => {
                let _ = partial.delete(None::<&gio::Cancellable>);
                self.fail(&entry.file, &error);
            }
        }
        self.reporter.progress.files_done += 1;
        self.reporter.send(false);
    }

    fn create(&mut self, folder: &gio::File, name: &str, contents: &[u8]) {
        let target = if folder.child(name).query_exists(Some(&self.cancellable)) {
            self.free_target(folder, name, false)
        } else {
            folder.child(name)
        };
        let Some(partial) = Self::partial_for(&target) else {
            return;
        };
        let written = partial
            .replace_contents(
                contents,
                None,
                false,
                gio::FileCreateFlags::NONE,
                Some(&self.cancellable),
            )
            .and_then(|_| {
                partial.move_(
                    &target,
                    gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                    None::<&gio::Cancellable>,
                    None,
                )
            });
        match written {
            Ok(()) => self.report.created.push(target),
            Err(error) => {
                let _ = partial.delete(None::<&gio::Cancellable>);
                self.fail(&target, &error);
            }
        }
    }

    fn make_folder(&mut self, folder: &gio::File, name: &str) {
        let mut tries = 0;
        loop {
            let taken = |candidate: &str| {
                folder.child(candidate).query_file_type(
                    gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                    Some(&self.cancellable),
                ) != gio::FileType::Unknown
            };
            let target = if taken(name) {
                folder.child(plan::free_name(name, true, taken))
            } else {
                folder.child(name)
            };
            match target.make_directory(Some(&self.cancellable)) {
                Ok(()) => {
                    self.report.created.push(target);
                    return;
                }
                Err(error) if tries < 3 && error.matches(gio::IOErrorEnum::Exists) => tries += 1,
                Err(error) => {
                    self.fail(&target, &error);
                    return;
                }
            }
        }
    }

    fn trash_all(&mut self, sources: &[gio::File]) {
        self.reporter.progress.files_total = sources.len() as u64;
        for source in sources {
            if self.stopped() {
                break;
            }
            match source.trash(Some(&self.cancellable)) {
                Ok(()) => self.report.trashed.push(source.clone()),
                Err(error) => self.fail(source, &error),
            }
            self.reporter.progress.files_done += 1;
            self.reporter.send(false);
        }
    }

    fn rename(&mut self, source: &gio::File, name: &str) {
        self.reporter.progress.files_total = 1;
        if let Err(problem) = valid_name(name) {
            self.report.failures.push(problem);
            return;
        }
        let same = source
            .basename()
            .is_some_and(|current| current.as_os_str() == std::ffi::OsStr::new(name));
        if !same {
            match source.set_display_name(name, Some(&self.cancellable)) {
                Ok(renamed) => self.report.moved.push((source.clone(), renamed)),
                Err(error) if error.matches(gio::IOErrorEnum::Exists) => self
                    .report
                    .failures
                    .push(format!("{name}: something with this name is already here")),
                Err(error) => self.fail(source, &error),
            }
        }
        self.reporter.progress.files_done = 1;
        self.reporter.send(false);
    }

    fn rename_batch(&mut self, renames: &[(gio::File, gio::File)]) {
        let renames: Vec<&(gio::File, gio::File)> = renames
            .iter()
            .filter(|(from, to)| !from.equal(to))
            .collect();
        self.reporter.progress.files_total = renames.len() as u64;
        let sources: HashSet<String> = renames
            .iter()
            .map(|(from, _)| from.uri().to_string())
            .collect();
        let mut targets = HashSet::new();
        let failures_before = self.report.failures.len();
        for (from, to) in &renames {
            let name = name_of(to);
            let same_folder = matches!(
                (from.parent(), to.parent()),
                (Some(here), Some(there)) if here.equal(&there)
            );
            if let Err(problem) = valid_name(&name) {
                self.report.failures.push(problem);
            } else if !same_folder {
                self.report
                    .failures
                    .push(format!("{name}: a rename stays in the same folder"));
            } else if !targets.insert(to.uri().to_string()) {
                self.report
                    .failures
                    .push(format!("{name}: two items cannot get the same name"));
            } else if !sources.contains(to.uri().as_str())
                && to.query_exists(Some(&self.cancellable))
            {
                self.report
                    .failures
                    .push(format!("{name}: something with this name is already here"));
            }
        }
        if self.report.failures.len() > failures_before || self.stopped() {
            return;
        }
        let mut files: HashMap<String, gio::File> = HashMap::new();
        let mut keys = Vec::with_capacity(renames.len());
        for (from, to) in &renames {
            let (from_key, to_key) = (from.uri().to_string(), to.uri().to_string());
            files.insert(from_key.clone(), from.clone());
            files.insert(to_key.clone(), to.clone());
            keys.push((from_key, to_key));
        }
        let mut used: HashSet<String> = files.keys().cloned().collect();
        let steps = rename::order(&keys, |from| {
            let file = files[from].clone();
            let name = name_of(&file);
            let folder = file.parent().unwrap_or_else(|| file.clone());
            let parked = (0u32..)
                .map(|attempt| {
                    folder.child(if attempt == 0 {
                        format!(".{name}.raf-rename")
                    } else {
                        format!(".{name}.raf-rename-{attempt}")
                    })
                })
                .find(|parked| {
                    !used.contains(parked.uri().as_str())
                        && !parked.query_exists(None::<&gio::Cancellable>)
                })
                .unwrap_or_else(|| file.clone());
            let key = parked.uri().to_string();
            used.insert(key.clone());
            files.insert(key.clone(), parked);
            key
        });
        let mut done: Vec<(gio::File, gio::File)> = Vec::with_capacity(steps.len());
        let mut broken = false;
        for step in &steps {
            if self.stopped() {
                broken = true;
                break;
            }
            let (from, to) = (&files[&step.from], &files[&step.to]);
            let name = name_of(to);
            self.reporter.progress.current = name_of(from);
            match from.set_display_name(&name, None::<&gio::Cancellable>) {
                Ok(renamed) => {
                    done.push((from.clone(), renamed));
                    if step.last {
                        self.reporter.progress.files_done += 1;
                        self.reporter.send(false);
                    }
                }
                Err(error) => {
                    if error.matches(gio::IOErrorEnum::Exists) {
                        self.report
                            .failures
                            .push(format!("{name}: something with this name is already here"));
                    } else {
                        self.fail(from, &error);
                    }
                    broken = true;
                    break;
                }
            }
        }
        if broken {
            self.roll_back(done);
        } else {
            self.report.moved.extend(done);
        }
    }

    fn roll_back(&mut self, mut done: Vec<(gio::File, gio::File)>) {
        while let Some((from, to)) = done.pop() {
            if let Err(error) = to.set_display_name(&name_of(&from), None::<&gio::Cancellable>) {
                self.fail(&to, &error);
                done.push((from, to));
                break;
            }
        }
        self.report.moved.extend(done);
    }

    fn delete_all(&mut self, sources: &[gio::File]) {
        self.reporter.progress.files_total = sources.len() as u64;
        for source in sources {
            if self.stopped() {
                break;
            }
            if let Err(error) = self.delete_tree(source) {
                self.fail(source, &error);
            }
            self.reporter.progress.files_done += 1;
            self.reporter.send(false);
        }
    }

    fn delete_tree(&mut self, file: &gio::File) -> Result<(), glib::Error> {
        let kind = file.query_file_type(
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(&self.cancellable),
        );
        if empties_first(kind, file) {
            let enumerator = file.enumerate_children(
                "standard::name",
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                Some(&self.cancellable),
            )?;
            while let Some(info) = enumerator.next_file(Some(&self.cancellable))? {
                self.delete_tree(&file.child(info.name()))?;
            }
        }
        file.delete(Some(&self.cancellable))
    }

    fn trashed_item(&self, original: &gio::File) -> Option<gio::File> {
        let wanted = original.path()?;
        let trash = gio::File::for_uri("trash:///");
        let enumerator = trash
            .enumerate_children(
                "standard::name,trash::orig-path,trash::deletion-date",
                gio::FileQueryInfoFlags::NONE,
                Some(&self.cancellable),
            )
            .ok()?;
        let mut best: Option<(String, gio::File)> = None;
        while let Ok(Some(info)) = enumerator.next_file(Some(&self.cancellable)) {
            let Some(path) = info.attribute_byte_string("trash::orig-path") else {
                continue;
            };
            if std::path::Path::new(path.as_str()) != wanted {
                continue;
            }
            let when = info
                .attribute_string("trash::deletion-date")
                .map(|date| date.to_string())
                .unwrap_or_default();
            if best.as_ref().is_none_or(|(latest, _)| when > *latest) {
                best = Some((when, trash.child(info.name())));
            }
        }
        best.map(|(_, item)| item)
    }

    fn restore_all(&mut self, originals: &[gio::File]) {
        self.reporter.progress.files_total = originals.len() as u64;
        for original in originals {
            if self.stopped() {
                break;
            }
            self.restore_one(original);
            self.reporter.progress.files_done += 1;
            self.reporter.send(false);
        }
    }

    fn restore_one(&mut self, original: &gio::File) {
        {
            let Some(item) = self.trashed_item(original) else {
                self.report
                    .failures
                    .push(format!("{}: not in the trash", original.uri()));
                return;
            };
            let Some(folder) = original.parent() else {
                return;
            };
            let _ = folder.make_directory_with_parents(Some(&self.cancellable));
            let entry = match self.info(&item) {
                Ok(info) => Entry {
                    name: original
                        .basename()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    ..describe(&item, &info)
                },
                Err(error) => {
                    self.fail(original, &error);
                    return;
                }
            };
            let Some((target, mode)) = self.resolve(&entry, &folder) else {
                return;
            };
            let mut flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS;
            if mode == Mode::Replace {
                flags |= gio::FileCopyFlags::OVERWRITE;
            }
            match item.move_(&target, flags, Some(&self.cancellable), None) {
                Ok(()) => self.report.restored.push(target),
                Err(error) => self.fail(original, &error),
            }
        }
    }

    fn return_all(&mut self, returns: &[(gio::File, gio::File)]) {
        self.reporter.progress.files_total = returns.len() as u64;
        for (original, moved) in returns {
            if self.stopped() {
                break;
            }
            if let Some(folder) = original.parent() {
                let _ = folder.make_directory_with_parents(Some(&self.cancellable));
            }
            match moved.move_(
                original,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS
                    | gio::FileCopyFlags::ALL_METADATA
                    | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                Some(&self.cancellable),
                None,
            ) {
                Ok(()) => self.report.moved.push((moved.clone(), original.clone())),
                Err(error) if falls_back_to_copy(&error) => self.return_by_copy(moved, original),
                Err(error) => self.fail(moved, &error),
            }
            self.reporter.progress.files_done += 1;
            self.reporter.send(false);
        }
    }
}

impl Run<'_> {
    fn return_by_copy(&mut self, moved: &gio::File, original: &gio::File) {
        let entry = match self.info(moved) {
            Ok(info) => describe(moved, &info),
            Err(error) => {
                self.fail(moved, &error);
                return;
            }
        };
        let failures_before = self.report.failures.len();
        let copied = self.copy_to(&entry, original, Mode::New);
        let complete = self.report.failures.len() == failures_before && !self.stopped();
        if !complete || copied.is_empty() {
            self.report.created.extend(copied);
            return;
        }
        match delete_tree(moved) {
            Ok(()) => self.report.moved.push((moved.clone(), original.clone())),
            Err(error) => {
                self.fail(moved, &error);
                self.report.created.extend(copied);
            }
        }
    }
}

const POLL: Duration = Duration::from_millis(50);
const ERRORS_KEPT: usize = 64 * 1024;

// Keeps only the end of what a program writes to standard error, so a tool
// that complains about every entry of a huge archive cannot fill memory, and
// reads it as lossy UTF-8 so one odd file name does not blank the rest.
fn last_words(mut stderr: impl Read) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                kept.extend_from_slice(&chunk[..count]);
                if kept.len() > ERRORS_KEPT {
                    kept.drain(..kept.len() - ERRORS_KEPT);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

impl Run<'_> {
    fn external(&mut self, task: &Task, sources: &[gio::File], folder: &gio::File) {
        match task {
            Task::Compress {
                format,
                name,
                password,
            } => {
                let password = password.as_ref().map(|secret| secret.0.as_str());
                self.compress(sources, folder, *format, name, password);
            }
            Task::Convert {
                source,
                format,
                strip,
            } => {
                self.reporter.progress.files_total = sources.len() as u64;
                for file in sources {
                    if self.stopped() {
                        break;
                    }
                    let name = file
                        .basename()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.reporter.start_file(name.clone());
                    self.convert(file, &name, folder, *source, format, *strip);
                    self.reporter.progress.files_done += 1;
                    self.reporter.send(false);
                }
            }
            Task::Extract { password } => {
                let password = password.as_ref().map(|secret| secret.0.as_str());
                self.extract_all(sources, folder, password);
            }
            Task::Folder => {}
        }
    }

    fn execute_command(
        &mut self,
        command: &tools::Command,
        folder: Option<&Path>,
    ) -> Result<(), String> {
        self.execute_telling(command, folder)
            .map_err(|(line, _)| line)
    }

    // Like execute_command, but a failure also carries everything the program
    // wrote to standard error.
    fn execute_telling(
        &mut self,
        command: &tools::Command,
        folder: Option<&Path>,
    ) -> Result<(), (String, String)> {
        let output = match &command.output {
            Some(path) => std::fs::File::create_new(path)
                .map(Stdio::from)
                .map_err(|error| (error.to_string(), String::new()))?,
            None => Stdio::null(),
        };
        let mut process = std::process::Command::new(&command.program);
        process
            .args(&command.arguments)
            .stdin(if command.input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(output)
            .stderr(Stdio::piped());
        if let Some(folder) = folder {
            process.current_dir(folder);
        }
        crate::service::renderer::restore_child_environment(&mut process);
        let mut child = process.spawn().map_err(|error| {
            (
                format!("{}: {error}", command.program.display()),
                String::new(),
            )
        })?;
        if let (Some(input), Some(mut stdin)) = (&command.input, child.stdin.take()) {
            let _ = stdin.write_all(input.as_bytes());
        }
        let errors = child
            .stderr
            .take()
            .map(|stderr| std::thread::spawn(move || last_words(stderr)));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) if self.stopped() => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err(String::new());
                }
                Ok(None) => {
                    self.reporter.send(false);
                    std::thread::sleep(POLL);
                }
                Err(error) => break Err(error.to_string()),
            }
        };
        let said = errors
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let status = status.map_err(|line| (line, said.clone()))?;
        if status.success() {
            return Ok(());
        }
        let line = said
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .find(|line| line.to_ascii_lowercase().contains("error"))
            .or_else(|| said.lines().map(str::trim).rfind(|line| !line.is_empty()))
            .map(tools::plain_message)
            .unwrap_or("it stopped with an error")
            .to_string();
        Err((line, said))
    }

    fn compress(
        &mut self,
        sources: &[gio::File],
        folder: &gio::File,
        format: Archive,
        name: &str,
        password: Option<&str>,
    ) {
        let Some(parent) = sources.first().and_then(|file| file.parent()) else {
            return;
        };
        let (Some(working), Some(_)) = (parent.path(), folder.path()) else {
            self.report
                .failures
                .push(format!("{name}: only local folders can be compressed"));
            return;
        };
        let names: Vec<OsString> = sources
            .iter()
            .filter(|file| file.parent().is_some_and(|other| other.equal(&parent)))
            .filter_map(|file| file.basename().map(OsString::from))
            .collect();
        let wanted = format!("{name}{}", format.extension());
        self.reporter.progress.files_total = 1;
        self.reporter.start_file(wanted.clone());
        self.reporter.send(true);
        let target = self.fresh_target(folder, &wanted);
        let (Some(partial), Some(_)) = (Self::partial_for(&target), target.path()) else {
            return;
        };
        let Some(partial_path) = partial.path() else {
            return;
        };
        let _ = partial.delete(None::<&gio::Cancellable>);
        let Some(command) =
            tools::compress_command(format, &partial_path, &names, password, tools::program)
        else {
            self.report.failures.push(format!(
                "{wanted}: no program that makes {} archives is installed",
                format.extension()
            ));
            return;
        };
        let made = self.execute_command(&command, Some(&working));
        self.place(made, &partial, &target, &wanted);
        self.reporter.progress.files_done = 1;
    }

    fn place(
        &mut self,
        made: Result<(), String>,
        partial: &gio::File,
        target: &gio::File,
        name: &str,
    ) {
        let placed = made.and_then(|()| {
            partial
                .move_(
                    target,
                    gio::FileCopyFlags::NOFOLLOW_SYMLINKS
                        | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                    None::<&gio::Cancellable>,
                    None,
                )
                .map_err(|error| error.message().to_string())
        });
        match placed {
            Ok(()) => self.report.created.push(target.clone()),
            Err(problem) => {
                let _ = partial.delete(None::<&gio::Cancellable>);
                if !problem.is_empty() && !self.stopped() {
                    self.report.failures.push(format!("{name}: {problem}"));
                }
            }
        }
    }

    fn convert(
        &mut self,
        file: &gio::File,
        name: &str,
        folder: &gio::File,
        source: Source,
        format: &str,
        strip: bool,
    ) {
        let Some(input) = file.path() else {
            self.report
                .failures
                .push(format!("{name}: only local files can be converted"));
            return;
        };
        if source == Source::Image {
            let wanted = tools::converted_name(name, format);
            let target = self.fresh_target(folder, &wanted);
            let Some(partial) = Self::partial_for(&target) else {
                return;
            };
            let Some(output) = partial.path() else {
                return;
            };
            let Some(command) =
                tools::image_command(&input, &output, format, strip, tools::program)
            else {
                self.report
                    .failures
                    .push(format!("{name}: ImageMagick is not installed"));
                return;
            };
            let made = self.execute_command(&command, None);
            self.place(made, &partial, &target, &wanted);
            return;
        }
        let Some(scratch) = Self::partial_for(&folder.child(name)) else {
            return;
        };
        remove_tree(&scratch);
        if let Err(error) = scratch.make_directory(None::<&gio::Cancellable>) {
            self.fail(file, &error);
            return;
        }
        let Some(scratch_path) = scratch.path() else {
            return;
        };
        let command = match source {
            Source::Pdf => {
                tools::pdf_command(&input, &scratch_path.join("page"), format, tools::program)
            }
            _ => tools::office_command(
                &input,
                &scratch_path,
                &scratch_path.join(".profile"),
                tools::program,
            ),
        };
        let Some(command) = command else {
            let missing = if source == Source::Pdf {
                "pdftoppm"
            } else {
                "LibreOffice"
            };
            self.report
                .failures
                .push(format!("{name}: {missing} is not installed"));
            remove_tree(&scratch);
            return;
        };
        match self.execute_command(&command, Some(&scratch_path)) {
            Ok(()) => self.collect(&scratch, name, folder, source, format),
            Err(problem) if !problem.is_empty() && !self.stopped() => {
                self.report.failures.push(format!("{name}: {problem}"));
            }
            Err(_) => {}
        }
        remove_tree(&scratch);
    }

    fn collect(
        &mut self,
        scratch: &gio::File,
        name: &str,
        folder: &gio::File,
        source: Source,
        format: &str,
    ) {
        let mut made: Vec<(usize, Entry)> = self
            .children(scratch)
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| !entry.is_directory && !entry.name.starts_with('.'))
            .map(|entry| (tools::page_number(&entry.name).unwrap_or(0), entry))
            .collect();
        made.sort_by_key(|(page, _)| *page);
        let single = made.len() == 1;
        for (index, (_, entry)) in made.into_iter().enumerate() {
            let wanted = match source {
                Source::Pdf if !single => tools::page_name(name, index + 1, format),
                _ => tools::converted_name(name, format),
            };
            let target = self.fresh_target(folder, &wanted);
            match entry.file.move_(
                &target,
                gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
                None::<&gio::Cancellable>,
                None,
            ) {
                Ok(()) => self.report.created.push(target),
                Err(error) => self.fail(&entry.file, &error),
            }
        }
    }
}

impl Run<'_> {
    fn extract_all(&mut self, sources: &[gio::File], folder: &gio::File, password: Option<&str>) {
        self.reporter.progress.files_total = sources.len() as u64;
        for file in sources {
            if self.stopped() {
                break;
            }
            let name = name_of(file);
            self.reporter.start_file(name.clone());
            self.reporter.send(true);
            self.extract(file, &name, folder, password);
            self.reporter.progress.files_done += 1;
            self.reporter.send(false);
        }
    }

    fn extract(
        &mut self,
        file: &gio::File,
        name: &str,
        folder: &gio::File,
        password: Option<&str>,
    ) {
        let (Some(archive), Some(into)) = (file.path(), folder.path()) else {
            self.report
                .failures
                .push(format!("{name}: only local archives can be extracted"));
            return;
        };
        let content_type = file
            .query_info(
                "standard::content-type",
                gio::FileQueryInfoFlags::NONE,
                Some(&self.cancellable),
            )
            .ok()
            .and_then(|info| info.content_type())
            .map(|kind| kind.to_string())
            .unwrap_or_default();
        let Some(format) = tools::packed_of(name, &content_type) else {
            self.report
                .failures
                .push(format!("{name}: Raf cannot extract this kind of file"));
            return;
        };
        // Another extraction's partial folder moves away when that job ends,
        // so extracting into it (or below it) would fail half-way with a
        // confusing "no such file"; say why up front instead.
        let inside_partial = into.components().any(|part| {
            matches!(part, std::path::Component::Normal(part)
                if plan::is_partial(&part.to_string_lossy()))
        });
        if inside_partial {
            self.report.failures.push(fill(
                tr("{name}: cannot extract into a folder Raf is still filling"),
                &[("name", &name)],
            ));
            return;
        }
        let base = tools::extracted_name(name);
        // The tool writes into a hidden folder of its own, never straight into
        // the destination: a failed, stopped or refused archive then leaves
        // nothing behind, nothing that was already there can be overwritten,
        // and the safety checks see exactly what the archive held.
        let partial = match extract::make_partial(&into, name) {
            Ok(partial) => partial,
            Err(error) => {
                self.report.failures.push(format!("{name}: {error}"));
                return;
            }
        };
        let Some(command) =
            tools::extract_command(format, &archive, &partial, &base, password, tools::program)
        else {
            let problem = if password.is_some() {
                "opening an archive with a password needs 7-Zip"
            } else {
                "no program that can extract it is installed"
            };
            self.report.failures.push(format!("{name}: {problem}"));
            extract::clear(&partial);
            return;
        };
        let made = self.execute_telling(&command, None);
        // A tool can finish just as the user stops; stopping still wins, so
        // nothing appears after the stop button was pressed.
        if self.stopped() {
            extract::clear(&partial);
            return;
        }
        match made {
            Ok(()) => self.place_extracted(&partial, name, &base, &into),
            // Encryption shows only in what the tool says; such an archive is
            // handed back to the window, which asks for the password and
            // starts again, instead of being reported as broken.
            Err((_, said))
                if tools::asks_password(&said) || self.lists_encrypted(format, &archive) =>
            {
                if format.takes_password() && tools::program(tools::SEVEN_ZIP).is_some() {
                    self.report.locked.push(file.clone());
                } else {
                    self.report.failures.push(format!(
                        "{name}: it has a password, and opening it needs 7-Zip"
                    ));
                }
            }
            Err((line, said)) => {
                let problem = match tools::refused_entry(&said) {
                    Some(Some(entry)) => fill(
                        tr("{name}: refused, because {entry} would land outside the folder"),
                        &[("name", &name), ("entry", &entry)],
                    ),
                    Some(None) => fill(
                        tr("{name}: refused, because an entry would land outside the folder"),
                        &[("name", &name)],
                    ),
                    None => format!("{name}: {line}"),
                };
                self.report.failures.push(problem);
            }
        }
        extract::clear(&partial);
    }

    // A zip encrypted the old way (ZipCrypto) checks a password against one
    // byte, so bsdtar's stand-in password passes that check once in 256 tries
    // and the failure then reads "bad CRC" instead of "passphrase required".
    // When a tool fails on an archive that can hold a password, 7-Zip's
    // listing settles whether it is encrypted, so the window asks for the
    // password instead of calling the archive broken.
    fn lists_encrypted(&self, format: tools::Packed, archive: &Path) -> bool {
        if !format.takes_password() {
            return false;
        }
        let Some(program) = tools::program(tools::SEVEN_ZIP) else {
            return false;
        };
        let mut process = std::process::Command::new(program);
        process
            .args(tools::seven_zip_listing(archive))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        crate::service::renderer::restore_child_environment(&mut process);
        process
            .output()
            .is_ok_and(|done| tools::lists_encrypted(&String::from_utf8_lossy(&done.stdout)))
    }

    // Moves what an archive held out of its partial folder: one top-level item
    // goes straight into the folder, several go inside a new folder named
    // after the archive. Nothing moves unless every link stays inside.
    fn place_extracted(&mut self, partial: &Path, name: &str, base: &str, folder: &Path) {
        let names: Vec<String> = match std::fs::read_dir(partial) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(error) => {
                self.report.failures.push(format!("{name}: {error}"));
                return;
            }
        };
        let (kept, wanted) = match tools::placement(&names, base) {
            Placement::Empty => {
                self.report
                    .failures
                    .push(format!("{name}: the archive is empty"));
                return;
            }
            Placement::Item(item) => (partial.join(&item), item),
            Placement::Folder(base) => (partial.to_path_buf(), base),
        };
        if let Err(problem) = extract::inspect(&kept) {
            self.report
                .failures
                .push(format!("{name}: {problem}, so Raf extracted nothing"));
            return;
        }
        match extract::place(&kept, folder, &wanted) {
            Ok(target) => self.report.created.push(gio::File::for_path(target)),
            Err(error) => self.report.failures.push(format!("{name}: {error}")),
        }
    }
}

fn delete_tree(file: &gio::File) -> Result<(), glib::Error> {
    let info = file.query_info(
        "standard::type,standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        None::<&gio::Cancellable>,
    )?;
    if info.file_type() == gio::FileType::Directory {
        let enumerator = file.enumerate_children(
            "standard::name",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            None::<&gio::Cancellable>,
        )?;
        while let Some(child) = enumerator.next_file(None::<&gio::Cancellable>)? {
            delete_tree(&file.child(child.name()))?;
        }
    }
    file.delete(None::<&gio::Cancellable>)
}

fn remove_tree(file: &gio::File) {
    if file.query_exists(None::<&gio::Cancellable>) {
        let _ = delete_tree(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    #[test]
    fn only_folders_outside_the_trash_are_emptied_before_they_are_deleted() {
        let local = gio::File::for_path("/nowhere/folder");
        let trashed = gio::File::for_uri("trash:///folder");
        assert!(empties_first(gio::FileType::Directory, &local));
        assert!(!empties_first(gio::FileType::Directory, &trashed));
        assert!(!empties_first(gio::FileType::Regular, &local));
        assert!(!empties_first(gio::FileType::SymbolicLink, &local));
    }

    struct Script {
        answers: Vec<Answer>,
        asked: Vec<Conflict>,
        updates: usize,
    }

    impl Script {
        fn new(answers: &[(Choice, bool)]) -> Self {
            Self {
                answers: answers
                    .iter()
                    .rev()
                    .map(|(choice, for_all)| Answer {
                        choice: *choice,
                        for_all: *for_all,
                    })
                    .collect(),
                asked: Vec::new(),
                updates: 0,
            }
        }
    }

    impl Host for Script {
        fn progress(&mut self, _: &Progress) {
            self.updates += 1;
        }

        fn ask(&mut self, conflict: Conflict) -> Answer {
            self.asked.push(conflict);
            self.answers.pop().unwrap_or(Answer {
                choice: Choice::Cancel,
                for_all: false,
            })
        }
    }

    fn file(path: &Path) -> gio::File {
        gio::File::for_path(path)
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn paths(files: &[gio::File]) -> Vec<std::path::PathBuf> {
        files.iter().filter_map(|file| file.path()).collect()
    }

    fn go(request: Request, script: &mut Script) -> Report {
        run(&request, script, &gio::Cancellable::new())
    }

    #[test]
    fn copy_brings_files_and_folders_and_leaves_no_partials() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        let to = root.path().join("to");
        write(&from.join("a.txt"), "a");
        write(&from.join("tree/deep/b.txt"), "bb");
        fs::create_dir_all(&to).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Copy,
                vec![file(&from.join("a.txt")), file(&from.join("tree"))],
                &file(&to),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(report.created.len(), 2);
        assert_eq!(names(&to), ["a.txt", "tree"]);
        assert_eq!(
            fs::read_to_string(to.join("tree/deep/b.txt")).unwrap(),
            "bb"
        );
        assert_eq!(names(&from), ["a.txt", "tree"]);
        assert!(script.updates > 0);
    }

    #[test]
    fn copying_into_the_same_folder_keeps_both() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("photo.jpg"), "x");
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Copy,
                vec![file(&root.path().join("photo.jpg"))],
                &file(root.path()),
            ),
            &mut script,
        );
        assert!(script.asked.is_empty());
        assert_eq!(report.created.len(), 1);
        assert_eq!(names(root.path()), ["photo (1).jpg", "photo.jpg"]);
    }

    #[test]
    fn conflicts_ask_and_apply_the_answer() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        let to = root.path().join("to");
        for name in ["one.txt", "two.txt", "three.txt"] {
            write(&from.join(name), "new");
            write(&to.join(name), "old");
        }
        let sources = ["one.txt", "two.txt", "three.txt"]
            .map(|name| file(&from.join(name)))
            .to_vec();
        let mut script = Script::new(&[(Choice::Replace, false), (Choice::KeepBoth, true)]);
        let report = go(Request::new(Kind::Copy, sources, &file(&to)), &mut script);
        assert_eq!(script.asked.len(), 2);
        assert_eq!(
            script.asked[0].choices(),
            [Choice::Skip, Choice::KeepBoth, Choice::Replace]
        );
        assert!(report.failures.is_empty());
        assert_eq!(fs::read_to_string(to.join("one.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(to.join("two.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(to.join("two (1).txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(to.join("three (1).txt")).unwrap(), "new");
    }

    #[test]
    fn folders_merge_and_skip_keeps_what_is_there() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from/photos");
        let to = root.path().join("to");
        write(&from.join("new.jpg"), "n");
        write(&from.join("same.jpg"), "fresh");
        write(&to.join("photos/old.jpg"), "o");
        write(&to.join("photos/same.jpg"), "kept");
        let mut script = Script::new(&[(Choice::Merge, false), (Choice::Skip, false)]);
        let report = go(
            Request::new(Kind::Copy, vec![file(&from)], &file(&to)),
            &mut script,
        );
        assert_eq!(
            script.asked[0].choices(),
            [Choice::Skip, Choice::KeepBoth, Choice::Merge]
        );
        assert_eq!(
            names(&to.join("photos")),
            ["new.jpg", "old.jpg", "same.jpg"]
        );
        assert_eq!(
            fs::read_to_string(to.join("photos/same.jpg")).unwrap(),
            "kept"
        );
        assert_eq!(paths(&report.created), [to.join("photos/new.jpg")]);
    }

    #[test]
    fn move_renames_and_records_where_things_went() {
        let root = tempfile::tempdir().unwrap();
        let projects = root.path().join("Projects");
        write(&projects.join("a/readme.md"), "a");
        fs::create_dir_all(projects.join("b")).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Move,
                vec![file(&projects.join("a"))],
                &file(&projects.join("b")),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty());
        assert_eq!(names(&projects), ["b"]);
        assert_eq!(names(&projects.join("b/a")), ["readme.md"]);
        let moved: Vec<_> = report
            .moved
            .iter()
            .map(|(from, to)| (from.path().unwrap(), to.path().unwrap()))
            .collect();
        assert_eq!(moved, [(projects.join("a"), projects.join("b/a"))]);
        let back = go(
            Request::put_back(vec![(
                file(&projects.join("a")),
                file(&projects.join("b/a")),
            )]),
            &mut script,
        );
        assert!(back.failures.is_empty());
        assert_eq!(names(&projects), ["a", "b"]);
    }

    #[test]
    fn a_folder_never_goes_inside_itself() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("a/x/file.txt"), "x");
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Copy,
                vec![file(&root.path().join("a"))],
                &file(&root.path().join("a/x")),
            ),
            &mut script,
        );
        assert_eq!(report.failures, ["a: a folder cannot go inside itself"]);
        assert_eq!(names(&root.path().join("a/x")), ["file.txt"]);
    }

    #[test]
    fn linking_into_the_same_folder_never_replaces_the_original() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("a.txt"), "a");
        let mut script = Script::new(&[(Choice::Replace, true)]);
        let report = go(
            Request::new(
                Kind::Link,
                vec![file(&root.path().join("a.txt"))],
                &file(root.path()),
            ),
            &mut script,
        );
        assert!(script.asked.is_empty());
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(fs::read_to_string(root.path().join("a.txt")).unwrap(), "a");
        assert_eq!(names(root.path()), ["a (1).txt", "a.txt"]);
        assert_eq!(
            fs::read_link(root.path().join("a (1).txt")).unwrap(),
            root.path().join("a.txt")
        );
    }

    #[test]
    fn replacing_with_a_link_swaps_in_place() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("from/a.txt"), "new");
        write(&root.path().join("to/a.txt"), "old");
        let mut script = Script::new(&[(Choice::Replace, false)]);
        let report = go(
            Request::new(
                Kind::Link,
                vec![file(&root.path().join("from/a.txt"))],
                &file(&root.path().join("to")),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(names(&root.path().join("to")), ["a.txt"]);
        assert_eq!(
            fs::read_to_string(root.path().join("to/a.txt")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_folder_never_goes_inside_itself_through_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("a/x/file.txt"), "x");
        std::os::unix::fs::symlink(root.path().join("a"), root.path().join("l")).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Copy,
                vec![file(&root.path().join("a"))],
                &file(&root.path().join("l/x")),
            ),
            &mut script,
        );
        assert_eq!(report.failures, ["a: a folder cannot go inside itself"]);
        assert_eq!(names(&root.path().join("a/x")), ["file.txt"]);
    }

    #[test]
    fn restoring_never_offers_merge() {
        let conflict = Conflict {
            source: gio::File::for_path("/a"),
            target: gio::File::for_path("/b"),
            source_is_directory: true,
            target_is_directory: true,
            source_size: 0,
            target_size: 0,
            source_modified: 0,
            target_modified: 0,
            can_merge: false,
        };
        assert_eq!(conflict.choices(), [Choice::Skip, Choice::KeepBoth]);
    }

    #[test]
    fn partial_copies_left_by_a_copy_are_never_copied() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("from/a.txt"), "a");
        write(&root.path().join("from/.b.txt.raf-partial"), "half");
        fs::create_dir_all(root.path().join("to")).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Copy,
                vec![file(&root.path().join("from"))],
                &file(&root.path().join("to")),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(names(&root.path().join("to/from")), ["a.txt"]);
    }

    fn has(names: &[&str]) -> bool {
        tools::program(names).is_some()
    }

    fn listed(archive: &Path, extra: &[&str]) -> String {
        let output = if has(tools::BSDTAR) && extra.is_empty() {
            std::process::Command::new(tools::program(tools::BSDTAR).unwrap())
                .args(["-t", "-f"])
                .arg(archive)
                .output()
                .unwrap()
        } else {
            std::process::Command::new(tools::program(tools::SEVEN_ZIP).unwrap())
                .arg("l")
                .args(extra)
                .arg("--")
                .arg(archive)
                .output()
                .unwrap()
        };
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    fn compressing_makes_an_archive_next_to_the_files() {
        if !has(tools::BSDTAR) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("-dash.txt"), "a");
        write(&root.path().join("dir/in side.txt"), "b");
        let folder = file(root.path());
        for format in [Archive::Zip, Archive::TarZst, Archive::TarGz] {
            let mut script = Script::new(&[]);
            let report = go(
                Request::compress(
                    vec![
                        file(&root.path().join("-dash.txt")),
                        file(&root.path().join("dir")),
                    ],
                    &folder,
                    format,
                    "Archive",
                    None,
                ),
                &mut script,
            );
            assert!(
                report.failures.is_empty(),
                "{format:?}: {:?}",
                report.failures
            );
            let made = root.path().join(format!("Archive{}", format.extension()));
            assert_eq!(paths(&report.created), std::slice::from_ref(&made));
            let inside = listed(&made, &[]);
            assert!(
                inside.contains("-dash.txt") && inside.contains("dir/in side.txt"),
                "{inside}"
            );
        }
        let mut script = Script::new(&[]);
        let again = go(
            Request::compress(
                vec![file(&root.path().join("dir"))],
                &folder,
                Archive::Zip,
                "Archive",
                None,
            ),
            &mut script,
        );
        assert_eq!(paths(&again.created), [root.path().join("Archive (1).zip")]);
        assert!(!names(root.path()).iter().any(|name| plan::is_partial(name)));
    }

    #[test]
    fn password_archives_open_only_with_the_password() {
        if !has(tools::SEVEN_ZIP) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("secret.txt"), "s");
        let mut script = Script::new(&[]);
        let report = go(
            Request::compress(
                vec![file(&root.path().join("secret.txt"))],
                &file(root.path()),
                Archive::SevenZip,
                "secret",
                Some(Secret("pa ss".to_string())),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        let made = root.path().join("secret.7z");
        assert!(listed(&made, &["-ppa ss"]).contains("secret.txt"));
        assert!(!listed(&made, &["-pwrong"]).contains("secret.txt"));
    }

    // A plain ustar archive, written by hand so a test can hold entries no
    // archive program would make: ("name", type, contents or link target).
    fn tar_of(entries: &[(&str, u8, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (name, kind, body) in entries {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[100..108].copy_from_slice(b"0000644\0");
            header[108..116].copy_from_slice(b"0000000\0");
            header[116..124].copy_from_slice(b"0000000\0");
            let size = if *kind == b'0' { body.len() } else { 0 };
            header[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
            header[136..148].copy_from_slice(b"00000000000\0");
            header[148..156].copy_from_slice(b"        ");
            header[156] = *kind;
            if *kind == b'2' {
                header[157..157 + body.len()].copy_from_slice(body.as_bytes());
            }
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
            header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            bytes.extend_from_slice(&header);
            if size > 0 {
                bytes.extend_from_slice(body.as_bytes());
                bytes.resize(bytes.len().next_multiple_of(512), 0);
            }
        }
        bytes.resize(bytes.len() + 1024, 0);
        bytes
    }

    fn can_untar() -> bool {
        has(tools::BSDTAR) || has(tools::TAR)
    }

    fn extract_into(archives: &[&Path], folder: &Path, password: Option<&str>) -> Report {
        let mut script = Script::new(&[]);
        go(
            Request::extract(
                archives.iter().map(|path| file(path)).collect(),
                &file(folder),
                password.map(|text| Secret(text.to_string())),
            ),
            &mut script,
        )
    }

    #[test]
    fn one_top_level_item_lands_directly_and_clashes_get_a_free_name() {
        if !has(tools::BSDTAR) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("photos/a.jpg"), "a");
        write(&root.path().join("photos/deep/b.jpg"), "b");
        let mut script = Script::new(&[]);
        let made = go(
            Request::compress(
                vec![file(&root.path().join("photos"))],
                &file(root.path()),
                Archive::TarGz,
                "photos",
                None,
            ),
            &mut script,
        );
        assert!(made.failures.is_empty(), "{:?}", made.failures);
        let archive = root.path().join("photos.tar.gz");
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        let report = extract_into(&[&archive], &out, None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(paths(&report.created), [out.join("photos")]);
        assert_eq!(
            fs::read_to_string(out.join("photos/deep/b.jpg")).unwrap(),
            "b"
        );
        let again = extract_into(&[&archive], &out, None);
        assert!(again.failures.is_empty(), "{:?}", again.failures);
        assert_eq!(paths(&again.created), [out.join("photos (1)")]);
        assert_eq!(names(&out), ["photos", "photos (1)"]);
    }

    #[test]
    fn many_top_level_items_go_inside_a_folder_named_after_the_archive() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("notes.tar");
        fs::write(
            &archive,
            tar_of(&[("a.txt", b'0', "a"), ("b.txt", b'0', "bb")]),
        )
        .unwrap();
        write(&root.path().join("notes/kept.txt"), "mine");
        let report = extract_into(&[&archive, &archive], root.path(), None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(
            paths(&report.created),
            [root.path().join("notes (1)"), root.path().join("notes (2)")]
        );
        assert_eq!(names(&root.path().join("notes (1)")), ["a.txt", "b.txt"]);
        assert_eq!(names(&root.path().join("notes")), ["kept.txt"]);
        assert!(!names(root.path()).iter().any(|name| plan::is_partial(name)));
    }

    #[test]
    fn a_lone_hidden_item_goes_into_a_folder() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("dotfiles.tar");
        fs::write(&archive, tar_of(&[(".bashrc", b'0', "evil")])).unwrap();
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        let report = extract_into(&[&archive], &out, None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(paths(&report.created), [out.join("dotfiles")]);
        assert_eq!(names(&out), ["dotfiles"]);
        assert_eq!(names(&out.join("dotfiles")), [".bashrc"]);
    }

    #[test]
    fn same_named_archives_extracted_at_once_keep_apart() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        let mut archives = Vec::new();
        for side in ["one", "two"] {
            let archive = root.path().join(side).join("a.tar");
            fs::create_dir(archive.parent().unwrap()).unwrap();
            let first = format!("{side}-x.txt");
            let second = format!("{side}-y.txt");
            fs::write(
                &archive,
                tar_of(&[(&first, b'0', side), (&second, b'0', side)]),
            )
            .unwrap();
            archives.push(archive);
        }
        let rounds = 4;
        let workers: Vec<_> = archives
            .into_iter()
            .map(|archive| {
                let out = out.clone();
                std::thread::spawn(move || {
                    (0..rounds)
                        .map(|_| extract_into(&[&archive], &out, None))
                        .map(|report| (report.failures, paths(&report.created)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut placed = Vec::new();
        for worker in workers {
            for (failures, created) in worker.join().unwrap() {
                assert!(failures.is_empty(), "{failures:?}");
                placed.extend(created);
            }
        }
        assert_eq!(placed.len(), 2 * rounds);
        for folder in &placed {
            let inside = names(folder);
            assert!(
                inside == ["one-x.txt", "one-y.txt"] || inside == ["two-x.txt", "two-y.txt"],
                "{folder:?}: {inside:?}"
            );
        }
        assert!(!names(&out).iter().any(|name| plan::is_partial(name)));
    }

    #[test]
    fn a_folder_raf_is_still_filling_is_no_destination() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("x.tar");
        fs::write(&archive, tar_of(&[("a.txt", b'0', "a")])).unwrap();
        let filling = root.path().join(".y.tar.7-1.raf-partial");
        fs::create_dir_all(filling.join("inner")).unwrap();
        for into in [filling.clone(), filling.join("inner"), filling.join("gone")] {
            let report = extract_into(&[&archive], &into, None);
            assert_eq!(
                report.failures,
                ["x.tar: cannot extract into a folder Raf is still filling"]
            );
            assert!(report.created.is_empty());
        }
        assert_eq!(names(&filling), ["inner"]);
        assert!(names(&filling.join("inner")).is_empty());
    }

    #[test]
    fn a_single_compressed_file_loses_its_suffix() {
        if !has(&["gzip"]) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("notes.txt"), "plain words");
        let zipped = std::process::Command::new(tools::program(&["gzip"]).unwrap())
            .arg(root.path().join("notes.txt"))
            .status()
            .unwrap();
        assert!(zipped.success());
        let report = extract_into(&[&root.path().join("notes.txt.gz")], root.path(), None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(paths(&report.created), [root.path().join("notes.txt")]);
        assert_eq!(
            fs::read_to_string(root.path().join("notes.txt")).unwrap(),
            "plain words"
        );
    }

    #[test]
    fn entries_that_climb_out_are_refused() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("a/out");
        fs::create_dir_all(&out).unwrap();
        let archive = root.path().join("evil.tar");
        fs::write(
            &archive,
            tar_of(&[("top/ok.txt", b'0', "ok"), ("../evil", b'0', "bad")]),
        )
        .unwrap();
        let report = extract_into(&[&archive], &out, None);
        assert_eq!(
            report.failures,
            ["evil.tar: refused, because ../evil would land outside the folder"]
        );
        assert!(report.created.is_empty());
        assert!(!root.path().join("a/evil").exists());
        assert!(names(&out).is_empty(), "{:?}", names(&out));
    }

    #[test]
    fn links_that_point_outside_are_refused() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        for target in ["../../secret", "/etc/passwd"] {
            let archive = root.path().join("links.tar");
            fs::write(
                &archive,
                tar_of(&[("top/a.txt", b'0', "a"), ("top/link", b'2', target)]),
            )
            .unwrap();
            let report = extract_into(&[&archive], &out, None);
            assert!(
                report
                    .failures
                    .iter()
                    .any(|failure| failure.contains("points outside")),
                "{target}: {:?}",
                report.failures
            );
            assert!(report.created.is_empty());
            assert!(names(&out).is_empty(), "{:?}", names(&out));
        }
        let inside = root.path().join("inside.tar");
        fs::write(
            &inside,
            tar_of(&[("top/a.txt", b'0', "a"), ("top/link", b'2', "a.txt")]),
        )
        .unwrap();
        let report = extract_into(&[&inside], &out, None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(fs::read_to_string(out.join("top/link")).unwrap(), "a");
    }

    struct Stopper(gio::Cancellable);

    impl Host for Stopper {
        fn progress(&mut self, progress: &Progress) {
            if !progress.current.is_empty() {
                self.0.cancel();
            }
        }

        fn ask(&mut self, _: Conflict) -> Answer {
            Answer {
                choice: Choice::Cancel,
                for_all: true,
            }
        }
    }

    #[test]
    fn only_the_end_of_a_long_complaint_is_kept() {
        let mut said = vec![b'x'; 200 * 1024];
        said.extend_from_slice(b"\n\xffname: Wrong password\n");
        let kept = last_words(&said[..]);
        assert!(kept.len() <= ERRORS_KEPT + 8);
        assert!(tools::asks_password(&kept));
    }

    #[test]
    fn stopping_removes_the_partial_folder() {
        if !can_untar() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("big.tar");
        fs::write(
            &archive,
            tar_of(&[("a.txt", b'0', "a"), ("b.txt", b'0', "b")]),
        )
        .unwrap();
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        let cancellable = gio::Cancellable::new();
        let mut stopper = Stopper(cancellable.clone());
        let report = run(
            &Request::extract(vec![file(&archive)], &file(&out), None),
            &mut stopper,
            &cancellable,
        );
        assert!(report.cancelled);
        assert!(report.created.is_empty());
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert!(names(&out).is_empty(), "{:?}", names(&out));
    }

    // ZipCrypto checks the password against one byte, so bsdtar's stand-in
    // password gets through once in 256 archives and the failure reads "bad
    // CRC". Make archives until one does that, then check it still asks.
    #[test]
    fn a_zip_that_takes_the_stand_in_password_still_asks_for_one() {
        let (Some(seven), Some(bsdtar)) = (
            tools::program(tools::SEVEN_ZIP),
            tools::program(tools::BSDTAR),
        ) else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("hidden.txt"), "h");
        let archive = root.path().join("lucky.zip");
        let scratch = root.path().join("scratch");
        let lucky = (0..5000).any(|_| {
            let _ = fs::remove_file(&archive);
            let made = std::process::Command::new(&seven)
                .current_dir(root.path())
                .args(["a", "-tzip", "-pw", "-y", "-bd", "-bso0", "-bsp0", "--"])
                .args([&archive, &root.path().join("hidden.txt")])
                .status()
                .unwrap();
            assert!(made.success());
            let _ = fs::remove_dir_all(&scratch);
            fs::create_dir(&scratch).unwrap();
            let said = std::process::Command::new(&bsdtar)
                .args(["-x", "-f"])
                .arg(&archive)
                .arg("-C")
                .arg(&scratch)
                .args(["--passphrase", tools::NO_PASSWORD])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&said.stderr).to_string();
            !tools::asks_password(&said) && said.contains("CRC")
        });
        assert!(lucky, "no archive took the stand-in password in 5000 tries");
        let out = root.path().join("out");
        fs::create_dir(&out).unwrap();
        let report = extract_into(&[&archive], &out, None);
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(paths(&report.locked), std::slice::from_ref(&archive));
        let report = extract_into(&[&archive], &out, Some("w"));
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(names(&out), ["hidden.txt"]);
    }

    #[test]
    fn every_kind_of_locked_archive_asks_and_opens_with_the_password() {
        let Some(seven) = tools::program(tools::SEVEN_ZIP) else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("hidden.txt"), "h");
        let kinds: [(&str, &[&str]); 4] = [
            ("list.7z", &["-t7z"]),
            ("names.7z", &["-t7z", "-mhe=on"]),
            ("crypto.zip", &["-tzip"]),
            ("aes.zip", &["-tzip", "-mem=AES256"]),
        ];
        for (archive, switches) in kinds {
            let made = std::process::Command::new(&seven)
                .current_dir(root.path())
                .arg("a")
                .args(switches)
                .args([
                    "-ppa ss",
                    "-y",
                    "-bd",
                    "-bso0",
                    "-bsp0",
                    "--",
                    archive,
                    "hidden.txt",
                ])
                .status()
                .unwrap();
            assert!(made.success(), "{archive}");
            let out = root.path().join(format!("out-{archive}"));
            let archive = root.path().join(archive);
            fs::create_dir(&out).unwrap();
            let report = extract_into(&[&archive], &out, None);
            assert!(
                report.failures.is_empty(),
                "{archive:?}: {:?}",
                report.failures
            );
            assert_eq!(paths(&report.locked), std::slice::from_ref(&archive));
            assert!(names(&out).is_empty(), "{:?}", names(&out));
            let report = extract_into(&[&archive], &out, Some("pa ss"));
            assert!(
                report.failures.is_empty(),
                "{archive:?}: {:?}",
                report.failures
            );
            assert_eq!(fs::read_to_string(out.join("hidden.txt")).unwrap(), "h");
        }
    }

    #[test]
    fn locked_archives_ask_for_the_password() {
        if !has(tools::SEVEN_ZIP) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("secret.txt"), "s");
        for format in [Archive::SevenZip, Archive::Zip] {
            let mut script = Script::new(&[]);
            let made = go(
                Request::compress(
                    vec![file(&root.path().join("secret.txt"))],
                    &file(root.path()),
                    format,
                    "locked",
                    Some(Secret("pa ss".to_string())),
                ),
                &mut script,
            );
            assert!(made.failures.is_empty(), "{:?}", made.failures);
            let archive = root.path().join(format!("locked{}", format.extension()));
            let out = root.path().join(format!("out{}", format.extension()));
            fs::create_dir(&out).unwrap();
            for password in [None, Some("wrong")] {
                let report = extract_into(&[&archive], &out, password);
                assert!(
                    report.failures.is_empty(),
                    "{format:?}: {:?}",
                    report.failures
                );
                assert_eq!(paths(&report.locked), std::slice::from_ref(&archive));
                assert!(report.created.is_empty());
                assert!(names(&out).is_empty(), "{:?}", names(&out));
            }
            let report = extract_into(&[&archive], &out, Some("pa ss"));
            assert!(report.failures.is_empty(), "{:?}", report.failures);
            assert!(report.locked.is_empty());
            assert_eq!(paths(&report.created), [out.join("secret.txt")]);
            assert_eq!(fs::read_to_string(out.join("secret.txt")).unwrap(), "s");
        }
    }

    #[test]
    fn converting_an_image_can_drop_its_metadata() {
        if !has(tools::MAGICK) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let magick = tools::program(tools::MAGICK).unwrap();
        let source = root.path().join("photo[1].png");
        let made = std::process::Command::new(&magick)
            .args(["-size", "8x8", "xc:red", "-set", "comment", "hidden words"])
            .arg(&source)
            .status()
            .unwrap();
        assert!(made.success());
        let mut script = Script::new(&[]);
        let report = go(
            Request::convert(
                vec![file(&source)],
                &file(root.path()),
                Source::Image,
                "jpg",
                true,
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        let out = root.path().join("photo[1] (converted).jpg");
        assert_eq!(paths(&report.created), std::slice::from_ref(&out));
        let described = std::process::Command::new(&magick)
            .args(["identify", "-verbose"])
            .arg(&out)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&described.stdout);
        assert!(text.contains("JPEG"));
        assert!(!text.contains("hidden words"));
    }

    #[test]
    fn a_pdf_becomes_one_image_per_page() {
        if !has(tools::MAGICK) || !has(tools::PDFTOPPM) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let pdf = root.path().join("doc.pdf");
        let made = std::process::Command::new(tools::program(tools::MAGICK).unwrap())
            .args(["-size", "20x20", "xc:red", "xc:blue"])
            .arg(format!("PDF:{}", pdf.display()))
            .status()
            .unwrap();
        assert!(made.success());
        let mut script = Script::new(&[]);
        let report = go(
            Request::convert(
                vec![file(&pdf)],
                &file(root.path()),
                Source::Pdf,
                "png",
                false,
            ),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(
            names(root.path()),
            ["doc (page 1).png", "doc (page 2).png", "doc.pdf"]
        );
    }

    #[test]
    fn a_failing_program_reports_and_leaves_nothing() {
        if !has(tools::MAGICK) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("fake.png"), "not an image");
        let mut script = Script::new(&[]);
        let report = go(
            Request::convert(
                vec![file(&root.path().join("fake.png"))],
                &file(root.path()),
                Source::Image,
                "jpg",
                false,
            ),
            &mut script,
        );
        assert_eq!(report.failures.len(), 1);
        assert!(report.created.is_empty());
        assert_eq!(names(root.path()), ["fake.png"]);
    }

    #[test]
    fn moving_within_the_same_folder_does_nothing() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("a.txt"), "a");
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Move,
                vec![file(&root.path().join("a.txt"))],
                &file(root.path()),
            ),
            &mut script,
        );
        assert!(report.moved.is_empty() && report.failures.is_empty());
        assert_eq!(names(root.path()), ["a.txt"]);
    }

    #[test]
    fn links_point_at_the_source() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("data/file.txt"), "x");
        fs::create_dir_all(root.path().join("links")).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(
                Kind::Link,
                vec![file(&root.path().join("data/file.txt"))],
                &file(&root.path().join("links")),
            ),
            &mut script,
        );
        assert!(report.failures.is_empty());
        let link = root.path().join("links/file.txt");
        assert_eq!(
            fs::read_link(&link).unwrap(),
            root.path().join("data/file.txt")
        );
    }

    #[test]
    fn an_unreadable_file_fails_alone_and_cancel_leaves_nothing() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("from");
        write(&from.join("ok.txt"), "ok");
        write(&from.join("locked.txt"), "no");
        fs::set_permissions(from.join("locked.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        let readable = fs::read(from.join("locked.txt")).is_ok();
        let to = root.path().join("to");
        fs::create_dir_all(&to).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::new(Kind::Copy, vec![file(&from)], &file(&to)),
            &mut script,
        );
        fs::set_permissions(from.join("locked.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        if !readable {
            assert_eq!(report.failures.len(), 1, "{:?}", report.failures);
            assert!(report.failures[0].starts_with("locked.txt"));
        }
        assert!(to.join("from/ok.txt").exists());
        assert!(
            names(&to.join("from"))
                .iter()
                .all(|name| !name.ends_with(".raf-partial"))
        );

        let elsewhere = root.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let cancellable = gio::Cancellable::new();
        cancellable.cancel();
        let report = run(
            &Request::new(Kind::Copy, vec![file(&from)], &file(&elsewhere)),
            &mut script,
            &cancellable,
        );
        assert!(report.cancelled);
        assert!(names(&elsewhere).is_empty());
    }

    #[test]
    fn created_text_gets_a_free_name() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("Dropped text.txt"), "old");
        let mut script = Script::new(&[]);
        let report = go(
            Request::create(&file(root.path()), "Dropped text.txt", b"hello".to_vec()),
            &mut script,
        );
        assert_eq!(
            paths(&report.created),
            [root.path().join("Dropped text (1).txt")]
        );
        assert_eq!(
            fs::read_to_string(root.path().join("Dropped text (1).txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            names(root.path()),
            ["Dropped text (1).txt", "Dropped text.txt"]
        );
    }

    #[test]
    fn a_new_folder_gets_a_free_name() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("New folder")).unwrap();
        write(&root.path().join("New folder (1)"), "a file");
        std::os::unix::fs::symlink(root.path().join("gone"), root.path().join("New folder (2)"))
            .unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::create_folder(&file(root.path()), "New folder"),
            &mut script,
        );
        assert!(report.failures.is_empty());
        assert_eq!(paths(&report.created), [root.path().join("New folder (3)")]);
        assert!(root.path().join("New folder (3)").is_dir());
        let report = go(
            Request::create_folder(&file(&root.path().join("none")), "New folder"),
            &mut script,
        );
        assert!(report.created.is_empty());
        assert_eq!(report.failures.len(), 1);
    }

    #[test]
    fn an_empty_new_file_gets_a_free_name() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("New file"), "taken");
        let mut script = Script::new(&[]);
        let report = go(
            Request::create(&file(root.path()), "New file", Vec::new()),
            &mut script,
        );
        assert_eq!(paths(&report.created), [root.path().join("New file (1)")]);
        assert_eq!(
            fs::read(root.path().join("New file (1)")).unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn renaming_changes_the_name_and_refuses_a_taken_one() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("draft.txt"), "a");
        write(&root.path().join("taken.txt"), "b");
        let mut script = Script::new(&[]);
        let report = go(
            Request::rename(&file(&root.path().join("draft.txt")), "final.txt"),
            &mut script,
        );
        assert!(report.failures.is_empty());
        assert_eq!(report.moved.len(), 1);
        assert_eq!(names(root.path()), ["final.txt", "taken.txt"]);

        let refused = go(
            Request::rename(&file(&root.path().join("final.txt")), "taken.txt"),
            &mut script,
        );
        assert_eq!(refused.failures.len(), 1);
        assert!(refused.moved.is_empty());
        assert_eq!(
            fs::read_to_string(root.path().join("taken.txt")).unwrap(),
            "b"
        );

        for bad in ["", "a/b", "..", "  "] {
            let report = go(
                Request::rename(&file(&root.path().join("final.txt")), bad),
                &mut script,
            );
            assert_eq!(report.failures.len(), 1, "{bad:?}");
        }
        assert_eq!(names(root.path()), ["final.txt", "taken.txt"]);
    }

    #[test]
    fn renaming_many_swaps_names_and_undoes_in_one_step() {
        let root = tempfile::tempdir().unwrap();
        for (name, text) in [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4"), ("e", "5")] {
            write(&root.path().join(name), text);
        }
        let at = |name: &str| file(&root.path().join(name));
        let mut script = Script::new(&[]);
        let report = go(
            Request::rename_all(vec![
                (at("a"), "b".to_string()),
                (at("b"), "a".to_string()),
                (at("c"), "d".to_string()),
                (at("d"), "f".to_string()),
                (at("e"), "e".to_string()),
            ]),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(names(root.path()), ["a", "b", "d", "e", "f"]);
        for (name, text) in [("a", "2"), ("b", "1"), ("d", "3"), ("e", "5"), ("f", "4")] {
            assert_eq!(fs::read_to_string(root.path().join(name)).unwrap(), text);
        }

        let mut back = report.moved.clone();
        back.reverse();
        let undone = go(Request::put_back(back), &mut script);
        assert!(undone.failures.is_empty(), "{:?}", undone.failures);
        assert_eq!(names(root.path()), ["a", "b", "c", "d", "e"]);
        for (name, text) in [("a", "1"), ("b", "2"), ("c", "3"), ("d", "4"), ("e", "5")] {
            assert_eq!(fs::read_to_string(root.path().join(name)).unwrap(), text);
        }
    }

    #[test]
    fn renaming_many_changes_nothing_when_a_name_is_taken() {
        let root = tempfile::tempdir().unwrap();
        for name in ["a", "b", "other"] {
            write(&root.path().join(name), name);
        }
        let at = |name: &str| file(&root.path().join(name));
        let mut script = Script::new(&[]);
        let report = go(
            Request::rename_all(vec![
                (at("a"), "b".to_string()),
                (at("b"), "other".to_string()),
            ]),
            &mut script,
        );
        assert_eq!(report.failures.len(), 1);
        assert!(report.moved.is_empty());
        assert_eq!(names(root.path()), ["a", "b", "other"]);

        let twice = go(
            Request::rename_all(vec![(at("a"), "x".to_string()), (at("b"), "x".to_string())]),
            &mut script,
        );
        assert_eq!(twice.failures.len(), 1);
        assert_eq!(names(root.path()), ["a", "b", "other"]);
    }

    #[test]
    fn renaming_many_rolls_back_when_a_step_fails() {
        let root = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            write(&root.path().join(name), name);
        }
        let at = |name: &str| file(&root.path().join(name));
        let mut work = Run {
            reporter: Reporter {
                host: &mut Script::new(&[]),
                progress: Progress::default(),
                file_base: 0,
                last: None,
            },
            cancellable: gio::Cancellable::new(),
            file_rule: None,
            folder_rule: None,
            can_merge: true,
            report: Report::default(),
        };
        fs::rename(root.path().join("a"), root.path().join("x")).unwrap();
        fs::rename(root.path().join("x"), root.path().join("y")).unwrap();
        work.roll_back(vec![(at("a"), at("x")), (at("x"), at("y"))]);
        assert!(work.report.failures.is_empty());
        assert!(work.report.moved.is_empty());
        assert_eq!(names(root.path()), ["a", "b"]);
    }

    #[test]
    fn deleting_removes_folders_with_everything_inside() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("tree/deep/b.txt"), "b");
        write(&root.path().join("tree/.hidden"), "h");
        write(&root.path().join("lone.txt"), "l");
        write(&root.path().join("kept.txt"), "k");
        let outside = tempfile::tempdir().unwrap();
        write(&outside.path().join("target.txt"), "t");
        std::os::unix::fs::symlink(outside.path(), root.path().join("tree/link")).unwrap();
        let mut script = Script::new(&[]);
        let report = go(
            Request::delete(vec![
                file(&root.path().join("tree")),
                file(&root.path().join("lone.txt")),
            ]),
            &mut script,
        );
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        assert_eq!(names(root.path()), ["kept.txt"]);
        assert!(outside.path().join("target.txt").exists());
    }
}
