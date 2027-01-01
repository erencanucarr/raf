use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::renderer;
use super::restart::RENDERER_MARKER;
use crate::locale::tr;

pub const LAUNCHER: &str = "xdg-terminal-exec";

pub const CANDIDATES: &[&str] = &[
    "foot",
    "kitty",
    "alacritty",
    "wezterm",
    "ghostty",
    "konsole",
    "gnome-terminal",
    "kgx",
    "ptyxis",
    "xfce4-terminal",
    "tilix",
    "terminator",
    "xterm",
];

#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    Run(Vec<OsString>),
    Unreadable,
    Missing,
}

fn words(text: &str) -> Option<Vec<OsString>> {
    glib::shell_parse_argv(text)
        .ok()
        .filter(|words| !words.is_empty())
}

impl Choice {
    /// The terminal to start, or why there is none, in the words the window shows.
    pub fn command(self) -> Result<Vec<OsString>, &'static str> {
        match self {
            Self::Run(command) => Ok(command),
            Self::Unreadable => Err(tr("terminal.command has a quote that is not closed")),
            Self::Missing => Err(tr(
                "No terminal found; choose one in Preferences under Advanced, or set terminal.command",
            )),
        }
    }
}

/// The terminal `setting` picks on this system, with `$TERMINAL` and the programs in `PATH`.
pub fn find(setting: &str) -> Choice {
    let from_environment = std::env::var("TERMINAL").ok();
    resolve(setting, from_environment.as_deref(), |name| {
        glib::find_program_in_path(name).is_some()
    })
}

/// A token that lets the new window take the focus on Wayland.
pub fn activation_token(widget: &impl IsA<gtk::Widget>) -> Option<String> {
    let display = widget.as_ref().display();
    (display.type_().name() == "GdkWaylandDisplay")
        .then(|| {
            display
                .app_launch_context()
                .startup_notify_id(None::<&gio::AppInfo>, &[])
        })
        .flatten()
        .map(String::from)
}

pub fn local_folder(location: &gio::File) -> Option<PathBuf> {
    location.path().filter(|_| location.has_uri_scheme("file"))
}

pub fn is_automatic(setting: &str) -> bool {
    let chosen = setting.trim();
    chosen.is_empty() || chosen == "auto"
}

pub fn resolve(
    setting: &str,
    from_environment: Option<&str>,
    installed: impl Fn(&OsStr) -> bool,
) -> Choice {
    if !is_automatic(setting) {
        return words(setting.trim()).map_or(Choice::Unreadable, Choice::Run);
    }
    if let Some(command) = from_environment
        .and_then(words)
        .filter(|command| installed(&command[0]))
    {
        return Choice::Run(command);
    }
    std::iter::once(LAUNCHER)
        .chain(CANDIDATES.iter().copied())
        .find(|name| installed(OsStr::new(name)))
        .map_or(Choice::Missing, |name| {
            Choice::Run(vec![OsString::from(name)])
        })
}

fn joined(flag: &str, folder: &Path) -> OsString {
    let mut argument = OsString::from(flag);
    argument.push(folder);
    argument
}

fn folder_arguments(program: &OsStr, folder: &Path) -> Vec<OsString> {
    let name = Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    let separate = |flags: &[&str]| {
        flags
            .iter()
            .map(OsString::from)
            .chain([folder.as_os_str().to_owned()])
            .collect()
    };
    match name {
        "foot" | "ghostty" | "gnome-terminal" | "kgx" | "xfce4-terminal" | "tilix" => {
            vec![joined("--working-directory=", folder)]
        }
        "ptyxis" => vec![
            OsString::from("--new-window"),
            joined("--working-directory=", folder),
        ],
        "kitty" => separate(&["--directory"]),
        "alacritty" => separate(&["--working-directory"]),
        "wezterm" => separate(&["start", "--cwd"]),
        "konsole" => separate(&["--workdir"]),
        "terminator" => separate(&["--working-directory"]),
        _ => Vec::new(),
    }
}

pub fn arguments(command: &[OsString], folder: &Path) -> Vec<OsString> {
    let mut all = command.to_vec();
    if let [program] = command {
        all.extend(folder_arguments(program, folder));
    }
    all
}

/// The flag after which a terminal takes the command to run, when it needs one. A terminal
/// Raf does not know gets `-e` when it is a bare name; with arguments, they end with its flag.
fn run_flag(command: &[OsString]) -> Option<&'static str> {
    let name = command
        .first()
        .and_then(|program| Path::new(program).file_name())
        .and_then(OsStr::to_str)
        .unwrap_or_default();
    match name {
        LAUNCHER | "foot" | "kitty" => None,
        "wezterm" | "gnome-terminal" | "kgx" | "ptyxis" => Some("--"),
        "xfce4-terminal" | "terminator" => Some("-x"),
        "alacritty" | "ghostty" | "konsole" | "tilix" | "xterm" => Some("-e"),
        _ => (command.len() == 1).then_some("-e"),
    }
}

