use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::OsString;
use std::ops::ControlFlow;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::actions::Actions;
use crate::config::check::has_errors;
use crate::config::icon_themes;
use crate::config::palettes::{Origin, Palettes};
use crate::config::system::{self, Found};
use crate::config::{self, Appearance, Config};
use crate::diagnostics::census;
use crate::diagnostics::log;
use crate::diagnostics::timing;
use crate::folder::folders::FolderCache;
use crate::locale::{self, fill, tr};
use crate::places::network;
use crate::service::file_chooser;
use crate::service::file_manager1;
use crate::service::launcher;
use crate::service::memory::{self, IdleClock, RateLimit, Reason, Timer};
use crate::service::reload::{self, Snapshot};
use crate::service::renderer;
use crate::service::restart;
use crate::service::runtime::Runtime;
use crate::service::update;
use crate::ui::desktop::Desktop;
use crate::ui::motion;
use crate::ui::picker::{Call, Picker};
use crate::ui::preferences;
use crate::ui::styles::Styles;
use crate::ui::window::Window;

pub const APPLICATION_ID: &str = "dev.erencan.Raf";
/// Seconds after start before the first look for a new release, so it never slows a window.
const RELEASE_FIRST_LOOK: u32 = 30;
/// Seconds between asking whether a day has passed since the last look.
const RELEASE_LOOK_EVERY: u32 = 60 * 60;
const SPARE_WINDOW_DELAY: Duration = Duration::from_millis(300);

type Locations = Vec<(gio::File, Vec<OsString>)>;

struct Service {
    application: gtk::Application,
    runtime: Rc<Runtime>,
    styles: Option<Styles>,
    desktop: Option<Desktop>,
    forces_icon_theme: Cell<bool>,
    windows: RefCell<Vec<Rc<Window>>>,
    spare: RefCell<Option<Rc<Window>>>,
    preferences: preferences::Shared,
    palettes: RefCell<Rc<Palettes>>,
    as_service: bool,
    keep_alive: RefCell<Option<gio::ApplicationHoldGuard>>,
    busy: RefCell<Option<gio::ApplicationHoldGuard>>,
    operations_watcher: OnceCell<Rc<dyn Fn()>>,
    /// A release is being downloaded and installed from the notification.
    updating: Cell<bool>,
    /// A new release is installed, and Raf restarts once no copy or move is running.
    restart_when_idle: Cell<bool>,
    memory_monitor: OnceCell<gio::MemoryMonitor>,
    idle: RefCell<IdleClock>,
    idle_timer: RefCell<Option<glib::SourceId>>,
}

fn log_diagnostics(file: &str, diagnostics: &[config::check::Diagnostic]) {
    for diagnostic in diagnostics {
        let level = match diagnostic.severity {
            config::check::Severity::Warning => log::Level::Warn,
            config::check::Severity::Error => log::Level::Error,
        };
        log::event(
            level,
            "config",
            &diagnostic.message,
            &[("file", &file), ("line", &diagnostic.line)],
        );
    }
}

fn report(snapshot: &Snapshot) {
    log_diagnostics("config.toml", &snapshot.diagnostics);
    report_palettes(&snapshot.palettes);
    report_actions(&snapshot.actions);
}

fn report_actions(actions: &Actions) {
    for file in actions.files() {
        let name = file.path.file_name().unwrap_or_default().to_string_lossy();
        log_diagnostics(&format!("actions/{name}"), &file.diagnostics);
    }
}

fn report_palettes(palettes: &Palettes) {
    for palette in palettes.iter() {
        if let Origin::Custom(path) = &palette.origin {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            log_diagnostics(&format!("palettes/{name}"), &palette.diagnostics);
        }
    }
}

fn forget<T>(open: &mut Vec<Rc<T>>, closing: &Weak<T>) {
    if let Some(closing) = closing.upgrade() {
        open.retain(|kept| !Rc::ptr_eq(kept, &closing));
    }
}

