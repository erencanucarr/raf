//! Custom actions: one TOML file each in `~/.config/raf/actions`, shown in the right-click
//! menu. A command is split into arguments the way `terminal.command` is, with no shell, and
//! the placeholders are filled in each argument afterwards, so a file name is always one
//! literal argument however it is spelled.

use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gtk::glib;
use toml_edit::{Document, Item, TableLike};

use super::check::{Diagnostic, Severity, has_errors, line_at};
use super::{palettes, settings};

const KEYS: [&str; 6] = ["name", "command", "types", "count", "where", "terminal"];
const PLACEHOLDERS: [&str; 6] = ["path", "name", "stem", "ext", "folder", "paths"];
/// The largest action file Raf reads.
const LARGEST: u64 = 64 * 1024;
const SHELLS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "ksh", "ash", "mksh", "fish", "tcsh", "csh", "nu", "pwsh",
];
/// Programs that start the next word as a command, so a shell can hide behind them.
const WRAPPERS: &[&str] = &[
    "env",
    "nohup",
    "setsid",
    "nice",
    "ionice",
    "stdbuf",
    "timeout",
    "busybox",
    "flatpak-spawn",
    "systemd-run",
    "sudo",
    "doas",
    "pkexec",
];

/// How many items an action takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    One,
    Many,
    Any,
}

impl Count {
    const NAMES: [&str; 3] = ["one", "many", "any"];

    fn parse(text: &str) -> Option<Self> {
        match text {
            "one" => Some(Self::One),
            "many" => Some(Self::Many),
            "any" => Some(Self::Any),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::One => "one",
            Self::Many => "many",
            Self::Any => "any",
        }
    }

    fn allows(self, count: usize) -> bool {
        match self {
            Self::One => count == 1,
            Self::Many => count >= 2,
            Self::Any => count >= 1,
        }
    }
}

/// Which right-click menu an action shows in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Items,
    Folder,
    Both,
}

impl Place {
    const NAMES: [&str; 3] = ["items", "folder", "both"];

    fn parse(text: &str) -> Option<Self> {
        match text {
            "items" => Some(Self::Items),
            "folder" => Some(Self::Folder),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Items => "items",
            Self::Folder => "folder",
            Self::Both => "both",
        }
    }

    fn shows_in(self, menu: Menu) -> bool {
        matches!(
            (self, menu),
            (Self::Both, _) | (Self::Items, Menu::Items) | (Self::Folder, Menu::Folder)
        )
    }
}

/// The menu being opened: on selected items, or on empty space, where the folder shown is
/// the one item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    Items,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Path,
    Name,
    Stem,
    Ext,
    Folder,
}