/// The terminal `command` running `inner` in `folder`. Tilix reads its command as one
/// string, so the words are quoted for it to split again. Actions only ever pass `sh` and a
/// script path here, never file names, since some terminals hand these words to a shell.
pub fn running(command: &[OsString], folder: &Path, inner: &[OsString]) -> Vec<OsString> {
    let mut all = arguments(command, folder);
    let Some(program) = command.first() else {
        return all;
    };
    let is_tilix = Path::new(program).file_name() == Some(OsStr::new("tilix"));
    if let Some(flag) = run_flag(command)
        && all.last().is_none_or(|last| last != flag)
    {
        all.push(flag.into());
    }
    if is_tilix {
        let mut joined = OsString::new();
        for (index, word) in inner.iter().enumerate() {
            if index > 0 {
                joined.push(" ");
            }
            joined.push(glib::shell_quote(word));
        }
        all.push(joined);
    } else {
        all.extend(inner.iter().cloned());
    }
    all
}

/// A program started in `folder` that outlives Raf: its own process group, so closing Raf or
/// its terminal does not take it along, nothing read from Raf's standard input, and the
/// environment Raf started with rather than the renderer settings Raf set for itself.
pub fn detached(program: &OsStr, folder: &Path) -> Command {
    let mut process = Command::new(program);
    process
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    if std::env::var_os(RENDERER_MARKER).is_some() {
        process
            .env_remove(renderer::ENVIRONMENT_VARIABLE)
            .env_remove(RENDERER_MARKER);
    }
    renderer::restore_child_environment(&mut process);
    process
}

/// The file name of `program`, for the name of its scope.
pub fn program_name(program: &OsStr) -> String {
    Path::new(program)
        .file_name()
        .unwrap_or(program)
        .to_string_lossy()
        .into_owned()
}

pub fn open(command: &[OsString], folder: &Path, token: Option<&str>) -> io::Result<()> {
    start(&arguments(command, folder), folder, token)
}

