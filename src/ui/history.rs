use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{fill, noop, tr, tr_n};
use crate::operations::{Entry, Kind, Operations, Problem, problem_text};

const MONTHS: [&str; 12] = [
    noop("January"),
    noop("February"),
    noop("March"),
    noop("April"),
    noop("May"),
    noop("June"),
    noop("July"),
    noop("August"),
    noop("September"),
    noop("October"),
    noop("November"),
    noop("December"),
];

pub type UndoEntry = Rc<dyn Fn(u64)>;

fn name_of(file: Option<&gio::File>) -> String {
    file.map(|file| {
        file.basename()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.parse_name().to_string())
    })
    .unwrap_or_default()
}

fn folder_of(entry: &Entry) -> String {
    let parent = entry.results.first().and_then(|file| file.parent());
    name_of(entry.destination.as_ref().or(parent.as_ref()))
}

pub fn sentence(entry: &Entry) -> String {
    let count = entry.count as u64;
    let one = count == 1;
    let item = name_of(entry.items.first());
    let result = name_of(entry.results.first());
    let folder = folder_of(entry);
    let values: [(&str, &dyn std::fmt::Display); 5] = [
        ("count", &count),
        ("name", &item),
        ("result", &result),
        ("folder", &folder),
        ("new", &result),
    ];
    let template = match entry.kind {
        Kind::Copy if one => tr("Copied {name} to {folder}"),
        Kind::Copy => tr_n(
            "Copied {count} item to {folder}",
            "Copied {count} items to {folder}",
            count,
        ),
        Kind::Move if one => tr("Moved {name} to {folder}"),
        Kind::Move => tr_n(
            "Moved {count} item to {folder}",
            "Moved {count} items to {folder}",
            count,
        ),
        Kind::Link if one => tr("Linked {name} in {folder}"),
        Kind::Link => tr_n(
            "Linked {count} item in {folder}",
            "Linked {count} items in {folder}",
            count,
        ),
        Kind::Trash if one => tr("Moved {name} to the trash"),
        Kind::Trash => tr_n(
            "Moved {count} item to the trash",
            "Moved {count} items to the trash",
            count,
        ),
        Kind::Restore if one => tr("Restored {name} from the trash"),
        Kind::Restore => tr_n(
            "Restored {count} item from the trash",
            "Restored {count} items from the trash",
            count,
        ),
        Kind::Return if one => tr("Put {name} back"),
        Kind::Return => tr_n("Put {count} item back", "Put {count} items back", count),
        Kind::Create if one => tr("Created {result} in {folder}"),
        Kind::Create => tr_n(
            "Created {count} item in {folder}",
            "Created {count} items in {folder}",
            count,
        ),
        Kind::Compress if one => tr("Compressed {name} into {result}"),
        Kind::Compress => tr_n(
            "Compressed {count} item into {result}",
            "Compressed {count} items into {result}",
            count,
        ),
        Kind::Convert if one => tr("Converted {name} to {result}"),
        Kind::Convert => tr_n(
            "Converted {count} item in {folder}",
            "Converted {count} items in {folder}",
            count,
        ),
        Kind::Extract if one => tr("Extracted {name} into {folder}"),
        Kind::Extract => tr_n(
            "Extracted {count} archive into {folder}",
            "Extracted {count} archives into {folder}",
            count,
        ),
        Kind::Rename if one => tr("Renamed {name} to {new}"),
        Kind::Rename => tr_n("Renamed {count} item", "Renamed {count} items", count),
        Kind::Delete if one => tr("Deleted {name} for good"),
        Kind::Delete => tr_n(
            "Deleted {count} item for good",
            "Deleted {count} items for good",
            count,
        ),
    };
    fill(template, &values)
}

fn icons_of(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Copy => &["edit-copy-symbolic"],
        Kind::Move => &["go-jump-symbolic", "go-next-symbolic"],
        Kind::Link => &["insert-link-symbolic", "emblem-symbolic-link"],
        Kind::Trash => &["user-trash-symbolic"],
        Kind::Restore | Kind::Return => &["document-revert-symbolic", "edit-undo-symbolic"],
        Kind::Create => &["document-new-symbolic", "list-add-symbolic"],
        Kind::Compress => &["package-x-generic-symbolic", "folder-symbolic"],
        Kind::Convert => &["emblem-synchronizing-symbolic", "view-refresh-symbolic"],
        Kind::Extract => &["folder-open-symbolic", "package-x-generic-symbolic"],
        Kind::Rename => &["document-edit-symbolic", "edit-select-all-symbolic"],
        Kind::Delete => &["edit-delete-symbolic", "user-trash-symbolic"],
    }
}

fn local(time: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(time).ok()
}

fn day_key(time: &glib::DateTime) -> (i32, i32) {
    (time.year(), time.day_of_year())
}

