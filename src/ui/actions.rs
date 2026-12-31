//! The Actions page of the right-click menus, and starting an action.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::actions::{Action, Actions, Menu, Run, in_one_shell};
use crate::diagnostics::log;
use crate::locale::{fill, tr};
use crate::service::terminal;
use crate::ui::menus;

/// How long to keep reading a failed command's errors once it has ended, for a program that
/// left a child holding them open.
const ERRORS_GRACE: Duration = Duration::from_millis(300);

pub type Notice = Rc<dyn Fn(String)>;

/// What an action runs on: local paths, the folder shown, and the menu they came from.
#[derive(Clone, Debug)]
pub struct Chosen {
    pub paths: Vec<PathBuf>,
    pub folder: PathBuf,
    pub menu: Menu,
}

impl Chosen {
    /// The chosen files with their content types, when every one is local.
    pub fn of(
        files: &[(gio::File, String)],
        folder: &gio::File,
        menu: Menu,
    ) -> Option<(Self, Vec<String>)> {
        let paths = files
            .iter()
            .map(|(file, _)| file.path())
            .collect::<Option<Vec<_>>>()?;
        let folder = folder.path()?;
        let types = files.iter().map(|(_, kind)| kind.clone()).collect();
        Some((
            Self {
                paths,
                folder,
                menu,
            },
            types,
        ))
    }
}

/// The actions that fit `chosen`, sorted by name.
pub fn matching(actions: &Actions, chosen: &Chosen, types: &[String]) -> Vec<Action> {
    let types: Vec<&str> = types.iter().map(String::as_str).collect();
    actions.matching(chosen.menu, &types, &|found, wanted| {
        gio::content_type_is_a(found, wanted)
    })
}

/// Adds the Actions page to `stack` and returns the row that leads to it from the main page,
/// or nothing when no action fits.
pub fn page(
    stack: &gtk::Stack,
    popover: &gtk::Popover,
    actions: Vec<Action>,
    start: Rc<dyn Fn(&Action)>,
) -> Option<gtk::Button> {
    if actions.is_empty() {
        return None;
    }
    let page = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let back = menus::link(tr("Actions"), "pan-start-symbolic", true);
    let returning = stack.downgrade();
    back.connect_clicked(move |_| {
        if let Some(stack) = returning.upgrade() {
            stack.set_visible_child_name("main");
        }
    });
    page.append(&back);
    page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    for action in actions {
        let button = gtk::Button::with_label(&action.name);
        button.set_has_frame(false);
        if let Some(label) = button.child().and_downcast::<gtk::Label>() {
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            label.set_max_width_chars(36);
        }
        button.set_tooltip_text(Some(&action.command));
        let shown = popover.downgrade();
        let start = Rc::clone(&start);
        button.connect_clicked(move |_| {
            if let Some(popover) = shown.upgrade() {
                popover.popdown();
            }
            start(&action);
        });
        page.append(&button);
    }
    stack.add_named(&page, Some("actions"));
    let open = menus::link(tr("Actions"), "pan-end-symbolic", false);
    let opening = stack.downgrade();
    open.connect_clicked(move |_| {
        if let Some(stack) = opening.upgrade() {
            stack.set_visible_child_name("actions");
        }
    });
    Some(open)
}

/// Starts `action` on `chosen` without waiting for it. A failure is told through `notice`.
pub fn run(
    action: &Action,
    chosen: &Chosen,
    terminal_setting: &str,
    widget: &impl IsA<gtk::Widget>,
    notice: Notice,
) {
    let runs = action.runs(&chosen.paths, &chosen.folder, chosen.menu);
    log::info(
        "action",
        "starting an action",
        &[
            ("file", &action.file),
            ("runs", &runs.len()),
            ("terminal", &action.terminal),
        ],
    );
    if action.terminal {
        in_terminal(&runs, &chosen.folder, terminal_setting, widget, &notice);
        return;
    }
    let (sender, outcome) = async_channel::bounded(1);
    let started = std::thread::Builder::new()
        .name("raf-action".into())
        .spawn(move || {
            let failure = runs.iter().find_map(|run| run_quietly(run).err());
            let _ = sender.send_blocking(failure);
        });
    let name = action.name.clone();
    let file = action.file.clone();
    if let Err(error) = started {
        log::warn(
            "action",
            "the action failed",
            &[("file", &file), ("reason", &error)],
        );
        notice(failed(&name, &error.to_string()));
        return;
    }
    glib::spawn_future_local(async move {
        match outcome.recv().await {
            Ok(Some(reason)) => {
                log::warn(
                    "action",
                    "the action failed",
                    &[("file", &file), ("reason", &reason)],
                );
                notice(failed(&name, &reason));
            }
            Ok(None) => log::info("action", "the action finished", &[("file", &file)]),
            Err(_) => {}
        }
    });
}

fn failed(action: &str, reason: &str) -> String {
    fill(
        tr("{action} failed: {reason}"),
        &[("action", &action), ("reason", &reason)],
    )
}

