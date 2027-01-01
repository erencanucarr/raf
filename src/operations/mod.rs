mod extract;
pub mod history;
mod plan;
pub mod rename;
pub mod tools;
mod worker;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Instant;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

pub use history::{Entry, Problem, Stamp, Step};
pub use plan::{Kind, can_drop_into, chosen_kind, drag_action, kind_of_action, only_in};
pub use worker::{Answer, Choice, Conflict, Progress, Report, Request, Secret, valid_name};

use crate::diagnostics::log;
use crate::locale::{fill, tr};

const UNDO_DEPTH: usize = 20;

type Stamps = Vec<Option<Stamp>>;

enum Message {
    Progress(Progress),
    Ask(Conflict, async_channel::Sender<Answer>),
    Done(Report, Stamps),
}

struct ChannelHost {
    sender: async_channel::Sender<Message>,
}

impl worker::Host for ChannelHost {
    fn progress(&mut self, progress: &Progress) {
        let _ = self
            .sender
            .send_blocking(Message::Progress(progress.clone()));
    }

    fn ask(&mut self, conflict: Conflict) -> Answer {
        let (reply, answer) = async_channel::bounded(1);
        if self
            .sender
            .send_blocking(Message::Ask(conflict, reply))
            .is_err()
        {
            return Answer {
                choice: Choice::Cancel,
                for_all: true,
            };
        }
        answer.recv_blocking().unwrap_or(Answer {
            choice: Choice::Cancel,
            for_all: true,
        })
    }
}

pub struct Job {
    kind: Kind,
    cancellable: gio::Cancellable,
    progress: RefCell<Progress>,
    started: Instant,
}

impl Job {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn cancel(&self) {
        self.cancellable.cancel();
    }

    pub fn progress(&self) -> Progress {
        self.progress.borrow().clone()
    }

    pub fn bytes_per_second(&self) -> u64 {
        let seconds = self.started.elapsed().as_secs_f64();
        if seconds < 0.5 {
            return 0;
        }
        (self.progress.borrow().bytes_done as f64 / seconds) as u64
    }
}

pub type Asker = Rc<dyn Fn(Conflict, gio::Cancellable, Box<dyn FnOnce(Answer)>)>;

struct Keeping {
    path: PathBuf,
    days: i64,
}

#[derive(Default)]
pub struct Operations {
    jobs: RefCell<Vec<Rc<Job>>>,
    entries: RefCell<Vec<Entry>>,
    undoing: RefCell<HashSet<u64>>,
    keeping: RefCell<Option<Keeping>>,
    loaded: Cell<bool>,
    next_entry: Cell<u64>,
    watchers: RefCell<Vec<Weak<dyn Fn()>>>,
    next: Cell<u64>,
}

fn made_by(kind: Kind, report: &Report) -> &[gio::File] {
    match kind {
        Kind::Copy | Kind::Link | Kind::Create | Kind::Compress | Kind::Convert | Kind::Extract => {
            &report.created
        }
        Kind::Move if report.moved.is_empty() => &report.created,
        Kind::Restore => &report.restored,
        _ => &[],
    }
}

fn stamps_of(kind: Kind, report: &Report) -> Stamps {
    made_by(kind, report).iter().map(history::stamp).collect()
}

fn undo_step(kind: Kind, report: &Report, stamps: &[Option<Stamp>]) -> Option<Step> {
    match kind {
        Kind::Move | Kind::Rename if !report.moved.is_empty() => {
            let mut back: Vec<(gio::File, gio::File)> = report.moved.clone();
            back.reverse();
            Some(Step::PutBack(back))
        }
        Kind::Trash if !report.trashed.is_empty() => Some(Step::Restore(report.trashed.clone())),
        Kind::Copy
        | Kind::Link
        | Kind::Create
        | Kind::Compress
        | Kind::Convert
        | Kind::Extract
        | Kind::Move
        | Kind::Restore => {
            let made = made_by(kind, report);
            if made.is_empty() || made.len() != stamps.len() {
                return None;
            }
            made.iter()
                .zip(stamps)
                .map(|(file, stamp)| stamp.map(|stamp| (file.clone(), stamp)))
                .collect::<Option<Vec<_>>>()
                .map(Step::Trash)
        }
        _ => None,
    }
}