impl Service {
    fn start(application: &gtk::Application, as_service: bool, calls: Receiver<Call>) -> Rc<Self> {
        timing::mark("service-startup");
        log::write_to_file();
        let directory = config::config_directory();
        let snapshot = reload::snapshot(&directory);
        report(&snapshot);
        locale::set_language(&snapshot.config.language);

        let (sender, messages) = async_channel::unbounded();
        let cache = &snapshot.config.cache;
        let folders = FolderCache::new(cache.max_folders, cache.max_entries, sender);
        crate::ui::thumbnails::set_budget(cache.thumbnail_memory);
        let home = gio::File::for_path(glib::home_dir());
        let palettes = RefCell::new(Rc::new(snapshot.palettes));
        let runtime = Rc::new(Runtime::new(snapshot.config, folders, home));
        runtime.replace_actions(snapshot.actions);
        let pump = Rc::clone(&runtime);
        glib::spawn_future_local(async move {
            while let Ok(message) = messages.recv().await {
                pump.folders.handle(message);
            }
        });

        let service = Rc::new(Self {
            application: application.clone(),
            runtime,
            styles: gdk::Display::default().map(|display| Styles::install(&display)),
            desktop: gdk::Display::default().map(|_| Desktop::new()),
            forces_icon_theme: Cell::new(false),
            windows: RefCell::default(),
            spare: RefCell::default(),
            preferences: Rc::default(),
            palettes,
            as_service,
            keep_alive: RefCell::default(),
            busy: RefCell::default(),
            operations_watcher: OnceCell::new(),
            updating: Cell::new(false),
            restart_when_idle: Cell::new(false),
            memory_monitor: OnceCell::new(),
            idle: RefCell::default(),
            idle_timer: RefCell::default(),
        });
        service.idle.replace(IdleClock::new(service.idle_delay()));
        if let Some(styles) = &service.styles {
            styles.set_user_styles(&snapshot.user_styles);
        }
        service.install_actions();
        service.follow_desktop_appearance();
        service.apply_theme();
        service.apply_motion();
        service.apply_icon_theme();
        service.apply_keys();
        crate::ui::dnd::set_pins_by_drag(service.runtime.config().sidebar.drag_to_pin);
        service.follow_config_files(directory);
        service.export_file_manager();
        service.serve_pickers(calls);
        service.follow_operations();
        service.watch_for_releases();
        service.follow_memory_pressure();
        service.set_staying(service.stays_running());
        log::info(
            "service",
            "started",
            &[
                ("version", &env!("CARGO_PKG_VERSION")),
                ("pid", &std::process::id()),
                (
                    "renderer",
                    &std::env::var("GSK_RENDERER").unwrap_or_else(|_| "auto".to_string()),
                ),
            ],
        );
        service
    }

