use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{fill, tr, tr_n};
use crate::ui::menus;

/// The tallest the list of apps grows before it scrolls.
const LIST_HEIGHT: i32 = 360;

/// What the menu opens: the files and their content types.
pub struct Chosen {
    pub files: Vec<gio::File>,
    pub types: Vec<String>,
}

/// Called with a message when an app could not be started.
pub type Failed = Rc<dyn Fn(String)>;

/// The ids that every list holds, in the order of the first list.
fn shared(lists: &[Vec<String>]) -> Vec<&str> {
    let Some((first, rest)) = lists.split_first() else {
        return Vec::new();
    };
    let mut kept: Vec<&str> = Vec::new();
    for id in first {
        if !kept.contains(&id.as_str()) && rest.iter().all(|list| list.contains(id)) {
            kept.push(id);
        }
    }
    kept
}

fn key(app: &gio::AppInfo) -> String {
    app.id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| app.name().to_string())
}

fn distinct(types: &[String]) -> Vec<&str> {
    let mut kept: Vec<&str> = Vec::new();
    for name in types {
        if !kept.contains(&name.as_str()) {
            kept.push(name);
        }
    }
    kept
}

/// The installed apps registered for `name`: its default app, then the ones that name the type
/// itself, then the ones that name a broader type it belongs to, each once.
///
/// `NoDisplay` is not a reason to leave an app out: it only keeps an app out of the
/// applications menu, and many apps set it on an entry that is only there to open files.
/// An app whose command has no place for the file is, as it could not get the file.
fn for_type(name: &str) -> Vec<gio::AppInfo> {
    let mut apps: Vec<gio::AppInfo> = Vec::new();
    let found = gio::AppInfo::default_for_type(name, false)
        .into_iter()
        .chain(gio::AppInfo::recommended_for_type(name))
        .chain(gio::AppInfo::fallback_for_type(name));
    for app in found {
        if desktop::offered_here(&app)
            && takes_files(&app)
            && !apps.iter().any(|kept| key(kept) == key(&app))
        {
            apps.push(app);
        }
    }
    apps
}

/// The apps that can open every chosen type, the default one for the first type first.
pub fn recommended(types: &[String]) -> Vec<gio::AppInfo> {
    let types = distinct(types);
    let Some(first) = types.first() else {
        return Vec::new();
    };
    let leading = for_type(first);
    let lists: Vec<Vec<String>> = std::iter::once(leading.iter().map(key).collect())
        .chain(
            types[1..]
                .iter()
                .map(|name| for_type(name).iter().map(key).collect()),
        )
        .collect();
    shared(&lists)
        .into_iter()
        .filter_map(|id| leading.iter().find(|app| key(app) == id).cloned())
        .collect()
}

/// Whether `app` takes the files it opens: its command has a place for a file or a URI.
///
/// GIO adds the file to the end of a command without one, and an app such as
/// `protontricks --no-term --gui` then reads it as a wrong argument and exits.
fn takes_files(app: &gio::AppInfo) -> bool {
    app.supports_files() || app.supports_uris()
}

/// Every installed app a menu would show that takes files, by name, without the ones in
/// `left_out`.
fn others(left_out: &[gio::AppInfo]) -> Vec<gio::AppInfo> {
    let skipped: Vec<String> = left_out.iter().map(key).collect();
    let mut apps: Vec<(String, gio::AppInfo)> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show() && takes_files(app) && !skipped.contains(&key(app)))
        .map(|app| (app.name().to_lowercase(), app))
        .collect();
    apps.sort_by(|a, b| a.0.cmp(&b.0));
    apps.dedup_by(|a, b| key(&a.1) == key(&b.1));
    apps.into_iter().map(|(_, app)| app).collect()
}

/// Whether `app` matches a search: every word of `typed` is in its name, description or id.
fn matches(app: &gio::AppInfo, typed: &str) -> bool {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return true;
    }
    let mut text = app.name().to_lowercase();
    if let Some(description) = app.description() {
        text.push(' ');
        text.push_str(&description.to_lowercase());
    }
    text.push(' ');
    text.push_str(&key(app).to_lowercase());
    words.iter().all(|word| text.contains(word.as_str()))
}

