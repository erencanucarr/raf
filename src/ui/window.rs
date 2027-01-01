use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::{Config, FolderMiddleClick, TabMiddleClick, Titlebar, ViewMode};
use crate::diagnostics::timing;
use crate::locale::{fill, noop, tr};
use crate::operations::{Job, Kind, Report};
use crate::places::Target;
use crate::places::mounting::{self, Attempt, MOUNT_TIMEOUT, Removal};
use crate::places::network;
use crate::service::runtime::Runtime;
use crate::service::terminal;
use crate::ui::blur;
use crate::ui::bookmarks;
use crate::ui::dnd::{self, Destination, Site};
use crate::ui::location::{display_location, parse_location};
use crate::ui::picker::Picker;
use crate::ui::reorder::Moved;
use crate::ui::sidebar::{
    Bookmark, Command, ConnectServer, DropOnPlace, Handlers, OpenIn, OpenPlace, Sidebar,
};
use crate::ui::tab::Tab;

// GDK counts the scroll directions as buttons 4 to 7, so the fourth and fifth buttons of a
// mouse come after them.
const BUTTON_4: u32 = 8;
const BUTTON_5: u32 = 9;

struct Page {
    root: gtk::Box,
    panes: RefCell<Vec<Rc<Tab>>>,
    active: Cell<usize>,
    split: RefCell<Option<gtk::Paned>>,
    title: gtk::Label,
    close: gtk::Button,
}

impl Page {
    fn tabs(&self) -> Vec<Rc<Tab>> {
        self.panes.borrow().clone()
    }

    fn active_tab(&self) -> Rc<Tab> {
        let panes = self.panes.borrow();
        Rc::clone(&panes[self.active.get().min(panes.len() - 1)])
    }

    fn holds(&self, tab: &Rc<Tab>) -> bool {
        self.panes.borrow().iter().any(|pane| Rc::ptr_eq(pane, tab))
    }

    fn heading(&self) -> String {
        self.panes
            .borrow()
            .iter()
            .map(|pane| pane.title())
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn mark_active(&self) {
        let panes = self.panes.borrow();
        let split = panes.len() > 1;
        for (index, pane) in panes.iter().enumerate() {
            pane.set_active(index == self.active.get());
            if split && index == self.active.get() {
                pane.widget().add_css_class("raf-pane-active");
            } else {
                pane.widget().remove_css_class("raf-pane-active");
            }
        }
    }
}

pub struct Window {
    runtime: Rc<Runtime>,
    window: gtk::ApplicationWindow,
    content: gtk::Box,
    toolbar: gtk::Box,
    handle: gtk::WindowHandle,
    controls: [gtk::WindowControls; 2],
    notebook: gtk::Notebook,
    paned: gtk::Paned,
    sidebar: Sidebar,
    location: gtk::Entry,
    status: gtk::Label,
    spinner: gtk::Spinner,
    progress: Progress,
    watcher: RefCell<Option<Rc<dyn Fn()>>>,
    pages: RefCell<Vec<Rc<Page>>>,
    tooltips: Vec<(gtk::Button, &'static str)>,
    shown_location: RefCell<Option<gio::File>>,
    picker: OnceCell<Rc<Picker>>,
    id: u64,
    _live: crate::diagnostics::census::WindowCount,
}

struct Progress {
    root: gtk::Box,
    text: gtk::Label,
    bar: gtk::ProgressBar,
    stop: gtk::Button,
}

fn verb(kind: Kind) -> &'static str {
    match kind {
        Kind::Copy => tr("Copying {done} of {total}"),
        Kind::Move => tr("Moving {done} of {total}"),
        Kind::Link => tr("Linking {done} of {total}"),
        Kind::Trash => tr("Moving to the trash {done} of {total}"),
        Kind::Restore => tr("Restoring {done} of {total}"),
        Kind::Return => tr("Putting back {done} of {total}"),
        Kind::Create => tr("Saving {done} of {total}"),
        Kind::Compress => tr("Compressing {done} of {total}"),
        Kind::Convert => tr("Converting {done} of {total}"),
        Kind::Extract => tr("Extracting {done} of {total}"),
        Kind::Rename => tr("Renaming {done} of {total}"),
        Kind::Delete => tr("Deleting {done} of {total}"),
    }
}

pub fn progress_text(
    kind: Kind,
    progress: &crate::operations::Progress,
    rate: u64,
    more: usize,
) -> String {
    let mut text = fill(
        verb(kind),
        &[
            (
                "done",
                &(progress.files_done + 1).min(progress.files_total.max(1)),
            ),
            ("total", &progress.files_total.max(1)),
        ],
    );
    if progress.bytes_total > 0 {
        text.push_str(" · ");
        text.push_str(&fill(
            tr("{done} of {total}"),
            &[
                ("done", &glib::format_size(progress.bytes_done)),
                ("total", &glib::format_size(progress.bytes_total)),
            ],
        ));
    }
    if rate > 0 {
        text.push_str(" · ");
        text.push_str(&fill(tr("{rate}/s"), &[("rate", &glib::format_size(rate))]));
        let left = progress.bytes_total.saturating_sub(progress.bytes_done) / rate;
        if left > 0 {
            text.push_str(" · ");
            text.push_str(&time_left(left));
        }
    }
    if more > 0 {
        text.push(' ');
        text.push_str(&fill(tr("(+{count} more)"), &[("count", &more)]));
    }
    text
}

fn time_left(seconds: u64) -> String {
    match seconds {
        0..60 => fill(tr("{seconds} s left"), &[("seconds", &seconds)]),
        60..3600 => fill(
            tr("{minutes} min left"),
            &[("minutes", &seconds.div_ceil(60))],
        ),
        _ => fill(
            tr("{hours} h {minutes} min left"),
            &[
                ("hours", &(seconds / 3600)),
                ("minutes", &((seconds % 3600) / 60)),
            ],
        ),
    }
}

impl Progress {
    fn new() -> Self {
        let text = gtk::Label::new(None);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);
        text.add_css_class("raf-secondary");
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("raf-progress");
        bar.set_valign(gtk::Align::Center);
        let stop = gtk::Button::from_icon_name("process-stop-symbolic");
        stop.set_has_frame(false);
        stop.set_tooltip_text(Some(tr("Stop")));
        stop.add_css_class("raf-progress-stop");
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.append(&text);
        root.append(&bar);
        root.append(&stop);
        root.set_visible(false);
        Self {
            root,
            text,
            bar,
            stop,
        }
    }

    fn show(&self, jobs: &[Rc<Job>]) {
        let Some(job) = jobs.first() else {
            self.root.set_visible(false);
            return;
        };
        let progress = job.progress();
        self.text.set_text(&progress_text(
            job.kind(),
            &progress,
            job.bytes_per_second(),
            jobs.len() - 1,
        ));
        let fraction = if progress.bytes_total > 0 {
            progress.bytes_done as f64 / progress.bytes_total as f64
        } else if progress.files_total > 0 {
            progress.files_done as f64 / progress.files_total as f64
        } else {
            0.0
        };
        if matches!(job.kind(), Kind::Compress | Kind::Extract) {
            self.bar.pulse();
        } else {
            self.bar.set_fraction(fraction.clamp(0.0, 1.0));
        }
        self.root.set_visible(true);
    }
}

static NEXT_WINDOW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

