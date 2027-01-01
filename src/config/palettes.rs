use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use toml_edit::{Document, Item, TableLike};

use super::check::{Diagnostic, Severity, line_at};
use super::settings;
use super::theme::{self, Colours, SELECTION, TOKENS, Theme};

pub const DEFAULT: &str = "graphite";
pub const SYSTEM: &str = "system";
pub const VARIANTS: [&str; 2] = ["light", "dark"];

const BUILT_IN: &[(&str, &str)] = &[
    ("espresso", include_str!("palettes/espresso.toml")),
    ("fjord", include_str!("palettes/fjord.toml")),
    ("moss", include_str!("palettes/moss.toml")),
    ("nord", include_str!("palettes/nord.toml")),
    ("catppuccin", include_str!("palettes/catppuccin.toml")),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    BuiltIn,
    Custom(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub name: String,
    pub origin: Origin,
    pub diagnostics: Vec<Diagnostic>,
    light: Colours,
    dark: Colours,
}

impl Palette {
    pub fn colours(&self, dark: bool) -> &Colours {
        if dark { &self.dark } else { &self.light }
    }

    pub fn colour(&self, dark: bool, token: &str) -> &str {
        self.colours(dark).get(token).unwrap_or_default()
    }

    pub fn is_custom(&self) -> bool {
        matches!(self.origin, Origin::Custom(_))
    }

    pub fn is_system(&self) -> bool {
        self.name == SYSTEM && !self.is_custom()
    }

    pub fn has_errors(&self) -> bool {
        super::check::has_errors(&self.diagnostics)
    }

    pub fn title(&self) -> String {
        if self.is_custom() {
            return self.name.clone();
        }
        let mut letters = self.name.chars();
        letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default()
    }
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub light: Vec<(&'static str, String)>,
    pub dark: Vec<(&'static str, String)>,
    pub diagnostics: Vec<Diagnostic>,
}

struct Parser<'t> {
    text: &'t str,
    parsed: Parsed,
}

impl Parser<'_> {
    fn report(
        &mut self,
        span: Option<std::ops::Range<usize>>,
        severity: Severity,
        message: String,
    ) {
        let line = span.map_or(1, |span| line_at(self.text, span.start));
        self.parsed.diagnostics.push(Diagnostic {
            line,
            severity,
            message,
        });
    }

    fn variant(&mut self, variant: &'static str, table: &dyn TableLike) {
        for (name, item) in table.iter() {
            let span = table
                .get_key_value(name)
                .and_then(|(key, _)| key.span())
                .or_else(|| item.span());
            let path = format!("{variant}.{name}");
            let Some(token) = TOKENS.iter().find(|token| token.name == name) else {
                let hint = settings::suggest(name, TOKENS.iter().map(|token| token.name))
                    .map(|close| format!("; did you mean {variant}.{close}?"))
                    .unwrap_or_default();
                let what = if item.is_table_like() { "table" } else { "key" };
                self.report(
                    span,
                    Severity::Warning,
                    format!("unknown {what} {path}{hint}"),
                );
                continue;
            };
            let text = item.as_value().and_then(toml_edit::Value::as_str);
            let Some(text) = text else {
                self.report(
                    span,
                    Severity::Error,
                    format!("{path} expects a colour such as \"#e5ae52\""),
                );
                continue;
            };
            match theme::parse_colour(text) {
                Ok(colour) => {
                    let colours = if variant == "dark" {
                        &mut self.parsed.dark
                    } else {
                        &mut self.parsed.light
                    };
                    colours.retain(|(kept, _)| *kept != token.name);
                    colours.push((token.name, colour));
                }
                Err(problem) => self.report(span, Severity::Error, format!("{path}: {problem}")),
            }
        }
    }
}

pub fn parse(text: &str) -> Parsed {
    let mut parser = Parser {
        text,
        parsed: Parsed::default(),
    };
    let document = match Document::parse(text) {
        Ok(document) => document,
        Err(error) => {
            let message = error.message().lines().next().unwrap_or("invalid TOML");
            parser.report(error.span(), Severity::Error, format!("syntax: {message}"));
            return parser.parsed;
        }
    };
    let root = document.as_table();
    for (name, item) in root.iter() {
        let span = root
            .get_key_value(name)
            .and_then(|(key, _)| key.span())
            .or_else(|| item.span());
        let variant = VARIANTS.into_iter().find(|variant| *variant == name);
        match (variant, item, item.as_table_like()) {
            (_, Item::ArrayOfTables(_), _) => parser.report(
                span,
                Severity::Error,
                format!("[[{name}]] is a list of tables; a palette has [light] and [dark]"),
            ),
            (Some(variant), _, Some(table)) => parser.variant(variant, table),
            (Some(_), _, None) => parser.report(
                span,
                Severity::Error,
                format!("{name} is a table of colours, not a value"),
            ),
            (None, _, Some(_)) => {
                let hint = settings::suggest(name, VARIANTS.into_iter())
                    .map(|close| format!("; did you mean {close}?"))
                    .unwrap_or_default();
                parser.report(
                    span,
                    Severity::Warning,
                    format!("unknown table {name}{hint}"),
                );
            }
            (None, _, None) => parser.report(
                span,
                Severity::Warning,
                format!("unknown key {name}; colours go under [light] or [dark]"),
            ),
        }
    }
    parser.parsed
}

/// Graphite with the palette's colours on top. As graphite's selection is made
/// from its accent, a palette without `select` or `select_raised` gets them
/// from its own accent and ground.
fn filled(own: &[(&'static str, String)], dark: bool) -> Colours {
    Theme::layered(&Colours::default_for(dark), own)
}

fn palette(name: &str, origin: Origin, text: &str) -> Palette {
    let parsed = parse(text);
    Palette {
        name: name.to_string(),
        origin,
        light: filled(&parsed.light, false),
        dark: filled(&parsed.dark, true),
        diagnostics: parsed.diagnostics,
    }
}

static BUILT_INS: LazyLock<Vec<Palette>> = LazyLock::new(|| {
    let graphite_as = |name: &str| Palette {
        name: name.to_string(),
        origin: Origin::BuiltIn,
        diagnostics: Vec::new(),
        light: Colours::default_for(false),
        dark: Colours::default_for(true),
    };
    [graphite_as(SYSTEM), graphite_as(DEFAULT)]
        .into_iter()
        .chain(
            BUILT_IN
                .iter()
                .map(|(name, text)| palette(name, Origin::BuiltIn, text)),
        )
        .collect()
});

pub fn built_in_names() -> impl Iterator<Item = &'static str> {
    [SYSTEM, DEFAULT]
        .into_iter()
        .chain(BUILT_IN.iter().map(|(name, _)| *name))
}

pub fn directory() -> PathBuf {
    super::config_directory().join("palettes")
}

pub fn files_in(directory: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "toml")
        })
        .filter(|path| path.is_file())
        .filter_map(|path| {
            let name = path.file_stem()?.to_str()?.to_string();
            (!name.is_empty() && !name.starts_with('.')).then_some((name, path))
        })
        .collect();
    files.sort();
    files
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palettes {
    list: Vec<Palette>,
}