pub fn day_title(time: i64, now: i64) -> String {
    let (Some(then), Some(today)) = (local(time), local(now)) else {
        return String::new();
    };
    if day_key(&then) == day_key(&today) {
        return tr("Today").to_string();
    }
    if let Ok(yesterday) = today.add_days(-1)
        && day_key(&then) == day_key(&yesterday)
    {
        return tr("Yesterday").to_string();
    }
    let month = usize::try_from(then.month() - 1)
        .ok()
        .and_then(|index| MONTHS.get(index))
        .map_or("", |month| tr(month));
    if then.year() == today.year() {
        fill(
            tr("{month} {day}"),
            &[("month", &month), ("day", &then.day_of_month())],
        )
    } else {
        fill(
            tr("{month} {day}, {year}"),
            &[
                ("month", &month),
                ("day", &then.day_of_month()),
                ("year", &then.year()),
            ],
        )
    }
}

pub fn when(time: i64, now: i64) -> String {
    let age = now.saturating_sub(time).max(0);
    let same_day = match (local(time), local(now)) {
        (Some(then), Some(today)) => day_key(&then) == day_key(&today),
        _ => false,
    };
    if age < 60 {
        return tr("Just now").to_string();
    }
    if age < 3600 {
        let minutes = (age / 60) as u64;
        return fill(
            tr_n("{count} minute ago", "{count} minutes ago", minutes),
            &[("count", &minutes)],
        );
    }
    if same_day && age < 6 * 3600 {
        let hours = (age / 3600) as u64;
        return fill(
            tr_n("{count} hour ago", "{count} hours ago", hours),
            &[("count", &hours)],
        );
    }
    local(time)
        .and_then(|then| then.format("%H:%M").ok())
        .map(|text| text.to_string())
        .unwrap_or_default()
}

fn details(entry: &Entry) -> String {
    let mut lines: Vec<String> = entry
        .items
        .iter()
        .chain(&entry.results)
        .take(12)
        .map(|file| file.parse_name().to_string())
        .collect();
    let total = entry.items.len() + entry.results.len();
    if total > lines.len() {
        lines.push(fill(
            tr("(+{count} more)"),
            &[("count", &(total - lines.len()))],
        ));
    }
    lines.join("\n")
}

struct Panel {
    operations: Rc<Operations>,
    list: gtk::Box,
    undo: UndoEntry,
    problems: RefCell<HashMap<u64, Problem>>,
    shown: RefCell<Option<Vec<(u64, bool, bool)>>>,
}

impl Panel {
    fn signature(&self) -> Vec<(u64, bool, bool)> {
        self.operations
            .entries()
            .iter()
            .map(|entry| (entry.id, entry.undone, self.operations.is_undoing(entry.id)))
            .collect()
    }

    fn refresh(self: &Rc<Self>) {
        let signature = self.signature();
        if self.shown.borrow().as_ref() == Some(&signature) {
            return;
        }
        self.shown.replace(Some(signature));
        self.fill();
        let weak = Rc::downgrade(self);
        self.operations.verify(move |checked| {
            let Some(panel) = weak.upgrade() else {
                return;
            };
            let problems: HashMap<u64, Problem> = checked
                .into_iter()
                .filter_map(|(id, result)| result.err().map(|problem| (id, problem)))
                .collect();
            if *panel.problems.borrow() != problems {
                panel.problems.replace(problems);
                panel.fill();
            }
        });
    }

    fn fill(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let entries = self.operations.entries();
        if entries.is_empty() {
            let empty = gtk::Label::new(Some(tr("No file operations yet")));
            empty.add_css_class("raf-history-empty");
            self.list.append(&empty);
            return;
        }
        let now = glib::DateTime::now_utc().map_or(0, |time| time.to_unix());
        let mut day = None;
        for entry in entries.iter().rev() {
            let title = day_title(entry.time, now);
            if day.as_ref() != Some(&title) {
                let label = gtk::Label::new(Some(&title));
                label.set_xalign(0.0);
                label.add_css_class("raf-history-day");
                self.list.append(&label);
                day = Some(title);
            }
            self.list.append(&self.row(entry, now));
        }
    }

    fn row(&self, entry: &Entry, now: i64) -> gtk::Box {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.add_css_class("raf-history-row");
        if entry.undone {
            row.add_css_class("undone");
        }
        let icon = gtk::Image::from_gicon(&gio::ThemedIcon::from_names(icons_of(entry.kind)));
        icon.add_css_class("raf-history-icon");
        row.append(&icon);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = gtk::Label::new(Some(&sentence(entry)));
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title.add_css_class("raf-history-text");
        text.append(&title);
        let time = gtk::Label::new(Some(&when(entry.time, now)));
        time.set_xalign(0.0);
        time.add_css_class("raf-history-time");
        text.append(&time);
        row.append(&text);
        row.set_tooltip_text(Some(&details(entry)));
        let undoing = self.operations.is_undoing(entry.id);
        if entry.undone {
            row.append(&self.state(tr("Undone"), None));
        } else if entry.step.is_some() {
            if let Some(problem) = self.problems.borrow().get(&entry.id) {
                row.append(&self.state(tr("Can't undo"), Some(&problem_text(problem))));
            } else {
                let button = gtk::Button::with_label(tr("Undo"));
                button.set_has_frame(false);
                button.set_valign(gtk::Align::Center);
                button.add_css_class("raf-history-undo");
                button.set_sensitive(!undoing);
                let id = entry.id;
                let undo = Rc::clone(&self.undo);
                button.connect_clicked(move |button| {
                    button.set_sensitive(false);
                    undo(id);
                });
                row.append(&button);
            }
        }
        row
    }