fn in_terminal(
    runs: &[Run],
    folder: &Path,
    setting: &str,
    widget: &impl IsA<gtk::Widget>,
    notice: &Notice,
) {
    let command = match terminal::find(setting).command() {
        Ok(command) => command,
        Err(problem) => {
            notice(problem.to_string());
            return;
        }
    };
    // The terminal stays open after the commands end, or their output would vanish with it.
    let inner = in_one_shell(runs, tr("Press Enter to close"));
    let all = terminal::running(&command, folder, &inner);
    let token = terminal::activation_token(widget);
    if let Err(error) = terminal::start(&all, folder, token.as_deref()) {
        log::warn(
            "action",
            "the terminal did not start",
            &[
                ("program", &command[0].to_string_lossy()),
                ("reason", &error),
            ],
        );
        notice(fill(
            tr("Could not start {program}: {reason}"),
            &[
                ("program", &command[0].to_string_lossy()),
                ("reason", &error),
            ],
        ));
    }
}

/// Runs one command to its end, and on failure gives its last line of errors. Actions are
/// started by the user and may run as long as they like, such as an editor, so nothing
/// stops them; they run off the interface thread so a slow one never holds the window.
fn run_quietly(run: &Run) -> Result<(), String> {
    let Some((program, rest)) = run.arguments.split_first() else {
        return Ok(());
    };
    let mut process = terminal::detached(program, &run.folder);
    process.args(rest).stderr(Stdio::piped());
    let mut child = process
        .spawn()
        .map_err(|error| format!("{}: {error}", program.to_string_lossy()))?;
    let (lines, said) = mpsc::channel();
    if let Some(errors) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(errors);
            let mut line = Vec::new();
            while reader
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0)
            {
                if lines
                    .send(String::from_utf8_lossy(&line).into_owned())
                    .is_err()
                {
                    break;
                }
                line.clear();
            }
        });
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    let mut last = None;
    let deadline = Instant::now() + ERRORS_GRACE * 4;
    while let Ok(line) = said.recv_timeout(ERRORS_GRACE) {
        if !line.trim().is_empty() {
            last = Some(line.trim().to_string());
        }
        if Instant::now() > deadline {
            break;
        }
    }
    Err(last.unwrap_or_else(|| ended(status)))
}

fn ended(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => fill(tr("exit status {code}"), &[("code", &code)]),
        None => status.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn run_of(folder: &Path, words: &[&str]) -> Run {
        Run {
            folder: folder.to_path_buf(),
            arguments: words.iter().map(OsString::from).collect(),
        }
    }

    #[test]
    fn a_failure_gives_the_last_line_of_errors() {
        let folder = tempfile::tempdir().unwrap();
        let run = run_of(
            folder.path(),
            &[
                "sh",
                "-c",
                "echo first >&2; echo 'the reason' >&2; echo >&2; exit 3",
            ],
        );
        assert_eq!(run_quietly(&run), Err("the reason".to_string()));
        let quiet = run_of(folder.path(), &["sh", "-c", "exit 4"]);
        assert_eq!(run_quietly(&quiet), Err("exit status 4".to_string()));
        let missing = run_of(folder.path(), &["raf-no-such-program"]);
        assert!(
            run_quietly(&missing)
                .unwrap_err()
                .starts_with("raf-no-such-program: ")
        );
    }

    #[test]
    fn a_success_runs_in_the_folder_with_nothing_to_read() {
        let folder = tempfile::tempdir().unwrap();
        // Standard input is empty, so a command that reads it ends instead of waiting.
        let run = run_of(
            folder.path(),
            &["sh", "-c", "if read -r line; then exit 0; else exit 7; fi"],
        );
        assert_eq!(run_quietly(&run), Err("exit status 7".to_string()));
        let run = run_of(folder.path(), &["sh", "-c", "pwd > here"]);
        assert_eq!(run_quietly(&run), Ok(()));
        let written = std::fs::read_to_string(folder.path().join("here")).unwrap();
        assert_eq!(
            Path::new(written.trim()).canonicalize().unwrap(),
            folder.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn an_action_file_runs_on_a_hostile_name_as_one_argument() {
        let folder = tempfile::tempdir().unwrap();
        let name = "it's \"$(touch pwned)\" `touch pwned2`; x.txt";
        let item = folder.path().join(name);
        std::fs::write(&item, "").unwrap();
        let (action, problems) = crate::config::actions::parse(
            "name = \"Copy\"\ncommand = \"cp -- {name} '{stem} copy.{ext}'\"\n",
        );
        assert!(problems.is_empty(), "{problems:?}");
        let runs = action
            .unwrap()
            .runs(std::slice::from_ref(&item), folder.path(), Menu::Items);
        for run in &runs {
            assert_eq!(run_quietly(run), Ok(()));
        }
        let copy = folder
            .path()
            .join("it's \"$(touch pwned)\" `touch pwned2`; x copy.txt");
        assert!(copy.exists());
        assert!(!folder.path().join("pwned").exists());
        assert!(!folder.path().join("pwned2").exists());
    }
}
