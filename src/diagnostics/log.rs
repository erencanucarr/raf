use std::fmt::{Display, Write as _};
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;

use gtk::glib;

const ROTATE_AT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

static FILE: Mutex<Option<File>> = Mutex::new(None);

pub fn file_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local").join("state"))
        .join("raf")
        .join("raf.log")
}

fn open_log() -> Option<File> {
    let path = file_path();
    std::fs::create_dir_all(path.parent()?).ok()?;
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= ROTATE_AT) {
        let _ = std::fs::rename(&path, path.with_extension("log.1"));
    }
    OpenOptions::new().create(true).append(true).open(path).ok()
}

pub fn write_to_file() {
    if let Ok(mut file) = FILE.lock() {
        *file = open_log();
    }
}

fn quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| !c.is_whitespace() && c != '"' && c != '=' && c != '\\');
    if plain {
        return value.to_string();
    }
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for c in value.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

pub fn format_line(
    time: &str,
    level: Level,
    domain: &str,
    message: &str,
    fields: &[(&str, &dyn Display)],
) -> String {
    let mut line = format!("time={time} level={} domain={domain}", level.name());
    for (key, value) in fields {
        let _ = write!(line, " {key}={}", quote(&value.to_string()));
    }
    let _ = write!(line, " msg={}", quote(message));
    line
}

fn now() -> String {
    glib::DateTime::now_utc()
        .ok()
        .and_then(|time| time.format("%Y-%m-%dT%H:%M:%S.%fZ").ok())
        .map(|text| {
            let text = text.to_string();
            match text.split_once('.') {
                Some((seconds, fraction)) => {
                    format!("{seconds}.{}Z", &fraction[..3.min(fraction.len())])
                }
                None => text,
            }
        })
        .unwrap_or_default()
}

pub fn event(level: Level, domain: &str, message: &str, fields: &[(&str, &dyn Display)]) {
    let line = format_line(&now(), level, domain, message, fields);
    eprintln!("raf: {line}");
    let Ok(mut file) = FILE.lock() else {
        return;
    };
    let full = file
        .as_ref()
        .and_then(|open| open.metadata().ok())
        .is_some_and(|meta| meta.len() >= ROTATE_AT);
    if full {
        *file = open_log();
    }
    if let Some(open) = file.as_mut() {
        let _ = writeln!(open, "{line}");
    }
}

pub fn info(domain: &str, message: &str, fields: &[(&str, &dyn Display)]) {
    event(Level::Info, domain, message, fields);
}

pub fn warn(domain: &str, message: &str, fields: &[(&str, &dyn Display)]) {
    event(Level::Warn, domain, message, fields);
}

pub fn error(domain: &str, message: &str, fields: &[(&str, &dyn Display)]) {
    event(Level::Error, domain, message, fields);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_logfmt_with_quoting() {
        let line = format_line(
            "2026-12-26T19:40:01.123Z",
            Level::Warn,
            "folder",
            "cannot list the folder",
            &[
                ("folder", &12),
                ("uri", &"file:///srv/my disk"),
                ("reason", &"say \"no\""),
            ],
        );
        assert_eq!(
            line,
            "time=2026-12-26T19:40:01.123Z level=warn domain=folder folder=12 uri=\"file:///srv/my disk\" reason=\"say \\\"no\\\"\" msg=\"cannot list the folder\""
        );
    }

    #[test]
    fn empty_values_are_quoted() {
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote("a=b"), "\"a=b\"");
        assert_eq!(quote("two\nlines"), "\"two\\nlines\"");
    }

    #[test]
    fn a_full_log_is_rotated_and_new_lines_start_a_fresh_one() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "a_full_log_is_rotated_and_new_lines_start_a_fresh_one",
            |_, _| {},
        ) else {
            return;
        };
        let path = file_path();
        assert_eq!(path, root.join("state/raf/raf.log"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let full = "x".repeat(ROTATE_AT as usize);
        std::fs::write(&path, &full).unwrap();
        write_to_file();
        warn("test", "first", &[("count", &2)]);
        let rotated = std::fs::read_to_string(path.with_extension("log.1")).unwrap();
        assert!(rotated == full);
        let fresh = std::fs::read_to_string(&path).unwrap();
        assert!(
            fresh.ends_with(" level=warn domain=test count=2 msg=first\n"),
            "{fresh}"
        );
    }
}
