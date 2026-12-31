use std::ffi::OsString;
use std::path::Path;

use super::{FAILURE, SUCCESS, USAGE_ERROR, text};
use crate::config::actions::{self, ActionFile, Actions};
use crate::config::check::has_errors;

const USAGE: &str = "\
Usage:
  raf actions [list]            list your custom actions and what is wrong with them
  raf actions check [FILE]      check your action files and list what is wrong";

fn problems(shown_path: &str, diagnostics: &[crate::config::check::Diagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .map(|diagnostic| format!("{shown_path}: {diagnostic}"))
        .collect()
}

/// The problems of one file, read the way the menus read it, size and permissions included.
pub fn file_report(shown_path: &str, file: &ActionFile) -> (Vec<String>, bool) {
    let mut lines = problems(shown_path, &file.diagnostics);
    if lines.is_empty() {
        lines.push(format!("{shown_path}: ok"));
    }
    (lines, !has_errors(&file.diagnostics))
}

fn check(file: Option<&str>) -> Result<u8, String> {
    let (lines, passed) = match file {
        Some(file) => file_report(file, &ActionFile::read(Path::new(file))),
        None => {
            let directory = actions::directory();
            let found = Actions::load(&directory);
            if found.files().is_empty() {
                println!("{}: no action files", directory.display());
                return Ok(SUCCESS);
            }
            let mut lines = Vec::new();
            let mut passed = true;
            for file in found.files() {
                let (report, clean) = file_report(&file.path.display().to_string(), file);
                lines.extend(report);
                passed &= clean;
            }
            (lines, passed)
        }
    };
    println!("{}", lines.join("\n"));
    Ok(if passed { SUCCESS } else { FAILURE })
}

fn file_name(file: &ActionFile) -> String {
    file.path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Every action file: its name, the label, where it shows and what it takes, then its
/// problems below it.
pub fn listing(actions: &Actions) -> String {
    let width = |measure: &dyn Fn(&ActionFile) -> usize| {
        actions.files().iter().map(measure).max().unwrap_or(0)
    };
    let file_width = width(&|file| file_name(file).chars().count());
    let name_width = width(&|file| {
        file.action
            .as_ref()
            .map_or(0, |action| action.name.chars().count())
    });
    let mut lines = Vec::new();
    for file in actions.files() {
        let name = file_name(file);
        let line = match &file.action {
            Some(action) => format!(
                "{name:file_width$}  {:name_width$}  {}{}",
                action.name,
                action.summary(),
                if action.terminal {
                    "; in a terminal"
                } else {
                    ""
                }
            ),
            None => format!("{name:file_width$}  (has errors, not shown in menus)"),
        };
        lines.push(line.trim_end().to_string());
        lines.extend(
            file.diagnostics
                .iter()
                .map(|diagnostic| format!("  {diagnostic}")),
        );
    }
    lines.join("\n")
}

fn list() -> u8 {
    let directory = actions::directory();
    let found = Actions::load(&directory);
    if found.files().is_empty() {
        println!("{}: no action files", directory.display());
    } else {
        println!("{}", listing(&found));
    }
    SUCCESS
}

fn dispatch(arguments: &[OsString]) -> Result<u8, String> {
    let words: Vec<&str> = arguments.iter().map(text).collect::<Result<_, _>>()?;
    match words.as_slice() {
        [] | ["list"] => Ok(list()),
        ["check"] => check(None),
        ["check", file] => check(Some(file)),
        _ => {
            eprintln!("{USAGE}");
            Ok(USAGE_ERROR)
        }
    }
}

pub fn run(arguments: &[OsString]) -> u8 {
    dispatch(arguments).unwrap_or_else(|problem| {
        eprintln!("raf: {problem}");
        FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Action files must not be writable by others, whatever the umask.
    fn write_action(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn file_report_lists_problems_with_the_path() {
        let directory = tempfile::tempdir().unwrap();
        let report = |name: &str, text: &str| {
            let path = directory.path().join(name);
            write_action(&path, text);
            file_report(name, &ActionFile::read(&path))
        };
        let (lines, passed) = report("a.toml", "name = \"A\"\ncommand = \"x {nonsense}\"\n");
        assert_eq!(
            lines,
            ["a.toml: line 2: error: unknown placeholder {nonsense}"]
        );
        assert!(!passed);
        let (lines, passed) = report("b.toml", "name = \"B\"\ncommand = \"x\"\nicon = 1\n");
        assert_eq!(lines, ["b.toml: line 3: warning: unknown key icon"]);
        assert!(passed);
        assert_eq!(
            report("c.toml", "name = \"C\"\ncommand = \"x\"\n"),
            (vec!["c.toml: ok".to_string()], true)
        );
        let missing = file_report(
            "gone.toml",
            &ActionFile::read(&directory.path().join("gone.toml")),
        );
        assert!(!missing.1);
        assert!(missing.0[0].starts_with("gone.toml: line 1: error: cannot read the file"));
    }

    #[test]
    fn listing_shows_each_file_and_its_problems() {
        let directory = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| write_action(&directory.path().join(name), text);
        write(
            "code.toml",
            "name = \"Open in VS Code\"\ncommand = \"code {paths}\"\nwhere = \"both\"\n",
        );
        write(
            "half.toml",
            "name = \"Resize to half\"\ncommand = \"magick {path} -resize 50% {stem}-half.{ext}\"\ntypes = [\"image/*\"]\nterminal = true\n",
        );
        write("bad.toml", "name = \"Bad\"\n");
        let shown = listing(&Actions::load(directory.path()));
        assert_eq!(
            shown,
            "bad.toml   (has errors, not shown in menus)\n  \
             line 1: error: command is missing: the program to run and its arguments\n\
             code.toml  Open in VS Code  both; anything\n\
             half.toml  Resize to half   items; image/*; in a terminal"
        );
    }

    #[test]
    fn unknown_commands_print_the_usage() {
        assert_eq!(run(&[OsString::from("paint")]), USAGE_ERROR);
        assert_eq!(
            run(&[
                OsString::from("check"),
                OsString::from("a"),
                OsString::from("b")
            ]),
            USAGE_ERROR
        );
    }
}