    fn state(&self, text: &str, tooltip: Option<&str>) -> gtk::Label {
        let label = gtk::Label::new(Some(text));
        label.set_valign(gtk::Align::Center);
        label.add_css_class("raf-history-state");
        label.set_tooltip_text(tooltip);
        label
    }
}

pub fn open(anchor: &gtk::Widget, operations: &Rc<Operations>, undo: UndoEntry) {
    let popover = gtk::Popover::new();
    popover.add_css_class("raf-history");
    popover.set_has_arrow(false);
    popover.set_parent(anchor);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.set_size_request(420, -1);
    let title = gtk::Label::new(Some(tr("History")));
    title.set_xalign(0.0);
    title.add_css_class("raf-history-title");
    column.append(&title);
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_max_content_height(460);
    scroller.set_min_content_width(380);
    scroller.set_child(Some(&list));
    column.append(&scroller);
    popover.set_child(Some(&column));
    let panel = Rc::new(Panel {
        operations: Rc::clone(operations),
        list,
        undo,
        problems: RefCell::default(),
        shown: RefCell::default(),
    });
    panel.refresh();
    let weak = Rc::downgrade(&panel);
    let watcher: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(panel) = weak.upgrade() {
            panel.refresh();
        }
    });
    operations.watch(&watcher);
    let kept = RefCell::new(Some((panel, watcher)));
    popover.connect_closed(move |popover| {
        kept.borrow_mut().take();
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::Step;

    fn entry(kind: Kind, items: &[&str], results: &[&str], destination: Option<&str>) -> Entry {
        Entry {
            id: 0,
            time: 0,
            kind,
            items: items.iter().map(gio::File::for_path).collect(),
            results: results.iter().map(gio::File::for_path).collect(),
            destination: destination.map(gio::File::for_path),
            count: items.len().max(results.len()),
            step: None,
            undone: false,
        }
    }

    #[test]
    fn sentences_name_what_happened() {
        assert_eq!(
            sentence(&entry(
                Kind::Move,
                &["/h/a", "/h/b", "/h/c"],
                &["/h/Documents/a", "/h/Documents/b", "/h/Documents/c"],
                Some("/h/Documents")
            )),
            "Moved 3 items to Documents"
        );
        assert_eq!(
            sentence(&entry(Kind::Rename, &["/h/a.txt"], &["/h/b.txt"], None)),
            "Renamed a.txt to b.txt"
        );
        assert_eq!(
            sentence(&entry(Kind::Trash, &["/h/photo.jpg"], &[], None)),
            "Moved photo.jpg to the trash"
        );
        assert_eq!(
            sentence(&entry(
                Kind::Copy,
                &["/h/a.txt"],
                &["/h/x/a.txt"],
                Some("/h/x")
            )),
            "Copied a.txt to x"
        );
        assert_eq!(
            sentence(&entry(
                Kind::Compress,
                &["/h/a", "/h/b"],
                &["/h/a.zip"],
                Some("/h")
            )),
            "Compressed 2 items into a.zip"
        );
        assert_eq!(
            sentence(&entry(
                Kind::Extract,
                &["/h/photos.tar.gz"],
                &["/h/x/photos"],
                Some("/h/x")
            )),
            "Extracted photos.tar.gz into x"
        );
        assert_eq!(
            sentence(&entry(Kind::Delete, &["/h/a", "/h/b"], &[], None)),
            "Deleted 2 items for good"
        );
        assert_eq!(
            sentence(&entry(Kind::Copy, &["/a"], &["/a (1)"], Some("/"))),
            "Copied a to /"
        );
        let mut undoable = entry(Kind::Trash, &["/h/a"], &[], None);
        undoable.step = Some(Step::Restore(vec![gio::File::for_path("/h/a")]));
        assert!(undoable.can_undo());
        undoable.undone = true;
        assert!(!undoable.can_undo());
    }

    #[test]
    fn times_read_as_words() {
        let now = glib::DateTime::now_local().unwrap();
        let noon =
            glib::DateTime::from_local(now.year(), now.month(), now.day_of_month(), 12, 0, 0.0)
                .unwrap()
                .to_unix();
        assert_eq!(when(noon - 10, noon), "Just now");
        assert_eq!(when(noon - 60, noon), "1 minute ago");
        assert_eq!(when(noon - 300, noon), "5 minutes ago");
        assert_eq!(when(noon - 7200, noon), "2 hours ago");
        assert_eq!(day_title(noon - 60, noon), "Today");
        assert_eq!(day_title(noon - 24 * 3600, noon), "Yesterday");
        let old = glib::DateTime::from_local(2020, 3, 4, 9, 5, 0.0)
            .unwrap()
            .to_unix();
        assert_eq!(day_title(old, noon), "March 4, 2020");
        assert_eq!(when(old, noon), "09:05");
    }
}