impl Field {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "path" => Some(Self::Path),
            "name" => Some(Self::Name),
            "stem" => Some(Self::Stem),
            "ext" => Some(Self::Ext),
            "folder" => Some(Self::Folder),
            _ => None,
        }
    }

    fn is_per_item(self) -> bool {
        self != Self::Folder
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Field(Field),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Word {
    /// `{paths}`: every selected path, each its own argument.
    Paths,
    Pieces(Vec<Piece>),
}

impl Word {
    fn has_fields(&self) -> bool {
        match self {
            Self::Paths => false,
            Self::Pieces(pieces) => pieces.iter().any(|piece| matches!(piece, Piece::Field(_))),
        }
    }

    fn is_per_item(&self) -> bool {
        match self {
            Self::Paths => false,
            Self::Pieces(pieces) => pieces
                .iter()
                .any(|piece| matches!(piece, Piece::Field(field) if field.is_per_item())),
        }
    }

    fn literal(&self) -> Option<String> {
        match self {
            Self::Pieces(pieces) => pieces
                .iter()
                .map(|piece| match piece {
                    Piece::Text(text) => Some(text.as_str()),
                    Piece::Field(_) => None,
                })
                .collect(),
            Self::Paths => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// The file it came from, such as `resize.toml`, for the log.
    pub file: String,
    pub name: String,
    pub command: String,
    words: Vec<Word>,
    pub types: Vec<String>,
    pub count: Count,
    pub place: Place,
    pub terminal: bool,
}

/// One program to start: its arguments, program first, and the folder it runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub folder: PathBuf,
    pub arguments: Vec<OsString>,
}

/// Whether `content_type` is matched by `pattern`, a MIME type in which `*` stands for any
/// run of characters, such as `image/*`.
pub fn type_matches(pattern: &str, content_type: &str) -> bool {
    fn from(pattern: &[u8], text: &[u8]) -> bool {
        match pattern.split_first() {
            None => text.is_empty(),
            Some((b'*', rest)) => (0..=text.len()).any(|skip| from(rest, &text[skip..])),
            Some((first, rest)) => text.split_first().is_some_and(|(letter, left)| {
                letter.eq_ignore_ascii_case(first) && from(rest, left)
            }),
        }
    }
    from(pattern.as_bytes(), content_type.as_bytes())
}

fn name_of(path: &Path) -> &OsStr {
    path.file_name().unwrap_or(path.as_os_str())
}

fn field_value(field: Field, path: &Path, folder: &Path) -> OsString {
    let name = Path::new(name_of(path));
    match field {
        Field::Path => path.as_os_str().to_owned(),
        Field::Name => name.as_os_str().to_owned(),
        Field::Stem => name.file_stem().unwrap_or(name.as_os_str()).to_owned(),
        Field::Ext => name.extension().unwrap_or_default().to_owned(),
        Field::Folder => folder.as_os_str().to_owned(),
    }
}

impl Action {
    /// Runs once per item when the command names a single item, otherwise once in all.
    pub fn runs_per_item(&self) -> bool {
        self.words.iter().any(Word::is_per_item)
    }

    /// Whether the action shows in `menu` for items of these content types. `is_a` adds the
    /// desktop's own idea of a type, such as a shell script being text/plain.
    pub fn accepts(
        &self,
        menu: Menu,
        content_types: &[&str],
        is_a: &dyn Fn(&str, &str) -> bool,
    ) -> bool {
        self.place.shows_in(menu)
            && self.count.allows(content_types.len())
            && content_types.iter().all(|content_type| {
                self.types.is_empty()
                    || self.types.iter().any(|pattern| {
                        type_matches(pattern, content_type)
                            || (!pattern.contains('*') && is_a(content_type, pattern))
                    })
            })
    }

    fn arguments(&self, item: Option<&Path>, items: &[PathBuf], folder: &Path) -> Vec<OsString> {
        let mut arguments = Vec::new();
        for word in &self.words {
            match word {
                Word::Paths => {
                    arguments.extend(items.iter().map(|path| path.as_os_str().to_owned()))
                }
                Word::Pieces(pieces) => {
                    let mut argument = OsString::new();
                    for (index, piece) in pieces.iter().enumerate() {
                        match (piece, item) {
                            (Piece::Text(text), _) => argument.push(text),
                            (Piece::Field(Field::Folder), _) => argument.push(folder),
                            (Piece::Field(field), Some(item)) => {
                                let value = field_value(*field, item, folder);
                                // A name like `-rf` first in a word would be read as options.
                                // The command runs in the item's folder, so `./-rf` is the
                                // same file.
                                let relative =
                                    matches!(field, Field::Name | Field::Stem | Field::Ext);
                                if index == 0 && relative && value.as_bytes().starts_with(b"-") {
                                    argument.push("./");
                                }
                                argument.push(value);
                            }
                            (Piece::Field(_), None) => {}
                        }
                    }
                    arguments.push(argument);
                }
            }
        }
        arguments
    }

    /// The programs to start for `items`, in `menu`. `folder` is the folder shown: the
    /// items' folder, or in the empty-space menu the item itself. An item from a search runs
    /// in its own folder.
    // Words were split before anything was filled in, so a value is pushed into an argument
    // as bytes and is never split or quoted again.
    pub fn runs(&self, items: &[PathBuf], folder: &Path, menu: Menu) -> Vec<Run> {
        if !self.runs_per_item() {
            return vec![Run {
                folder: folder.to_path_buf(),
                arguments: self.arguments(None, items, folder),
            }];
        }
        items
            .iter()
            .map(|item| {
                let own = match menu {
                    Menu::Items => item.parent().unwrap_or(folder),
                    Menu::Folder => folder,
                };
                Run {
                    folder: own.to_path_buf(),
                    arguments: self.arguments(Some(item), items, own),
                }
            })
            .collect()
    }

    /// What the action takes, for listings: where it shows and which types.
    pub fn summary(&self) -> String {
        let types = if self.types.is_empty() {
            "anything".to_string()
        } else {
            self.types.join(", ")
        };
        let count = match self.count {
            Count::Any => String::new(),
            other => format!(", {}", other.name()),
        };
        format!("{}; {types}{count}", self.place.name())
    }
}

/// A script that runs every run, each in its own folder, for a terminal, then waits for
/// Enter so the output stays readable, and deletes itself first.
///
/// Why a script: some terminals join the words after `-e` or `-x` with spaces and hand them
/// to a shell (Terminator over D-Bus, older Ghostty, others unknown), which would read a
/// file name like `x;touch PWNED;#.txt` as code. So no name ever goes on a terminal's command
/// line: the terminal is only told `sh SCRIPT`, and every word in the script is quoted as
/// bytes by `glib::shell_quote`, which round-trips any name, invalid UTF-8 included.
pub fn terminal_script(runs: &[Run], closing: &str) -> Vec<u8> {
    let quoted = |word: &OsStr| glib::shell_quote(word).as_bytes().to_vec();
    let mut script = b"rm -f -- \"$0\"\n".to_vec();
    for run in runs {
        script.extend_from_slice(b"(cd -- ");
        script.extend(quoted(run.folder.as_os_str()));
        script.extend_from_slice(b" &&");
        for word in &run.arguments {
            script.push(b' ');
            script.extend(quoted(word));
        }
        script.extend_from_slice(b")\n");
    }
    script.extend_from_slice(b"printf '\\n%s' ");
    script.extend(quoted(OsStr::new(closing)));
    script.extend_from_slice(b"\nread -r _ || :\n");
    script
}

fn word_of(word: &str) -> Result<Word, String> {
    if word == "{paths}" {
        return Ok(Word::Paths);
    }
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut letters = word.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '{' if letters.peek() == Some(&'{') => {
                letters.next();
                text.push('{');
            }
            '}' if letters.peek() == Some(&'}') => {
                letters.next();
                text.push('}');
            }
            '}' => {
                return Err(format!(
                    "a }} with no {{ in \"{word}\"; write }}}} for a brace"
                ));
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match letters.next() {
                        Some('}') => break,
                        Some(letter) => name.push(letter),
                        None => {
                            return Err(format!(
                                "a {{ with no }} in \"{word}\"; write {{{{ for a brace"
                            ));
                        }
                    }
                }
                if name == "paths" {
                    return Err(format!(
                        "{{paths}} must be a whole argument, as in `code {{paths}}`, not part of \"{word}\""
                    ));
                }
                let Some(field) = Field::parse(&name) else {
                    let hint = settings::suggest(&name, PLACEHOLDERS.into_iter())
                        .map(|close| format!("; did you mean {{{close}}}?"))
                        .unwrap_or_default();
                    return Err(format!("unknown placeholder {{{name}}}{hint}"));
                };
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Field(field));
            }
            letter => text.push(letter),
        }
    }
    if !text.is_empty() || pieces.is_empty() {
        pieces.push(Piece::Text(text));
    }
    Ok(Word::Pieces(pieces))
}