/// Starts `all`, program first, in `folder`, and forgets it.
pub fn start(all: &[OsString], folder: &Path, token: Option<&str>) -> io::Result<()> {
    let Some((program, rest)) = all.split_first() else {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    };
    let mut process = detached(program, folder);
    process.args(rest);
    if let Some(token) = token {
        process
            .env("XDG_ACTIVATION_TOKEN", token)
            .env("DESKTOP_STARTUP_ID", token);
    }
    let mut child = process.spawn()?;
    let name = program_name(program);
    super::scope::move_to_own_scope(child.id(), &name, &name);
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(words: &[&str]) -> Choice {
        Choice::Run(words.iter().map(OsString::from).collect())
    }

    fn only<'a>(names: &'a [&'a str]) -> impl Fn(&OsStr) -> bool + 'a {
        move |name| names.iter().any(|known| OsStr::new(known) == name)
    }

    #[test]
    fn a_chosen_command_wins_and_keeps_its_arguments() {
        assert_eq!(
            resolve(
                " kitty --single-instance ",
                Some("foot"),
                only(&["foot", "kitty"])
            ),
            run(&["kitty", "--single-instance"])
        );
        assert_eq!(
            resolve("'my term' -e", None, only(&[])),
            run(&["my term", "-e"])
        );
    }

    #[test]
    fn a_chosen_command_is_used_even_when_it_is_not_found() {
        assert_eq!(resolve("nosuchterm", None, only(&[])), run(&["nosuchterm"]));
    }

    #[test]
    fn unbalanced_quotes_cannot_be_read() {
        assert_eq!(resolve("foot '", None, only(&["foot"])), Choice::Unreadable);
    }

    #[test]
    fn auto_takes_terminal_from_the_environment_first() {
        for setting in ["", "auto", "  auto "] {
            assert_eq!(
                resolve(
                    setting,
                    Some("alacritty -o x=1"),
                    only(&["alacritty", LAUNCHER, "foot"])
                ),
                run(&["alacritty", "-o", "x=1"])
            );
        }
    }

    #[test]
    fn a_missing_terminal_from_the_environment_is_skipped() {
        assert_eq!(
            resolve("", Some("gone"), only(&[LAUNCHER, "foot"])),
            run(&[LAUNCHER])
        );
        assert_eq!(resolve("", Some(""), only(&["foot"])), run(&["foot"]));
    }

    #[test]
    fn the_launcher_comes_before_the_common_terminals() {
        assert_eq!(
            resolve("", None, only(&["xterm", LAUNCHER])),
            run(&[LAUNCHER])
        );
    }

    #[test]
    fn the_first_common_terminal_found_is_picked() {
        assert_eq!(
            resolve("", None, only(&["xterm", "konsole"])),
            run(&["konsole"])
        );
    }

    #[test]
    fn nothing_found_is_missing() {
        assert_eq!(resolve("auto", None, only(&[])), Choice::Missing);
    }

    #[test]
    fn known_terminals_are_told_the_folder() {
        let folder = Path::new("/tmp/a b");
        let call = |words: &[&str]| {
            let command: Vec<OsString> = words.iter().map(OsString::from).collect();
            arguments(&command, folder)
        };
        let expected =
            |words: &[&str]| -> Vec<OsString> { words.iter().map(OsString::from).collect() };
        assert_eq!(
            call(&["foot"]),
            expected(&["foot", "--working-directory=/tmp/a b"])
        );
        assert_eq!(
            call(&["/usr/bin/kitty"]),
            expected(&["/usr/bin/kitty", "--directory", "/tmp/a b"])
        );
        assert_eq!(
            call(&["wezterm"]),
            expected(&["wezterm", "start", "--cwd", "/tmp/a b"])
        );
        assert_eq!(
            call(&["ptyxis"]),
            expected(&["ptyxis", "--new-window", "--working-directory=/tmp/a b"])
        );
        assert_eq!(call(&["xterm"]), expected(&["xterm"]));
        assert_eq!(call(&[LAUNCHER]), expected(&[LAUNCHER]));
    }

    #[test]
    fn commands_with_arguments_are_left_as_written() {
        let command: Vec<OsString> = ["kitty", "--single-instance"]
            .iter()
            .map(OsString::from)
            .collect();
        assert_eq!(arguments(&command, Path::new("/tmp")), command);
    }

    #[test]
    fn terminals_are_told_the_command_after_their_own_flag() {
        let folder = Path::new("/tmp/a b");
        let inner: Vec<OsString> = ["sh", "-c", "echo \"$1\"", "sh", "it's"]
            .iter()
            .map(OsString::from)
            .collect();
        let call = |words: &[&str]| -> Vec<String> {
            let command: Vec<OsString> = words.iter().map(OsString::from).collect();
            running(&command, folder, &inner)
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect()
        };
        let tail = ["sh", "-c", "echo \"$1\"", "sh", "it's"];
        let expected = |head: &[&str]| -> Vec<String> {
            head.iter()
                .chain(tail.iter())
                .map(ToString::to_string)
                .collect()
        };
        assert_eq!(
            call(&["foot"]),
            expected(&["foot", "--working-directory=/tmp/a b"])
        );
        assert_eq!(call(&[LAUNCHER]), expected(&[LAUNCHER]));
        assert_eq!(
            call(&["alacritty"]),
            expected(&["alacritty", "--working-directory", "/tmp/a b", "-e"])
        );
        assert_eq!(
            call(&["wezterm"]),
            expected(&["wezterm", "start", "--cwd", "/tmp/a b", "--"])
        );
        assert_eq!(
            call(&["gnome-terminal"]),
            expected(&["gnome-terminal", "--working-directory=/tmp/a b", "--"])
        );
        assert_eq!(
            call(&["xfce4-terminal"]),
            expected(&["xfce4-terminal", "--working-directory=/tmp/a b", "-x"])
        );
        assert_eq!(call(&["xterm"]), expected(&["xterm", "-e"]));
        assert_eq!(call(&["myterm"]), expected(&["myterm", "-e"]));
        assert_eq!(call(&["myterm", "-x"]), expected(&["myterm", "-x"]));
        assert_eq!(
            call(&["kitty", "--single-instance"]),
            expected(&["kitty", "--single-instance"])
        );
        assert_eq!(
            call(&["alacritty", "-o", "x=1", "-e"]),
            expected(&["alacritty", "-o", "x=1", "-e"])
        );
        let tilix = call(&["tilix"]);
        assert_eq!(tilix[..3], ["tilix", "--working-directory=/tmp/a b", "-e"]);
        let split = glib::shell_parse_argv(&tilix[3]).unwrap();
        assert_eq!(split, inner);
    }

    #[test]
    fn every_common_terminal_is_listed_once() {
        let mut names = CANDIDATES.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), CANDIDATES.len());
        assert!(!CANDIDATES.contains(&LAUNCHER));
    }

    #[test]
    fn a_detached_program_runs_in_the_folder_without_a_stale_token() {
        let folder = tempfile::tempdir().unwrap();
        let mut process = detached(OsStr::new("/bin/sh"), folder.path());
        for name in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
            assert!(
                process
                    .get_envs()
                    .any(|(key, value)| key == name && value.is_none())
            );
        }
        let status = process.args(["-c", "echo ran > here"]).status().unwrap();
        assert!(status.success());
        assert!(folder.path().join("here").exists());
    }
}