/// How long after its start an app that ends with an error is reported.
const QUICK_EXIT: Duration = Duration::from_secs(3);

/// Whether an app that ended with `wait_status` after `running_for` closed with an error
/// worth a notice. A clean exit is not: an app that hands the file to a copy of itself that
/// is already running exits at once with status 0.
fn closed_with_error(wait_status: i32, running_for: Duration) -> bool {
    // A wait status says a clean exit when the low 7 bits (no signal) and the exit code in
    // the next byte are both zero.
    let clean = wait_status & 0x7f == 0 && (wait_status >> 8) & 0xff == 0;
    running_for <= QUICK_EXIT && !clean
}

/// Reaps `pids`, one app started once per file, and reports through `failed`, once, when one
/// of them ends with an error soon after its start.
fn watch(pids: Vec<glib::Pid>, app_name: String, failed: Failed) {
    let started = Instant::now();
    let reported = Rc::new(Cell::new(false));
    for pid in pids {
        let app_name = app_name.clone();
        let failed = Rc::clone(&failed);
        let reported = Rc::clone(&reported);
        glib::child_watch_add_local(pid, move |_, wait_status| {
            if closed_with_error(wait_status, started.elapsed()) && !reported.replace(true) {
                failed(fill(
                    tr("{app} closed with an error"),
                    &[("app", &app_name)],
                ));
            }
        });
    }
}

/// Opens `files` in `app`, reporting a failure through `failed`.
pub fn launch(app: &gio::AppInfo, files: &[gio::File], failed: Failed) {
    let launch_context = gdk::Display::default().map(|display| display.app_launch_context());
    if let Some(context) = &launch_context {
        crate::service::renderer::restore_launch_environment(context);
        crate::service::scope::watch_launches(context);
    }
    launch_in(app, files, launch_context, failed);
}

fn launch_in(
    app: &gio::AppInfo,
    files: &[gio::File],
    launch_context: Option<gdk::AppLaunchContext>,
    failed: Failed,
) {
    let uris: Vec<String> = files.iter().map(|file| file.uri().to_string()).collect();
    let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
    let app_name = app.name().to_string();
    let name = match files {
        [file] => file
            .basename()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.uri().to_string()),
        _ => fill(
            tr_n("{count} item", "{count} items", files.len() as u64),
            &[("count", &files.len().to_string())],
        ),
    };
    let could_not_open = move |error: glib::Error| {
        fill(
            tr("Could not open {name} with {app}: {reason}"),
            &[
                ("name", &name),
                ("app", &app_name),
                ("reason", &error.message()),
            ],
        )
    };
    if desktop::spawned(app) {
        let context: gio::AppLaunchContext = match launch_context {
            Some(context) => context.upcast(),
            None => gio::AppLaunchContext::new(),
        };
        let (pids, started) = desktop::spawn_unreaped(app, &uris, &context);
        if let Err(error) = started {
            failed(could_not_open(error));
        }
        watch(pids, app.name().to_string(), failed);
        return;
    }
    app.launch_uris_async(
        &uris,
        launch_context.as_ref(),
        gio::Cancellable::NONE,
        move |outcome| {
            if let Err(error) = outcome {
                failed(could_not_open(error));
            }
        },
    );
}

/// What the generic `gio::AppInfo` does not offer of a desktop file's app: the gtk-rs crates
/// moved `GDesktopAppInfo` out of `gio`, while GIO itself still exports these functions.
mod desktop {
    use std::cell::RefCell;
    use std::ffi::{CString, c_char, c_void};
    use std::rc::Rc;

    use gtk::gio;
    use gtk::glib;
    use gtk::glib::translate::{ToGlibPtr, from_glib_full};
    use gtk::prelude::*;

