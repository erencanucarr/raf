use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::renderer;
use crate::diagnostics::log;

pub const RENDERER_MARKER: &str = "RAF_SET_RENDERER";
const NAME_WAIT: Duration = Duration::from_secs(3);

static REQUESTED: AtomicBool = AtomicBool::new(false);

fn reopen_file() -> PathBuf {
    glib::user_runtime_dir().join("raf-reopen")
}

pub fn encode(windows: &[Vec<String>]) -> String {
    windows
        .iter()
        .filter(|tabs| !tabs.is_empty())
        .map(|tabs| tabs.join(" ") + "\n")
        .collect()
}

pub fn decode(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .map(|line| {
            line.split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|tabs| !tabs.is_empty())
        .collect()
}

pub fn request(windows: &[Vec<String>]) {
    if let Err(error) = std::fs::write(reopen_file(), encode(windows)) {
        log::warn(
            "restart",
            "cannot remember the open folders",
            &[("reason", &error)],
        );
    }
    REQUESTED.store(true, Ordering::SeqCst);
}

pub fn requested() -> bool {
    REQUESTED.load(Ordering::SeqCst)
}

pub fn take_reopen() -> Vec<Vec<String>> {
    let path = reopen_file();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    decode(&text)
}

fn name_is_owned(application_id: &str) -> bool {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return false;
    };
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(application_id,).to_variant()),
        Some(glib::VariantTy::new("(b)").unwrap()),
        gio::DBusCallFlags::NONE,
        1000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
    .is_some_and(|(owned,)| owned)
}

pub fn wait_for_previous(application_id: &str) {
    if !reopen_file().exists() {
        return;
    }
    let started = Instant::now();
    while name_is_owned(application_id) && started.elapsed() < NAME_WAIT {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The program to start again. After `raf update` replaced it, the kernel names the running
/// one "<path> (deleted)"; the new program is at the path itself.
fn program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    if program.exists() {
        return Some(program);
    }
    let replaced = PathBuf::from(program.to_str()?.strip_suffix(" (deleted)")?);
    replaced.exists().then_some(replaced)
}

/// The parent pid in the text of a `/proc/<pid>/stat` file. The command name in parentheses
/// may hold spaces and parentheses itself, so the fields are read after the last `)`.
fn parent_in_stat(stat: &str) -> Option<i32> {
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

/// The processes whose parent is `parent`.
fn children_of(parent: i32) -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| parent_in_stat(&stat))
                == Some(parent)
        })
        .collect()
}

/// Reaps the children an earlier raf left to this one when it restarted in place.
///
/// WHY: `exec` keeps the process, so the apps Open with started as our own children (to read
/// their exit status) stay our children, while the child watches that would have reaped them
/// are gone with the old program. Without a new watch each would stay a zombie until raf
/// quits. Call this before raf starts anything, so every child found is one of those.
pub fn adopt_children() {
    for pid in children_of(std::process::id() as i32) {
        glib::child_watch_add_local(glib::Pid(pid), |_, _| {});
    }
}

pub fn exec() {
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        let _ = bus.close_sync(gio::Cancellable::NONE);
    }
    let Some(program) = program() else {
        log::error("restart", "cannot find the raf program to restart", &[]);
        return;
    };
    let invoked_as = std::env::args_os()
        .next()
        .unwrap_or_else(|| OsString::from("raf"));
    let mut command = Command::new(program);
    command.arg0(invoked_as).arg("daemon");
    if std::env::var_os(RENDERER_MARKER).is_some() {
        command
            .env_remove(renderer::ENVIRONMENT_VARIABLE)
            .env_remove(RENDERER_MARKER);
    }
    log::info("restart", "restarting", &[]);
    let failure = command.exec();
    log::error("restart", "cannot restart", &[("reason", &failure)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_windows_survive_the_round_trip() {
        let windows = vec![
            vec![
                "file:///home/a".to_string(),
                "file:///tmp|file:///srv".to_string(),
            ],
            vec![],
            vec!["sftp://host/my%20files".to_string()],
        ];
        let text = encode(&windows);
        assert_eq!(
            text,
            "file:///home/a file:///tmp|file:///srv\nsftp://host/my%20files\n"
        );
        assert_eq!(decode(&text), [windows[0].clone(), windows[2].clone()]);
        assert!(decode("\n\n").is_empty());
    }

    #[test]
    fn the_parent_is_read_after_the_command_name() {
        assert_eq!(parent_in_stat("4242 (raf) S 17 4242 4242 0 -1"), Some(17));
        assert_eq!(parent_in_stat("99 (a) b (c)) R 1234 99 99 0"), Some(1234));
        assert_eq!(parent_in_stat("99 (no end"), None);
    }

    #[test]
    fn our_children_are_found() {
        let mut child = Command::new("sleep").arg("5").spawn().unwrap();
        let found = children_of(std::process::id() as i32);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(found.contains(&(child.id() as i32)), "{found:?}");
    }
}
