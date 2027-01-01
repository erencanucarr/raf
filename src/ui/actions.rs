//! The Actions page of the right-click menus, and starting an action.

use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::actions::{Action, Actions, Menu, Run, terminal_script};
use crate::diagnostics::log;
use crate::locale::{fill, tr};
use crate::service::terminal;
use crate::ui::menus;

/// How long to keep reading a failed command's errors once it has ended, for a program that
/// left a child holding them open.
const ERRORS_GRACE: Duration = Duration::from_millis(300);
/// The most of a failed command's last error line that is kept.
const LONGEST_LINE: usize = 4096;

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
    // File names go into a script the terminal is told to run, never onto its command line;
    // see terminal_script. The script stays open on "Press Enter" so the output is readable.
    let script = match script_folder()
        .and_then(|place| write_script(&place, &terminal_script(runs, tr("Press Enter to close"))))
    {
        Ok(script) => script,
        Err(error) => {
            log::warn(
                "action",
                "cannot write the terminal script",
                &[("reason", &error)],
            );
            notice(failed_to_start(&command, &error));
            return;
        }
    };
    let inner = [OsString::from("sh"), script.clone().into_os_string()];
    let all = terminal::running(&command, folder, &inner);
    let token = terminal::activation_token(widget);
    if let Err(error) = terminal::start(&all, folder, token.as_deref()) {
        let _ = std::fs::remove_file(&script);
        log::warn(
            "action",
            "the terminal did not start",
            &[
                ("program", &command[0].to_string_lossy()),
                ("reason", &error),
            ],
        );
        notice(failed_to_start(&command, &error));
    }
}

fn failed_to_start(command: &[OsString], error: &io::Error) -> String {
    fill(
        tr("Could not start {program}: {reason}"),
        &[
            ("program", &command[0].to_string_lossy()),
            ("reason", error),
        ],
    )
}

/// Where terminal scripts go: the runtime folder, which only you can enter, or else a folder
/// of Raf's own in the cache, made private.
fn script_folder() -> io::Result<PathBuf> {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && runtime.is_absolute()
        && runtime.is_dir()
    {
        return Ok(runtime);
    }
    let folder = glib::user_cache_dir().join("raf").join("actions");
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    Ok(folder)
}

fn random_hex() -> String {
    let mut bytes = [0u8; 8];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .is_err()
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        bytes =
            (now.as_nanos() as u64 ^ u64::from(std::process::id()).rotate_left(32)).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes `content` to a new file only you can read, under a name nobody can guess; an
/// existing file or link of that name is never opened.
fn write_script(folder: &Path, content: &[u8]) -> io::Result<PathBuf> {
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..8 {
        let path = folder.join(format!("raf-action-{}", random_hex()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(content) {
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => last = error,
            Err(error) => return Err(error),
        }
    }
    Err(last)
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
    let name = terminal::program_name(program);
    crate::service::scope::move_to_own_scope(child.id(), &name, &name);
    let kept: Arc<Mutex<LastLine>> = Arc::default();
    let (finished, done) = mpsc::sync_channel(1);
    if let Some(mut errors) = child.stderr.take() {
        let kept = Arc::clone(&kept);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(read @ 1..) = errors.read(&mut chunk) {
                if let Ok(mut kept) = kept.lock() {
                    kept.add(&chunk[..read]);
                }
            }
            let _ = finished.send(());
        });
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        return Ok(());
    }
    let _ = done.recv_timeout(ERRORS_GRACE);
    let last = kept.lock().ok().and_then(|kept| kept.last());
    Err(last.unwrap_or_else(|| ended(status)))
}

/// The last line with something on it, of at most LONGEST_LINE bytes, kept while the rest
/// of what a command says is thrown away, so a chatty command cannot fill the memory.
#[derive(Default)]
struct LastLine {
    line: Vec<u8>,
    last: Vec<u8>,
}

impl LastLine {
    fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if byte == b'\n' {
                if !self.line.trim_ascii().is_empty() {
                    std::mem::swap(&mut self.last, &mut self.line);
                }
                self.line.clear();
            } else if self.line.len() < LONGEST_LINE {
                self.line.push(byte);
            }
        }
    }

    fn last(&self) -> Option<String> {
        [&self.line, &self.last]
            .into_iter()
            .map(|line| line.trim_ascii())
            .find(|line| !line.is_empty())
            .map(|line| String::from_utf8_lossy(line).into_owned())
    }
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

    #[test]
    fn only_the_last_line_is_kept_and_cut_short() {
        let mut kept = LastLine::default();
        kept.add(b"first\nsecond line\n  \n");
        assert_eq!(kept.last().as_deref(), Some("second line"));
        kept.add(b"third, not yet end");
        kept.add(b"ed");
        assert_eq!(kept.last().as_deref(), Some("third, not yet ended"));
        kept.add(&[b'x'; 10_000]);
        kept.add(b"\n\n");
        assert_eq!(kept.last().map(|line| line.len()), Some(LONGEST_LINE));
        assert!(LastLine::default().last().is_none());
    }

    #[test]
    fn scripts_are_new_private_files() {
        use std::os::unix::fs::MetadataExt;
        let folder = tempfile::tempdir().unwrap();
        let one = write_script(folder.path(), b"echo one\n").unwrap();
        let two = write_script(folder.path(), b"echo two\n").unwrap();
        assert_ne!(one, two);
        assert!(
            one.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("raf-action-")
        );
        assert_eq!(std::fs::metadata(&one).unwrap().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&two).unwrap(), b"echo two\n");
    }

    #[test]
    fn without_a_runtime_folder_scripts_go_to_a_private_one() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "without_a_runtime_folder_scripts_go_to_a_private_one",
            |_, command| {
                command.env_remove("XDG_RUNTIME_DIR");
            },
        ) else {
            return;
        };
        let folder = root.join("cache/raf/actions");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(script_folder().unwrap(), folder);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        let script = write_script(&folder, b"echo").unwrap();
        assert_eq!(mode(&script), 0o600);
    }
}