    unsafe extern "C" {
        fn g_desktop_app_info_get_is_hidden(info: *mut c_void) -> glib::ffi::gboolean;
        fn g_desktop_app_info_get_show_in(
            info: *mut c_void,
            desktop_env: *const c_char,
        ) -> glib::ffi::gboolean;
        fn g_desktop_app_info_get_boolean(
            info: *mut c_void,
            key: *const c_char,
        ) -> glib::ffi::gboolean;
        fn g_desktop_app_info_launch_uris_as_manager(
            info: *mut c_void,
            uris: *mut glib::ffi::GList,
            launch_context: *mut gio::ffi::GAppLaunchContext,
            spawn_flags: glib::ffi::GSpawnFlags,
            user_setup: Option<unsafe extern "C" fn(glib::ffi::gpointer)>,
            user_setup_data: glib::ffi::gpointer,
            pid_callback: Option<
                unsafe extern "C" fn(*mut c_void, glib::ffi::GPid, glib::ffi::gpointer),
            >,
            pid_callback_data: glib::ffi::gpointer,
            error: *mut *mut glib::ffi::GError,
        ) -> glib::ffi::gboolean;
    }

    /// `app` as a `GDesktopAppInfo`, when it is one.
    fn info(app: &gio::AppInfo) -> Option<*mut c_void> {
        let desktop = glib::Type::from_name("GDesktopAppInfo")?;
        app.type_()
            .is_a(desktop)
            .then(|| app.as_ptr().cast::<c_void>())
    }

    fn flag(app: &gio::AppInfo, key: &str) -> bool {
        let Some(info) = info(app) else {
            return false;
        };
        let key = CString::new(key).expect("a desktop file key has no NUL");
        // SAFETY: `info` is a live GDesktopAppInfo borrowed from `app`, `key` outlives the call.
        unsafe { g_desktop_app_info_get_boolean(info, key.as_ptr()) != 0 }
    }

    /// Whether `app` may be offered here: not deleted with `Hidden`, and not kept to other
    /// desktops with `OnlyShowIn` or `NotShowIn`. Apps that are not desktop files always are.
    pub fn offered_here(app: &gio::AppInfo) -> bool {
        let Some(info) = info(app) else {
            return true;
        };
        // SAFETY: `info` is a live GDesktopAppInfo borrowed from `app`; a null desktop means
        // the ones in XDG_CURRENT_DESKTOP.
        unsafe {
            g_desktop_app_info_get_is_hidden(info) == 0
                && g_desktop_app_info_get_show_in(info, std::ptr::null()) != 0
        }
    }

    /// Whether GIO starts `app` as a process of its own, so that its exit can be watched.
    /// D-Bus activated apps have no process of ours, and apps in a terminal may be started
    /// over D-Bus by the terminal; those keep the plain launch, which reports D-Bus errors.
    pub fn spawned(app: &gio::AppInfo) -> bool {
        info(app).is_some() && !flag(app, "DBusActivatable") && !flag(app, "Terminal")
    }

    /// Starts `app` on `uris` and returns its processes, which the caller must reap, also
    /// when it fails: GIO starts an app that takes one file at a time once per file, and a
    /// later start can fail after earlier ones ran.
    ///
    /// WHY not `launch_uris_async` and the pid of the context's `launched` signal: without
    /// G_SPAWN_DO_NOT_REAP_CHILD GLib forks twice, reaps the middle process itself and hands
    /// out the pid of the grandchild, which is not ours, so its exit status cannot be read and
    /// a child watch on it fails. Here GIO spawns the app as our own child instead, and the
    /// caller's child watch both reads its status and reaps it. The pid still comes from
    /// `launched`, which GIO emits with it before this returns.
    pub fn spawn_unreaped(
        app: &gio::AppInfo,
        uris: &[&str],
        context: &gio::AppLaunchContext,
    ) -> (Vec<glib::Pid>, Result<(), glib::Error>) {
        let Some(info) = info(app) else {
            return (Vec::new(), Ok(()));
        };
        let pids: Rc<RefCell<Vec<glib::Pid>>> = Rc::default();
        let seen = Rc::clone(&pids);
        let handler = context.connect_launched(move |_, _, platform_data| {
            if let Ok(Some(found)) =
                glib::VariantDict::new(Some(platform_data)).lookup::<i32>("pid")
                && found > 0
            {
                seen.borrow_mut().push(glib::Pid(found));
            }
        });
        let uris: Vec<CString> = uris
            .iter()
            .map(|uri| CString::new(*uri).expect("a URI has no NUL"))
            .collect();
        let mut list: *mut glib::ffi::GList = std::ptr::null_mut();
        let mut error: *mut glib::ffi::GError = std::ptr::null_mut();
        // SAFETY: `info` is a live GDesktopAppInfo borrowed from `app`. The list only borrows
        // the strings in `uris`, which outlive it; GIO copies what it keeps, and the list
        // cells are freed here without their data.
        let started = unsafe {
            for uri in uris.iter().rev() {
                list = glib::ffi::g_list_prepend(list, uri.as_ptr() as glib::ffi::gpointer);
            }
            let started = g_desktop_app_info_launch_uris_as_manager(
                info,
                list,
                context.to_glib_none().0,
                glib::ffi::G_SPAWN_SEARCH_PATH | glib::ffi::G_SPAWN_DO_NOT_REAP_CHILD,
                None,
                std::ptr::null_mut(),
                None,
                std::ptr::null_mut(),
                &mut error,
            );
            glib::ffi::g_list_free(list);
            started
        };
        context.disconnect(handler);
        let started = if started == 0 {
            if error.is_null() {
                Err(glib::Error::new(gio::IOErrorEnum::Failed, "launch failed"))
            } else {
                // SAFETY: GIO set `error` when it returned false, and hands it over.
                Err(unsafe { from_glib_full(error) })
            }
        } else {
            Ok(())
        };
        (pids.take(), started)
    }
}

