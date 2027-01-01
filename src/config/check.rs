use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use toml_edit::{Document, Item, TableLike};

use super::icon_themes;
use super::settings::{self, Raw, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub severity: Severity,
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            Severity::Warning => "warning",
            Severity::Error => "error",
        };
        write!(
            formatter,
            "line {}: {severity}: {}",
            self.line, self.message
        )
    }
}

pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error)
}

pub type Values = BTreeMap<String, Value>;

#[derive(Debug, Default)]
pub struct Checked {
    pub values: Values,
    pub diagnostics: Vec<Diagnostic>,
}

pub(super) fn line_at(text: &str, offset: usize) -> usize {
    let end = offset.min(text.len());
    text.as_bytes()[..end]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        + 1
}

fn raw_of(value: &toml_edit::Value) -> Raw {
    match value {
        toml_edit::Value::String(text) => Raw::Text(text.value().clone()),
        toml_edit::Value::Integer(number) => Raw::Int(*number.value()),
        toml_edit::Value::Boolean(flag) => Raw::Bool(*flag.value()),
        toml_edit::Value::Array(items) => Raw::List(items.iter().map(raw_of).collect()),
        toml_edit::Value::Float(_) => Raw::Other("a decimal number"),
        toml_edit::Value::Datetime(_) => Raw::Other("a date"),
        toml_edit::Value::InlineTable(_) => Raw::Other("a table"),
    }
}

fn join(section: &str, name: &str) -> String {
    if section.is_empty() {
        name.to_string()
    } else {
        format!("{section}.{name}")
    }
}

fn names_in(section: &str) -> impl Iterator<Item = &'static str> {
    settings::all()
        .iter()
        .filter(move |setting| setting.section() == section)
        .map(|setting| setting.name())
}

fn tables_in(section: &str) -> Vec<&'static str> {
    let mut tables: Vec<&str> = settings::all()
        .iter()
        .filter_map(|setting| {
            let below = if section.is_empty() {
                setting.section()
            } else {
                setting.section().strip_prefix(section)?.strip_prefix('.')?
            };
            below.split('.').next().filter(|name| !name.is_empty())
        })
        .collect();
    tables.dedup();
    tables
}

struct Checker<'t> {
    text: &'t str,
    palettes: Option<&'t [String]>,
    icon_dirs: Option<&'t [PathBuf]>,
    checked: Checked,
}

impl Checker<'_> {
    fn icon_theme_is_usable(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        value: &Value,
    ) -> bool {
        let (Some(dirs), Value::Text(name)) = (self.icon_dirs, value) else {
            return true;
        };
        if name == icon_themes::SYSTEM {
            return true;
        }
        let themes = icon_themes::scan(dirs);
        if themes.iter().any(|theme| theme.id == *name) {
            return true;
        }
        let hint = settings::suggest(name, themes.iter().map(|theme| theme.id.as_str()))
            .map(|close| format!("; did you mean \"{close}\"?"))
            .unwrap_or_default();
        self.report(
            span,
            Severity::Warning,
            format!(
                "theme.icon_theme = \"{name}\" is not an installed icon theme; using the system one{hint}"
            ),
        );
        false
    }

    fn palette(&mut self, span: Option<std::ops::Range<usize>>, value: &Value) {
        let (Some(names), Value::Text(name)) = (self.palettes, value) else {
            return;
        };
        if names.contains(name) {
            return;
        }
        let hint = settings::suggest(name, names.iter().map(String::as_str))
            .map(|close| format!("; did you mean \"{close}\"?"))
            .unwrap_or_default();
        self.report(
            span,
            Severity::Warning,
            format!(
                "theme.palette = \"{name}\" is not a palette; using \"{}\"{hint}",
                super::palettes::DEFAULT
            ),
        );
    }

    fn report(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        severity: Severity,
        message: String,
    ) {
        let line = span.map_or(1, |span| line_at(self.text, span.start));
        self.checked.diagnostics.push(Diagnostic {
            line,
            severity,
            message,
        });
    }

    fn unknown(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        section: &str,
        name: &str,
        is_table: bool,
    ) {
        let path = join(section, name);
        if let Some(what) = settings::retired(&path).filter(|_| !is_table) {
            self.report(
                span,
                Severity::Warning,
                format!("{path} is no longer read: {what}"),
            );
            return;
        }
        let close = if is_table {
            settings::suggest(name, tables_in(section).into_iter())
        } else {
            settings::suggest(name, names_in(section))
        };
        let hint = close
            .map(|close| format!("; did you mean {}?", join(section, close)))
            .unwrap_or_default();
        let what = if is_table { "table" } else { "key" };
        self.report(
            span,
            Severity::Warning,
            format!("unknown {what} {path}{hint}"),
        );
    }

    fn value(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        path: String,
        value: &toml_edit::Value,
    ) {
        let Some(setting) = settings::find(&path) else {
            return;
        };
        match setting.coerce(&raw_of(value)) {
            Ok((value, note)) => {
                if let Some(note) = note {
                    self.report(span.clone(), Severity::Warning, note);
                }
                if path == "theme.palette" {
                    self.palette(span, &value);
                } else if path == "theme.icon_theme" && !self.icon_theme_is_usable(span, &value) {
                    return;
                }
                self.checked.values.insert(path, value);
            }
            Err(problem) => self.report(span, Severity::Error, problem),
        }
    }

    fn table(&mut self, section: &str, table: &dyn TableLike) {
        for (name, item) in table.iter() {
            let span = table
                .get_key_value(name)
                .and_then(|(key, _)| key.span())
                .or_else(|| item.span());
            let path = join(section, name);
            let is_setting = settings::find(&path).is_some();
            let is_section = settings::is_section(&path);
            match (item, item.as_table_like()) {
                (Item::ArrayOfTables(_), _) => self.report(
                    span,
                    Severity::Error,
                    format!("[[{path}]] is a list of tables; Raf has no such setting"),
                ),
                (_, Some(_)) if is_setting => self.report(
                    span,
                    Severity::Error,
                    format!("{path} is a setting, not a table"),
                ),
                (_, Some(children)) if is_section => self.table(&path, children),
                (_, Some(_)) => self.unknown(span, section, name, true),
                (Item::Value(value), None) if is_setting => self.value(span, path, value),
                (Item::Value(_), None) if is_section => self.report(
                    span,
                    Severity::Error,
                    format!("{path} is a table of settings, not a value"),
                ),
                (Item::Value(_), None) => self.unknown(span, section, name, false),
                _ => {}
            }
        }
    }
}