struct Record {
    items: Vec<gio::File>,
    results: Vec<gio::File>,
    count: usize,
    step: Option<Step>,
}

fn record(
    kind: Kind,
    sources: &[gio::File],
    report: &Report,
    stamps: &[Option<Stamp>],
) -> Option<Record> {
    let step = undo_step(kind, report, stamps);
    let (items, results, count) = match kind {
        Kind::Return => return None,
        Kind::Move | Kind::Rename if !report.moved.is_empty() => {
            let moves = history::net(&report.moved);
            let items: Vec<gio::File> = moves.iter().map(|(from, _)| from.clone()).collect();
            let results: Vec<gio::File> = moves.iter().map(|(_, to)| to.clone()).collect();
            let count = items.len();
            (items, results, count)
        }
        Kind::Trash => (report.trashed.clone(), Vec::new(), report.trashed.len()),
        Kind::Delete => {
            let count = sources.len().saturating_sub(report.failures.len());
            (sources.to_vec(), Vec::new(), count)
        }
        Kind::Compress | Kind::Convert | Kind::Extract => {
            let count = if report.created.is_empty() {
                0
            } else {
                sources.len()
            };
            (sources.to_vec(), report.created.clone(), count)
        }
        _ => {
            let made = made_by(kind, report);
            (sources.to_vec(), made.to_vec(), made.len())
        }
    };
    if count == 0 {
        return None;
    }
    Some(Record {
        items,
        results,
        count,
        step,
    })
}

pub fn problem_text(problem: &Problem) -> String {
    match problem {
        Problem::Missing(name) => fill(
            tr("{name} is no longer where it was, so this cannot be undone"),
            &[("name", name)],
        ),
        Problem::Occupied(name) => fill(
            tr("Something named {name} is already in its old place, so this cannot be undone"),
            &[("name", name)],
        ),
        Problem::Changed(name) => fill(
            tr("{name} has changed since, so Raf leaves it alone"),
            &[("name", name)],
        ),
        Problem::NotInTrash(name) => fill(
            tr("{name} is no longer in the trash, so this cannot be undone"),
            &[("name", name)],
        ),
    }
}

fn now() -> i64 {
    glib::DateTime::now_utc().map_or(0, |time| time.to_unix())
}

impl Operations {
    pub fn watch(&self, watcher: &Rc<dyn Fn()>) {
        self.watchers.borrow_mut().push(Rc::downgrade(watcher));
    }

    fn notify(&self) {
        let watchers: Vec<Rc<dyn Fn()>> = {
            let mut list = self.watchers.borrow_mut();
            list.retain(|watcher| watcher.strong_count() > 0);
            list.iter().filter_map(Weak::upgrade).collect()
        };
        for watcher in watchers {
            watcher();
        }
    }

    pub fn jobs(&self) -> Vec<Rc<Job>> {
        self.jobs.borrow().clone()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.borrow().clone()
    }

    pub fn keeps_history(&self) -> bool {
        self.keeping.borrow().is_some()
    }

    pub fn is_undoing(&self, id: u64) -> bool {
        self.undoing.borrow().contains(&id)
    }

    pub fn can_undo(&self) -> bool {
        let undoing = self.undoing.borrow();
        self.entries
            .borrow()
            .iter()
            .any(|entry| entry.can_undo() && !undoing.contains(&entry.id))
    }

    fn take_id(&self) -> u64 {
        let id = self.next_entry.get();
        self.next_entry.set(id + 1);
        id
    }