fn app_row(app: &gio::AppInfo) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let image = match app.icon() {
        Some(icon) => gtk::Image::from_gicon(&icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    image.set_pixel_size(16);
    let text = gtk::Label::new(Some(&app.name()));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(36);
    row.append(&image);
    row.append(&text);
    if let Some(description) = app.description() {
        row.set_tooltip_text(Some(&description));
    }
    row
}

fn scroller(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_propagate_natural_width(true);
    scroller.set_max_content_height(LIST_HEIGHT);
    scroller.set_child(Some(child));
    scroller
}

/// The pages of the "Open with" menu.
///
/// It holds the menu's widgets weakly: the buttons it makes keep it alive, and they must not
/// keep the menu alive in turn.
pub struct Pages {
    pub stack: glib::WeakRef<gtk::Stack>,
    pub popover: glib::WeakRef<gtk::Popover>,
    pub failed: Failed,
}

impl Pages {
    fn back(&self, title: &str, to: &'static str) -> gtk::Button {
        let back = menus::link(title, "pan-start-symbolic", true);
        let stack = self.stack.clone();
        back.connect_clicked(move |_| {
            if let Some(stack) = stack.upgrade() {
                stack.set_visible_child_name(to);
            }
        });
        back
    }

    fn app_button(&self, app: &gio::AppInfo, files: &Rc<Vec<gio::File>>) -> gtk::Button {
        let button = gtk::Button::new();
        button.set_has_frame(false);
        button.set_child(Some(&app_row(app)));
        let app = app.clone();
        let files = Rc::clone(files);
        let popover = self.popover.clone();
        let failed = Rc::clone(&self.failed);
        button.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            launch(&app, &files, Rc::clone(&failed));
        });
        button
    }

    /// Adds the pages to the stack and returns the row that opens them from the main page.
    pub fn add(self, chosen: Chosen) -> Option<gtk::Button> {
        let stack = self.stack.upgrade()?;
        let files = Rc::new(chosen.files);
        let suggested = recommended(&chosen.types);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 2);
        page.append(&self.back(tr("Open with"), "main"));
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for app in &suggested {
            list.append(&self.app_button(app, &files));
        }
        if suggested.is_empty() {
            let none = gtk::Label::new(Some(tr("No suggested app for this selection")));
            none.set_xalign(0.0);
            none.add_css_class("raf-menu-note");
            list.append(&none);
        }
        page.append(&scroller(&list));
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let other = menus::link(tr("Other app…"), "pan-end-symbolic", false);
        page.append(&other);
        stack.add_named(&page, Some("open-with"));

        let rest = gtk::Box::new(gtk::Orientation::Vertical, 2);
        rest.append(&self.back(tr("Other app…"), "open-with"));
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr("Search apps")));
        search.update_property(&[gtk::accessible::Property::Label(tr("Search apps"))]);
        search.add_css_class("raf-archive-name");
        rest.append(&search);
        rest.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let found = gtk::Box::new(gtk::Orientation::Vertical, 2);
        rest.append(&scroller(&found));
        stack.add_named(&rest, Some("other-apps"));

        // Listing every installed app waits until it is asked for.
        let rows: Rc<RefCell<Vec<(gio::AppInfo, gtk::Button)>>> = Rc::default();
        let filled = Cell::new(false);
        let filling = Rc::clone(&rows);
        let found = found.downgrade();
        let focus = search.downgrade();
        let pages = self;
        other.connect_clicked(move |_| {
            let (Some(found), Some(stack)) = (found.upgrade(), pages.stack.upgrade()) else {
                return;
            };
            if !filled.replace(true) {
                for app in others(&suggested) {
                    let button = pages.app_button(&app, &files);
                    found.append(&button);
                    filling.borrow_mut().push((app, button));
                }
            }
            stack.set_visible_child_name("other-apps");
            if let Some(search) = focus.upgrade() {
                search.grab_focus();
            }
        });
        let filtering = Rc::clone(&rows);
        search.connect_search_changed(move |search| {
            let typed = search.text();
            for (app, button) in filtering.borrow().iter() {
                button.set_visible(matches(app, &typed));
            }
        });
        search.connect_activate(move |_| {
            let shown = rows
                .borrow()
                .iter()
                .find(|(_, button)| button.is_visible())
                .map(|(_, button)| button.clone());
            if let Some(button) = shown {
                button.emit_clicked();
            }
        });

        let open = menus::link(tr("Open with"), "pan-end-symbolic", false);
        let stack = stack.downgrade();
        open.connect_clicked(move |_| {
            if let Some(stack) = stack.upgrade() {
                stack.set_visible_child_name("open-with");
            }
        });
        Some(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn shared_keeps_the_first_order() {
        let lists = vec![
            ids(&["gimp.desktop", "eog.desktop", "krita.desktop"]),
            ids(&["krita.desktop", "gimp.desktop"]),
        ];
        assert_eq!(shared(&lists), vec!["gimp.desktop", "krita.desktop"]);
    }

    #[test]
    fn shared_drops_repeats() {
        let lists = vec![ids(&["eog.desktop", "gimp.desktop", "eog.desktop"])];
        assert_eq!(shared(&lists), vec!["eog.desktop", "gimp.desktop"]);
    }

    #[test]
    fn shared_of_nothing_is_empty() {
        assert!(shared(&[]).is_empty());
        let lists = vec![ids(&["a.desktop"]), ids(&[])];
        assert!(shared(&lists).is_empty());
    }

    #[test]
    fn distinct_types_keep_order() {
        let types = ids(&["image/png", "image/jpeg", "image/png"]);
        assert_eq!(distinct(&types), vec!["image/png", "image/jpeg"]);
    }

    #[test]
    fn an_error_soon_after_the_start_is_reported() {
        let exited = |code: i32| code << 8;
        assert!(closed_with_error(exited(1), Duration::from_millis(200)));
        assert!(closed_with_error(exited(2), QUICK_EXIT));
        // Killed by SIGSEGV.
        assert!(closed_with_error(11, Duration::from_secs(1)));
    }

    #[test]
    fn a_clean_exit_or_a_late_error_is_not_reported() {
        let exited = |code: i32| code << 8;
        assert!(!closed_with_error(exited(0), Duration::from_millis(10)));
        assert!(!closed_with_error(
            exited(1),
            QUICK_EXIT + Duration::from_millis(1)
        ));
        assert!(!closed_with_error(exited(1), Duration::from_secs(600)));
    }

    /// The desktop files, MIME data and default apps of the GIO tests, under a temporary
    /// XDG_DATA_HOME ("data") and XDG_CONFIG_HOME ("config").
    const INSTALLED: &[(&str, &str)] = &[
        (
            "data/applications/raf-viewer.desktop",
            "[Desktop Entry]\nType=Application\nName=Viewer\nExec=true %U\n\
             MimeType=application/x-raf-test;application/x-raf-second;\n",
        ),
        (
            "data/applications/raf-handler.desktop",
            "[Desktop Entry]\nType=Application\nName=Handler Only\nExec=true %f\n\
             NoDisplay=true\nMimeType=application/x-raf-test;\n",
        ),
        (
            "data/applications/raf-default.desktop",
            "[Desktop Entry]\nType=Application\nName=Zeta Default\nExec=true %F\n\
             MimeType=application/x-raf-test;application/x-raf-second;\n",
        ),
        (
            "data/applications/raf-elsewhere.desktop",
            "[Desktop Entry]\nType=Application\nName=Elsewhere\nExec=true %f\n\
             OnlyShowIn=OtherDesktop;\nMimeType=application/x-raf-test;\n",
        ),
        (
            "data/applications/raf-not-here.desktop",
            "[Desktop Entry]\nType=Application\nName=Not Here\nExec=true %f\n\
             NotShowIn=RafTest;\nMimeType=application/x-raf-test;\n",
        ),
        (
            "data/applications/raf-deleted.desktop",
            "[Desktop Entry]\nType=Application\nName=Deleted\nExec=true %f\n\
             Hidden=true\nMimeType=application/x-raf-test;\n",
        ),
        (
            "data/applications/raf-child-only.desktop",
            "[Desktop Entry]\nType=Application\nName=Child Only\nExec=true %f\n\
             MimeType=application/x-raf-child;\n",
        ),
        (
            "data/applications/raf-no-file.desktop",
            "[Desktop Entry]\nType=Application\nName=No File\nExec=true --gui\n",
        ),
        (
            "data/applications/raf-no-file-for-type.desktop",
            "[Desktop Entry]\nType=Application\nName=No File For Type\nExec=true --gui\n\
             MimeType=application/x-raf-test;\n",
        ),
        (
            "data/applications/raf-menu.desktop",
            "[Desktop Entry]\nType=Application\nName=Menu App\nExec=true %u\n",
        ),
        (
            "data/applications/raf-fails.desktop",
            "[Desktop Entry]\nType=Application\nName=Fails\nExec=false %f\n",
        ),
        (
            // What update-desktop-database writes from the MimeType lines above; GIO reads
            // the types of the apps from here.
            "data/applications/mimeinfo.cache",
            "[MIME Cache]\n\
             application/x-raf-test=raf-handler.desktop;raf-elsewhere.desktop;\
             raf-not-here.desktop;raf-deleted.desktop;raf-viewer.desktop;raf-default.desktop;\
             raf-no-file-for-type.desktop;\n\
             application/x-raf-second=raf-viewer.desktop;raf-default.desktop;\n\
             application/x-raf-child=raf-child-only.desktop;\n",
        ),
        (
            "data/mime/subclasses",
            "application/x-raf-child application/x-raf-test\n",
        ),
        (
            "config/mimeapps.list",
            "[Default Applications]\napplication/x-raf-test=raf-default.desktop;\n\n\
             [Added Associations]\n\
             application/x-raf-test=raf-default.desktop;raf-viewer.desktop;\n",
        ),
    ];

    const CHILD: &str = "RAF_OPEN_WITH_TEST_CHILD";

    /// Whether to run the body of the GIO test `name` in this process.
    ///
    /// GIO reads the XDG folders and the installed apps once per process, so the test runs
    /// again in a child process that sees only the apps of [`INSTALLED`]; this process only
    /// checks that it passed.
    fn in_child_gio(name: &str) -> bool {
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let root = tempfile::tempdir().unwrap();
        for (path, text) in INSTALLED {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!("{module}::{name}");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_DATA_DIRS", root.path().join("none"))
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_CONFIG_DIRS", root.path().join("none"))
            .env("XDG_CURRENT_DESKTOP", "RafTest")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", root.path().join("no-bus").display()),
            )
            .env_remove("LANGUAGE")
            .env_remove("LC_ALL")
            .env("LANG", "C.UTF-8")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{test} failed in its child process:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    fn names(apps: &[gio::AppInfo]) -> Vec<String> {
        apps.iter().map(key).collect()
    }

    fn of(types: &[&str]) -> Vec<String> {
        names(&recommended(&ids(types)))
    }

    #[test]
    fn apps_kept_out_of_menus_are_suggested() {
        if !in_child_gio("apps_kept_out_of_menus_are_suggested") {
            return;
        }
        assert!(of(&["application/x-raf-test"]).contains(&"raf-handler.desktop".to_string()));
    }

    #[test]
    fn apps_for_other_desktops_are_not_suggested() {
        if !in_child_gio("apps_for_other_desktops_are_not_suggested") {
            return;
        }
        let suggested = of(&["application/x-raf-test"]);
        for left_out in [
            "raf-elsewhere.desktop",
            "raf-not-here.desktop",
            "raf-deleted.desktop",
        ] {
            assert!(!suggested.contains(&left_out.to_string()), "{suggested:?}");
        }
    }

    #[test]
    fn apps_that_cannot_take_the_file_are_not_suggested() {
        if !in_child_gio("apps_that_cannot_take_the_file_are_not_suggested") {
            return;
        }
        let suggested = of(&["application/x-raf-test"]);
        assert!(
            !suggested.contains(&"raf-no-file-for-type.desktop".to_string()),
            "{suggested:?}"
        );
    }

    #[test]
    fn the_default_app_comes_first_and_none_twice() {
        if !in_child_gio("the_default_app_comes_first_and_none_twice") {
            return;
        }
        assert_eq!(
            of(&["application/x-raf-test"]),
            vec![
                "raf-default.desktop",
                "raf-viewer.desktop",
                "raf-handler.desktop"
            ]
        );
    }

    #[test]
    fn apps_for_a_broader_type_come_after_the_type_own() {
        if !in_child_gio("apps_for_a_broader_type_come_after_the_type_own") {
            return;
        }
        let suggested = of(&["application/x-raf-child"]);
        assert_eq!(
            suggested.first().map(String::as_str),
            Some("raf-child-only.desktop")
        );
        assert!(
            suggested.contains(&"raf-handler.desktop".to_string()),
            "{suggested:?}"
        );
    }

    #[test]
    fn several_types_suggest_the_apps_that_open_all() {
        if !in_child_gio("several_types_suggest_the_apps_that_open_all") {
            return;
        }
        assert_eq!(
            of(&["application/x-raf-test", "application/x-raf-second"]),
            vec!["raf-default.desktop", "raf-viewer.desktop"]
        );
    }

    #[test]
    fn other_apps_take_files() {
        if !in_child_gio("other_apps_take_files") {
            return;
        }
        let listed = names(&others(&[]));
        assert!(
            listed.contains(&"raf-menu.desktop".to_string()),
            "{listed:?}"
        );
        assert!(
            !listed.contains(&"raf-no-file.desktop".to_string()),
            "{listed:?}"
        );
        assert!(
            !listed.contains(&"raf-handler.desktop".to_string()),
            "{listed:?}"
        );
    }

    /// Launches the installed app `id` on a file and returns the notices within `wait`.
    fn notices_of(id: &str, wait: Duration) -> Vec<String> {
        let app = gio::AppInfo::all()
            .into_iter()
            .find(|app| key(app) == id)
            .unwrap();
        let shown: Rc<RefCell<Vec<String>>> = Rc::default();
        let main_loop = glib::MainLoop::new(None, false);
        let showing = Rc::clone(&shown);
        let quit = main_loop.clone();
        launch_in(
            &app,
            &[gio::File::for_path("/tmp/raf-open-with-test.txt")],
            None,
            Rc::new(move |notice| {
                showing.borrow_mut().push(notice);
                quit.quit();
            }),
        );
        let quit = main_loop.clone();
        glib::timeout_add_local_once(wait, move || quit.quit());
        main_loop.run();
        shown.take()
    }

    #[test]
    fn an_app_that_closes_with_an_error_is_reported() {
        if !in_child_gio("an_app_that_closes_with_an_error_is_reported") {
            return;
        }
        assert_eq!(
            notices_of("raf-fails.desktop", Duration::from_secs(10)),
            vec!["Fails closed with an error"]
        );
    }

    #[test]
    fn an_app_that_exits_cleanly_is_not_reported() {
        if !in_child_gio("an_app_that_exits_cleanly_is_not_reported") {
            return;
        }
        assert!(notices_of("raf-handler.desktop", Duration::from_millis(1500)).is_empty());
    }
}