type Tool = (&'static str, &'static str, &'static str);

const TOOLS: &[&[Tool]] = &[
    &[
        ("go-previous-symbolic", noop("Back"), "win.go-back"),
        ("go-next-symbolic", noop("Forward"), "win.go-forward"),
        ("go-up-symbolic", noop("Parent folder"), "win.go-up"),
    ],
    &[("view-refresh-symbolic", noop("Reload"), "win.reload")],
    &[
        ("view-list-symbolic", noop("List view"), "win.view-list"),
        ("view-grid-symbolic", noop("Grid view"), "win.view-grid"),
    ],
    &[("list-add-symbolic", noop("New tab"), "win.new-tab")],
    &[(
        "document-open-recent-symbolic",
        noop("History"),
        "win.history",
    )],
    &[(
        "emblem-system-symbolic",
        noop("Preferences"),
        "app.preferences",
    )],
];
const LOCATION_AFTER: usize = 2;

fn tool_button(icon: &str, tooltip: &'static str, action: &str) -> gtk::Button {
    let button = gtk::Button::from_icon_name(icon);
    button.set_tooltip_text(Some(tr(tooltip)));
    button.set_action_name(Some(action));
    button.set_has_frame(false);
    button.set_focus_on_click(false);
    button
}

impl Window {
    pub fn new(application: &gtk::Application, runtime: &Rc<Runtime>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(application);
        window.set_title(Some("Raf"));
        blur::register(&window);
        window.add_css_class("raf-parted");
        window.connect_realize(timing::log_frame_costs);
        window.set_icon_name(Some(crate::service::app::APPLICATION_ID));
        let config = runtime.config();
        window.set_default_size(config.window.width, config.window.height);

        let location = gtk::Entry::new();
        location.set_hexpand(true);
        location.add_css_class("raf-location");

        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        toolbar.add_css_class("raf-toolbar");
        blur::mark(&toolbar, blur::Part::TopBar);
        let mut tooltips = Vec::new();
        for (index, tools) in TOOLS.iter().enumerate() {
            if index == LOCATION_AFTER {
                toolbar.append(&location);
            }
            let group = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            group.add_css_class("raf-tool-group");
            if tools.len() > 1 {
                group.add_css_class("joined");
            }
            for (icon, tooltip, action) in tools.iter() {
                let button = tool_button(icon, tooltip, action);
                group.append(&button);
                tooltips.push((button, *tooltip));
            }
            toolbar.append(&group);
        }
        let controls = [
            gtk::WindowControls::new(gtk::PackType::Start),
            gtk::WindowControls::new(gtk::PackType::End),
        ];
        toolbar.prepend(&controls[0]);
        toolbar.append(&controls[1]);
        let handle = gtk::WindowHandle::new();

        let notebook = gtk::Notebook::new();
        notebook.add_css_class("raf-tabs");
        notebook.set_show_border(false);
        notebook.set_scrollable(true);
        notebook.set_show_tabs(false);
        notebook.set_vexpand(true);
        if let Some(tabs) = notebook
            .first_child()
            .filter(|child| child.css_name() == "header")
        {
            blur::mark(&tabs, blur::Part::TopBar);
        }

        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let progress = Progress::new();
        let statusbar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        statusbar.add_css_class("raf-statusbar");
        statusbar.append(&status);
        statusbar.append(&progress.root);
        statusbar.append(&spinner);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&toolbar);
        content.append(&notebook);
        content.append(&statusbar);

        let this = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let opener = weak.clone();
            let open: OpenPlace = Rc::new(move |target, open_in| {
                if let Some(window) = opener.upgrade() {
                    window.open_place(target, open_in);
                }
            });
            let connector = weak.clone();
            let connect: ConnectServer = Rc::new(move |address| {
                if let Some(window) = connector.upgrade() {
                    window.connect_to_server(&address);
                }
            });
            let dropper = weak.clone();
            let drop_runtime = Rc::clone(runtime);
            let drops: DropOnPlace = Rc::new(move |target, edge| {
                let target = target.clone();
                let finishing = dropper.clone();
                dnd::drop_target(
                    &drop_runtime,
                    Site {
                        resolve: Rc::new(move || match &target {
                            Target::File(file) => Some(Destination::Folder(file.clone())),
                            Target::Volume(volume) => Some(match volume.get_mount() {
                                Some(mount) => Destination::Folder(mount.root()),
                                None => Destination::Volume(volume.clone()),
                            }),
                        }),
                        spring: None,
                        edge,
                        done: Rc::new(move |folder, report| {
                            if let Some(window) = finishing.upgrade() {
                                window.after_operation(Some(folder), report);
                            }
                        }),
                    },
                )
            });
            let bookmarker = weak.clone();
            let bookmark: Bookmark = Rc::new(move |folders, anchor| {
                let Some(window) = bookmarker.upgrade() else {
                    return;
                };
                let anchor = anchor.as_ref().map(|(name, after)| (name.as_str(), *after));
                match bookmarks::add_bookmarks(&window.runtime, &folders, anchor) {
                    Ok(added) => crate::diagnostics::log::info(
                        "sidebar",
                        "bookmarked dropped folders",
                        &[("dropped", &folders.len()), ("added", &added)],
                    ),
                    Err(problem) => window.status.set_text(&problem),
                }
            });
            let mover = weak.clone();
            let move_place: Moved = Rc::new(move |from, to, after| {
                if let Some(window) = mover.upgrade()
                    && let Err(problem) = bookmarks::move_place(&window.runtime, &from, &to, after)
                {
                    window.status.set_text(&problem);
                }
            });
            let runner = weak.clone();
            let run: Rc<dyn Fn(Command)> = Rc::new(move |command| {
                if let Some(window) = runner.upgrade() {
                    window.run_sidebar_command(command);
                }
            });
            let sidebar = Sidebar::new(
                &runtime.places,
                &Handlers {
                    open,
                    connect,
                    drops,
                    bookmark,
                    move_place,
                    run,
                },
            );
            sidebar.widget().set_visible(config.sidebar.show);
            sidebar.apply(&config.sidebar);
            let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
            paned.add_css_class("raf-paned");
            paned.set_start_child(Some(sidebar.widget()));
            paned.set_end_child(Some(&content));
            paned.set_resize_start_child(false);
            paned.set_shrink_start_child(false);
            paned.set_shrink_end_child(false);
            paned.set_position(config.sidebar.width);
            window.set_child(Some(&paned));
            Self {
                runtime: Rc::clone(runtime),
                _live: Default::default(),
                id: NEXT_WINDOW.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                window,
                content,
                toolbar,
                handle,
                controls,
                notebook,
                paned,
                sidebar,
                location,
                status,
                spinner,
                progress,
                watcher: RefCell::default(),
                pages: RefCell::default(),
                tooltips,
                shown_location: RefCell::default(),
                picker: OnceCell::new(),
            }
        });
        this.set_titlebar(config.window.titlebar);
        this.install_actions();
        this.connect_signals();
        this.side_buttons();
        this.watch_operations();
        this.add_tab(&runtime.home, Vec::new());
        this
    }

    pub fn widget(&self) -> &gtk::ApplicationWindow {
        &self.window
    }

    pub fn become_picker(&self, picker: Rc<Picker>, bar: &gtk::Box) {
        self.content.append(bar);
        self.set_action_enabled("toggle-split", false);
        for tab in self.all_tabs() {
            tab.set_picker(&picker);
        }
        let _ = self.picker.set(picker);
        self.refilter();
    }

    pub fn is_picker(&self) -> bool {
        self.picker.get().is_some()
    }

    pub fn refilter(&self) {
        for tab in self.all_tabs() {
            tab.refilter();
        }
        self.refresh();
    }

    fn action(
        self: &Rc<Self>,
        name: &str,
        run: impl Fn(&Rc<Self>) + 'static,
    ) -> gio::ActionEntry<gtk::ApplicationWindow> {
        let weak = Rc::downgrade(self);
        gio::ActionEntry::builder(name)
            .activate(move |_, _, _| {
                if let Some(window) = weak.upgrade() {
                    run(&window);
                }
            })
            .build()
    }

    fn tab_action(
        self: &Rc<Self>,
        name: &str,
        run: impl Fn(&Rc<Tab>) + 'static,
    ) -> gio::ActionEntry<gtk::ApplicationWindow> {
        self.action(name, move |window| {
            if let Some(tab) = window.current_tab() {
                run(&tab);
            }
        })
    }

    fn editing(&self) -> Option<gtk::Text> {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window)?;
        focus.downcast::<gtk::Text>().ok()
    }

    fn edit_action(
        self: &Rc<Self>,
        name: &str,
        in_text: &'static str,
        run: impl Fn(&Rc<Tab>) + 'static,
    ) -> gio::ActionEntry<gtk::ApplicationWindow> {
        self.action(name, move |window| {
            if let Some(text) = window.editing() {
                if !in_text.is_empty() {
                    let _ = text.activate_action(in_text, None);
                }
            } else if let Some(tab) = window.current_tab() {
                run(&tab);
            }
        })
    }

    fn install_actions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let select_tab = gio::ActionEntry::builder("select-tab")
            .parameter_type(Some(glib::VariantTy::INT32))
            .activate(move |_, _, parameter| {
                let index = parameter.and_then(|value| value.get::<i32>());
                if let (Some(window), Some(index)) = (weak.upgrade(), index) {
                    window.notebook.set_current_page(u32::try_from(index).ok());
                }
            })
            .build();
        let weak = Rc::downgrade(self);
        let open_in_tab = gio::ActionEntry::builder("open-in-tab")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(move |_, _, parameter| {
                let uri = parameter.and_then(|value| value.get::<String>());
                if let (Some(window), Some(uri)) = (weak.upgrade(), uri) {
                    window.add_tab(&gio::File::for_uri(&uri), Vec::new());
                }
            })
            .build();
        let weak = Rc::downgrade(self);
        let middle_click_folder = gio::ActionEntry::builder("middle-click-folder")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(move |_, _, parameter| {
                let uri = parameter.and_then(|value| value.get::<String>());
                if let (Some(window), Some(uri)) = (weak.upgrade(), uri) {
                    window.open_in(&gio::File::for_uri(&uri), OpenIn::MiddleClick);
                }
            })
            .build();
        let weak = Rc::downgrade(self);
        let open_terminal_in = gio::ActionEntry::builder("open-terminal-in")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(move |_, _, parameter| {
                let uri = parameter.and_then(|value| value.get::<String>());
                if let (Some(window), Some(uri)) = (weak.upgrade(), uri) {
                    window.open_terminal_in(&gio::File::for_uri(&uri));
                }
            })
            .build();
        self.window
            .add_action_entries([open_in_tab, middle_click_folder, open_terminal_in]);
        self.window.add_action_entries([
            self.tab_action("go-back", Tab::go_back),
            self.tab_action("go-forward", Tab::go_forward),
            self.tab_action("go-up", Tab::go_up),
            self.tab_action("reload", |tab| tab.reload()),
            self.tab_action("search", |tab| tab.open_search()),
            self.tab_action("view-list", |tab| tab.choose_view_mode(ViewMode::List)),
            self.tab_action("view-grid", |tab| tab.choose_view_mode(ViewMode::Grid)),
            self.tab_action("toggle-hidden", |tab| {
                tab.set_show_hidden(!tab.show_hidden())
            }),
            self.action("go-home", |window| {
                if let Some(tab) = window.current_tab() {
                    tab.navigate(&window.runtime.home);
                }
            }),
            self.action("new-tab", |window| {
                let location = window
                    .current_tab()
                    .map_or_else(|| window.runtime.home.clone(), |tab| tab.location());
                window.add_tab(&location, Vec::new());
            }),
            self.action("close-tab", |window| {
                if let Some(page) = window.current_page() {
                    window.close_page(&page);
                }
            }),
            self.action("toggle-split", |window| {
                if let Some(page) = window.current_page() {
                    window.toggle_split(&page);
                }
            }),
            self.action("next-tab", |window| window.step_tab(1)),
            self.action("previous-tab", |window| window.step_tab(-1)),
            self.action("focus-location", |window| {
                window.location.grab_focus();
            }),
            self.action("close-window", |window| window.window.close()),
            self.action("undo", |window| match window.editing() {
                Some(text) => {
                    let _ = text.activate_action("text.undo", None);
                }
                None => window.undo(),
            }),
            self.action("history", |window| window.show_history()),
            self.edit_action("copy", "clipboard.copy", |tab| tab.copy_selected(false)),
            self.edit_action("cut", "clipboard.cut", |tab| tab.copy_selected(true)),
            self.edit_action("paste", "clipboard.paste", Tab::paste),
            self.edit_action("delete", "clipboard.cut", Tab::delete_selected),
            self.edit_action("rename", "", Tab::rename_selected),
            self.edit_action("new-folder", "", Tab::new_folder),
            self.edit_action("new-file", "", Tab::new_file),
            self.action("trash", |window| {
                if let Some(text) = window.editing() {
                    text.emit_by_name::<()>(
                        "delete-from-cursor",
                        &[&gtk::DeleteType::Chars, &1i32],
                    );
                } else if let Some(tab) = window.current_tab() {
                    tab.trash_selected();
                }
            }),
            self.action("preview", |window| window.preview()),
            self.action("open-terminal", |window| window.open_terminal()),
            self.action("toggle-sidebar", |window| {
                let sidebar = window.sidebar.widget();
                sidebar.set_visible(!sidebar.is_visible());
            }),
            select_tab,
        ]);
    }

    fn connect_signals(self: &Rc<Self>) {
        self.location.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |entry| window.open_typed_location(&entry.text())
        ));
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                window.shown_location.replace(None);
                window.refresh();
                if let Some(tab) = window.current_tab() {
                    tab.request_focus();
                }
                glib::Propagation::Stop
            }
        ));
        self.location.add_controller(keys);
        self.notebook.connect_switch_page(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_, page, _| {
                if let Some(tab) = window.tab_for(page) {
                    window.show_state_of(&tab);
                    tab.request_focus();
                }
            }
        ));
    }

    fn page_for(&self, widget: &gtk::Widget) -> Option<Rc<Page>> {
        self.pages
            .borrow()
            .iter()
            .find(|candidate| candidate.root.upcast_ref::<gtk::Widget>() == widget)
            .cloned()
    }

    fn page_of(&self, tab: &Rc<Tab>) -> Option<Rc<Page>> {
        self.pages
            .borrow()
            .iter()
            .find(|candidate| candidate.holds(tab))
            .cloned()
    }

    fn tab_for(&self, widget: &gtk::Widget) -> Option<Rc<Tab>> {
        self.page_for(widget).map(|page| page.active_tab())
    }

    fn current_page(&self) -> Option<Rc<Page>> {
        let widget = self.notebook.nth_page(self.notebook.current_page())?;
        self.page_for(&widget)
    }

    pub fn current_tab(&self) -> Option<Rc<Tab>> {
        self.current_page().map(|page| page.active_tab())
    }

    fn all_tabs(&self) -> Vec<Rc<Tab>> {
        self.pages
            .borrow()
            .iter()
            .flat_map(|page| page.tabs())
            .collect()
    }

    fn activate(&self, tab: &Rc<Tab>) {
        let Some(page) = self.page_of(tab) else {
            return;
        };
        let index = page
            .panes
            .borrow()
            .iter()
            .position(|pane| Rc::ptr_eq(pane, tab));
        if let Some(index) = index
            && index != page.active.get()
        {
            page.active.set(index);
            page.mark_active();
            self.refresh();
        }
    }

    fn toggle_split(self: &Rc<Self>, page: &Rc<Page>) {
        if page.panes.borrow().len() > 1 {
            self.unsplit(page);
        } else {
            let location = page.active_tab().location();
            self.split(page, &location);
        }
        page.active_tab().request_focus();
    }

    fn split(self: &Rc<Self>, page: &Rc<Page>, location: &gio::File) {
        let first = page.active_tab();
        if page.panes.borrow().len() > 1 {
            return;
        }
        let second = self.new_pane(
            location,
            first.view_mode(),
            first.sort_spec(),
            first.show_hidden(),
        );
        let width = page.root.width();
        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.add_css_class("raf-paned");
        paned.set_hexpand(true);
        page.root.remove(first.widget());
        paned.set_start_child(Some(first.widget()));
        paned.set_end_child(Some(second.widget()));
        if width > 0 {
            paned.set_position(width / 2);
        }
        page.root.append(&paned);
        page.panes.borrow_mut().push(second);
        page.split.replace(Some(paned));
        page.active.set(0);
        page.mark_active();
        self.refresh();
    }

    fn unsplit(&self, page: &Rc<Page>) {
        let keep = page.active_tab();
        let paned = page.split.take();
        if let Some(paned) = &paned {
            paned.set_start_child(None::<&gtk::Widget>);
            paned.set_end_child(None::<&gtk::Widget>);
            page.root.remove(paned);
        }
        page.root.append(keep.widget());
        let removed = page.panes.replace(vec![Rc::clone(&keep)]);
        page.active.set(0);
        page.mark_active();
        drop(removed);
        self.runtime.folders.trim();
        self.refresh();
    }

    pub fn split_tabs(self: &Rc<Self>, seconds: Vec<Option<gio::File>>) {
        let pages: Vec<Rc<Page>> = self.pages.borrow().clone();
        for (page, second) in pages.iter().zip(seconds) {
            if let Some(second) = second {
                self.split(page, &second);
            }
        }
    }

    fn step_tab(&self, step: i32) {
        let count = i32::try_from(self.notebook.n_pages()).unwrap_or(0);
        let current = self
            .notebook
            .current_page()
            .and_then(|page| i32::try_from(page).ok());
        if let (Some(current), true) = (current, count > 0) {
            let next = (current + step).rem_euclid(count);
            self.notebook.set_current_page(u32::try_from(next).ok());
        }
    }

    fn watch_operations(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let watcher: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(window) = weak.upgrade() {
                window.show_operations();
            }
        });
        self.runtime.operations.watch(&watcher);
        self.watcher.replace(Some(watcher));
        let operations = Rc::downgrade(&self.runtime.operations);
        self.progress.stop.connect_clicked(move |_| {
            if let Some(operations) = operations.upgrade() {
                for job in operations.jobs() {
                    job.cancel();
                }
            }
        });
        self.show_operations();
    }

    fn show_operations(&self) {
        let jobs = self.runtime.operations.jobs();
        self.progress.show(&jobs);
        self.set_action_enabled("undo", self.runtime.operations.can_undo());
        let keeps = self.runtime.operations.keeps_history();
        self.set_action_enabled("history", keeps);
        if let Some(group) = self.history_button().and_then(WidgetExt::parent) {
            group.set_visible(keeps);
        }
    }

    fn history_button(&self) -> Option<&gtk::Button> {
        self.tooltips
            .iter()
            .find(|(button, _)| button.action_name().as_deref() == Some("win.history"))
            .map(|(button, _)| button)
    }

    fn show_history(self: &Rc<Self>) {
        let Some(button) = self.history_button() else {
            return;
        };
        if !self.runtime.operations.keeps_history() || !button.is_mapped() {
            return;
        }
        let weak = Rc::downgrade(self);
        let undo: crate::ui::history::UndoEntry = Rc::new(move |id| {
            if let Some(window) = weak.upgrade() {
                window.undo_entry(id);
            }
        });
        crate::ui::history::open(button.upcast_ref(), &self.runtime.operations, undo);
    }

    fn undo_entry(self: &Rc<Self>, id: u64) {
        let weak = Rc::downgrade(self);
        self.runtime.operations.undo_entry(
            id,
            dnd::asker(self.window.upcast_ref()),
            move |report| {
                if let Some(window) = weak.upgrade() {
                    window.after_operation(None, report);
                }
            },
        );
    }

    fn undo(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let started =
            self.runtime
                .operations
                .undo(dnd::asker(self.window.upcast_ref()), move |report| {
                    if let Some(window) = weak.upgrade() {
                        window.after_operation(None, report);
                    }
                });
        if !started {
            self.status.set_text(tr("Nothing to undo"));
        }
    }

    fn open_terminal(&self) {
        if let Some(tab) = self.current_tab() {
            self.open_terminal_in(&tab.location());
        }
    }

    fn open_terminal_in(&self, location: &gio::File) {
        let Some(folder) = terminal::local_folder(location) else {
            self.status
                .set_text(tr("Only local folders can be opened in a terminal"));
            return;
        };
        let setting = self.runtime.config().terminal.command.clone();
        let command = match terminal::find(&setting).command() {
            Ok(command) => command,
            Err(problem) => {
                self.status.set_text(problem);
                return;
            }
        };
        let token = terminal::activation_token(&self.window);
        if let Err(error) = terminal::open(&command, &folder, token.as_deref()) {
            self.status.set_text(&fill(
                tr("Could not start {program}: {reason}"),
                &[
                    ("program", &command[0].to_string_lossy()),
                    ("reason", &error),
                ],
            ));
        }
    }

    fn preview(&self) {
        if let Some(text) = self.editing() {
            text.emit_by_name::<()>("insert-at-cursor", &[&" "]);
            return;
        }
        let Some(tab) = self.current_tab() else {
            return;
        };
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window);
        if let Some(focus) = focus.filter(|focus| !focus.is_ancestor(tab.widget())) {
            focus.activate();
            return;
        }
        let keys = self
            .runtime
            .config()
            .keys
            .iter()
            .filter(|binding| binding.action == "win.preview")
            .flat_map(|binding| binding.accelerators.iter())
            .filter_map(gtk::accelerator_parse)
            .collect();
        tab.preview(keys);
    }

    pub fn after_operation(&self, folder: Option<&gio::File>, report: &Report) {
        if let Some(folder) = folder {
            for tab in self.all_tabs() {
                if !tab.location().equal(folder) {
                    continue;
                }
                tab.after_operation(folder, report);
            }
        }
        if let Some(first) = report.failures.first() {
            let more = report.failures.len() - 1;
            let text = if more > 0 {
                fill(
                    tr("{first} (and {count} more)"),
                    &[("first", first), ("count", &more)],
                )
            } else {
                first.clone()
            };
            self.status.set_text(&text);
        } else if report.cancelled {
            self.status.set_text(tr("Stopped"));
        }
    }

    fn tab_drops(self: &Rc<Self>, page: &Rc<Page>) -> gtk::DropTarget {
        let resolving = Rc::downgrade(page);
        let springing = Rc::downgrade(page);
        let finishing = Rc::downgrade(self);
        let switcher = Rc::downgrade(self);
        dnd::drop_target(
            &self.runtime,
            Site {
                resolve: Rc::new(move || {
                    resolving
                        .upgrade()
                        .map(|page| Destination::Folder(page.active_tab().location()))
                }),
                spring: Some(Rc::new(move || {
                    if let (Some(window), Some(page)) = (switcher.upgrade(), springing.upgrade()) {
                        let number = window.notebook.page_num(&page.root);
                        window.notebook.set_current_page(number);
                    }
                })),
                edge: None,
                done: Rc::new(move |folder, report| {
                    if let Some(window) = finishing.upgrade() {
                        window.after_operation(Some(folder), report);
                    }
                }),
            },
        )
    }

    fn tab_middle_click(self: &Rc<Self>, page: &Rc<Page>) -> gtk::GestureClick {
        let middle = gtk::GestureClick::new();
        middle.set_button(gtk::gdk::BUTTON_MIDDLE);
        let (window, page) = (Rc::downgrade(self), Rc::downgrade(page));
        middle.connect_released(move |gesture, _, x, y| {
            // Moving off the tab before letting go does nothing.
            if !gesture.widget().is_some_and(|tab| tab.contains(x, y)) {
                return;
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
            let (Some(window), Some(page)) = (window.upgrade(), page.upgrade()) else {
                return;
            };
            let click = window.runtime.config().mouse.middle_click_tab;
            match click {
                TabMiddleClick::Close => window.close_page(&page),
                TabMiddleClick::Duplicate => window.duplicate_page(&page),
            }
        });
        middle
    }

    /// Opens the folder of `page` in another tab. A new tab takes its view and sorting from
    /// the current one, so `page` becomes the current one first.
    fn duplicate_page(self: &Rc<Self>, page: &Rc<Page>) {
        let index = self.notebook.page_num(&page.root);
        self.notebook.set_current_page(index);
        let tab = self.add_tab(&page.active_tab().location(), Vec::new());
        // A copy goes right after the tab it came from, as browsers do, not at the end.
        if let (Some(index), Some(copy)) = (index, self.page_of(&tab)) {
            self.notebook.reorder_child(&copy.root, Some(index + 1));
        }
        tab.request_focus();
    }

    /// Runs what the settings say for the two buttons at the side of a mouse. It comes after
    /// the pane under the pointer became the active one, so the action is about that pane.
    fn side_buttons(self: &Rc<Self>) {
        for button in [BUTTON_4, BUTTON_5] {
            let click = gtk::GestureClick::new();
            click.set_button(button);
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, _, _, _| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let action = {
                    let config = window.runtime.config();
                    match button {
                        BUTTON_4 => config.mouse.button_4,
                        _ => config.mouse.button_5,
                    }
                };
                let Some(action) = action else {
                    return;
                };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                if let Ok((name, target)) = gio::Action::parse_detailed_name(action) {
                    let _ =
                        WidgetExt::activate_action(&window.window, name.as_str(), target.as_ref());
                }
            });
            self.window.add_controller(click);
        }
    }

    fn tab_label(self: &Rc<Self>, page: &Rc<Page>) -> gtk::Box {
        let weak_page = Rc::downgrade(page);
        page.close.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| {
                if let Some(page) = weak_page.upgrade() {
                    window.close_page(&page);
                }
            }
        ));
        let label = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        label.append(&page.title);
        label.append(&page.close);
        label.add_controller(self.tab_drops(page));
        label
    }

    fn new_pane(
        self: &Rc<Self>,
        location: &gio::File,
        view_mode: ViewMode,
        spec: crate::folder::sorting::SortSpec,
        show_hidden: bool,
    ) -> Rc<Tab> {
        let tab = Tab::new(&self.runtime, location, view_mode, spec, show_hidden);
        if let Some(picker) = self.picker.get() {
            tab.set_picker(picker);
            tab.refilter();
        }
        tab.connect_changed(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move || window.refresh()
        ));
        let focus = gtk::EventControllerFocus::new();
        let (window, pane) = (Rc::downgrade(self), Rc::downgrade(&tab));
        focus.connect_enter(move |_| {
            if let (Some(window), Some(pane)) = (window.upgrade(), pane.upgrade()) {
                window.activate(&pane);
            }
        });
        tab.widget().add_controller(focus);
        let click = gtk::GestureClick::new();
        click.set_button(0);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (window, pane) = (Rc::downgrade(self), Rc::downgrade(&tab));
        click.connect_pressed(move |_, _, _, _| {
            if let (Some(window), Some(pane)) = (window.upgrade(), pane.upgrade()) {
                window.activate(&pane);
                if !pane
                    .widget()
                    .state_flags()
                    .contains(gtk::StateFlags::FOCUS_WITHIN)
                {
                    pane.request_focus();
                }
            }
        });
        tab.widget().add_controller(click);
        tab
    }

    pub fn add_tab(self: &Rc<Self>, location: &gio::File, selection: Vec<OsString>) -> Rc<Tab> {
        let (view_mode, spec, show_hidden) = match self.current_tab() {
            Some(current) => (
                current.view_mode(),
                current.sort_spec(),
                current.show_hidden(),
            ),
            None => {
                let config = self.runtime.config();
                (
                    config.view.default,
                    config.sort_spec(),
                    config.view.show_hidden,
                )
            }
        };
        let tab = self.new_pane(location, view_mode, spec, show_hidden);
        if !selection.is_empty() {
            tab.replace_location(location, selection);
        }
        let title = gtk::Label::new(Some(&tab.title()));
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_width_chars(12);
        title.set_hexpand(true);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.set_has_frame(false);
        close.set_focus_on_click(false);
        close.set_tooltip_text(Some(tr("Close tab")));
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.append(tab.widget());
        let page = Rc::new(Page {
            root,
            panes: RefCell::new(vec![Rc::clone(&tab)]),
            active: Cell::new(0),
            split: RefCell::default(),
            title,
            close,
        });
        let label = self.tab_label(&page);
        self.pages.borrow_mut().push(Rc::clone(&page));
        let number = self.notebook.append_page(&page.root, None::<&gtk::Widget>);
        self.notebook.set_tab_label(&page.root, Some(&label));
        // The notebook's own tab around the label, so its padding counts too.
        label
            .parent()
            .unwrap_or_else(|| label.clone().upcast())
            .add_controller(self.tab_middle_click(&page));
        self.notebook.set_tab_reorderable(&page.root, true);
        self.notebook.set_show_tabs(self.notebook.n_pages() > 1);
        self.notebook.set_current_page(Some(number));
        self.refresh();
        tab
    }

    fn close_page(&self, page: &Rc<Page>) {
        let removed = {
            let mut pages = self.pages.borrow_mut();
            pages
                .iter()
                .position(|candidate| Rc::ptr_eq(candidate, page))
                .map(|position| pages.remove(position))
        };
        let Some(page) = removed else {
            return;
        };
        self.notebook
            .remove_page(self.notebook.page_num(&page.root));
        page.panes.borrow_mut().clear();
        drop(page);
        self.runtime.folders.trim();
        crate::service::memory::release_soon();
        if self.notebook.n_pages() == 0 {
            self.window.close();
            return;
        }
        self.notebook.set_show_tabs(self.notebook.n_pages() > 1);
        self.refresh();
    }

    fn open_typed_location(&self, text: &str) {
        let Some(tab) = self.current_tab() else {
            return;
        };
        let home = self.runtime.home.path().unwrap_or_default();
        if let Some(location) = parse_location(text, &home, Some(&tab.location())) {
            tab.navigate(&location);
            tab.request_focus();
        }
    }

    pub fn locations(&self) -> Vec<String> {
        self.pages
            .borrow()
            .iter()
            .map(|page| {
                page.tabs()
                    .iter()
                    .map(|tab| tab.location().uri().to_string())
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect()
    }

    pub fn show_locations(self: &Rc<Self>, locations: Vec<(gio::File, Vec<OsString>)>) {
        let mut locations = locations.into_iter();
        if let Some(tab) = self.current_tab() {
            let (location, selection) = locations.next().unwrap_or((tab.location(), Vec::new()));
            tab.replace_location(&location, selection);
        }
        let first_page = self.notebook.current_page();
        for (location, selection) in locations {
            self.add_tab(&location, selection);
        }
        self.notebook.set_current_page(first_page);
        self.refresh();
    }

    pub fn apply_config(&self, previous: &Config, current: &Config) {
        if previous.window.titlebar != current.window.titlebar {
            self.change_titlebar(current.window.titlebar);
        }
        if previous.sidebar.show != current.sidebar.show {
            self.sidebar.widget().set_visible(current.sidebar.show);
        }
        if previous.sidebar.width != current.sidebar.width {
            self.paned.set_position(current.sidebar.width);
        }
        if previous.sidebar.hidden != current.sidebar.hidden {
            self.sidebar.apply(&current.sidebar);
        }
        for tab in self.all_tabs() {
            tab.apply_config(previous, current);
        }
        if previous.language != current.language {
            self.retranslate();
        }
    }

    fn set_titlebar(&self, titlebar: Titlebar) {
        let joined = titlebar == Titlebar::Toolbar;
        let held = self.handle.child().is_some();
        if joined && !held {
            self.content.remove(&self.toolbar);
            self.handle.set_child(Some(&self.toolbar));
            self.content.prepend(&self.handle);
        } else if !joined && held {
            self.handle.set_child(None::<&gtk::Widget>);
            self.content.remove(&self.handle);
            self.content.prepend(&self.toolbar);
        }
        for controls in &self.controls {
            controls.set_visible(joined);
        }
        match titlebar {
            Titlebar::System => self.window.set_titlebar(None::<&gtk::Widget>),
            Titlebar::Toolbar => {
                let none = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                none.set_visible(false);
                self.window.set_titlebar(Some(&none));
            }
            Titlebar::Raf => {
                let bar = gtk::HeaderBar::new();
                bar.add_css_class("raf-titlebar");
                blur::mark(&bar, blur::Part::TopBar);
                self.window.set_titlebar(Some(&bar));
            }
        }
    }

    fn change_titlebar(&self, titlebar: Titlebar) {
        if !self.window.is_realized() {
            self.set_titlebar(titlebar);
            return;
        }
        let shown = self.window.is_visible();
        let maximized = self.window.is_maximized();
        let fullscreen = self.window.is_fullscreen();
        self.window.set_visible(false);
        WidgetExt::unrealize(&self.window);
        self.set_titlebar(titlebar);
        if maximized {
            self.window.maximize();
        }
        if fullscreen {
            self.window.fullscreen();
        }
        if shown {
            self.window.present();
            if let Some(tab) = self.current_tab() {
                tab.request_focus();
            }
        }
    }

    fn retranslate(&self) {
        for (button, tooltip) in &self.tooltips {
            button.set_tooltip_text(Some(tr(tooltip)));
        }
        for page in self.pages.borrow().iter() {
            page.close.set_tooltip_text(Some(tr("Close tab")));
        }
        for tab in self.all_tabs() {
            tab.retranslate();
        }
        self.sidebar.retranslate();
        self.refresh();
    }

    pub fn present(&self, startup_id: Option<&str>) {
        if let Some(startup_id) = startup_id.filter(|id| !id.is_empty()) {
            self.window.set_startup_id(startup_id);
        }
        self.window.present();
        timing::mark_after_next_paint(&self.window, "window-first-frame".to_string());
        if let Some(tab) = self.current_tab() {
            tab.request_focus();
        }
        if let Some(picker) = self.picker.get() {
            picker.focus_name();
        }
    }

    fn open_in(self: &Rc<Self>, location: &gio::File, open_in: OpenIn) {
        // A file dialog has to keep its folders to itself to return what is picked.
        if open_in == OpenIn::MiddleClick
            && !self.is_picker()
            && self.runtime.config().mouse.middle_click_folder == FolderMiddleClick::NewWindow
        {
            let uri = location.uri().to_string();
            let _ = WidgetExt::activate_action(
                &self.window,
                "app.open-in-window",
                Some(&uri.to_variant()),
            );
            return;
        }
        match self.current_tab().filter(|_| open_in == OpenIn::CurrentTab) {
            Some(tab) => {
                tab.navigate(location);
                tab.request_focus();
            }
            None => {
                let tab = self.add_tab(location, Vec::new());
                tab.request_focus();
            }
        }
    }

    fn report(&self, what: &str, target: &str, error: &glib::Error, timed_out: bool) {
        let waited = noop("no answer after {seconds} s");
        let seconds = MOUNT_TIMEOUT.as_secs();
        let (logged, shown) = if timed_out {
            (
                fill(waited, &[("seconds", &seconds)]),
                fill(tr(waited), &[("seconds", &seconds)]),
            )
        } else if error.matches(gio::IOErrorEnum::FailedHandled)
            || error.matches(gio::IOErrorEnum::Cancelled)
        {
            return;
        } else {
            (error.message().to_string(), error.message().to_string())
        };
        self.report_reason(what, target, &logged, &shown);
    }

    fn report_reason(&self, what: &str, target: &str, logged: &str, shown: &str) {
        let values: [(&str, &dyn std::fmt::Display); 2] = [("name", &target), ("address", &target)];
        crate::diagnostics::log::warn(
            "mount",
            &fill(what, &values),
            &[("window", &self.id), ("reason", &logged)],
        );
        self.status
            .set_text(&format!("{}: {shown}", fill(tr(what), &values)));
    }

    fn open_place(self: &Rc<Self>, target: Target, open_in: OpenIn) {
        let volume = match target {
            Target::File(file) => return self.open_in(&file, open_in),
            Target::Volume(volume) => volume,
        };
        if let Some(mount) = volume.get_mount() {
            return self.open_in(&mount.root(), open_in);
        }
        self.mount(&volume, move |window, root| window.open_in(root, open_in));
    }

    fn mount(
        self: &Rc<Self>,
        volume: &gio::Volume,
        then: impl FnOnce(&Rc<Self>, &gio::File) + 'static,
    ) {
        let attempt = Attempt::start(
            &self.window,
            MOUNT_TIMEOUT,
            self.runtime.config().network.own_dialogs,
        );
        let (operation, cancellable) = (attempt.operation.clone(), attempt.cancellable.clone());
        let weak = Rc::downgrade(self);
        let mounted = volume.clone();
        volume.mount(
            gio::MountMountFlags::NONE,
            Some(&operation),
            Some(&cancellable),
            move |result| {
                let timed_out = attempt.finish();
                let Some(window) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(()) => {
                        if let Some(mount) = mounted.get_mount() {
                            then(&window, &mount.root());
                        }
                    }
                    Err(error) => window.report(
                        noop("Could not mount {name}"),
                        &mounted.name(),
                        &error,
                        timed_out,
                    ),
                }
            },
        );
    }

    fn run_sidebar_command(self: &Rc<Self>, command: Command) {
        // The sidebar of a file picker offers only opening; this keeps it so if a command
        // still arrives.
        if self.is_picker() {
            return;
        }
        let outcome = match command {
            Command::Hide(entry) => bookmarks::hide(entry).inspect(|()| {
                crate::diagnostics::log::info(
                    "sidebar",
                    "hid from the sidebar",
                    &[("entry", &entry)],
                );
            }),
            Command::RemoveBookmark(folder) => {
                bookmarks::remove_bookmarks(&self.runtime, std::slice::from_ref(&folder)).inspect(
                    |()| {
                        let target = folder.uri();
                        crate::diagnostics::log::info(
                            "sidebar",
                            "removed a bookmark",
                            &[("target", &target)],
                        );
                    },
                )
            }
            Command::EmptyTrash => {
                if let Some(tab) = self.current_tab() {
                    tab.ask_empty_trash();
                    crate::ui::sidebar::log_emptying_trash();
                }
                Ok(())
            }
            Command::Mount(volume) => {
                self.mount(&volume, |_, _| {});
                Ok(())
            }
            Command::Remove(name, removal) => {
                self.remove_device(name, &removal);
                Ok(())
            }
        };
        if let Err(problem) = outcome {
            self.status.set_text(&problem);
        }
    }

    fn remove_device(self: &Rc<Self>, name: String, removal: &Removal) {
        let (working, done, failed, action) = match removal {
            Removal::Unmount(_) => (
                tr("Unmounting {name}…"),
                noop("{name} is unmounted"),
                noop("Could not unmount {name}"),
                "unmounted",
            ),
            Removal::Disconnect(_) => (
                tr("Disconnecting {name}…"),
                noop("{name} is disconnected"),
                noop("Could not disconnect {name}"),
                "disconnected",
            ),
            Removal::Eject(_) => (
                tr("Ejecting {name}…"),
                noop("{name} is ejected"),
                noop("Could not eject {name}"),
                "ejected",
            ),
            Removal::PowerOff(_) => (
                tr("Unmounting {name}…"),
                noop("{name} can be unplugged now"),
                noop("Could not safely remove {name}"),
                "safely removed",
            ),
        };
        self.status.set_text(&fill(working, &[("name", &name)]));
        let own_dialogs = self.runtime.config().network.own_dialogs;
        let operation = mounting::dialogs(&self.window, own_dialogs);
        let weak = Rc::downgrade(self);
        removal.start(&operation.clone(), move |result| {
            drop(operation);
            let Some(window) = weak.upgrade() else {
                return;
            };
            window.refresh();
            match result {
                Ok(()) => {
                    crate::diagnostics::log::info("sidebar", action, &[("target", &name)]);
                    window.status.set_text(&fill(tr(done), &[("name", &name)]));
                }
                Err(error) => window.report(failed, &name, &error, false),
            }
        });
    }

    fn connect_to_server(self: &Rc<Self>, address: &str) {
        let Some(location) = parse_location(address, &glib::home_dir(), None) else {
            return;
        };
        if let Some(unsupported) = network::unsupported(&location) {
            return self.report_reason(
                noop("Could not connect to {address}"),
                address,
                &unsupported.logged,
                &unsupported.shown,
            );
        }
        let attempt = Attempt::start(
            &self.window,
            MOUNT_TIMEOUT,
            self.runtime.config().network.own_dialogs,
        );
        let (operation, cancellable) = (attempt.operation.clone(), attempt.cancellable.clone());
        let weak = Rc::downgrade(self);
        let target = location.clone();
        let address = address.to_string();
        location.mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&operation),
            Some(&cancellable),
            move |result| {
                let timed_out = attempt.finish();
                let Some(window) = weak.upgrade() else {
                    return;
                };
                match result {
                    Err(error) if !error.matches(gio::IOErrorEnum::AlreadyMounted) => window
                        .report(
                            noop("Could not connect to {address}"),
                            &address,
                            &error,
                            timed_out,
                        ),
                    _ => window.open_in(&target, OpenIn::CurrentTab),
                }
            },
        );
    }

    fn set_action_enabled(&self, name: &str, enabled: bool) {
        if let Some(action) = self
            .window
            .lookup_action(name)
            .and_downcast::<gio::SimpleAction>()
        {
            action.set_enabled(enabled);
        }
    }

    fn refresh(&self) {
        for page in self.pages.borrow().iter() {
            page.title.set_text(&page.heading());
        }
        if let Some(tab) = self.current_tab() {
            self.show_state_of(&tab);
        }
    }

    fn show_state_of(&self, tab: &Tab) {
        let location = tab.location();
        let already_shown = self
            .shown_location
            .borrow()
            .as_ref()
            .is_some_and(|shown| shown.equal(&location));
        if !already_shown {
            self.location.set_text(&display_location(&location));
            self.sidebar.show_location(&location);
            if !self.is_picker() {
                self.window
                    .set_title(Some(&format!("{} — Raf", tab.title())));
            }
            self.shown_location.replace(Some(location));
        }
        self.status.set_text(&tab.status_text());
        let loading = tab.is_busy();
        self.spinner.set_visible(loading);
        self.spinner.set_spinning(loading);
        self.set_action_enabled("go-back", tab.can_go_back());
        self.set_action_enabled("go-forward", tab.can_go_forward());
        self.set_action_enabled("go-up", tab.can_go_up());
        let shown = match tab.view_mode() {
            ViewMode::List => "win.view-list",
            ViewMode::Grid => "win.view-grid",
        };
        for (button, _) in &self.tooltips {
            match button.action_name() {
                Some(action) if action == shown => button.add_css_class("active"),
                Some(action) if action.starts_with("win.view-") => {
                    button.remove_css_class("active");
                }
                _ => {}
            }
        }
        if let Some(picker) = self.picker.get() {
            picker.refresh();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{act, dialog, find, on_screen, press, wait};
    use std::path::Path;

    /// Selects `names` in the folder the window shows.
    fn select(context: &glib::MainContext, window: &Window, names: &[&str]) {
        let tab = window.current_tab().unwrap();
        tab.select_arrivals(names.iter().map(OsString::from).collect());
        wait(context, || tab.selected_entries().len() == names.len());
        tab.focus_view();
        assert!(window.editing().is_none());
    }

    fn show(context: &glib::MainContext, window: &Window, folder: &Path) {
        let tab = window.current_tab().unwrap();
        tab.navigate(&gio::File::for_path(folder));
        wait(context, || !tab.is_loading());
        tab.focus_view();
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn progress_reads_like_a_sentence() {
        let progress = crate::operations::Progress {
            files_done: 2,
            files_total: 10,
            bytes_done: 50_000_000,
            bytes_total: 200_000_000,
            current: String::new(),
        };
        assert_eq!(
            progress_text(Kind::Copy, &progress, 10_000_000, 1),
            "Copying 3 of 10 · 50.0\u{a0}MB of 200.0\u{a0}MB · 10.0\u{a0}MB/s · 15 s left (+1 more)"
        );
        assert_eq!(time_left(150), "3 min left");
        assert_eq!(time_left(3700), "1 h 1 min left");
        assert_eq!(
            progress_text(Kind::Trash, &Default::default(), 0, 0),
            "Moving to the trash 1 of 1"
        );
    }

    #[test]
    fn going_around_keeps_the_way_back() {
        on_screen(
            module_path!(),
            "going_around_keeps_the_way_back",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
            },
            |context, window, files| {
                let tab = window.current_tab().unwrap();
                let at = |path: &Path| tab.location().equal(&gio::File::for_path(path));
                assert!(!tab.can_go_back());
                window.open_typed_location("inner");
                wait(context, || !tab.is_loading());
                assert!(at(&files.join("inner")));
                act(window, "go-up");
                assert!(at(files));
                act(window, "go-back");
                assert!(at(&files.join("inner")));
                act(window, "go-back");
                assert!(at(files) && !tab.can_go_back());
                act(window, "go-forward");
                assert!(at(&files.join("inner")));
                act(window, "go-home");
                assert!(at(files.parent().unwrap()));
                assert!(!tab.can_go_forward());
                window.open_typed_location("absent");
                wait(context, || tab.has_failed());
            },
        );
    }

    #[test]
    fn tabs_open_split_and_close() {
        on_screen(
            module_path!(),
            "tabs_open_split_and_close",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
            },
            |context, window, files| {
                let uri = |path: &Path| gio::File::for_path(path).uri().to_string();
                let (outer, inner) = (uri(files), uri(&files.join("inner")));
                act(window, "new-tab");
                show(context, window, &files.join("inner"));
                assert_eq!(window.locations(), [outer.clone(), inner.clone()]);
                act(window, "next-tab");
                assert_eq!(window.current_tab().unwrap().location().uri(), outer);
                act(window, "toggle-split");
                assert_eq!(window.locations()[0], format!("{outer}|{outer}"));
                act(window, "toggle-split");
                assert_eq!(window.locations(), [outer, inner.clone()]);
                act(window, "close-tab");
                assert_eq!(window.locations(), [inner]);
                act(window, "close-tab");
                assert!(window.locations().is_empty());
                assert!(!window.widget().is_visible());
            },
        );
    }

    /// Presses and lets go of `button` on `widget`, as its own click gesture reports it.
    fn click(widget: &impl IsA<gtk::Widget>, button: u32) {
        let gesture = widget
            .observe_controllers()
            .into_iter()
            .filter_map(|controller| controller.ok().and_downcast::<gtk::GestureClick>())
            .find(|gesture| gesture.button() == button)
            .unwrap();
        for signal in ["pressed", "released"] {
            gesture.emit_by_name::<()>(signal, &[&1i32, &2f64, &2f64]);
        }
    }

    fn configure(window: &Window, text: &str) {
        let (config, diagnostics) = Config::read(text);
        assert!(diagnostics.is_empty());
        window.runtime.replace_config(config);
    }

    #[test]
    fn side_buttons_do_what_the_settings_say() {
        on_screen(
            module_path!(),
            "side_buttons_do_what_the_settings_say",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
            },
            |context, window, files| {
                let tab = window.current_tab().unwrap();
                let at = |path: &Path| tab.location().equal(&gio::File::for_path(path));
                show(context, window, &files.join("inner"));
                click(&window.window, BUTTON_4);
                assert!(at(files));
                click(&window.window, BUTTON_5);
                assert!(at(&files.join("inner")));

                configure(
                    window,
                    "[mouse]\nbutton_4 = \"nothing\"\nbutton_5 = \"new_tab\"\n",
                );
                click(&window.window, BUTTON_4);
                assert!(at(&files.join("inner")));
                click(&window.window, BUTTON_5);
                assert_eq!(window.locations().len(), 2);

                configure(window, "[mouse]\nbutton_4 = \"tab_1\"\n");
                click(&window.window, BUTTON_4);
                assert_eq!(window.notebook.current_page(), Some(0));
            },
        );
    }

    #[test]
    fn middle_clicks_do_what_the_settings_say() {
        on_screen(
            module_path!(),
            "middle_clicks_do_what_the_settings_say",
            |files| {
                std::fs::create_dir(files.join("inner")).unwrap();
            },
            |context, window, files| {
                let uri = |path: &Path| gio::File::for_path(path).uri().to_string();
                let (outer, inner) = (uri(files), uri(&files.join("inner")));
                let opened: Rc<RefCell<Vec<String>>> = Rc::default();
                let asked = Rc::clone(&opened);
                let open_in_window = gio::ActionEntry::builder("open-in-window")
                    .parameter_type(Some(glib::VariantTy::STRING))
                    .activate(move |_: &gtk::Application, _, parameter| {
                        let uri = parameter.and_then(|value| value.get::<String>());
                        asked.borrow_mut().extend(uri);
                    })
                    .build();
                window
                    .window
                    .application()
                    .unwrap()
                    .add_action_entries([open_in_window]);
                let click_folder = || {
                    WidgetExt::activate_action(
                        &window.window,
                        "win.middle-click-folder",
                        Some(&inner.to_variant()),
                    )
                    .unwrap();
                };
                let click_tab = |index: u32| {
                    let page = window.notebook.nth_page(Some(index)).unwrap();
                    let tab = window.notebook.tab_label(&page).unwrap().parent().unwrap();
                    wait(context, || tab.contains(2.0, 2.0));
                    click(&tab, gdk::BUTTON_MIDDLE);
                };

                click_folder();
                assert_eq!(window.locations(), [outer.clone(), inner.clone()]);
                configure(
                    window,
                    "[mouse]\nmiddle_click_folder = \"new_window\"\nmiddle_click_tab = \"duplicate\"\n",
                );
                click_folder();
                assert_eq!(*opened.borrow(), std::slice::from_ref(&inner));
                assert_eq!(window.locations().len(), 2);

                click_tab(0);
                assert_eq!(
                    window.locations(),
                    [outer.clone(), inner.clone(), outer.clone()]
                );
                configure(window, "");
                click_tab(0);
                assert_eq!(window.locations(), [inner.clone(), outer]);
            },
        );
    }

    #[test]
    fn copied_and_cut_files_are_pasted_and_undone() {
        on_screen(
            module_path!(),
            "copied_and_cut_files_are_pasted_and_undone",
            |files| {
                std::fs::create_dir(files.join("into")).unwrap();
                std::fs::write(files.join("a"), "a").unwrap();
                std::fs::write(files.join("b"), "b").unwrap();
            },
            |context, window, files| {
                let into = files.join("into");
                select(context, window, &["a"]);
                act(window, "copy");
                show(context, window, &into);
                act(window, "paste");
                wait(context, || text(&into.join("a")) == "a");
                assert!(files.join("a").exists());

                show(context, window, files);
                select(context, window, &["b"]);
                act(window, "cut");
                show(context, window, &into);
                act(window, "paste");
                wait(context, || {
                    text(&into.join("b")) == "b" && window.runtime.operations.can_undo()
                });
                wait(context, || window.runtime.operations.jobs().is_empty());
                assert!(!files.join("b").exists());
                act(window, "undo");
                wait(context, || text(&files.join("b")) == "b");
                assert!(!into.join("b").exists());
            },
        );
    }

    #[test]
    fn trashed_files_go_to_the_trash() {
        on_screen(
            module_path!(),
            "trashed_files_go_to_the_trash",
            |files| {
                std::fs::write(files.join("a"), "a").unwrap();
                std::fs::write(files.join("b"), "b").unwrap();
            },
            |context, window, files| {
                let trash = files.parent().unwrap().join("data/Trash/files");
                select(context, window, &["a"]);
                act(window, "trash");
                wait(context, || text(&trash.join("a")) == "a");
                assert!(!files.join("a").exists());
                assert!(files.join("b").exists());
            },
        );
    }

    #[test]
    fn renaming_refuses_bad_names_and_keeps_the_content() {
        on_screen(
            module_path!(),
            "renaming_refuses_bad_names_and_keeps_the_content",
            |files| {
                std::fs::write(files.join("a.txt"), "a").unwrap();
            },
            |context, window, files| {
                select(context, window, &["a.txt"]);
                act(window, "rename");
                let asked = dialog(context, "Rename");
                let entry = find::<gtk::Entry>(asked.upcast_ref(), &|_| true).unwrap();
                assert_eq!(entry.text(), "a.txt");
                entry.set_text("in/valid");
                press(&asked, "Rename");
                assert!(asked.is_visible());
                entry.set_text("b.txt");
                press(&asked, "Rename");
                wait(context, || text(&files.join("b.txt")) == "a");
                assert!(!files.join("a.txt").exists());
            },
        );
    }

    #[test]
    fn a_new_folder_is_made_and_its_name_asked() {
        on_screen(
            module_path!(),
            "a_new_folder_is_made_and_its_name_asked",
            |files| {
                let _ = files;
            },
            |context, window, files| {
                act(window, "new-folder");
                let asked = dialog(context, "Rename");
                assert!(files.join("New folder").is_dir());
                let entry = find::<gtk::Entry>(asked.upcast_ref(), &|_| true).unwrap();
                entry.set_text("mine");
                press(&asked, "Rename");
                wait(context, || files.join("mine").is_dir());
                assert_eq!(std::fs::read_dir(files).unwrap().count(), 1);
            },
        );
    }
}
