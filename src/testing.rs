//! What tests share. Nothing here or in any test may touch the user's own files, trash,
//! session bus or services.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use std::process::{Child, Stdio};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::config::Config;
use crate::folder::folders::FolderCache;
use crate::service::runtime::Runtime;
use crate::ui::window::Window;

const ROOT: &str = "RAF_TEST_ROOT";

/// Runs the test `name` of `module` again in a process of its own, whose home, settings, data,
/// trash and runtime folders are in a temporary folder and which has no session bus. GLib
/// reads those once per process, so a test cannot change them for itself.
///
/// Gives the temporary folder in that process. In the first one it checks that the test
/// passed there and gives `None`. `prepare` fills the folder and may change the environment.
pub fn isolated(
    module: &str,
    name: &str,
    prepare: impl FnOnce(&Path, &mut Command),
) -> Option<PathBuf> {
    if let Some(root) = std::env::var_os(ROOT).map(PathBuf::from) {
        for folder in [
            glib::home_dir(),
            glib::user_config_dir(),
            glib::user_data_dir(),
            glib::user_cache_dir(),
        ] {
            assert!(folder.starts_with(&root), "{} is real", folder.display());
        }
        return Some(root);
    }
    let root = tempfile::tempdir().unwrap();
    let inside = |name: &str| root.path().join(name);
    std::fs::create_dir(inside("run")).unwrap();
    let test = format!("{}::{name}", module.split_once("::").unwrap().1);
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test.as_str(), "--exact", "--nocapture", "--test-threads=1"])
        .env(ROOT, root.path())
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", inside("config"))
        .env("XDG_CONFIG_DIRS", inside("none"))
        .env("XDG_DATA_HOME", inside("data"))
        .env("XDG_DATA_DIRS", inside("none"))
        .env("XDG_STATE_HOME", inside("state"))
        .env("XDG_CACHE_HOME", inside("cache"))
        .env("XDG_RUNTIME_DIR", inside("run"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", inside("no-bus").display()),
        )
        .env("GIO_USE_VFS", "local")
        .env("GIO_USE_VOLUME_MONITOR", "unix")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("LANGUAGE")
        .env_remove("LC_ALL")
        .env("LANG", "C.UTF-8");
    prepare(root.path(), &mut command);
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test} failed in its child process:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

/// Runs `test` with a main loop of its own, as the window has.
pub fn with_loop(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context.with_thread_default(|| test(&context)).unwrap();
}

/// Runs the loop until `done`.
#[track_caller]
pub fn wait(context: &glib::MainContext, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < deadline, "nothing happened in 15 seconds");
        if !context.iteration(false) {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// Runs `test` on the default main loop, where idle and timeout callbacks run. Only for a
/// test that is alone in its process, as `isolated` ones are.
pub fn with_default_loop(test: impl FnOnce(&glib::MainContext)) {
    assert!(std::env::var_os(ROOT).is_some(), "use isolated first");
    let context = glib::MainContext::default();
    context.with_thread_default(|| test(&context)).unwrap();
}

/// An off-screen display, stopped when dropped. The first process owns it, so that it also
/// stops when GTK ends the test's process.
struct Display(Child);

impl Display {
    /// Starts one with its sockets in `root` and waits until it takes connections: GTK can
    /// only be started once, so the display must be there first.
    fn start(root: &Path) -> Self {
        let run = root.join("run");
        let server = Command::new("gtk4-broadwayd")
            .arg("--unixsocket")
            .arg(run.join("web"))
            .arg(":1")
            .env("XDG_RUNTIME_DIR", &run)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let display = Self(server);
        let deadline = Instant::now() + Duration::from_secs(10);
        let answers = || {
            std::fs::read_dir(&run).unwrap().flatten().any(|entry| {
                entry.file_name().to_string_lossy().starts_with("broadway")
                    && UnixStream::connect(entry.path()).is_ok()
            })
        };
        while !answers() {
            assert!(Instant::now() < deadline, "the display did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        display
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs `test` as `isolated` does, with a window on an off-screen display whose sockets are
/// in the temporary folder. The window shows `<root>/files`, which `prepare` fills.
/// Without `gtk4-broadwayd`, which comes with GTK, the test is skipped.
pub fn on_screen(
    module: &str,
    name: &str,
    prepare: impl FnOnce(&Path),
    test: impl FnOnce(&glib::MainContext, &Rc<Window>, &Path),
) {
    if glib::find_program_in_path("gtk4-broadwayd").is_none() {
        eprintln!("skipped: gtk4-broadwayd is not installed");
        return;
    }
    let mut display = None;
    let Some(root) = isolated(module, name, |root, command| {
        display = Some(Display::start(root));
        std::fs::create_dir(root.join("files")).unwrap();
        prepare(&root.join("files"));
        command
            .env("GDK_BACKEND", "broadway")
            .env("BROADWAY_DISPLAY", ":1")
            .env("GSK_RENDERER", "cairo")
            .env("GTK_A11Y", "none");
    }) else {
        return;
    };
    gtk::init().unwrap();
    with_default_loop(|context| {
        let (sender, messages) = async_channel::unbounded();
        let runtime = Rc::new(Runtime::new(
            Config::read("").0,
            FolderCache::new(10, 10_000, sender),
            gio::File::for_path(&root),
        ));
        let pump = Rc::clone(&runtime);
        glib::spawn_future_local(async move {
            while let Ok(message) = messages.recv().await {
                pump.folders.handle(message);
            }
        });
        let application = gtk::Application::new(None::<&str>, gio::ApplicationFlags::NON_UNIQUE);
        application.register(gio::Cancellable::NONE).unwrap();
        let window = Window::new(&application, &runtime);
        let files = root.join("files");
        window.show_locations(vec![(gio::File::for_path(&files), Vec::new())]);
        window.present(None);
        let tab = window.current_tab().unwrap();
        wait(context, || !tab.is_loading());
        tab.request_focus();
        test(context, &window, &files);
    });
}

/// Runs a window action, as its key or menu item does.
pub fn act(window: &Window, action: &str) {
    WidgetExt::activate_action(window.widget(), &format!("win.{action}"), None).unwrap();
}

/// The first widget of type `T` under `root` that `wanted` accepts.
pub fn find<T: IsA<gtk::Widget>>(root: &gtk::Widget, wanted: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(found) = root.downcast_ref::<T>().filter(|found| wanted(found)) {
        return Some(found.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find(&widget, wanted) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

/// Waits for the dialog titled `title`.
pub fn dialog(context: &glib::MainContext, title: &str) -> gtk::Window {
    let open = || {
        gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
            .find(|window| window.is_visible() && window.title().as_deref() == Some(title))
    };
    wait(context, || open().is_some());
    open().unwrap()
}

pub fn press(dialog: &gtk::Window, label: &str) {
    find::<gtk::Button>(dialog.upcast_ref(), &|button| {
        button.label().as_deref() == Some(label)
    })
    .unwrap_or_else(|| panic!("no button {label}"))
    .emit_clicked();
}
