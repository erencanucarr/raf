//! Puts the apps Raf starts into systemd scopes of their own.
//!
//! WHY: a started app stays in the cgroup of the process that started it; forking twice does
//! not leave it. When Raf runs as `raf.service`, systemd stops a unit by killing everything in
//! its cgroup (KillMode=control-group), so `raf quit`, the restart after `raf update` and
//! `systemctl --user restart raf` would close every app opened from Raf. GNOME Shell, KIO
//! and other launchers move each app into a transient `app-<launcher>-<id>-<n>.scope`, as the
//! systemd desktop environment convention asks, and Raf does the same. The app keeps its
//! parent, so child watches that read its exit status and reap it keep working.
//!
//! The move is asked for after the start and without waiting for it, so a process the app
//! starts in its first moments may stay behind; the launchers above accept the same race.
//! Without a systemd user manager, or when the app is already gone, nothing happens.

use std::sync::atomic::{AtomicBool, Ordering};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::diagnostics::log;

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// The longest escaped id kept in a unit name; systemd allows 255 bytes in all.
const LONGEST_ID: usize = 200;

/// Set after the first failed move is logged, so a system without a systemd user manager
/// does not log each app it starts.
static FAILURE_LOGGED: AtomicBool = AtomicBool::new(false);

/// `text` escaped as `systemd-escape` does: letters, digits, `:`, `_` and `.` stay, except
/// a leading `.`; `/` becomes `-`; every other byte becomes `\xNN`.
pub fn escape(text: &str) -> String {
    let mut escaped = String::new();
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'/' => escaped.push('-'),
            b'.' if index == 0 => escaped.push_str("\\x2e"),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => {
                escaped.push(byte as char)
            }
            _ => escaped.push_str(&format!("\\x{byte:02x}")),
        }
    }
    escaped
}

/// The name of the scope for the app `app_id`, such as `org.kde.okular.desktop`, started as
/// `pid`: `app-raf-<escaped id>-<pid>.scope`.
pub fn unit_name(app_id: &str, pid: u32) -> String {
    let id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
    let mut escaped = escape(if id.is_empty() { "app" } else { id });
    if escaped.len() > LONGEST_ID {
        let mut end = LONGEST_ID;
        // Never cut a `\xNN` in half.
        while let Some(found) = escaped[..end].rfind('\\').filter(|at| end - at < 4) {
            end = found;
        }
        escaped.truncate(end);
    }
    format!("app-raf-{escaped}-{pid}.scope")
}

/// The parameters of StartTransientUnit that make `unit` a scope holding `pid`.
pub fn parameters(unit: &str, pid: u32, description: &str) -> glib::Variant {
    let properties: Vec<(String, glib::Variant)> = vec![
        ("PIDs".into(), vec![pid].to_variant()),
        ("CollectMode".into(), "inactive-or-failed".to_variant()),
        ("Slice".into(), "app.slice".to_variant()),
        ("Description".into(), description.to_variant()),
    ];
    let auxiliary: Vec<(String, Vec<(String, glib::Variant)>)> = Vec::new();
    (unit.to_string(), "fail".to_string(), properties, auxiliary).to_variant()
}

fn failed(unit: &str, reason: &dyn std::fmt::Display) {
    if !FAILURE_LOGGED.swap(true, Ordering::Relaxed) {
        log::info(
            "launch",
            "cannot start the app in a scope of its own; it stops with Raf",
            &[("unit", &unit), ("reason", reason)],
        );
    }
}

/// Asks the systemd user manager to move `pid`, the app `app_id` called `name`, into a scope
/// of its own, and returns at once. Callable from any thread.
pub fn move_to_own_scope(pid: u32, app_id: &str, name: &str) {
    if pid == 0 {
        return;
    }
    let unit = unit_name(app_id, pid);
    let description = format!("{name} started by Raf");
    glib::MainContext::default().invoke(move || {
        gio::bus_get(
            gio::BusType::Session,
            gio::Cancellable::NONE,
            move |bus| match bus {
                Ok(bus) => {
                    let parameters = parameters(&unit, pid, &description);
                    bus.call(
                        Some(SYSTEMD),
                        SYSTEMD_PATH,
                        MANAGER,
                        "StartTransientUnit",
                        Some(&parameters),
                        None,
                        gio::DBusCallFlags::NO_AUTO_START,
                        -1,
                        gio::Cancellable::NONE,
                        move |reply| {
                            if let Err(error) = reply {
                                failed(&unit, &error);
                            }
                        },
                    );
                }
                Err(error) => failed(&unit, &error),
            },
        );
    });
}

