//! Custom actions: one TOML file each in `~/.config/raf/actions`, shown in the right-click
//! menu. A command is split into arguments the way `terminal.command` is, with no shell, and
//! the placeholders are filled in each argument afterwards, so a file name is always one
//! literal argument however it is spelled.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use gtk::glib;
use toml_edit::{Document, Item, TableLike};

use super::check::{Diagnostic, Severity, has_errors, line_at};
use super::{palettes, settings};

const KEYS: [&str; 6] = ["name", "command", "types", "count", "where", "terminal"];
const PLACEHOLDERS: [&str; 6] = ["path", "name", "stem", "ext", "folder", "paths"];
const SHELLS: [&str; 6] = ["sh", "bash", "dash", "zsh", "ksh", "fish"];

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
                    for piece in pieces {
                        match (piece, item) {
                            (Piece::Text(text), _) => argument.push(text),
                            (Piece::Field(Field::Folder), _) => argument.push(folder),
                            (Piece::Field(field), Some(item)) => {
                                argument.push(field_value(*field, item, folder));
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

/// Every run in one `sh`, for a terminal. One terminal for the whole selection rather than a
/// window per item, and `sh` only because terminals take a single command; the loop below
/// slices the argument list instead of building a script, so nothing chosen is ever code.
///
/// Each run is: its length, its folder, then its words. For a terminal: each in its own folder, then a line that waits
/// for Enter so the output stays readable. The script is fixed; names only ever travel as
/// positional arguments, never as code.
pub fn in_one_shell(runs: &[Run], closing: &str) -> Vec<OsString> {
    const SCRIPT: &str = "m=$1; shift\n\
        while [ $# -gt 0 ]; do\n\
        n=$1; shift\n\
        (cd -- \"$1\" || exit; shift; i=0\n\
        while [ $i -lt $n ]; do set -- \"$@\" \"$1\"; shift; i=$((i + 1)); done\n\
        shift $(($# - n)); \"$@\")\n\
        shift $((n + 1))\n\
        done\n\
        printf '\\n%s' \"$m\"; read -r _ || :";
    let mut arguments: Vec<OsString> = ["sh", "-c", SCRIPT, "sh", closing]
        .into_iter()
        .map(OsString::from)
        .collect();
    for run in runs {
        arguments.push(run.arguments.len().to_string().into());
        arguments.push(run.folder.as_os_str().to_owned());
        arguments.extend(run.arguments.iter().cloned());
    }
    arguments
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

/// A placeholder in a `sh -c` script is read by the shell as code.
fn fills_a_script(words: &[Word]) -> bool {
    let program = words.first().and_then(Word::literal).unwrap_or_default();
    let program = Path::new(&program)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_string();
    if !SHELLS.contains(&program.as_str()) {
        return false;
    }
    words.windows(2).any(|pair| {
        let flag = pair[0].literal().unwrap_or_default();
        flag.starts_with('-')
            && !flag.starts_with("--")
            && flag.ends_with('c')
            && pair[1].has_fields()
    })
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
            Ok(words) => {
                if fills_a_script(&words) {
                    parser.report(
                        span,
                        Severity::Warning,
                        "a placeholder inside a sh -c script is read as shell code; pass it as an argument instead: sh -c '... \"$1\"' sh {path}".to_string(),
                    );
                }
                Some((command.to_string(), words))
            }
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
        let (action, diagnostics) = match std::fs::read_to_string(path) {
            Ok(text) => parse(&text),
            Err(error) => (
                None,
                vec![Diagnostic {
                    line: 1,
                    severity: Severity::Error,
                    message: format!("cannot read the file: {error}"),
                }],
            ),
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
        Self {
            files: palettes::files_in(directory)
                .into_iter()
                .map(|(_, path)| ActionFile::read(&path))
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
    fn placeholders_in_a_shell_script_are_warned_about() {
        let warned = |command: &str| {
            !parse(&format!("name = \"A\"\ncommand = '''{command}'''\n"))
                .1
                .is_empty()
        };
        assert!(warned("sh -c \"echo {name}\""));
        assert!(warned("/bin/bash -lc \"echo {path}\""));
        assert!(!warned("sh -c \"echo \\\"$1\\\"\" sh {path}"));
        assert!(!warned("echo -c {name}"));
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
        let write =
            |name: &str, text: &str| std::fs::write(directory.path().join(name), text).unwrap();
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
    fn the_shell_for_a_terminal_runs_each_command_literally_in_its_folder() {
        let directory = tempfile::tempdir().unwrap();
        let first = directory.path().join("one");
        let second = directory.path().join("two $(touch pwned)");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let runs = [
            Run {
                folder: first.clone(),
                arguments: [
                    "sh",
                    "-c",
                    "pwd > out; printf '%s|' \"$@\" >> out",
                    "x",
                    "a b",
                    "$(touch pwned)",
                ]
                .into_iter()
                .map(OsString::from)
                .collect(),
            },
            Run {
                folder: second.clone(),
                arguments: ["touch", "made here"]
                    .into_iter()
                    .map(OsString::from)
                    .collect(),
            },
        ];
        let arguments = in_one_shell(&runs, "Press Enter");
        let output = std::process::Command::new(&arguments[0])
            .args(&arguments[1..])
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).ends_with("\nPress Enter"));
        let written = std::fs::read_to_string(first.join("out")).unwrap();
        assert_eq!(written, format!("{}\na b|$(touch pwned)|", first.display()));
        assert!(second.join("made here").exists());
        assert!(!first.join("pwned").exists());
        assert!(!directory.path().join("pwned").exists());
    }
}