    fn install_actions(self: &Rc<Self>) {
        let new_window = gio::ActionEntry::builder("new-window")
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |_: &gtk::Application, _, _| service.show(Vec::new(), None)
            ))
            .build();
        let open_in_window = gio::ActionEntry::builder("open-in-window")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |_: &gtk::Application, _, parameter| {
                    if let Some(uri) = parameter.and_then(|value| value.get::<String>()) {
                        service.show(vec![(gio::File::for_uri(&uri), Vec::new())], None);
                    }
                }
            ))
            .build();
        let quit = gio::ActionEntry::builder("quit")
            .activate(|application: &gtk::Application, _, _| application.quit())
            .build();
        let restart = gio::ActionEntry::builder("restart")
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |application: &gtk::Application, _, _| {
                    let windows: Vec<Vec<String>> = service
                        .windows
                        .borrow()
                        .iter()
                        .filter(|window| !window.is_picker())
                        .map(|window| window.locations())
                        .collect();
                    restart::request(&windows);
                    application.quit();
                }
            ))
            .build();
        let open_preferences = gio::ActionEntry::builder("preferences")
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |application: &gtk::Application, _, _| {
                    let palettes = Rc::clone(&service.palettes.borrow());
                    preferences::present(
                        &service.preferences,
                        config::config_file(),
                        palettes,
                        Rc::clone(&service.runtime.places),
                        application,
                    );
                }
            ))
            .build();
        let install_update = gio::ActionEntry::builder("update")
            .parameter_type(Some(glib::VariantTy::STRING))
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |_: &gtk::Application, _, parameter| {
                    let version = parameter
                        .and_then(|parameter| parameter.str())
                        .and_then(update::Version::parse);
                    if let Some(version) = version {
                        service.install_update(version);
                    }
                }
            ))
            .build();
        // Hidden: lets a test or a bug report release memory on demand.
        let release_memory = gio::ActionEntry::builder("release-memory")
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |_: &gtk::Application, _, _| service.release_memory(Reason::Request)
            ))
            .build();
        let restyle = gio::ActionEntry::builder("restyle")
            .activate(glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |_: &gtk::Application, _, _| service.apply_theme()
            ))
            .build();
        self.application.add_action_entries([
            new_window,
            open_in_window,
            quit,
            open_preferences,
            restart,
            install_update,
            restyle,
            release_memory,
        ]);
        if census::is_requested() {
            let report = gio::ActionEntry::builder("census")
                .activate(|_: &gtk::Application, _, _| {
                    let toplevels = gtk::Window::list_toplevels().len();
                    log::info(
                        "census",
                        "live objects",
                        &[("counts", &census::report()), ("gtk_toplevels", &toplevels)],
                    );
                })
                .build();
            self.application.add_action_entries([report]);
        }
    }

    fn apply_theme(&self) {
        let (Some(styles), Some(settings)) = (&self.styles, gtk::Settings::default()) else {
            return;
        };
        let config = self.runtime.config();
        let dark = match config.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::Auto => self
                .desktop
                .as_ref()
                .is_none_or(|desktop| desktop.prefers_dark(&settings)),
        };
        let scheme = if dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        };
        if settings.gtk_interface_color_scheme() != scheme {
            settings.set_gtk_interface_color_scheme(scheme);
        }
        let found = self.read_desktop_colours(&settings);
        self.show_palettes_if_changed();
        let palettes = Rc::clone(&self.palettes.borrow());
        let chosen = palettes.chosen(&config.theme.palette);
        let css = if chosen.is_system() {
            let dark = match (config.appearance, &found) {
                (Appearance::Auto, Some(found)) => found.dark,
                _ => dark,
            };
            config
                .theme
                .css_of(&config.theme.on(chosen.colours(dark), dark))
        } else {
            config.theme.css(dark)
        };
        crate::ui::blur::set_areas(config.theme.blurred());
        styles.set_density(config.view.density);
        styles.set_tokens(&format!("{css}{}", config.view.css()));
        styles.set_blur(config.theme.blur_css(crate::ui::blur::supported()));
    }

    fn read_desktop_colours(&self, settings: &gtk::Settings) -> Option<Found> {
        let found = self
            .desktop
            .as_ref()
            .and_then(|desktop| desktop.read(settings));
        let (light, dark) = system::variants(found.as_ref());
        let updated = self.palettes.borrow().with_system(light, dark);
        if updated != **self.palettes.borrow() {
            self.palettes.replace(Rc::new(updated));
        }
        found
    }

    fn show_palettes_if_changed(&self) {
        let palettes = Rc::clone(&self.palettes.borrow());
        if let Some(open) = self.preferences.borrow().as_ref()
            && open.set_palettes(palettes)
        {
            open.refresh();
        }
    }

    fn apply_motion(&self) {
        let motion = self.runtime.config().motion;
        motion::set(motion);
        if let Some(styles) = &self.styles {
            styles.set_motion(&motion.css());
        }
    }

    fn apply_icon_theme(&self) {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        let config = self.runtime.config();
        let chosen = config.theme.icon_theme.as_str();
        if chosen == icon_themes::SYSTEM {
            if self.forces_icon_theme.replace(false) {
                settings.reset_property("gtk-icon-theme-name");
            }
            return;
        }
        if self.forces_icon_theme.get() && settings.gtk_icon_theme_name().as_deref() == Some(chosen)
        {
            return;
        }
        self.forces_icon_theme.set(true);
        settings.set_gtk_icon_theme_name(Some(chosen));
    }

    fn apply_keys(&self) {
        for binding in &self.runtime.config().keys {
            let accelerators: Vec<&str> = binding.accelerators.iter().map(String::as_str).collect();
            self.application
                .set_accels_for_action(binding.action, &accelerators);
        }
    }

    fn follow_desktop_appearance(self: &Rc<Self>) {
        let Some(desktop) = &self.desktop else {
            return;
        };
        let service = Rc::downgrade(self);
        desktop.watch(move || {
            if let Some(service) = service.upgrade() {
                service.apply_theme();
            }
        });
    }

    fn follow_config_files(self: &Rc<Self>, directory: std::path::PathBuf) {
        let (sender, snapshots) = async_channel::unbounded();
        reload::watch(directory, sender);
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = service)]
            self,
            async move {
                while let Ok(snapshot) = snapshots.recv().await {
                    service.apply_snapshot(snapshot);
                }
            }
        ));
    }

    fn apply_snapshot(self: &Rc<Self>, snapshot: Snapshot) {
        log_diagnostics("config.toml", &snapshot.diagnostics);
        if **self.palettes.borrow() != snapshot.palettes {
            report_palettes(&snapshot.palettes);
        }
        self.palettes.replace(Rc::new(snapshot.palettes.clone()));
        if self.runtime.replace_actions(snapshot.actions.clone()) {
            report_actions(&snapshot.actions);
        }
        if let Some(settings) = gtk::Settings::default() {
            self.read_desktop_colours(&settings);
        }
        let palettes = Rc::clone(&self.palettes.borrow());
        if let Some(open) = self.preferences.borrow().as_ref() {
            open.set_palettes(palettes);
            open.refresh();
        }
        if let Some(styles) = &self.styles {
            styles.set_user_styles(&snapshot.user_styles);
        }
        if has_errors(&snapshot.diagnostics) {
            log::warn(
                "config",
                "config.toml has errors; keeping the previous settings",
                &[],
            );
            return;
        }
        if snapshot.palette_is_broken() {
            log::warn(
                "config",
                "the chosen palette has errors; keeping the previous settings",
                &[("palette", &snapshot.config.theme.palette)],
            );
            return;
        }
        let previous = self.runtime.replace_config(snapshot.config);
        let current = self.runtime.config();
        if *previous != *current {
            self.apply_config(&previous, &current);
        }
    }

    fn apply_config(self: &Rc<Self>, previous: &Config, current: &Config) {
        if previous.language != current.language {
            locale::set_language(&current.language);
            self.runtime.places.relabel();
            preferences::rebuild(&self.preferences, &self.application);
        }
        if previous.service.renderer != current.service.renderer {
            log::info(
                "renderer",
                "service.renderer changed; it takes effect when the service is restarted",
                &[],
            );
        }
        if previous.service.stay_running != current.service.stay_running {
            self.set_staying(self.stays_running());
        }
        if previous.service != current.service {
            let timer = self
                .idle
                .borrow_mut()
                .set_delay(self.idle_delay(), Instant::now());
            self.set_idle_timer(timer);
        }
        self.apply_theme();
        if previous.motion != current.motion {
            self.apply_motion();
        }
        self.apply_icon_theme();
        self.apply_keys();
        self.runtime.places.set_sidebar(&current.sidebar);
        crate::ui::dnd::set_pins_by_drag(current.sidebar.drag_to_pin);
        self.runtime
            .folders
            .set_limits(current.cache.max_folders, current.cache.max_entries);
        crate::ui::thumbnails::set_budget(current.cache.thumbnail_memory);
        if previous.history != current.history {
            self.runtime.operations.keep_history(
                current.history.enabled,
                current.history.keep_days,
                crate::operations::history::file_path(),
            );
        }
        if !current.view.remember_folders {
            self.runtime.looks.forget();
        }
        if previous.update.check != current.update.check {
            if current.update.check {
                self.look_for_release();
            } else {
                update::forget();
            }
        }
        let spare = self.spare.borrow().clone();
        if let Some(spare) = &spare {
            spare
                .widget()
                .set_default_size(current.window.width, current.window.height);
        }
        let windows = self.windows.borrow().clone();
        for window in windows.iter().chain(&spare) {
            window.apply_config(previous, current);
        }
    }

    /// While `update.check` is on, looks for a new release a little after start and then
    /// whenever a day has passed since the last look.
    fn watch_for_releases(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local_once(RELEASE_FIRST_LOOK, move || {
            if let Some(service) = weak.upgrade() {
                service.look_for_release();
            }
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_seconds_local(RELEASE_LOOK_EVERY, move || {
            let Some(service) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            service.look_for_release();
            glib::ControlFlow::Continue
        });
    }

    fn look_for_release(self: &Rc<Self>) {
        if !self.runtime.config().update.check {
            return;
        }
        let mut checked = update::Checked::load();
        let now = update::now();
        if !checked.due(now) {
            return;
        }
        checked.at = now;
        checked.save();
        let words: Vec<std::ffi::OsString> = update::latest_command()
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect();
        let words: Vec<&std::ffi::OsStr> = words.iter().map(|word| word.as_os_str()).collect();
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        let process = match gio::Subprocess::newv(&words, flags) {
            Ok(process) => process,
            Err(error) => {
                log::warn(
                    "update",
                    "cannot look for a new release",
                    &[("reason", &error.message())],
                );
                return;
            }
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = process
                .communicate_utf8_future(None)
                .await
                .ok()
                .and_then(|(output, _)| output)
                .and_then(|output| update::version_in_release_url(&output));
            let (Some(service), Some(latest)) = (weak.upgrade(), found) else {
                return;
            };
            service.tell_about_release(latest);
        });
    }

    /// Shows a notification for a release newer than this one, once for each release. Where
    /// Raf can install the release itself, the notification has a button that does.
    fn tell_about_release(&self, latest: update::Version) {
        let mut checked = update::Checked::load();
        if latest <= update::Version::current() || checked.told == Some(latest) {
            return;
        }
        log::info("update", "a new release is out", &[("version", &latest)]);
        let version = latest.to_string();
        let notification =
            gio::Notification::new(&fill(tr("Raf {version} is out"), &[("version", &version)]));
        let installable = std::env::current_exe()
            .is_ok_and(|program| update::installs_from_notification(&update::detect(&program)));
        if installable {
            notification.set_body(Some(tr("Update now, or later with raf update.")));
            notification.add_button_with_target_value(
                tr("Update"),
                "app.update",
                Some(&version.to_variant()),
            );
        } else {
            notification.set_body(Some(tr("Run raf update in a terminal to install it.")));
        }
        self.application
            .send_notification(Some("update"), &notification);
        checked.told = Some(latest);
        checked.save();
    }

    /// Downloads and installs `version` off the main thread, then restarts with the open
    /// windows, waiting for any copy or move to finish first.
    fn install_update(self: &Rc<Self>, version: update::Version) {
        if self.updating.replace(true) {
            return;
        }
        self.application.withdraw_notification("update");
        let Ok(program) = std::env::current_exe() else {
            self.updating.set(false);
            return;
        };
        log::info(
            "update",
            "installing a new release",
            &[("version", &version)],
        );
        let (sender, outcome) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("raf-update".into())
            .spawn(move || {
                let installed = update::install_archive(&program, version, std::env::consts::ARCH);
                let _ = sender.send_blocking(installed);
            })
            .ok();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let installed = outcome
                .recv()
                .await
                .unwrap_or_else(|_| Err("the update stopped".to_string()));
            let Some(service) = weak.upgrade() else {
                return;
            };
            service.updating.set(false);
            match installed {
                Ok(()) => service.restart_after_update(version),
                Err(problem) => {
                    log::warn(
                        "update",
                        "cannot install the new release",
                        &[("reason", &problem)],
                    );
                    let notification = gio::Notification::new(tr("Could not update Raf"));
                    notification.set_body(Some(&problem));
                    service
                        .application
                        .send_notification(Some("update"), &notification);
                }
            }
        });
    }

    fn restart_after_update(&self, version: update::Version) {
        log::info(
            "update",
            "installed the new release",
            &[("version", &version)],
        );
        if self.runtime.operations.jobs().is_empty() {
            self.application.activate_action("restart", None);
            return;
        }
        self.restart_when_idle.set(true);
        let notification = gio::Notification::new(&fill(
            tr("Raf {version} is installed"),
            &[("version", &version.to_string())],
        ));
        notification.set_body(Some(tr(
            "Raf restarts with the new version once the copying is done.",
        )));
        self.application
            .send_notification(Some("update"), &notification);
    }

    fn export_file_manager(self: &Rc<Self>) {
        let Some(connection) = self.application.dbus_connection() else {
            return;
        };
        let exported = file_manager1::export(
            &connection,
            glib::clone!(
                #[weak(rename_to = service)]
                self,
                move |call| {
                    let locations = call
                        .requests
                        .into_iter()
                        .map(|request| (request.folder, request.items))
                        .collect();
                    service.show(locations, Some(&call.startup_id));
                }
            ),
        );
        if let Err(error) = exported {
            log::warn(
                "service",
                "org.freedesktop.FileManager1 is unavailable",
                &[("reason", &error)],
            );
        }
    }

    fn serve_pickers(self: &Rc<Self>, calls: Receiver<Call>) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = service)]
            self,
            async move {
                while let Ok(call) = calls.recv().await {
                    let window = service.next_window();
                    Picker::attach(&window, call);
                    service.present(window, None);
                }
            }
        ));
    }

    fn build_window(self: &Rc<Self>) -> Rc<Window> {
        let window = Window::new(&self.application, &self.runtime);
        let closing = Rc::downgrade(&window);
        window.widget().connect_close_request(glib::clone!(
            #[weak(rename_to = service)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                forget(&mut service.windows.borrow_mut(), &closing);
                service.runtime.folders.trim();
                memory::release_soon();
                if service.windows.borrow().is_empty() {
                    let timer = service.idle.borrow_mut().last_window_closed(Instant::now());
                    service.set_idle_timer(timer);
                }
                glib::Propagation::Proceed
            }
        ));
        window
    }

    fn stays_running(&self) -> bool {
        self.as_service || self.runtime.config().service.stay_running
    }

    fn set_staying(self: &Rc<Self>, stays: bool) {
        if stays {
            if self.keep_alive.borrow().is_none() {
                self.keep_alive.replace(Some(self.application.hold()));
            }
            self.prepare_spare_window(Duration::ZERO);
            return;
        }
        if let Some(spare) = self.spare.take() {
            spare.widget().destroy();
        }
        let released = self.keep_alive.take();
        drop(released);
    }

    fn release_memory(&self, reason: Reason) {
        memory::release_memory(reason, &self.runtime.folders);
    }

    /// GMemoryMonitor reports when the kernel (PSI) or low-memory-monitor sees the system
    /// short of memory. A resident service should then give back what it only keeps to be
    /// fast, rather than be the process the OOM killer picks.
    fn follow_memory_pressure(self: &Rc<Self>) {
        let monitor = gio::MemoryMonitor::dup_default();
        let limit = RefCell::new(RateLimit::new(memory::PRESSURE_EVERY));
        let weak = Rc::downgrade(self);
        monitor.connect_low_memory_warning(move |_, level| {
            if let Some(service) = weak.upgrade()
                && limit.borrow_mut().allows(Instant::now())
            {
                service.release_memory(Reason::Pressure(level));
            }
        });
        let _ = self.memory_monitor.set(monitor);
    }

    /// How long after the last window closed memory is let go. A Raf that quits with its
    /// last window has nothing to keep, so it never waits.
    fn idle_delay(&self) -> Option<Duration> {
        let minutes = self.runtime.config().service.idle_release;
        (self.stays_running() && minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
    }

    fn set_idle_timer(self: &Rc<Self>, timer: Timer) {
        if let Some(earlier) = self.idle_timer.take() {
            earlier.remove();
        }
        let Timer::Arm(delay) = timer else {
            return;
        };
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(service) = weak.upgrade() else {
                return;
            };
            service.idle_timer.take();
            let due = service.idle.borrow_mut().fired();
            if due && service.windows.borrow().is_empty() {
                service.release_memory(Reason::Idle);
            }
        });
        self.idle_timer.replace(Some(source));
    }

    fn follow_operations(self: &Rc<Self>) {
        let watcher: Rc<dyn Fn()> = Rc::new(glib::clone!(
            #[weak(rename_to = service)]
            self,
            move || service.hold_while_busy()
        ));
        self.runtime.operations.watch(&watcher);
        let _ = self.operations_watcher.set(watcher);
    }

    fn hold_while_busy(&self) {
        let busy = !self.runtime.operations.jobs().is_empty();
        let held = self.busy.borrow().is_some();
        if busy && !held {
            self.busy.replace(Some(self.application.hold()));
        } else if !busy && held {
            let released = self.busy.take();
            drop(released);
        }
        if !busy && self.restart_when_idle.replace(false) {
            self.application.activate_action("restart", None);
        }
    }

    fn prepare_spare_window(self: &Rc<Self>, delay: Duration) {
        glib::timeout_add_local_once(
            delay,
            glib::clone!(
                #[weak(rename_to = service)]
                self,
                move || {
                    if service.spare.borrow().is_none() && service.stays_running() {
                        let window = service.build_window();
                        WidgetExt::realize(window.widget());
                        service.spare.replace(Some(window));
                    }
                }
            ),
        );
    }

    fn show(self: &Rc<Self>, locations: Locations, startup_id: Option<&str>) {
        let window = self.next_window();
        window.show_locations(locations);
        self.present(window, startup_id);
    }

    fn next_window(self: &Rc<Self>) -> Rc<Window> {
        let spare = self.spare.take();
        spare.unwrap_or_else(|| self.build_window())
    }

    fn present(self: &Rc<Self>, window: Rc<Window>, startup_id: Option<&str>) {
        let timer = self.idle.borrow_mut().window_opened();
        self.set_idle_timer(timer);
        window.present(startup_id);
        self.windows.borrow_mut().push(window);
        self.prepare_spare_window(SPARE_WINDOW_DELAY);
    }
}