impl Palettes {
    pub fn built_in() -> Self {
        Self {
            list: BUILT_INS.clone(),
        }
    }

    pub fn load(directory: &Path) -> Self {
        let mut palettes = Self::built_in();
        for (name, path) in files_in(directory) {
            let made = match std::fs::read_to_string(&path) {
                Ok(text) => palette(&name, Origin::Custom(path), &text),
                Err(error) => {
                    let mut broken = palette(&name, Origin::Custom(path), "");
                    broken.diagnostics.push(Diagnostic {
                        line: 1,
                        severity: Severity::Error,
                        message: format!("cannot read the file: {error}"),
                    });
                    broken
                }
            };
            palettes.add(made);
        }
        palettes
    }

    fn add(&mut self, palette: Palette) {
        match self.list.iter_mut().find(|kept| kept.name == palette.name) {
            Some(kept) => *kept = palette,
            None => self.list.push(palette),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Palette> {
        self.list.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Palette> {
        self.list.iter().find(|palette| palette.name == name)
    }

    pub fn chosen(&self, name: &str) -> &Palette {
        self.find(name)
            .or_else(|| self.find(DEFAULT))
            .unwrap_or(&BUILT_INS[1])
    }

    pub fn with_system(&self, light: Colours, dark: Colours) -> Self {
        let mut palettes = self.clone();
        if let Some(system) = palettes.list.iter_mut().find(|palette| palette.is_system()) {
            system.light = light;
            system.dark = dark;
        }
        palettes
    }

    pub fn system(&self) -> Option<&Palette> {
        self.list.iter().find(|palette| palette.is_system())
    }

    pub fn names(&self) -> Vec<String> {
        self.list
            .iter()
            .map(|palette| palette.name.clone())
            .collect()
    }
}

pub fn template(from: &Palette) -> String {
    let mut out = String::from(
        "# Raf palette.\n\
         # Save it as ~/.config/raf/palettes/NAME.toml, then pick it in Preferences under Colours\n\
         # or set theme.palette = \"NAME\" in config.toml. Raf applies it as soon as it is saved.\n\
         # A colour left out comes from graphite; a selection colour left out is the ground\n\
         # tinted with the accent, so it changes with the ground and accent.\n\
         # Colours are \"#RRGGBB\" or \"#RRGGBBAA\". Check the file with: raf palette check\n",
    );
    if from.name != DEFAULT {
        let _ = writeln!(out, "# Started from the {} palette.", from.name);
    }
    for variant in VARIANTS {
        let dark = variant == "dark";
        let _ = writeln!(out, "\n[{variant}]");
        for token in TOKENS {
            let _ = writeln!(out, "# {}", token.summary);
            // Left out, the selection keeps following an accent changed later.
            let follows =
                SELECTION.contains(&token.name) && from.colours(dark).follows_accent(token.name);
            let left_out = if follows { "# " } else { "" };
            let _ = writeln!(
                out,
                "{left_out}{} = \"{}\"",
                token.name,
                from.colour(dark, token.name)
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(text: &str) -> Vec<String> {
        parse(text)
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn built_in_palettes_are_complete_and_clean() {
        let palettes = Palettes::built_in();
        assert_eq!(palettes.names()[..2], [SYSTEM, DEFAULT]);
        for (name, text) in BUILT_IN {
            let parsed = parse(text);
            assert!(
                parsed.diagnostics.is_empty(),
                "{name}: {:?}",
                parsed.diagnostics
            );
            // Every colour but the selection, which follows the accent.
            let set = TOKENS.len() - SELECTION.len();
            assert_eq!(parsed.light.len(), set, "{name} light");
            assert_eq!(parsed.dark.len(), set, "{name} dark");
            let palette = palettes.find(name).unwrap();
            for token in SELECTION {
                assert!(palette.colours(false).follows_accent(token), "{name}");
                assert!(palette.colours(true).follows_accent(token), "{name}");
            }
        }
        assert_eq!(
            built_in_names().collect::<Vec<_>>(),
            palettes
                .names()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn graphite_is_the_default_theme() {
        let graphite = Palettes::built_in().chosen(DEFAULT).clone();
        assert_eq!(graphite.colours(true), &Colours::default_for(true));
        assert_eq!(graphite.colours(false), &Colours::default_for(false));
        assert_eq!(Palettes::built_in().chosen("nonsense").name, DEFAULT);
    }

    #[test]
    fn missing_tokens_fall_back_to_graphite() {
        let mine = palette(
            "mine",
            Origin::Custom(PathBuf::from("mine.toml")),
            "[dark]\naccent = \"#FE0000\"\n",
        );
        assert!(mine.diagnostics.is_empty());
        assert_eq!(mine.colour(true, "accent"), "#fe0000");
        assert_eq!(mine.colour(true, "ground"), "#0a0a0c");
        assert_eq!(mine.colour(true, "select_raised"), "#530708");
        assert_eq!(mine.colour(false, "accent"), "#b5791a");
        assert_eq!(mine.colour(false, "select_raised"), "#e3d1b5");
        assert_eq!(mine.title(), "mine");
        assert_eq!(Palettes::built_in().chosen("nord").title(), "Nord");
    }

    #[test]
    fn problems_are_reported_in_the_config_style() {
        assert_eq!(
            messages(
                "accent = \"#fff\"\n[drak]\n[dark]\naccnet = \"#fff\"\nground = 5\ntext = \"blue\"\n"
            ),
            [
                "line 1: warning: unknown key accent; colours go under [light] or [dark]",
                "line 2: warning: unknown table drak; did you mean dark?",
                "line 4: warning: unknown key dark.accnet; did you mean dark.accent?",
                "line 5: error: dark.ground expects a colour such as \"#e5ae52\"",
                "line 6: error: dark.text: \"blue\" is not a colour; use \"#RRGGBB\" or \"#RRGGBBAA\"",
            ]
        );
        let broken = messages("[dark\n");
        assert_eq!(broken.len(), 1);
        assert!(broken[0].starts_with("line 1: error: syntax: "));
        assert_eq!(
            messages("dark = 3\n"),
            ["line 1: error: dark is a table of colours, not a value"]
        );
    }

    #[test]
    fn files_in_the_folder_are_added_and_can_replace_a_built_in() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("mine.toml"),
            "[light]\nground = \"#ffffff\"\n",
        )
        .unwrap();
        std::fs::write(
            directory.path().join("nord.toml"),
            "[dark]\naccent = \"#123456\"\n",
        )
        .unwrap();
        std::fs::write(directory.path().join("notes.txt"), "").unwrap();
        std::fs::write(
            directory.path().join("bad.toml"),
            "[dark]\naccent = \"red\"\n",
        )
        .unwrap();
        let palettes = Palettes::load(directory.path());
        let mine = palettes.find("mine").unwrap();
        assert!(mine.is_custom());
        assert_eq!(mine.colour(false, "ground"), "#ffffff");
        let nord = palettes.find("nord").unwrap();
        assert!(nord.is_custom());
        assert_eq!(nord.colour(true, "accent"), "#123456");
        assert_eq!(nord.colour(true, "ground"), "#0a0a0c");
        assert!(palettes.find("bad").unwrap().has_errors());
        assert!(palettes.find("notes").is_none());
        let names = palettes.names();
        assert_eq!(&names[names.len() - 2..], ["bad", "mine"]);
        assert_eq!(
            Palettes::load(&directory.path().join("absent")),
            Palettes::built_in()
        );
    }

    #[test]
    fn the_template_is_a_clean_palette_of_its_source() {
        let palettes = Palettes::built_in();
        for source in palettes.iter() {
            let text = template(source);
            let copy = palette("copy", Origin::Custom(PathBuf::new()), &text);
            assert!(copy.diagnostics.is_empty(), "{:?}", copy.diagnostics);
            assert_eq!(copy.colours(true), source.colours(true));
            assert_eq!(copy.colours(false), source.colours(false));
        }
        let text = template(palettes.chosen("espresso"));
        assert!(text.starts_with("# Raf palette.\n"));
        assert!(text.contains("# Started from the espresso palette.\n"));
        assert!(text.contains("\n[dark]\n# Background of the file list.\nground = \"#0a0909\"\n"));
        assert!(text.contains("\n# select_raised = \"#3d352b\"\n"));
    }

    #[test]
    fn a_palette_that_is_not_text_is_kept_with_an_error() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("binary.toml"), [0xff, 0xfe]).unwrap();
        std::fs::write(directory.path().join("notes.txt"), "ignored").unwrap();
        let palettes = Palettes::load(directory.path());
        let broken = palettes.find("binary").unwrap();
        assert!(
            broken.diagnostics[0]
                .message
                .contains("cannot read the file")
        );
        assert!(palettes.find("notes").is_none());
        assert_eq!(palettes.chosen("absent").name, DEFAULT);
    }
}