/// The words of `command`, split like `terminal.command`.
fn words_of(command: &str) -> Result<Vec<Word>, String> {
    if command.trim().is_empty() {
        return Err("command is empty".to_string());
    }
    let split = glib::shell_parse_argv(command)
        .map_err(|_| "command has a quote that is not closed".to_string())?;
    split
        .into_iter()
        .map(|word| word_of(&word.to_string_lossy()))
        .collect()
}

fn base_name(word: &Word) -> String {
    let literal = word.literal().unwrap_or_default();
    Path::new(&literal)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_string()
}

/// Whether `flag` makes `program` read its next word as code: `sh -c`, `bash -lc`,
/// `python3 -c`, `perl -ne`, `node -e` and so on.
fn runs_code(program: &str, flag: &str) -> bool {
    let short = |letters: &str| {
        flag.strip_prefix('-').is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with('-')
                && rest.chars().all(|letter| letter.is_ascii_alphabetic())
                && rest.contains(|letter| letters.contains(letter))
        })
    };
    let python = program.strip_prefix("python").is_some_and(|version| {
        version
            .chars()
            .all(|letter| letter.is_ascii_digit() || letter == '.')
    });
    if SHELLS.contains(&program) {
        short("c") || matches!(flag, "--command" | "--commands" | "-Command" | "-command")
    } else if python {
        short("c")
    } else if program == "perl" {
        short("eE")
    } else if program == "ruby" {
        short("e")
    } else if program == "node" || program == "nodejs" {
        short("ep") || matches!(flag, "--eval" | "--print")
    } else {
        false
    }
}

/// The program that would read a placeholder as code, and its flag: a placeholder in the
/// script of `sh -c`, also behind `env`, `nice`, `sudo` and the like, could run a file name.
fn fills_code(words: &[Word]) -> Option<(String, String)> {
    let first = words.first().map(base_name).unwrap_or_default();
    if !WRAPPERS.contains(&first.as_str()) && !runs_code_anywhere(&first) {
        return None;
    }
    // Every later flag counts, not only those before the first operand: options with values
    // (`nice -n 5 sh -c`) make the operands impossible to tell apart without knowing each
    // program, and refusing too much only costs a rewrite to the safe form.
    for (at, word) in words.iter().enumerate() {
        let program = base_name(word);
        if program.is_empty() || !runs_code_anywhere(&program) {
            continue;
        }
        for (place, flag_word) in words.iter().enumerate().skip(at + 1) {
            let flag = flag_word.literal().unwrap_or_default();
            if !runs_code(&program, &flag) {
                if let Some(glued) = glued_code_flag(&program, flag_word) {
                    return Some((program, glued));
                }
                continue;
            }
            let script = words[place + 1..]
                .iter()
                .find(|next| !next.literal().is_some_and(|text| text.starts_with('-')));
            if script.is_some_and(Word::has_fields) {
                return Some((program, flag));
            }
        }
    }
    None
}

/// Whether `program` is one that can be told to run code from its arguments.
fn runs_code_anywhere(program: &str) -> bool {
    ["-c", "-e"].iter().any(|flag| runs_code(program, flag))
}

/// A flag with the code glued on, such as `-c{name}`.
fn glued_code_flag(program: &str, word: &Word) -> Option<String> {
    let Word::Pieces(pieces) = word else {
        return None;
    };
    match pieces.first() {
        Some(Piece::Text(text)) if word.has_fields() && runs_code(program, text) => {
            Some(text.clone())
        }
        _ => None,
    }
}

struct Parser<'t> {
    text: &'t str,
    diagnostics: Vec<Diagnostic>,
}

impl Parser<'_> {
    fn report(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        severity: Severity,
        message: String,
    ) {
        let line = span.map_or(1, |span| line_at(self.text, span.start));
        self.diagnostics.push(Diagnostic {
            line,
            severity,
            message,
        });
    }

    fn text<'d>(
        &mut self,
        root: &'d dyn TableLike,
        key: &str,
        what: &str,
    ) -> Option<(&'d str, Option<std::ops::Range<usize>>)> {
        let item = root.get(key)?;
        let span = item.span();
        match item.as_str() {
            Some(text) => Some((text, span)),
            None => {
                self.report(span, Severity::Error, format!("{key} expects {what}"));
                None
            }
        }
    }

    fn choice<T>(
        &mut self,
        root: &dyn TableLike,
        key: &str,
        names: &[&str],
        parse: fn(&str) -> Option<T>,
    ) -> Option<T> {
        let quoted: Vec<String> = names.iter().map(|name| format!("\"{name}\"")).collect();
        let what = format!("one of {}", quoted.join(", "));
        let (text, span) = self.text(root, key, &what)?;
        let chosen = parse(text);
        if chosen.is_none() {
            self.report(
                span,
                Severity::Error,
                format!("{key} is \"{text}\"; use {what}"),
            );
        }
        chosen
    }

    fn types(&mut self, root: &dyn TableLike) -> Vec<String> {
        let Some(item) = root.get("types") else {
            return Vec::new();
        };
        let span = item.span();
        let Some(list) = item.as_array() else {
            self.report(
                span,
                Severity::Error,
                "types expects a list such as [\"image/*\"]".to_string(),
            );
            return Vec::new();
        };
        let mut types = Vec::new();
        for value in list {
            match value.as_str() {
                Some(text)
                    if text == "*"
                        || text
                            .split_once('/')
                            .is_some_and(|(kind, sub)| !kind.is_empty() && !sub.is_empty()) =>
                {
                    types.push(text.to_string());
                }
                _ => self.report(
                    value.span().or(span.clone()),
                    Severity::Error,
                    format!(
                        "types: {} is not a type such as \"image/png\" or \"image/*\"",
                        value.to_string().trim()
                    ),
                ),
            }
        }
        if list.is_empty() {
            self.report(
                span,
                Severity::Error,
                "types is empty; leave it out to take anything".to_string(),
            );
        }
        types
    }
}