fn handle_local_options(
    _: &gtk::Application,
    options: &glib::VariantDict,
) -> ControlFlow<glib::ExitCode> {
    if options.contains("version") {
        println!("raf {}", env!("CARGO_PKG_VERSION"));
        return ControlFlow::Break(glib::ExitCode::SUCCESS);
    }
    if options.contains("quit") {
        launcher::stop_running_service(APPLICATION_ID);
        return ControlFlow::Break(glib::ExitCode::SUCCESS);
    }
    let text = std::fs::read_to_string(config::config_file()).unwrap_or_default();
    renderer::restart_with(Config::read(&text).0.service.renderer);
    ControlFlow::Continue(())
}

pub fn run(arguments: &[OsString], as_service: bool) -> glib::ExitCode {
    if launcher::show_in_running_service(APPLICATION_ID, arguments) {
        return glib::ExitCode::SUCCESS;
    }
    // Before the file picker thread and the folder workers start, as GIO's
    // list of schemes is not safe to build from two threads at once.
    network::read_supported_schemes();
    let application = gtk::Application::builder()
        .application_id(APPLICATION_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    application.add_main_option(
        "version",
        glib::Char::from(b'v'),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Print the version and exit",
        None,
    );
    application.add_main_option(
        "quit",
        glib::Char::from(b'q'),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Stop the running service",
        None,
    );
    let (asked, calls) = async_channel::unbounded();
    application.connect_handle_local_options(move |application, options| {
        let next = handle_local_options(application, options);
        if next.is_continue() {
            file_chooser::start(asked.clone());
        }
        next
    });

    let service: Rc<OnceCell<Rc<Service>>> = Rc::default();
    application.connect_startup(glib::clone!(
        #[strong]
        service,
        move |application| {
            restart::adopt_children();
            let started = Service::start(application, as_service, calls.clone());
            for tabs in restart::take_reopen() {
                let (locations, seconds): (Locations, Vec<Option<gio::File>>) = tabs
                    .iter()
                    .map(|entry| match entry.split_once('|') {
                        Some((first, second)) => (
                            (gio::File::for_uri(first), Vec::new()),
                            Some(gio::File::for_uri(second)),
                        ),
                        None => ((gio::File::for_uri(entry), Vec::new()), None),
                    })
                    .unzip();
                started.show(locations, None);
                let shown = started.windows.borrow().last().cloned();
                if let Some(window) = shown {
                    window.split_tabs(seconds);
                }
            }
            let _ = service.set(started);
        }
    ));
    application.connect_activate(glib::clone!(
        #[strong]
        service,
        move |_| {
            if let Some(service) = service.get() {
                service.show(Vec::new(), None);
            }
        }
    ));
    application.connect_open(move |_, files, _| {
        if let Some(service) = service.get() {
            let locations = files
                .iter()
                .map(|file| (file.clone(), Vec::new()))
                .collect();
            service.show(locations, None);
        }
    });
    let code = if as_service {
        restart::wait_for_previous(APPLICATION_ID);
        let program = std::env::args().next().unwrap_or_else(|| "raf".to_string());
        application.run_with_args(&[program.as_str(), "--gapplication-service"])
    } else {
        application.run()
    };
    if restart::requested() {
        drop(application);
        restart::exec();
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_one_window_keeps_the_others() {
        let mut open = vec![Rc::new(1), Rc::new(2), Rc::new(3)];
        let first = Rc::downgrade(&open[0]);
        forget(&mut open, &first);
        assert_eq!(open.iter().map(|kept| **kept).collect::<Vec<_>>(), [2, 3]);
        assert!(first.upgrade().is_none());

        let last = Rc::downgrade(&open[1]);
        forget(&mut open, &last);
        assert_eq!(open.iter().map(|kept| **kept).collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn a_window_that_is_already_gone_changes_nothing() {
        let mut open = vec![Rc::new(1)];
        let gone = Rc::downgrade(&Rc::new(9));
        forget(&mut open, &gone);
        assert_eq!(open.len(), 1);
    }
}