    pub fn keep_history(&self, enabled: bool, days: i64, path: PathBuf) {
        if !enabled {
            if self.keeping.take().is_some() || !self.loaded.get() {
                history::forget(&path);
            }
            self.loaded.set(true);
            self.trim(UNDO_DEPTH);
            self.notify();
            return;
        }
        if !self.loaded.replace(true) {
            let stored = history::load(&path, self.next_entry.get());
            self.next_entry
                .set(self.next_entry.get() + stored.len() as u64);
            let mut entries = self.entries.borrow_mut();
            let fresh = std::mem::replace(&mut *entries, stored);
            entries.extend(fresh);
        }
        self.keeping.replace(Some(Keeping { path, days }));
        self.trim(history::MAX_ENTRIES);
        self.save();
        self.notify();
    }

    fn trim(&self, cap: usize) {
        let days = self
            .keeping
            .borrow()
            .as_ref()
            .map_or(i64::MAX / 2, |keeping| keeping.days);
        history::prune(&mut self.entries.borrow_mut(), now(), days, cap);
    }

    fn save(&self) {
        let keeping = self.keeping.borrow();
        let Some(keeping) = keeping.as_ref() else {
            return;
        };
        let entries = self.entries.borrow();
        if entries.is_empty() && !keeping.path.exists() {
            return;
        }
        if let Err(error) = history::save(&keeping.path, &entries) {
            log::warn(
                "operations",
                "cannot save the operation history",
                &[("reason", &error)],
            );
        }
    }

    fn remember(
        &self,
        kind: Kind,
        sources: &[gio::File],
        destination: Option<gio::File>,
        report: &Report,
        stamps: &[Option<Stamp>],
    ) {
        let Some(Record {
            items,
            results,
            count,
            step,
        }) = record(kind, sources, report, stamps)
        else {
            return;
        };
        let entry = Entry {
            id: self.take_id(),
            time: now(),
            kind,
            items,
            results,
            destination,
            count,
            step,
            undone: false,
        };
        self.entries.borrow_mut().push(entry);
        let cap = if self.keeps_history() {
            history::MAX_ENTRIES
        } else {
            UNDO_DEPTH
        };
        self.trim(cap);
        self.save();
    }

    pub fn start(
        self: &Rc<Self>,
        request: Request,
        asker: Asker,
        done: impl FnOnce(&Report) + 'static,
    ) {
        self.run(request, asker, true, done);
    }

    fn run(
        self: &Rc<Self>,
        request: Request,
        asker: Asker,
        undoable: bool,
        done: impl FnOnce(&Report) + 'static,
    ) {
        let kind = request.kind;
        let sources = request.sources.clone();
        let destination = request.destination.clone();
        let job = Rc::new(Job {
            kind,
            cancellable: gio::Cancellable::new(),
            progress: RefCell::default(),
            started: Instant::now(),
        });
        let id = self.next.get();
        self.next.set(id + 1);
        if kind == Kind::Extract {
            let into = destination
                .as_ref()
                .map(|folder| folder.parse_name().to_string())
                .unwrap_or_default();
            log::info(
                "operations",
                "extracting archives",
                &[
                    ("operation", &id),
                    ("archives", &sources.len()),
                    ("into", &into),
                ],
            );
        }
        self.jobs.borrow_mut().push(Rc::clone(&job));
        self.notify();

        let (sender, receiver) = async_channel::unbounded();
        let cancellable = job.cancellable.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("raf-operation-{id}"))
            .spawn(move || {
                let mut host = ChannelHost { sender };
                let report = worker::run(&request, &mut host, &cancellable);
                let stamps = if undoable {
                    stamps_of(kind, &report)
                } else {
                    Vec::new()
                };
                let _ = host.sender.send_blocking(Message::Done(report, stamps));
            });
        if let Err(error) = spawned {
            log::error(
                "operations",
                "cannot start a file operation",
                &[("reason", &error)],
            );
            self.jobs
                .borrow_mut()
                .retain(|running| !Rc::ptr_eq(running, &job));
            self.notify();
            return;
        }