/// A launch context that moves each app GIO starts through it into a scope of its own.
pub fn watch_launches(context: &impl IsA<gio::AppLaunchContext>) {
    context.connect_launched(|_, app, platform_data| {
        let pid = glib::VariantDict::new(Some(platform_data))
            .lookup::<i32>("pid")
            .ok()
            .flatten()
            .unwrap_or(0);
        if let Ok(pid) = u32::try_from(pid) {
            let id = app
                .id()
                .map(|id| id.to_string())
                .unwrap_or_else(|| app.name().to_string());
            move_to_own_scope(pid, &id, &app.name());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_escaped_like_systemd_escape() {
        assert_eq!(escape("org.kde.okular"), "org.kde.okular");
        assert_eq!(escape("wine"), "wine");
        assert_eq!(
            escape("io.github.Faugus.faugus-launcher.shortcut"),
            "io.github.Faugus.faugus\\x2dlauncher.shortcut"
        );
        assert_eq!(escape(".hidden"), "\\x2ehidden");
        assert_eq!(escape("a b/c"), "a\\x20b-c");
        assert_eq!(escape("ü"), "\\xc3\\xbc");
    }

    #[test]
    fn unit_names_follow_the_desktop_convention() {
        assert_eq!(
            unit_name("org.kde.okular.desktop", 4242),
            "app-raf-org.kde.okular-4242.scope"
        );
        assert_eq!(unit_name("kitty", 7), "app-raf-kitty-7.scope");
        assert_eq!(unit_name(".desktop", 7), "app-raf-app-7.scope");
        let long = unit_name(&"é".repeat(200), 1);
        assert!(long.len() <= 255, "{long}");
        let id = long
            .strip_prefix("app-raf-")
            .unwrap()
            .strip_suffix("-1.scope")
            .unwrap();
        assert_eq!(id.len() % 4, 0, "a \\xNN was cut: {id}");
    }

    #[test]
    fn the_parameters_have_the_signature_systemd_wants() {
        let parameters = parameters("app-raf-x-1.scope", 1, "X started by Raf");
        assert_eq!(parameters.type_().as_str(), "(ssa(sv)a(sa(sv)))");
        let properties = parameters.child_value(2);
        assert_eq!(
            properties
                .child_value(0)
                .child_value(1)
                .as_variant()
                .unwrap()
                .type_()
                .as_str(),
            "au"
        );
    }

    /// Needs a systemd user manager on the session bus, and skips without one. It creates a
    /// transient scope holding a `sleep` and removes it by ending the `sleep`.
    #[test]
    fn a_started_process_moves_into_its_scope() {
        let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
            eprintln!("skipped: no session bus");
            return;
        };
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = sleeper.id();
        let unit = unit_name("raf-scope-test.desktop", pid);
        let reply = bus.call_sync(
            Some(SYSTEMD),
            SYSTEMD_PATH,
            MANAGER,
            "StartTransientUnit",
            Some(&parameters(&unit, pid, "raf scope test")),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            5000,
            gio::Cancellable::NONE,
        );
        if let Err(error) = reply {
            sleeper.kill().unwrap();
            sleeper.wait().unwrap();
            eprintln!("skipped: no systemd user manager: {error}");
            return;
        }
        let cgroup = || std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        let started = std::time::Instant::now();
        while !cgroup().trim_end().ends_with(&format!("/{unit}"))
            && started.elapsed() < std::time::Duration::from_secs(5)
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let found = cgroup();
        sleeper.kill().unwrap();
        sleeper.wait().unwrap();
        assert!(found.trim_end().ends_with(&format!("/{unit}")), "{found}");
        eprintln!("moved into {unit}");
    }
}