/// Reads an action file. The action is there only when nothing is an error.
pub fn parse(text: &str) -> (Option<Action>, Vec<Diagnostic>) {
    let mut parser = Parser {
        text,
        diagnostics: Vec::new(),
    };
    let document = match Document::parse(text) {
        Ok(document) => document,
        Err(error) => {
            let message = error.message().lines().next().unwrap_or("invalid TOML");
            parser.report(error.span(), Severity::Error, format!("syntax: {message}"));
            return (None, parser.diagnostics);
        }
    };
    let root = document.as_table();
    for (key, item) in root.iter() {
        if KEYS.contains(&key) {
            continue;
        }
        let span = root
            .get_key_value(key)
            .and_then(|(key, _)| key.span())
            .or_else(|| item.span());
        let hint = settings::suggest(key, KEYS.into_iter())
            .map(|close| format!("; did you mean {close}?"))
            .unwrap_or_default();
        let what = if matches!(item, Item::Table(_) | Item::ArrayOfTables(_)) {
            "table"
        } else {
            "key"
        };
        parser.report(
            span,
            Severity::Warning,
            format!("unknown {what} {key}{hint}"),
        );
    }
    let name = parser.text(root, "name", "the menu label, such as \"Resize to half\"");
    let name = match name {
        Some((name, span)) if name.trim().is_empty() => {
            parser.report(span, Severity::Error, "name is empty".to_string());
            None
        }
        Some((name, _)) => Some(name.trim().to_string()),
        None if root.get("name").is_none() => {
            parser.report(
                None,
                Severity::Error,
                "name is missing: the label shown in the menu".to_string(),
            );
            None
        }
        None => None,
    };
    let command = parser.text(
        root,
        "command",
        "the command to run, such as \"code {paths}\"",
    );
    let words = match command {
        Some((command, span)) => match words_of(command) {
            Ok(words) => match fills_code(&words) {
                Some((program, flag)) => {
                    parser.report(
                        span,
                        Severity::Error,
                        format!(
                            "{program} {flag} reads its script as code, so a placeholder in it could run a file name; pass names as arguments instead: sh -c '... \"$1\"' sh {{path}}"
                        ),
                    );
                    None
                }
                None => Some((command.to_string(), words)),
            },
            Err(problem) => {
                parser.report(span, Severity::Error, problem);
                None
            }
        },
        None if root.get("command").is_none() => {
            parser.report(
                None,
                Severity::Error,
                "command is missing: the program to run and its arguments".to_string(),
            );
            None
        }
        None => None,
    };
    let types = parser.types(root);
    let count = if root.contains_key("count") {
        parser.choice(root, "count", &Count::NAMES, Count::parse)
    } else {
        Some(Count::Any)
    };
    let place = if root.contains_key("where") {
        parser.choice(root, "where", &Place::NAMES, Place::parse)
    } else {
        Some(Place::Items)
    };
    let terminal = match root.get("terminal") {
        None => Some(false),
        Some(item) => {
            let value = item.as_bool();
            if value.is_none() {
                parser.report(
                    item.span(),
                    Severity::Error,
                    "terminal expects true or false".to_string(),
                );
            }
            value
        }
    };
    if has_errors(&parser.diagnostics) {
        return (None, parser.diagnostics);
    }
    let action = match (name, words, count, place, terminal) {
        (Some(name), Some((command, words)), Some(count), Some(place), Some(terminal)) => {
            Some(Action {
                file: String::new(),
                name,
                command,
                words,
                types,
                count,
                place,
                terminal,
            })
        }
        _ => None,
    };
    (action, parser.diagnostics)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFile {
    pub path: PathBuf,
    /// Left out when the file has errors.
    pub action: Option<Action>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ActionFile {
    pub fn read(path: &Path) -> Self {
        Self::read_as(path, own_ids())
    }

    fn read_as(path: &Path, ids: Option<(u32, u32)>) -> Self {
        let (action, diagnostics) = match read_safely(path, ids) {
            Ok(text) => parse(&text),
            Err(problem) => return Self::refused(path, problem),
        };
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        let action = action.map(|action| Action {
            file: file.into_owned(),
            ..action
        });
        Self {
            path: path.to_path_buf(),
            action,
            diagnostics,
        }
    }

    fn refused(path: &Path, problem: String) -> Self {
        Self {
            path: path.to_path_buf(),
            action: None,
            diagnostics: vec![Diagnostic {
                line: 1,
                severity: Severity::Error,
                message: problem,
            }],
        }
    }
}

/// The user and group this process runs as, without a crate for `geteuid` and `getegid`:
/// `/proc/self` belongs to them.
fn own_ids() -> Option<(u32, u32)> {
    std::fs::metadata("/proc/self")
        .ok()
        .map(|found| (found.uid(), found.gid()))
}

/// Why a file or folder cannot be trusted with actions. An action runs commands as you, so
/// like ssh's StrictModes Raf reads only what nobody else could have written or changed:
/// yours, not writable by others, and writable by its group only when that group is your
/// own primary group, as the private group most distributions give each user with umask 002.
fn untrusted(found: &Metadata, ids: Option<(u32, u32)>, what: &str) -> Option<String> {
    if let Some((uid, _)) = ids
        && found.uid() != uid
    {
        return Some(format!(
            "{what} belongs to another user; actions run commands, so Raf only reads your own"
        ));
    }
    let mode = found.mode() & 0o7777;
    let own_group = ids.is_some_and(|(_, gid)| found.gid() == gid);
    let open = mode & 0o002 != 0 || (mode & 0o020 != 0 && !own_group);
    open.then(|| {
        format!(
            "{what} can be changed by other users (mode {mode:o}); actions run commands, so make it yours alone with chmod go-w"
        )
    })
}

fn read_safely(path: &Path, ids: Option<(u32, u32)>) -> Result<String, String> {
    let cannot = |error: std::io::Error| format!("cannot read the file: {error}");
    let found = std::fs::metadata(path).map_err(cannot)?;
    if found.len() > LARGEST {
        return Err(format!(
            "the file is {} bytes; an action file can be at most 64 KiB",
            found.len()
        ));
    }
    if let Some(problem) = untrusted(&found, ids, "the file") {
        return Err(problem);
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .map_err(cannot)?
        .take(LARGEST + 1)
        .read_to_string(&mut text)
        .map_err(cannot)?;
    if text.len() as u64 > LARGEST {
        return Err("the file grew past 64 KiB while it was read".to_string());
    }
    Ok(text)
}

pub fn directory() -> PathBuf {
    super::config_directory().join("actions")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Actions {
    files: Vec<ActionFile>,
}

impl Actions {
    pub fn load(directory: &Path) -> Self {
        Self::load_as(directory, own_ids())
    }

    fn load_as(directory: &Path, ids: Option<(u32, u32)>) -> Self {
        let shared = std::fs::metadata(directory)
            .ok()
            .and_then(|found| untrusted(&found, ids, "the actions folder"));
        Self {
            files: palettes::files_in(directory)
                .into_iter()
                .map(|(_, path)| match &shared {
                    Some(problem) => ActionFile::refused(&path, problem.clone()),
                    None => ActionFile::read_as(&path, ids),
                })
                .collect(),
        }
    }

    pub fn files(&self) -> &[ActionFile] {
        &self.files
    }

    /// The actions for `menu` on items of these content types, sorted by name.
    pub fn matching(
        &self,
        menu: Menu,
        content_types: &[&str],
        is_a: &dyn Fn(&str, &str) -> bool,
    ) -> Vec<Action> {
        let mut found: Vec<Action> = self
            .files
            .iter()
            .filter_map(|file| file.action.as_ref())
            .filter(|action| action.accepts(menu, content_types, is_a))
            .cloned()
            .collect();
        found.sort_by_cached_key(|action| (action.name.to_lowercase(), action.name.clone()));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn chmod(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Writes an action file with a mode that does not depend on the umask.
    pub(crate) fn write_action(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        chmod(path, 0o644);
    }

    fn action(text: &str) -> Action {
        let (action, diagnostics) = parse(text);
        assert!(!has_errors(&diagnostics), "{diagnostics:?}");
        action.unwrap()
    }

    fn messages(text: &str) -> Vec<String> {
        parse(text).1.iter().map(ToString::to_string).collect()
    }

    fn with(command: &str) -> Action {
        action(&format!("name = \"Test\"\ncommand = '''{command}'''\n"))
    }

    fn strings(arguments: &[OsString]) -> Vec<&str> {
        arguments
            .iter()
            .map(|word| word.to_str().unwrap())
            .collect()
    }

    fn no_subclasses(_: &str, _: &str) -> bool {
        false
    }

    #[test]
    fn a_full_file_is_read() {
        let read = action(
            "name = \" Resize to half \"\ncommand = \"magick {path} -resize 50% {stem}-half.{ext}\"\n\
             types = [\"image/*\", \"inode/directory\"]\ncount = \"one\"\nwhere = \"both\"\nterminal = true\n",
        );
        assert_eq!(read.name, "Resize to half");
        assert_eq!(read.types, ["image/*", "inode/directory"]);
        assert_eq!(read.count, Count::One);
        assert_eq!(read.place, Place::Both);
        assert!(read.terminal);
        assert!(read.runs_per_item());
        assert_eq!(read.summary(), "both; image/*, inode/directory, one");
    }

    #[test]
    fn leaving_things_out_takes_any_item_in_the_items_menu() {
        let read = with("code {paths}");
        assert_eq!(read.count, Count::Any);
        assert_eq!(read.place, Place::Items);
        assert!(read.types.is_empty());
        assert!(!read.terminal);
        assert!(!read.runs_per_item());
        assert_eq!(read.summary(), "items; anything");
    }

    #[test]
    fn missing_and_wrong_fields_are_errors() {
        assert_eq!(
            messages("command = \"ls\"\n"),
            ["line 1: error: name is missing: the label shown in the menu"]
        );
        assert_eq!(
            messages("name = \"A\"\n"),
            ["line 1: error: command is missing: the program to run and its arguments"]
        );
        assert_eq!(
            messages(
                "name = \"\"\ncommand = 5\ncount = \"two\"\nwhere = \"desk\"\nterminal = \"yes\"\ntypes = [\"png\", 3]\nnmae = 1\n"
            ),
            [
                "line 7: warning: unknown key nmae; did you mean name?",
                "line 1: error: name is empty",
                "line 2: error: command expects the command to run, such as \"code {paths}\"",
                "line 6: error: types: \"png\" is not a type such as \"image/png\" or \"image/*\"",
                "line 6: error: types: 3 is not a type such as \"image/png\" or \"image/*\"",
                "line 3: error: count is \"two\"; use one of \"one\", \"many\", \"any\"",
                "line 4: error: where is \"desk\"; use one of \"items\", \"folder\", \"both\"",
                "line 5: error: terminal expects true or false",
            ]
        );
        assert!(
            parse("name = \"A\"\ncommand = \"ls\"\ntypes = []\n")
                .0
                .is_none()
        );
        let broken = messages("name = \"A\n");
        assert_eq!(broken.len(), 1);
        assert!(
            broken[0].starts_with("line 1: error: syntax: "),
            "{broken:?}"
        );
    }

    #[test]
    fn a_warning_keeps_the_action() {
        let (read, diagnostics) = parse("name = \"A\"\ncommand = \"ls\"\ncolour = 1\n");
        assert!(read.is_some());
        assert_eq!(diagnostics.len(), 1);
    }

    #[test]
    fn bad_commands_are_errors() {
        let problem = |command: &str| {
            messages(&format!("name = \"A\"\ncommand = '{command}'\n"))
                .into_iter()
                .next()
                .unwrap_or_default()
        };
        assert_eq!(problem(""), "line 2: error: command is empty");
        assert_eq!(
            problem("ls \"a"),
            "line 2: error: command has a quote that is not closed"
        );
        assert_eq!(
            problem("ls {pth}"),
            "line 2: error: unknown placeholder {pth}; did you mean {path}?"
        );
        assert_eq!(
            problem("ls {nonsense}"),
            "line 2: error: unknown placeholder {nonsense}"
        );
        assert_eq!(
            problem("ls --files={paths}"),
            "line 2: error: {paths} must be a whole argument, as in `code {paths}`, not part of \"--files={paths}\""
        );
        assert_eq!(
            problem("ls {name"),
            "line 2: error: a { with no } in \"{name\"; write {{ for a brace"
        );
        assert_eq!(
            problem("ls name}"),
            "line 2: error: a } with no { in \"name}\"; write }} for a brace"
        );
    }

    #[test]
    fn placeholders_in_code_for_a_shell_or_interpreter_are_errors() {
        let refused = |command: &str| {
            let (read, problems) = parse(&format!("name = \"A\"\ncommand = '''{command}'''\n"));
            let error = problems
                .iter()
                .any(|problem| problem.message.contains("pass names as arguments instead"));
            assert_eq!(read.is_none(), error, "{command}: {problems:?}");
            error
        };
        for command in [
            "sh -c \"echo {name}\"",
            "/bin/bash -lc \"echo {path}\"",
            "sh -ce \"echo {path}\"",
            "sh -xc \"echo {path}\"",
            "sh -c -- \"echo {path}\"",
            "env FOO=1 sh -c \"echo {path}\"",
            "nohup dash -c \"x {stem}\"",
            "setsid zsh -c \"x {stem}\"",
            "nice -n 5 ksh -c \"x {ext}\"",
            "busybox ash -c \"x {name}\"",
            "flatpak-spawn --host sh -c \"x {path}\"",
            "sudo mksh -c \"x {path}\"",
            "doas tcsh -c \"x {path}\"",
            "fish --command \"x {path}\"",
            "nu -c \"x {path}\"",
            "pwsh -Command \"x {path}\"",
            "python3 -c \"print({name})\"",
            "python -c \"x {path}\"",
            "perl -e \"x {path}\"",
            "perl -ne \"x {path}\"",
            "perl -E \"x {path}\"",
            "ruby -e \"x {path}\"",
            "node -e \"x {path}\"",
            "sh -c{path}",
            "sh -c \"x {folder}\"",
        ] {
            assert!(refused(command), "{command}");
        }
        for command in [
            "sh -c \"echo \\\"$1\\\"\" sh {path}",
            "sh -ce 'magick \"$1\" \"${{1%.*}}.png\"' sh {path}",
            "env sh -c 'x \"$@\"' sh {paths}",
            "python3 tool.py {path}",
            "echo -c {name}",
            "perl -w tool.pl {path}",
            "code {paths}",
        ] {
            assert!(!refused(command), "{command}");
        }
    }

    #[test]
    fn a_name_that_looks_like_an_option_gets_its_folder_in_front() {
        let read = with("rm {name} {stem}.bak x{name} {path} --to={name}");
        let runs = read.runs(&[PathBuf::from("/d/-rf")], Path::new("/d"), Menu::Items);
        assert_eq!(
            strings(&runs[0].arguments),
            ["rm", "./-rf", "./-rf.bak", "x-rf", "/d/-rf", "--to=-rf"]
        );
    }

    #[test]
    fn braces_are_escaped_by_doubling() {
        let read = with("printf {{}}-{name}-}}{{");
        let runs = read.runs(&[PathBuf::from("/d/a.txt")], Path::new("/d"), Menu::Items);
        assert_eq!(strings(&runs[0].arguments), ["printf", "{}-a.txt-}{"]);
    }

    #[test]
    fn placeholders_are_filled_in_each_argument() {
        let read = with("magick \"{path}\" -resize 50% \"{folder}/{stem}-half.{ext}\" {name}");
        let items = [
            PathBuf::from("/p/My Photo.jpeg"),
            PathBuf::from("/p/sub/raw"),
        ];
        let runs = read.runs(&items, Path::new("/p"), Menu::Items);
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].folder, Path::new("/p"));
        assert_eq!(
            strings(&runs[0].arguments),
            [
                "magick",
                "/p/My Photo.jpeg",
                "-resize",
                "50%",
                "/p/My Photo-half.jpeg",
                "My Photo.jpeg"
            ]
        );
        // An item from a search runs in its own folder.
        assert_eq!(runs[1].folder, Path::new("/p/sub"));
        assert_eq!(
            strings(&runs[1].arguments),
            [
                "magick",
                "/p/sub/raw",
                "-resize",
                "50%",
                "/p/sub/raw-half.",
                "raw"
            ]
        );
    }

    #[test]
    fn quoting_is_kept_and_names_stay_one_literal_argument() {
        let read = with("tool \"a b\" \"'c d'\" x\\ y {name} --to={stem}.out");
        let evil = PathBuf::from("/d/it's \"$(rm -rf ~)\" `id`; x.txt");
        let runs = read.runs(std::slice::from_ref(&evil), Path::new("/d"), Menu::Items);
        assert_eq!(
            strings(&runs[0].arguments),
            [
                "tool",
                "a b",
                "'c d'",
                "x y",
                "it's \"$(rm -rf ~)\" `id`; x.txt",
                "--to=it's \"$(rm -rf ~)\" `id`; x.out",
            ]
        );
    }

    #[test]
    fn a_command_without_item_placeholders_runs_once_for_all() {
        let read = with("code --wait {paths} {folder}");
        let items = [PathBuf::from("/w/a b"), PathBuf::from("/w/c")];
        let runs = read.runs(&items, Path::new("/w"), Menu::Items);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].folder, Path::new("/w"));
        assert_eq!(
            strings(&runs[0].arguments),
            ["code", "--wait", "/w/a b", "/w/c", "/w"]
        );
    }

    #[test]
    fn the_folder_menu_runs_in_the_folder_itself() {
        let read = with("tool {path} {name} {folder}");
        let folder = PathBuf::from("/home/me/Work");
        let runs = read.runs(std::slice::from_ref(&folder), &folder, Menu::Folder);
        assert_eq!(runs[0].folder, folder);
        assert_eq!(
            strings(&runs[0].arguments),
            ["tool", "/home/me/Work", "Work", "/home/me/Work"]
        );
    }

    #[test]
    fn stem_and_ext_follow_the_last_dot() {
        let read = with("x {stem} {ext}");
        let run = |name: &str| {
            let runs = read.runs(&[PathBuf::from(name)], Path::new("/"), Menu::Items);
            strings(&runs[0].arguments)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(run("/a/photos.tar.gz"), ["x", "photos.tar", "gz"]);
        assert_eq!(run("/a/.bashrc"), ["x", ".bashrc", ""]);
        assert_eq!(run("/a/README"), ["x", "README", ""]);
    }

    #[test]
    fn types_are_globs() {
        assert!(type_matches("image/*", "image/png"));
        assert!(type_matches("*", "inode/directory"));
        assert!(type_matches("text/x-*src", "text/x-csrc"));
        assert!(type_matches("IMAGE/PNG", "image/png"));
        assert!(!type_matches("image/*", "video/mp4"));
        assert!(!type_matches("image/png", "image/pngx"));
    }

    #[test]
    fn actions_match_by_type_count_and_menu() {
        let images = action(
            "name = \"I\"\ncommand = \"x {path}\"\ntypes = [\"image/*\"]\ncount = \"one\"\n",
        );
        assert!(images.accepts(Menu::Items, &["image/png"], &no_subclasses));
        assert!(!images.accepts(Menu::Items, &["image/png", "image/jpeg"], &no_subclasses));
        assert!(!images.accepts(Menu::Items, &["text/plain"], &no_subclasses));
        assert!(!images.accepts(Menu::Folder, &["image/png"], &no_subclasses));
        assert!(!images.accepts(Menu::Items, &[], &no_subclasses));

        let many =
            action("name = \"M\"\ncommand = \"x {paths}\"\ncount = \"many\"\nwhere = \"both\"\n");
        assert!(!many.accepts(Menu::Items, &["text/plain"], &no_subclasses));
        assert!(many.accepts(
            Menu::Items,
            &["text/plain", "inode/directory"],
            &no_subclasses
        ));

        let folders = action(
            "name = \"F\"\ncommand = \"x {path}\"\ntypes = [\"inode/directory\"]\nwhere = \"folder\"\n",
        );
        assert!(folders.accepts(Menu::Folder, &["inode/directory"], &no_subclasses));
        assert!(!folders.accepts(Menu::Items, &["inode/directory"], &no_subclasses));

        let text = action("name = \"T\"\ncommand = \"x {path}\"\ntypes = [\"text/plain\"]\n");
        let script_is_text = |found: &str, wanted: &str| {
            found == "application/x-shellscript" && wanted == "text/plain"
        };
        assert!(text.accepts(Menu::Items, &["application/x-shellscript"], &script_is_text));
        assert!(!text.accepts(Menu::Items, &["application/x-shellscript"], &no_subclasses));
    }

    #[test]
    fn the_folder_is_loaded_sorted_by_name_and_broken_files_are_kept_apart() {
        let directory = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| write_action(&directory.path().join(name), text);
        write("b.toml", "name = \"alpha\"\ncommand = \"a {path}\"\n");
        write(
            "a.toml",
            "name = \"Zed\"\ncommand = \"z {paths}\"\nwhere = \"both\"\n",
        );
        write("bad.toml", "name = \"Bad\"\ncommand = \"b {nope}\"\n");
        write("notes.txt", "name = \"Notes\"\ncommand = \"n\"\n");
        write(".hidden.toml", "name = \"Hidden\"\ncommand = \"h\"\n");
        let actions = Actions::load(directory.path());
        assert_eq!(actions.files().len(), 3);
        let bad = actions
            .files()
            .iter()
            .find(|file| file.path.ends_with("bad.toml"))
            .unwrap();
        assert!(bad.action.is_none());
        assert!(has_errors(&bad.diagnostics));
        let names = |menu| -> Vec<String> {
            actions
                .matching(menu, &["text/plain"], &no_subclasses)
                .into_iter()
                .map(|action| action.name)
                .collect()
        };
        assert_eq!(names(Menu::Items), ["alpha", "Zed"]);
        let first = &actions.matching(Menu::Items, &["text/plain"], &no_subclasses)[0];
        assert_eq!(first.file, "b.toml");
        assert_eq!(names(Menu::Folder), ["Zed"]);
        assert_eq!(
            Actions::load(&directory.path().join("absent")),
            Actions::default()
        );
    }

    #[test]
    fn the_terminal_script_runs_each_command_literally_in_its_folder() {
        use std::os::unix::ffi::OsStringExt;
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("one 'quoted' $(touch pwned)");
        let second = directory.path().join("two\nlines; touch pwned #");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let invalid = OsString::from_vec(b"bad \xff name".to_vec());
        let nasty: Vec<OsString> = vec![
            OsString::from("a b"),
            OsString::from("it's \"q\""),
            OsString::from("x;touch pwned;#.txt"),
            OsString::from("$(touch pwned) `touch pwned`"),
            OsString::from("new\nline"),
            OsString::new(),
            invalid,
        ];
        let mut arguments: Vec<OsString> =
            ["sh", "-c", "pwd > out; printf '%s|' \"$@\" >> out", "x"]
                .into_iter()
                .map(OsString::from)
                .collect();
        arguments.extend(nasty.iter().cloned());
        let runs = [
            Run {
                folder: first.clone(),
                arguments,
            },
            Run {
                folder: second.clone(),
                arguments: ["touch", "made here"]
                    .into_iter()
                    .map(OsString::from)
                    .collect(),
            },
        ];
        let script = directory.path().join("script");
        std::fs::write(&script, terminal_script(&runs, "Press 'Enter'")).unwrap();
        let output = std::process::Command::new("sh")
            .arg(&script)
            .current_dir(directory.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).ends_with("\nPress 'Enter'"));
        assert!(!script.exists(), "the script removes itself");
        let mut expected = first.as_os_str().as_bytes().to_vec();
        expected.push(b'\n');
        for word in &nasty {
            expected.extend_from_slice(word.as_bytes());
            expected.push(b'|');
        }
        assert_eq!(std::fs::read(first.join("out")).unwrap(), expected);
        assert!(second.join("made here").exists());
        for folder in [directory.path(), first.as_path(), second.as_path()] {
            assert!(!folder.join("pwned").exists());
        }
    }

    #[test]
    fn files_others_could_change_are_refused() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("actions");
        std::fs::create_dir(&folder).unwrap();
        chmod(&folder, 0o700);
        let file = folder.join("a.toml");
        write_action(&file, "name = \"A\"\ncommand = \"ls {path}\"\n");
        let message = |actions: &Actions| actions.files()[0].diagnostics[0].message.clone();
        let ids = own_ids();
        let loads = |ids| Actions::load_as(&folder, ids).files()[0].action.is_some();
        assert!(loads(ids));

        // Writable by your own private group, as umask 002 leaves it: fine.
        chmod(&file, 0o664);
        assert!(loads(ids));
        let other_group = ids.map(|(uid, gid)| (uid, gid + 1));
        assert!(!loads(other_group));
        assert!(
            message(&Actions::load_as(&folder, other_group))
                .starts_with("the file can be changed by other users (mode 664)")
        );

        chmod(&file, 0o666);
        assert!(!loads(ids));

        chmod(&file, 0o644);
        chmod(&folder, 0o775);
        assert!(loads(ids));
        assert!(!loads(other_group));
        chmod(&folder, 0o777);
        let loaded = Actions::load_as(&folder, ids);
        assert!(loaded.files()[0].action.is_none());
        assert!(message(&loaded).starts_with("the actions folder can be changed by other users"));
        chmod(&folder, 0o755);

        let someone_else = ids.map(|(uid, gid)| (uid + 1, gid));
        let loaded = Actions::load_as(&folder, someone_else);
        assert!(loaded.files()[0].action.is_none());
        assert!(message(&loaded).contains("belongs to another user"));

        let mut big = String::from("name = \"A\"\ncommand = \"ls {path}\"\n");
        big.push_str(&"# padding\n".repeat(7000));
        write_action(&file, &big);
        let loaded = Actions::load_as(&folder, ids);
        assert!(loaded.files()[0].action.is_none());
        assert!(message(&loaded).contains("at most 64 KiB"));
    }
}