        let operations = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut done = Some(done);
            let mut finished = None;
            while let Ok(message) = receiver.recv().await {
                match message {
                    Message::Progress(progress) => {
                        job.progress.replace(progress);
                        if let Some(operations) = operations.upgrade() {
                            operations.notify();
                        }
                    }
                    Message::Ask(conflict, reply) => {
                        asker(
                            conflict,
                            job.cancellable.clone(),
                            Box::new(move |answer| {
                                let _ = reply.send_blocking(answer);
                            }),
                        );
                    }
                    Message::Done(report, stamps) => {
                        finished = Some((report, stamps));
                        break;
                    }
                }
            }
            let (report, stamps) = finished.unwrap_or_else(|| {
                (
                    Report {
                        failures: vec!["the file operation stopped unexpectedly".to_string()],
                        ..Report::default()
                    },
                    Vec::new(),
                )
            });
            for failure in &report.failures {
                log::warn(
                    "operations",
                    "a file operation failed",
                    &[
                        ("operation", &id),
                        ("kind", &format!("{kind:?}")),
                        ("reason", failure),
                    ],
                );
            }
            if kind == Kind::Extract {
                log::info(
                    "operations",
                    "extracting finished",
                    &[
                        ("operation", &id),
                        ("placed", &report.created.len()),
                        ("failed", &report.failures.len()),
                        ("need_password", &report.locked.len()),
                        ("stopped", &report.cancelled),
                    ],
                );
            }
            if let Some(operations) = operations.upgrade() {
                operations
                    .jobs
                    .borrow_mut()
                    .retain(|running| !Rc::ptr_eq(running, &job));
                if undoable {
                    operations.remember(kind, &sources, destination, &report, &stamps);
                }
                operations.notify();
            }
            if let Some(done) = done.take() {
                done(&report);
            }
        });
    }

    pub fn undo(self: &Rc<Self>, asker: Asker, done: impl FnOnce(&Report) + 'static) -> bool {
        let latest = {
            let undoing = self.undoing.borrow();
            self.entries
                .borrow()
                .iter()
                .rev()
                .find(|entry| entry.can_undo() && !undoing.contains(&entry.id))
                .map(|entry| entry.id)
        };
        match latest {
            Some(id) => self.undo_entry(id, asker, done),
            None => false,
        }
    }

    pub fn undo_entry(
        self: &Rc<Self>,
        id: u64,
        asker: Asker,
        done: impl FnOnce(&Report) + 'static,
    ) -> bool {
        let step = self
            .entries
            .borrow()
            .iter()
            .find(|entry| entry.id == id && entry.can_undo())
            .and_then(|entry| entry.step.clone());
        let Some(step) = step else {
            return false;
        };
        if !self.undoing.borrow_mut().insert(id) {
            return false;
        }
        self.notify();
        let (sender, receiver) = async_channel::bounded(1);
        let checking = step.clone();
        let spawned = std::thread::Builder::new()
            .name("raf-undo-check".to_string())
            .spawn(move || {
                let _ = sender.send_blocking(history::check(&checking));
            });
        if spawned.is_err() {
            self.undoing.borrow_mut().remove(&id);
            self.notify();
            return false;
        }
        let operations = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let checked = receiver
                .recv()
                .await
                .unwrap_or(Err(Problem::Missing(String::new())));
            let Some(this) = operations.upgrade() else {
                return;
            };
            if let Err(problem) = checked {
                this.undoing.borrow_mut().remove(&id);
                this.notify();
                done(&Report {
                    failures: vec![problem_text(&problem)],
                    ..Report::default()
                });
                return;
            }
            let request = match step {
                Step::Trash(made) => {
                    Request::trash(made.into_iter().map(|(file, _)| file).collect())
                }
                Step::PutBack(pairs) => Request::put_back(pairs),
                Step::Restore(originals) => Request::restore(originals),
            };
            let finishing = Rc::downgrade(&this);
            this.run(request, asker, false, move |report| {
                if let Some(operations) = finishing.upgrade() {
                    operations.finish_undo(id, report);
                }
                done(report);
            });
        });
        true
    }

    fn finish_undo(&self, id: u64, report: &Report) {
        self.undoing.borrow_mut().remove(&id);
        let changed = !report.moved.is_empty()
            || !report.trashed.is_empty()
            || !report.restored.is_empty()
            || !report.created.is_empty();
        if changed {
            if let Some(entry) = self
                .entries
                .borrow_mut()
                .iter_mut()
                .find(|entry| entry.id == id)
            {
                entry.undone = true;
            }
            self.save();
        }
        self.notify();
    }

    pub fn verify(&self, reply: impl FnOnce(Vec<(u64, Result<(), Problem>)>) + 'static) {
        let steps: Vec<(u64, Step)> = self
            .entries
            .borrow()
            .iter()
            .filter(|entry| entry.can_undo())
            .filter_map(|entry| Some((entry.id, entry.step.clone()?)))
            .collect();
        let (sender, receiver) = async_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("raf-history-check".to_string())
            .spawn(move || {
                let mut trashed = None;
                let checked: Vec<(u64, Result<(), Problem>)> = steps
                    .iter()
                    .map(|(id, step)| (*id, history::check_with(step, &mut trashed)))
                    .collect();
                let _ = sender.send_blocking(checked);
            });
        if spawned.is_err() {
            return;
        }
        glib::spawn_future_local(async move {
            if let Ok(checked) = receiver.recv().await {
                reply(checked);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{isolated, wait, with_loop};

    #[test]
    fn each_kind_keeps_what_undoes_it() {
        let a = gio::File::for_path("/tmp/a");
        let b = gio::File::for_path("/tmp/b");
        let stamp = Stamp {
            files: 1,
            bytes: 4,
            modified: 9,
        };
        let copied = Report {
            created: vec![b.clone()],
            ..Report::default()
        };
        assert!(
            matches!(undo_step(Kind::Copy, &copied, &[Some(stamp)]), Some(Step::Trash(made)) if made == [(b.clone(), stamp)])
        );
        assert!(undo_step(Kind::Copy, &copied, &[None]).is_none());
        assert!(undo_step(Kind::Copy, &copied, &[]).is_none());
        let moved = Report {
            moved: vec![(a.clone(), b.clone())],
            ..Report::default()
        };
        assert!(
            matches!(undo_step(Kind::Move, &moved, &[]), Some(Step::PutBack(pairs)) if pairs == [(a.clone(), b.clone())])
        );
        let trashed = Report {
            trashed: vec![a.clone()],
            ..Report::default()
        };
        assert!(matches!(
            undo_step(Kind::Trash, &trashed, &[]),
            Some(Step::Restore(_))
        ));
        let half_moved = Report {
            created: vec![b.clone()],
            ..Report::default()
        };
        assert!(
            matches!(undo_step(Kind::Move, &half_moved, &[Some(stamp)]), Some(Step::Trash(made)) if made == [(b.clone(), stamp)])
        );
        assert!(undo_step(Kind::Copy, &Report::default(), &[]).is_none());
        assert!(undo_step(Kind::Return, &moved, &[]).is_none());
        assert!(undo_step(Kind::Delete, &trashed, &[]).is_none());
    }

    #[test]
    fn a_new_folder_is_undone_only_while_it_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        struct Silent;
        impl worker::Host for Silent {
            fn progress(&mut self, _: &Progress) {}
            fn ask(&mut self, _: Conflict) -> Answer {
                Answer {
                    choice: Choice::Cancel,
                    for_all: true,
                }
            }
        }
        let request = Request::create_folder(&gio::File::for_path(root.path()), "New folder");
        let report = worker::run(&request, &mut Silent, &gio::Cancellable::new());
        let stamps = stamps_of(Kind::Create, &report);
        let Some(Step::Trash(made)) = undo_step(Kind::Create, &report, &stamps) else {
            panic!("a new folder should be undone by moving it to the trash");
        };
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].0.path(), Some(root.path().join("New folder")));
        let step = Step::Trash(made);
        assert!(history::check(&step).is_ok());
        std::fs::write(root.path().join("New folder").join("note"), b"kept").unwrap();
        assert!(matches!(history::check(&step), Err(Problem::Changed(_))));
        let Record { results, count, .. } = record(Kind::Create, &[], &report, &stamps).unwrap();
        assert_eq!((results, count), (report.created.clone(), 1));
    }

    #[test]
    fn an_extracted_archive_is_undone_by_trashing_what_it_made() {
        let Some(bsdtar) = tools::program(tools::BSDTAR) else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/photos")).unwrap();
        std::fs::write(root.path().join("src/photos/a.jpg"), b"a").unwrap();
        let archive = root.path().join("photos.zip");
        let packed = std::process::Command::new(bsdtar)
            .args(["-c", "--format", "zip", "-f"])
            .arg(&archive)
            .arg("-C")
            .arg(root.path().join("src"))
            .arg("photos")
            .status()
            .unwrap();
        assert!(packed.success());
        struct Silent;
        impl worker::Host for Silent {
            fn progress(&mut self, _: &Progress) {}
            fn ask(&mut self, _: Conflict) -> Answer {
                Answer {
                    choice: Choice::Cancel,
                    for_all: true,
                }
            }
        }
        let request = Request::extract(
            vec![gio::File::for_path(&archive)],
            &gio::File::for_path(root.path()),
            None,
        );
        let report = worker::run(&request, &mut Silent, &gio::Cancellable::new());
        assert!(report.failures.is_empty(), "{:?}", report.failures);
        let stamps = stamps_of(Kind::Extract, &report);
        let Some(Step::Trash(made)) = undo_step(Kind::Extract, &report, &stamps) else {
            panic!("an extraction should be undone by moving what it made to the trash");
        };
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].0.path(), Some(root.path().join("photos")));
        assert!(history::check(&Step::Trash(made)).is_ok());
        let Record {
            items,
            results,
            count,
            ..
        } = record(Kind::Extract, &request.sources, &report, &stamps).unwrap();
        assert_eq!(items, request.sources);
        assert_eq!(results, report.created);
        assert_eq!(count, 1);
    }

    #[test]
    fn records_count_what_happened() {
        let a = gio::File::for_path("/tmp/a");
        let b = gio::File::for_path("/tmp/b");
        let renamed = Report {
            moved: vec![(a.clone(), b.clone())],
            ..Report::default()
        };
        let Record {
            items,
            results,
            count,
            step,
        } = record(Kind::Rename, std::slice::from_ref(&a), &renamed, &[]).unwrap();
        assert_eq!(
            (items, results, count),
            (vec![a.clone()], vec![b.clone()], 1)
        );
        assert!(step.is_some());
        let deleted = Report {
            failures: vec!["b: no".to_string()],
            ..Report::default()
        };
        let Record { count, step, .. } =
            record(Kind::Delete, &[a.clone(), b.clone()], &deleted, &[]).unwrap();
        assert_eq!(count, 1);
        assert!(step.is_none());
        assert!(record(Kind::Delete, std::slice::from_ref(&a), &deleted, &[]).is_none());
        assert!(
            record(
                Kind::Copy,
                std::slice::from_ref(&a),
                &Report::default(),
                &[]
            )
            .is_none()
        );
        assert!(record(Kind::Return, std::slice::from_ref(&a), &renamed, &[]).is_none());
    }

    #[test]
    fn a_closed_history_keeps_a_short_memory_and_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("history");
        std::fs::write(&path, "garbage").unwrap();
        let operations = Operations::default();
        operations.keep_history(false, 7, path.clone());
        assert!(!path.exists());
        for _ in 0..30 {
            operations.remember(
                Kind::Trash,
                &[],
                None,
                &Report {
                    trashed: vec![gio::File::for_path("/tmp/a")],
                    ..Report::default()
                },
                &[],
            );
        }
        assert_eq!(operations.entries().len(), UNDO_DEPTH);
        assert!(!path.exists());
        assert!(operations.can_undo());
        operations.keep_history(true, 7, path.clone());
        assert!(path.exists());
        assert_eq!(history::load(&path, 0).len(), UNDO_DEPTH);
        operations.keep_history(false, 7, path.clone());
        assert!(!path.exists());
    }

    fn answering(choice: Choice) -> Asker {
        Rc::new(move |_, _, reply| {
            reply(Answer {
                choice,
                for_all: false,
            })
        })
    }

    struct Outcome {
        failures: Vec<String>,
        cancelled: bool,
    }

    type Finished = Rc<RefCell<Option<Outcome>>>;

    fn keep(finished: &Finished) -> impl FnOnce(&Report) + 'static {
        let finished = Rc::clone(finished);
        move |report| {
            finished.replace(Some(Outcome {
                failures: report.failures.clone(),
                cancelled: report.cancelled,
            }));
        }
    }

    fn finish(context: &glib::MainContext, finished: &Finished) -> Outcome {
        wait(context, || finished.borrow().is_some());
        finished.take().unwrap()
    }

    /// A folder with `a.txt` and an empty folder `into`, and the request that moves one into
    /// the other. Moves are undone by moving back, which never reaches the real trash.
    fn a_move() -> (tempfile::TempDir, Request) {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a.txt"), "a").unwrap();
        std::fs::create_dir(root.path().join("into")).unwrap();
        let request = Request::new(
            Kind::Move,
            vec![gio::File::for_path(root.path().join("a.txt"))],
            &gio::File::for_path(root.path().join("into")),
        );
        (root, request)
    }

    #[test]
    fn a_move_runs_as_a_job_and_is_undone_once() {
        with_loop(|context| {
            let (root, request) = a_move();
            let operations: Rc<Operations> = Rc::default();
            // How many jobs each notice saw. Progress notices come as often as the worker
            // sends them, so repeats are folded: what is exact is one start and one end.
            let seen = Rc::new(RefCell::new(Vec::new()));
            let (seeing, watched) = (Rc::clone(&seen), Rc::downgrade(&operations));
            let watcher: Rc<dyn Fn()> = Rc::new(move || {
                let jobs = watched
                    .upgrade()
                    .map_or(0, |operations| operations.jobs.borrow().len());
                seeing.borrow_mut().push(jobs);
            });
            operations.watch(&watcher);
            let finished = Finished::default();
            operations.start(request, answering(Choice::Cancel), keep(&finished));
            assert_eq!(operations.jobs.borrow().len(), 1);
            finish(context, &finished);
            assert!(operations.jobs.borrow().is_empty());
            seen.borrow_mut().dedup();
            assert_eq!(*seen.borrow(), [1, 0]);
            assert!(root.path().join("into/a.txt").exists());
            assert!(operations.can_undo());

            assert!(operations.undo(answering(Choice::Cancel), keep(&finished)));
            assert!(!operations.can_undo());
            assert!(!operations.undo(answering(Choice::Cancel), |_| {}));
            finish(context, &finished);
            assert!(root.path().join("a.txt").exists());
            assert!(!root.path().join("into/a.txt").exists());
            assert!(!operations.can_undo());
            assert!(operations.entries.borrow()[0].undone);
        });
    }

    #[test]
    fn an_undo_that_would_overwrite_is_refused_and_can_be_tried_again() {
        with_loop(|context| {
            let (root, request) = a_move();
            let operations: Rc<Operations> = Rc::default();
            let finished = Finished::default();
            operations.start(request, answering(Choice::Cancel), keep(&finished));
            finish(context, &finished);
            std::fs::write(root.path().join("a.txt"), "newer").unwrap();

            let verified = Rc::new(RefCell::new(None));
            let found = Rc::clone(&verified);
            operations.verify(move |checked| {
                found.replace(Some(checked));
            });
            wait(context, || verified.borrow().is_some());
            assert!(matches!(
                verified.take().unwrap()[..],
                [(_, Err(Problem::Occupied(_)))]
            ));

            assert!(operations.undo(answering(Choice::Cancel), keep(&finished)));
            let refused = finish(context, &finished);
            assert_eq!(refused.failures.len(), 1);
            let text = std::fs::read_to_string(root.path().join("a.txt")).unwrap();
            assert_eq!(text, "newer");
            assert!(root.path().join("into/a.txt").exists());
            assert!(operations.can_undo());
        });
    }

    #[test]
    fn a_conflict_is_asked_about_and_cancelling_changes_nothing() {
        with_loop(|context| {
            let (root, request) = a_move();
            std::fs::write(root.path().join("into/a.txt"), "there").unwrap();
            let operations: Rc<Operations> = Rc::default();
            let finished = Finished::default();
            operations.start(request, answering(Choice::Cancel), keep(&finished));
            assert!(finish(context, &finished).cancelled);
            assert!(root.path().join("a.txt").exists());
            let kept = std::fs::read_to_string(root.path().join("into/a.txt")).unwrap();
            assert_eq!(kept, "there");
            assert!(!operations.can_undo());
        });
    }

    #[test]
    fn kept_history_is_undone_after_a_restart_and_forgotten_when_turned_off() {
        with_loop(|context| {
            let (root, request) = a_move();
            let path = root.path().join("state/history");
            let finished = Finished::default();
            let before: Rc<Operations> = Rc::default();
            before.keep_history(true, 30, path.clone());
            before.start(request, answering(Choice::Cancel), keep(&finished));
            finish(context, &finished);
            drop(before);
            assert!(path.exists());

            let after: Rc<Operations> = Rc::default();
            after.keep_history(true, 30, path.clone());
            assert!(after.undo(answering(Choice::Cancel), keep(&finished)));
            finish(context, &finished);
            assert!(root.path().join("a.txt").exists());

            after.keep_history(false, 30, path.clone());
            assert!(!path.exists());
        });
    }

    /// In a process of its own, where the trash is a temporary folder.
    #[test]
    fn undoing_a_copy_puts_only_the_copy_in_the_trash() {
        let Some(home) = isolated(
            module_path!(),
            "undoing_a_copy_puts_only_the_copy_in_the_trash",
            |_, _| {},
        ) else {
            return;
        };
        with_loop(|context| {
            let source = home.join("a.txt");
            let copy = home.join("into/a.txt");
            std::fs::write(&source, "a").unwrap();
            std::fs::create_dir(home.join("into")).unwrap();
            let request = || {
                Request::new(
                    Kind::Copy,
                    vec![gio::File::for_path(&source)],
                    &gio::File::for_path(home.join("into")),
                )
            };
            let operations: Rc<Operations> = Rc::default();
            let finished = Finished::default();
            operations.start(request(), answering(Choice::Cancel), keep(&finished));
            finish(context, &finished);
            std::fs::write(&copy, "edited since").unwrap();
            assert!(operations.undo(answering(Choice::Cancel), keep(&finished)));
            assert_eq!(finish(context, &finished).failures.len(), 1);
            assert!(copy.exists());

            std::fs::remove_file(&copy).unwrap();
            operations.start(request(), answering(Choice::Cancel), keep(&finished));
            finish(context, &finished);
            assert!(operations.undo(answering(Choice::Cancel), keep(&finished)));
            assert!(finish(context, &finished).failures.is_empty());
            assert!(source.exists());
            assert!(!copy.exists());
            assert!(home.join("data/Trash/files/a.txt").exists());
        });
    }
}
