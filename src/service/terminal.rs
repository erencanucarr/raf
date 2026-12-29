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

pub fn open(command: &[OsString], folder: &Path, token: Option<&str>) -> io::Result<()> {
    let all = arguments(command, folder);
    let Some((program, rest)) = all.split_first() else {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    };
    let mut process = Command::new(program);
    process
        .args(rest)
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
    if let Some(token) = token {
        process
            .env("XDG_ACTIVATION_TOKEN", token)
            .env("DESKTOP_STARTUP_ID", token);
    }
    let mut child = process.spawn()?;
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
    fn every_common_terminal_is_listed_once() {
        let mut names = CANDIDATES.to_vec();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), CANDIDATES.len());
        assert!(!CANDIDATES.contains(&LAUNCHER));
    }
}