pub fn check(text: &str) -> Checked {
    run(text, None, None)
}

pub fn check_with_palettes(text: &str, palettes: &[String]) -> Checked {
    check_installed(text, palettes, &icon_themes::search_dirs())
}

pub fn check_installed(text: &str, palettes: &[String], icon_dirs: &[PathBuf]) -> Checked {
    run(text, Some(palettes), Some(icon_dirs))
}

fn run(text: &str, palettes: Option<&[String]>, icon_dirs: Option<&[PathBuf]>) -> Checked {
    let mut checker = Checker {
        text,
        palettes,
        icon_dirs,
        checked: Checked::default(),
    };
    match Document::parse(text) {
        Ok(document) => checker.table("", document.as_table()),
        Err(error) => {
            let message = error.message().lines().next().unwrap_or("invalid TOML");
            checker.report(error.span(), Severity::Error, format!("syntax: {message}"));
        }
    }
    checker.checked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(text: &str) -> Vec<String> {
        check(text)
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_clean_file_has_no_diagnostics() {
        let checked = check(
            "appearance = \"dark\"\n\n[view]\ndefault = \"grid\"\n\n[keys]\nreload = [\"F5\"]\n\n[theme.dark]\naccent = \"#ffffff\"\n",
        );
        assert!(checked.diagnostics.is_empty());
        assert_eq!(checked.values["appearance"], Value::Text("dark".into()));
        assert_eq!(checked.values["view.default"], Value::Text("grid".into()));
        assert_eq!(
            checked.values["keys.reload"],
            Value::List(vec!["F5".into()])
        );
        assert_eq!(
            checked.values["theme.dark.accent"],
            Value::Text("#ffffff".into())
        );
        assert_eq!(checked.values.len(), 4);
    }

    #[test]
    fn an_empty_file_is_fine() {
        let checked = check("");
        assert!(checked.diagnostics.is_empty());
        assert!(checked.values.is_empty());
    }

    #[test]
    fn syntax_errors_carry_their_line() {
        let found = check("[view]\ndefault = \"list\"\nshow_hidden = \n").diagnostics;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].severity, Severity::Error);
        assert_eq!(found[0].line, 3);
        assert!(found[0].message.starts_with("syntax: "));
        assert!(has_errors(&found));
    }

    #[test]
    fn out_of_range_numbers_are_clamped_with_a_warning() {
        let checked = check("[view]\n\ngrid_icon_size = 9000\n");
        assert_eq!(
            messages("[view]\n\ngrid_icon_size = 9000\n"),
            ["line 3: warning: view.grid_icon_size = 9000 is outside 24 to 256; using 256"]
        );
        assert_eq!(checked.values["view.grid_icon_size"], Value::Int(256));
        assert!(!has_errors(&checked.diagnostics));
    }

    #[test]
    fn wrong_types_and_choices_are_errors_and_are_not_applied() {
        let text = "[view]\nshow_hidden = \"yes\"\ndefault = \"tree\"\n[window]\nwidth = 12.5\n";
        assert_eq!(
            messages(text),
            [
                "line 2: error: view.show_hidden expects true or false",
                "line 3: error: view.default = \"tree\" is not one of \"list\" or \"grid\"",
                "line 5: error: window.width expects a whole number from 320 to 7680",
            ]
        );
        assert!(check(text).values.is_empty());
    }

    #[test]
    fn unknown_keys_and_tables_are_warnings_with_a_suggestion() {
        assert_eq!(
            messages(
                "[view]\nshow_hiden = true\nzoom = 2\n[sorting]\nby = \"name\"\n[theme.drak]\n"
            ),
            [
                "line 2: warning: unknown key view.show_hiden; did you mean view.show_hidden?",
                "line 3: warning: unknown key view.zoom",
                "line 4: warning: unknown table sorting",
                "line 6: warning: unknown table theme.drak; did you mean theme.dark?",
            ]
        );
    }

    #[test]
    fn retired_sidebar_keys_only_warn() {
        let text =
            "[sidebar]\npinned = [\"~/a\"]\ndrag_to_pin = false\norder = [\"pinned\", \"home\"]\n";
        let checked = check(text);
        assert!(
            !has_errors(&checked.diagnostics),
            "{:?}",
            checked.diagnostics
        );
        assert_eq!(
            messages(text),
            [
                "line 2: warning: sidebar.pinned is no longer read: its folders were moved to the GTK bookmarks, so the line can be deleted",
                "line 3: warning: sidebar.drag_to_pin is no longer read: dragging a folder into the sidebar always bookmarks it now, so the line can be deleted",
                "line 4: warning: sidebar.order: \"pinned\" is \"bookmarks\" now; using that",
            ]
        );
        let Some(Value::List(order)) = checked.values.get("sidebar.order") else {
            panic!("the order was not read");
        };
        assert_eq!(&order[..2], ["bookmarks", "home"]);
    }

    #[test]
    fn tables_and_values_cannot_swap_places() {
        assert_eq!(
            messages("view = 3\n[sort.by]\nx = 1\n[[cache]]\n"),
            [
                "line 1: error: view is a table of settings, not a value",
                "line 2: error: sort.by is a setting, not a table",
                "line 4: error: [[cache]] is a list of tables; Raf has no such setting",
            ]
        );
    }

    #[test]
    fn inline_tables_and_dotted_keys_work_like_tables() {
        let checked = check(
            "view = { default = \"grid\" }\nsort.by = \"size\"\ntheme.dark.accent = \"#000\"\n",
        );
        assert!(checked.diagnostics.is_empty());
        assert_eq!(checked.values.len(), 3);
    }

    #[test]
    fn bad_keys_and_colours_are_errors() {
        assert_eq!(
            messages("[keys]\nreload = \"r\"\nnew_tab = 5\n[theme]\naccent = \"amber\"\n"),
            [
                "line 2: error: keys.reload: \"r\" needs <Control>, <Alt> or <Super>; without one only function keys, Delete and Space can be bound",
                "line 3: error: keys.new_tab expects a key such as \"<Control>t\", or a list of keys; \"\" or [] means no shortcut",
                "line 5: error: theme.accent: \"amber\" is not a colour; use \"#RRGGBB\" or \"#RRGGBBAA\"",
            ]
        );
    }

    #[test]
    fn a_missing_icon_theme_warns_and_falls_back_to_the_system_one() {
        let root = tempfile::tempdir().unwrap();
        let theme = root.path().join("Papirus");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(
            theme.join("index.theme"),
            "[Icon Theme]\nName=Papirus\nDirectories=16x16/apps\n",
        )
        .unwrap();
        let dirs = [root.path().to_path_buf()];
        let installed = check_installed("[theme]\nicon_theme = \"Papirus\"\n", &[], &dirs);
        assert!(installed.diagnostics.is_empty());
        assert_eq!(
            installed.values["theme.icon_theme"],
            Value::Text("Papirus".into())
        );
        assert!(
            check_installed("[theme]\nicon_theme = \"system\"\n", &[], &dirs)
                .diagnostics
                .is_empty()
        );
        let missing = check_installed("[theme]\n\nicon_theme = \"Papyrus\"\n", &[], &dirs);
        assert_eq!(
            missing
                .diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            [
                "line 3: warning: theme.icon_theme = \"Papyrus\" is not an installed icon theme; using the system one; did you mean \"Papirus\"?"
            ]
        );
        assert!(!missing.values.contains_key("theme.icon_theme"));
        assert!(
            check("[theme]\nicon_theme = \"Papyrus\"\n")
                .diagnostics
                .is_empty()
        );
    }
}
