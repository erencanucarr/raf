use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::config::PLACE_ENTRIES;
use crate::config::keys;
use crate::config::theme;
use crate::locale;
use crate::service::renderer;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Int { min: i64, max: i64 },
    Choice(&'static [&'static str]),
    Text,
    Colour,
    Keys,
    Order(&'static [&'static str]),
    Several(&'static [&'static str]),
    Paths,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Text(String),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Raw {
    Bool(bool),
    Int(i64),
    Text(String),
    List(Vec<Raw>),
    Other(&'static str),
}

#[derive(Clone, Debug)]
pub struct Setting {
    pub key: String,
    pub kind: Kind,
    pub default: Option<Value>,
    pub summary: String,
}

pub const VIEW_MODES: &[&str] = &["list", "grid"];
pub const SORT_KEYS: &[&str] = &["name", "size", "modified", "type"];
pub const SORT_ORDERS: &[&str] = &["ascending", "descending"];
pub const APPEARANCES: &[&str] = &["auto", "light", "dark"];
pub const THEME_VARIANTS: [&str; 2] = ["light", "dark"];
pub const DENSITIES: &[&str] = &["modern", "compact"];
pub const TYPING_MODES: &[&str] = &["select", "filter"];
pub const TITLEBARS: &[&str] = &["system", "toolbar", "raf"];
pub const BLUR_AREAS: &[&str] = &["files", "sidebar", "top_bar"];
/// Single names theme.blur_areas took before it became a list, and the
/// areas each one means now.
const OLD_BLUR_AREAS: &[(&str, &[&str])] = &[
    ("colours", BLUR_AREAS),
    ("content", &["files"]),
    ("both", &["files", "sidebar"]),
    ("sidebar", &["sidebar"]),
];
pub const FOLDER_MIDDLE_CLICKS: &[&str] = &["new_tab", "new_window"];
pub const TAB_MIDDLE_CLICKS: &[&str] = &["close", "duplicate"];
pub const NOTHING: &str = "nothing";
/// What an extra mouse button can do: nothing, or any action that can have a shortcut.
pub const BUTTON_ACTIONS: &[&str] = &{
    let mut names = [NOTHING; keys::ACTIONS.len() + 1];
    let mut index = 0;
    while index < keys::ACTIONS.len() {
        names[index + 1] = keys::ACTIONS[index].name;
        index += 1;
    }
    names
};
pub const MODERN: &str = "modern";
pub const COMPACT: &str = "compact";

static COMPACT_DEFAULTS: &[(&str, Value)] = &[
    ("view.list_icon_size", Value::Int(16)),
    ("view.grid_icon_size", Value::Int(48)),
    ("theme.radius", Value::Int(4)),
    ("theme.row_spacing", Value::Int(2)),
];

enum Preset {
    Bool(bool),
    Int(i64),
    Text(&'static str),
    Names(&'static [&'static str]),
}

const fn int(min: i64, max: i64) -> Kind {
    Kind::Int { min, max }
}

const PLAIN: &[(&str, Kind, Preset, &str)] = &[
    (
        "appearance",
        Kind::Choice(APPEARANCES),
        Preset::Text("auto"),
        "Light or dark colours; \"auto\" follows the desktop and is dark when the desktop has no preference.",
    ),
    (
        "language",
        Kind::Choice(locale::CHOICES),
        Preset::Text("auto"),
        "Language of the windows; \"auto\" follows the system. The command line and the log stay in English.",
    ),
    (
        "view.default",
        Kind::Choice(VIEW_MODES),
        Preset::Text("list"),
        "View that new tabs start in. With view.remember_folders on, also the view of every folder without a remembered one.",
    ),
    (
        "view.remember_folders",
        Kind::Bool,
        Preset::Bool(true),
        "Open each folder with the view and sorting last chosen in it; the others follow the defaults. When off, nothing is saved, what was saved is deleted, and a tab keeps its view and sorting from folder to folder.",
    ),
    (
        "view.density",
        Kind::Choice(DENSITIES),
        Preset::Text(MODERN),
        "How roomy the windows look: \"modern\" is airy with rounded selections; \"compact\" is the denser look Raf had before.",
    ),
    (
        "view.typing",
        Kind::Choice(TYPING_MODES),
        Preset::Text("select"),
        "What typing in a folder does: \"select\" jumps to the first name that starts with it; \"filter\" shows only the names that contain it.",
    ),
    (
        "view.show_hidden",
        Kind::Bool,
        Preset::Bool(false),
        "Show hidden files.",
    ),
    (
        "view.folders_first",
        Kind::Bool,
        Preset::Bool(true),
        "List folders before files.",
    ),
    (
        "view.thumbnails",
        Kind::Bool,
        Preset::Bool(true),
        "Show a small picture of images, videos and PDFs in place of their icon. Folders on other computers always show icons.",
    ),
    (
        "view.wheel_zoom",
        Kind::Bool,
        Preset::Bool(true),
        "Change the icon size by holding Ctrl and turning the mouse wheel over a folder. When off, Ctrl and the wheel do nothing special.",
    ),
    (
        "view.list_icon_size",
        int(12, 64),
        Preset::Int(20),
        "Icon size in the list view, in pixels. Its default depends on the density.",
    ),
    (
        "view.grid_icon_size",
        int(24, 256),
        Preset::Int(64),
        "Icon size in the grid view, in pixels. Its default depends on the density.",
    ),
    (
        "mouse.button_4",
        Kind::Choice(BUTTON_ACTIONS),
        Preset::Text("back"),
        "What mouse button 4, the back button at the side, does: \"nothing\" or an action from [keys].",
    ),
    (
        "mouse.button_5",
        Kind::Choice(BUTTON_ACTIONS),
        Preset::Text("forward"),
        "What mouse button 5, the forward button at the side, does: \"nothing\" or an action from [keys].",
    ),
    (
        "mouse.middle_click_folder",
        Kind::Choice(FOLDER_MIDDLE_CLICKS),
        Preset::Text("new_tab"),
        "Where a middle click on a folder or a place in the sidebar opens it: \"new_tab\" or \"new_window\".",
    ),
    (
        "mouse.middle_click_tab",
        Kind::Choice(TAB_MIDDLE_CLICKS),
        Preset::Text("close"),
        "What a middle click on a tab does: \"close\" closes it; \"duplicate\" opens its folder in another new tab.",
    ),
    (
        "sort.by",
        Kind::Choice(SORT_KEYS),
        Preset::Text("name"),
        "Column that entries are sorted by. With view.remember_folders on, the default for every folder without a remembered sorting.",
    ),
    (
        "sort.order",
        Kind::Choice(SORT_ORDERS),
        Preset::Text("ascending"),
        "Sort direction. With view.remember_folders on, the default for every folder without a remembered sorting.",
    ),
    (
        "sort.keep_scroll",
        Kind::Bool,
        Preset::Bool(true),
        "Keep the scroll position when a click on a column header sorts the list. When off, the list is sorted without holding its place.",
    ),
    (
        "cache.max_folders",
        int(1, 512),
        Preset::Int(24),
        "Folder listings kept in memory.",
    ),
    (
        "cache.max_entries",
        int(1000, 5_000_000),
        Preset::Int(120_000),
        "Entries kept in memory across those folders.",
    ),
    (
        "cache.thumbnail_memory",
        int(4, 1024),
        Preset::Int(16),
        "Megabytes of small pictures kept in memory, so going back to a folder shows them at once. Pictures on screen always stay.",
    ),
    (
        "window.width",
        int(320, 7680),
        Preset::Int(960),
        "Width of a new window, in pixels.",
    ),
    (
        "window.height",
        int(240, 4320),
        Preset::Int(640),
        "Height of a new window, in pixels.",
    ),
    (
        "window.titlebar",
        Kind::Choice(TITLEBARS),
        Preset::Text("system"),
        "Who draws the title bar: \"system\" leaves it to the desktop, as before; \"toolbar\" turns Raf's toolbar into the title bar, with the window buttons at its end; \"raf\" puts a title bar of Raf's own above the toolbar, for desktops that draw none.",
    ),
    (
        "motion.selection",
        Kind::Bool,
        Preset::Bool(false),
        "Fade the highlight as the selection moves, for example with the arrow keys. When off, it moves at once.",
    ),
    (
        "motion.scrolling",
        Kind::Bool,
        Preset::Bool(true),
        "Glide when the mouse wheel scrolls a folder or the sidebar. When off, each turn of the wheel jumps at once.",
    ),
    (
        "motion.transitions",
        Kind::Bool,
        Preset::Bool(true),
        "Fade and slide between pages, as in Preferences and in menus, and fade buttons and fields under the pointer. When off, they change at once.",
    ),
    (
        "sidebar.show",
        Kind::Bool,
        Preset::Bool(true),
        "Show the sidebar with places, network locations and devices.",
    ),
    (
        "sidebar.width",
        int(120, 480),
        Preset::Int(200),
        "Width of the sidebar, in pixels.",
    ),
    (
        "sidebar.home",
        Kind::Bool,
        Preset::Bool(true),
        "Show Home in the sidebar.",
    ),
    (
        "sidebar.desktop",
        Kind::Bool,
        Preset::Bool(true),
        "Show Desktop in the sidebar.",
    ),
    (
        "sidebar.downloads",
        Kind::Bool,
        Preset::Bool(true),
        "Show Downloads in the sidebar.",
    ),
    (
        "sidebar.templates",
        Kind::Bool,
        Preset::Bool(true),
        "Show Templates in the sidebar.",
    ),
    (
        "sidebar.public",
        Kind::Bool,
        Preset::Bool(true),
        "Show Public in the sidebar.",
    ),
    (
        "sidebar.documents",
        Kind::Bool,
        Preset::Bool(true),
        "Show Documents in the sidebar.",
    ),
    (
        "sidebar.music",
        Kind::Bool,
        Preset::Bool(true),
        "Show Music in the sidebar.",
    ),
    (
        "sidebar.pictures",
        Kind::Bool,
        Preset::Bool(true),
        "Show Pictures in the sidebar.",
    ),
    (
        "sidebar.videos",
        Kind::Bool,
        Preset::Bool(true),
        "Show Videos in the sidebar.",
    ),
    (
        "sidebar.bookmarks",
        Kind::Bool,
        Preset::Bool(true),
        "Show your GTK bookmarks in the sidebar.",
    ),
    (
        "sidebar.trash",
        Kind::Bool,
        Preset::Bool(true),
        "Show the trash in the sidebar.",
    ),
    (
        "sidebar.network",
        Kind::Bool,
        Preset::Bool(true),
        "Show the Network section in the sidebar.",
    ),
    (
        "sidebar.devices",
        Kind::Bool,
        Preset::Bool(true),
        "Show the Devices section in the sidebar.",
    ),
    (
        "sidebar.drag_to_pin",
        Kind::Bool,
        Preset::Bool(true),
        "Pin folders by dragging them onto Pinned, and change the order of pinned folders by dragging them in the sidebar. When off, a folder dropped on a pinned folder is copied or moved into it, as on any other place.",
    ),
    (
        "history.enabled",
        Kind::Bool,
        Preset::Bool(true),
        "Keep a history of file operations on disk, so any of them can be undone later, even after a restart.",
    ),
    (
        "history.keep_days",
        int(1, 90),
        Preset::Int(7),
        "Days that finished file operations stay in the history.",
    ),
    (
        "terminal.command",
        Kind::Text,
        Preset::Text(""),
        "Terminal that Open in terminal starts in the folder, with any arguments it needs, like \"foot\" or \"kitty --single-instance\". Empty or \"auto\" picks one: $TERMINAL, then xdg-terminal-exec, then the first common terminal found.",
    ),
    (
        "terminal.menu",
        Kind::Bool,
        Preset::Bool(true),
        "Show Open in terminal when you right-click empty space in a folder or a single local folder. Its key works either way.",
    ),
    (
        "compress.name_after_folder",
        Kind::Bool,
        Preset::Bool(true),
        "Name a new archive of several items after the folder they are in. When off, it is called Archive. A name typed in the Compress menu wins either way.",
    ),
    (
        "network.auto_connect",
        Kind::Bool,
        Preset::Bool(true),
        "Connect at once to a typed server address that is not connected yet, then open it. When off, the tab says the location is not mounted.",
    ),
    (
        "network.own_dialogs",
        Kind::Bool,
        Preset::Bool(true),
        "Ask for server passwords and new host keys in Raf's own dialogs. When off, GTK's standard dialogs ask instead.",
    ),
    (
        "service.renderer",
        Kind::Choice(renderer::NAMES),
        Preset::Text("cairo"),
        "Renderer GTK draws with: \"cairo\" on the CPU, \"gl\" or \"vulkan\" on the GPU; \"auto\" lets GTK choose. Read when the service starts; GSK_RENDERER in the environment wins.",
    ),
    (
        "service.stay_running",
        Kind::Bool,
        Preset::Bool(true),
        "Keep running after the last window closes, so the next window opens at once. When off, Raf quits once its last window is closed, no copy or move is running and nothing it copied is still on the clipboard. A service started with the session, by D-Bus or by raf daemon always stays.",
    ),
    (
        "service.idle_release",
        int(0, 1440),
        Preset::Int(30),
        "Minutes without an open window after which Raf lets go of the folders and small pictures it keeps in memory; the hidden window that opens the next one at once stays. 0 keeps them.",
    ),
    (
        "update.check",
        Kind::Bool,
        Preset::Bool(false),
        "Look for a new release once a day and show a notification when one is out; for a release archive, its Update button installs it. Raf only asks GitHub where its latest release is. raf update installs it either way.",
    ),
];

const THEME_METRICS: &[(&str, Kind, Preset, &str)] = &[
    (
        "theme.palette",
        Kind::Text,
        Preset::Text("system"),
        "Colour palette: \"system\" takes the colours of the desktop's GTK theme; any other name is a built-in palette or a file in ~/.config/raf/palettes. Colours set in [theme], [theme.light] and [theme.dark] override it.",
    ),
    (
        "theme.font_family",
        Kind::Text,
        Preset::Text(""),
        "Font family; empty keeps the desktop font.",
    ),
    (
        "theme.font_size",
        int(0, 48),
        Preset::Int(0),
        "Font size in points; 0 keeps the desktop size.",
    ),
    (
        "theme.radius",
        int(0, 24),
        Preset::Int(8),
        "Corner radius of buttons, fields and selections, in pixels. Its default depends on the density.",
    ),
    (
        "theme.row_spacing",
        int(0, 24),
        Preset::Int(6),
        "Space above and below each list row, in pixels. Its default depends on the density.",
    ),
    (
        "theme.icon_theme",
        Kind::Text,
        Preset::Text("system"),
        "Icon theme of Raf's windows: the name of an installed icon theme; \"system\" follows the desktop.",
    ),
    (
        "theme.blur",
        Kind::Bool,
        Preset::Bool(false),
        "Blur what is behind the window where its colours are transparent. The desktop has to support it and decides how strong the blur is.",
    ),
    (
        "theme.blur_areas",
        Kind::Several(BLUR_AREAS),
        Preset::Names(BLUR_AREAS),
        "Parts of the window that blur what is behind them. A part shows the blur once its colour is less than fully opaque: Ground for the files, Panel for the sidebar and the top bar.",
    ),
];

fn plain(entries: &[(&str, Kind, Preset, &str)]) -> impl Iterator<Item = Setting> {
    entries.iter().map(|(key, kind, preset, summary)| Setting {
        key: key.to_string(),
        kind: *kind,
        default: Some(match preset {
            Preset::Bool(value) => Value::Bool(*value),
            Preset::Int(value) => Value::Int(*value),
            Preset::Text(value) => Value::Text(value.to_string()),
            Preset::Names(names) => {
                Value::List(names.iter().map(|name| name.to_string()).collect())
            }
        }),
        summary: summary.to_string(),
    })
}

fn sidebar_lists() -> impl Iterator<Item = Setting> {
    [
        Setting {
            key: "sidebar.order".to_string(),
            kind: Kind::Order(&PLACE_ENTRIES),
            default: Some(Value::List(
                PLACE_ENTRIES
                    .iter()
                    .map(|entry| entry.to_string())
                    .collect(),
            )),
            summary:
                "Order of the places in the sidebar; a bookmarked folder can have its own place, other folders are ignored."
                    .to_string(),
        },
        Setting {
            key: "sidebar.pinned".to_string(),
            kind: Kind::Paths,
            default: Some(Value::List(Vec::new())),
            summary: "Folders pinned to the sidebar, in order.".to_string(),
        },
    ]
    .into_iter()
}

pub fn is_location(text: &str) -> bool {
    text.starts_with('/')
        || text.starts_with("~/")
        || text == "~"
        || text.split_once("://").is_some_and(|(scheme, rest)| {
            !scheme.is_empty()
                && !rest.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

fn key_bindings() -> impl Iterator<Item = Setting> {
    keys::ACTIONS.iter().map(|action| Setting {
        key: format!("keys.{}", action.name),
        kind: Kind::Keys,
        default: Some(Value::List(
            action.default.iter().map(|key| key.to_string()).collect(),
        )),
        summary: action.summary.to_string(),
    })
}

fn shared_colours() -> impl Iterator<Item = Setting> {
    theme::TOKENS.iter().map(|token| Setting {
        key: format!("theme.{}", token.name),
        kind: Kind::Colour,
        default: None,
        summary: format!("{} Sets it for light and dark at once.", token.summary),
    })
}

fn variant_colours(variant: &'static str) -> impl Iterator<Item = Setting> {
    theme::TOKENS.iter().map(move |token| Setting {
        key: format!("theme.{variant}.{}", token.name),
        kind: Kind::Colour,
        default: Some(Value::Text(
            if variant == "dark" {
                token.dark
            } else {
                token.light
            }
            .to_string(),
        )),
        summary: token.summary.to_string(),
    })
}

static SETTINGS: LazyLock<Vec<Setting>> = LazyLock::new(|| {
    let mut basics: Vec<Setting> = plain(PLAIN).collect();
    let after_sidebar = basics
        .iter()
        .rposition(|setting| setting.key.starts_with("sidebar."))
        .map_or(basics.len(), |index| index + 1);
    basics.splice(after_sidebar..after_sidebar, sidebar_lists());
    basics
        .into_iter()
        .chain(key_bindings())
        .chain(plain(THEME_METRICS))
        .chain(shared_colours())
        .chain(THEME_VARIANTS.into_iter().flat_map(variant_colours))
        .collect()
});

pub fn all() -> &'static [Setting] {
    &SETTINGS
}

pub fn find(key: &str) -> Option<&'static Setting> {
    all().iter().find(|setting| setting.key == key)
}

pub fn density(values: &BTreeMap<String, Value>) -> &'static str {
    match values.get("view.density") {
        Some(Value::Text(chosen)) if chosen == COMPACT => COMPACT,
        _ => MODERN,
    }
}

pub fn is_section(path: &str) -> bool {
    all().iter().any(|setting| {
        setting
            .key
            .strip_prefix(path)
            .is_some_and(|rest| rest.starts_with('.'))
    })
}

impl Setting {
    pub fn compact_default(&self) -> Option<&'static Value> {
        COMPACT_DEFAULTS
            .iter()
            .find(|(key, _)| *key == self.key)
            .map(|(_, value)| value)
    }

    pub fn default_for(&'static self, density: &str) -> Option<&'static Value> {
        match self.compact_default() {
            Some(compact) if density == COMPACT => Some(compact),
            _ => self.default.as_ref(),
        }
    }

    pub fn section(&self) -> &str {
        self.key.rsplit_once('.').map_or("", |(section, _)| section)
    }

    pub fn name(&self) -> &str {
        self.key
            .rsplit_once('.')
            .map_or(&self.key, |(_, name)| name)
    }

    pub fn expects(&self) -> String {
        match self.kind {
            Kind::Bool => "true or false".to_string(),
            Kind::Int { min, max } => format!("a whole number from {min} to {max}"),
            Kind::Choice(choices) => choice_list(choices),
            Kind::Text => "a string".to_string(),
            Kind::Colour => "a colour such as \"#e5ae52\"".to_string(),
            Kind::Keys => {
                "a key such as \"<Control>t\", or a list of keys; \"\" or [] means no shortcut"
                    .to_string()
            }
            Kind::Order(names) => {
                format!("a list of {}, or bookmarked folders", choice_list(names))
            }
            Kind::Several(names) => format!("a list of {}", choice_list(names)),
            Kind::Paths => "a list of folders, such as [\"~/Projects\"]".to_string(),
        }
    }

    pub fn coerce(&self, raw: &Raw) -> Result<(Value, Option<String>), String> {
        let mismatch = || format!("{} expects {}", self.key, self.expects());
        match (self.kind, raw) {
            (Kind::Bool, Raw::Bool(value)) => Ok((Value::Bool(*value), None)),
            (Kind::Int { min, max }, Raw::Int(value)) => {
                let clamped = (*value).clamp(min, max);
                let note = (clamped != *value).then(|| {
                    format!(
                        "{} = {value} is outside {min} to {max}; using {clamped}",
                        self.key
                    )
                });
                Ok((Value::Int(clamped), note))
            }
            (Kind::Choice(choices), Raw::Text(value)) => {
                if choices.contains(&value.as_str()) {
                    return Ok((Value::Text(value.clone()), None));
                }
                let hint = suggest(value, choices.iter().copied())
                    .map(|close| format!("; did you mean \"{close}\"?"))
                    .unwrap_or_default();
                Err(format!(
                    "{} = \"{value}\" is not one of {}{hint}",
                    self.key,
                    choice_list(choices)
                ))
            }
            (Kind::Text, Raw::Text(value)) => Ok((Value::Text(value.clone()), None)),
            (Kind::Colour, Raw::Text(value)) => theme::parse_colour(value)
                .map(|colour| (Value::Text(colour), None))
                .map_err(|problem| format!("{}: {problem}", self.key)),
            (Kind::Keys, Raw::Text(value)) if value.trim().is_empty() => {
                Ok((Value::List(Vec::new()), None))
            }
            (Kind::Keys, Raw::Text(value)) => {
                self.coerce(&Raw::List(vec![Raw::Text(value.clone())]))
            }
            (Kind::Keys, Raw::List(items)) => {
                let mut accelerators = Vec::with_capacity(items.len());
                for item in items {
                    let Raw::Text(text) = item else {
                        return Err(mismatch());
                    };
                    let accelerator = keys::parse_accelerator(text)
                        .map_err(|problem| format!("{}: {problem}", self.key))?;
                    if !accelerators.contains(&accelerator) {
                        accelerators.push(accelerator);
                    }
                }
                Ok((Value::List(accelerators), None))
            }
            (Kind::Order(names), Raw::List(items)) => {
                let mut order: Vec<String> = Vec::with_capacity(names.len());
                for item in items {
                    let Raw::Text(text) = item else {
                        return Err(mismatch());
                    };
                    if !is_location(text) {
                        self.known_name(names, text)?;
                    }
                    if !order.contains(text) {
                        order.push(text.clone());
                    }
                }
                order.extend(
                    names
                        .iter()
                        .filter(|name| !order.iter().any(|placed| placed == *name))
                        .map(|name| name.to_string())
                        .collect::<Vec<_>>(),
                );
                Ok((Value::List(order), None))
            }
            (Kind::Several(names), Raw::Text(value)) => {
                // A single name is read as a list of one. theme.blur_areas is
                // the only setting of this kind that used to take one name, so
                // its old names are translated here, with a note.
                let old = OLD_BLUR_AREAS.iter().find(|(old, _)| old == value);
                let Some((_, areas)) = old.filter(|_| self.key == "theme.blur_areas") else {
                    return self.coerce(&Raw::List(vec![Raw::Text(value.clone())]));
                };
                debug_assert!(areas.iter().all(|area| names.contains(area)));
                let value = Value::List(areas.iter().map(|area| area.to_string()).collect());
                let note = format!("{} is a list now; using {}", self.key, value.shown());
                Ok((value, Some(note)))
            }
            (Kind::Several(names), Raw::List(items)) => {
                let mut chosen: Vec<&str> = Vec::with_capacity(names.len());
                for item in items {
                    let Raw::Text(text) = item else {
                        return Err(mismatch());
                    };
                    self.known_name(names, text)?;
                    chosen.push(text);
                }
                Ok((
                    Value::List(
                        names
                            .iter()
                            .filter(|name| chosen.contains(name))
                            .map(|name| name.to_string())
                            .collect(),
                    ),
                    None,
                ))
            }
            (Kind::Paths, Raw::List(items)) => {
                let mut paths: Vec<String> = Vec::with_capacity(items.len());
                for item in items {
                    let Raw::Text(text) = item else {
                        return Err(mismatch());
                    };
                    if !is_location(text) {
                        return Err(format!(
                            "{}: \"{text}\" is not a folder; use a full path, ~/..., or a URI",
                            self.key
                        ));
                    }
                    if !paths.contains(text) {
                        paths.push(text.clone());
                    }
                }
                Ok((Value::List(paths), None))
            }
            _ => Err(mismatch()),
        }
    }

    fn known_name(&self, names: &[&str], text: &str) -> Result<(), String> {
        if names.contains(&text) {
            return Ok(());
        }
        let hint = suggest(text, names.iter().copied())
            .map(|close| format!("; did you mean \"{close}\"?"))
            .unwrap_or_default();
        Err(format!(
            "{}: \"{text}\" is not one of {}{hint}",
            self.key,
            choice_list(names)
        ))
    }
}

fn choice_list(choices: &[&str]) -> String {
    let quoted: Vec<String> = choices
        .iter()
        .map(|choice| format!("\"{choice}\""))
        .collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => quoted.join(""),
    }
}

fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let substitution = diagonal + usize::from(left != right);
            diagonal = row[j + 1];
            row[j + 1] = substitution.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

pub fn suggest<'a>(word: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(2);
    candidates
        .map(|candidate| (distance(word, candidate), candidate))
        .filter(|(distance, _)| *distance <= limit)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

impl Value {
    pub fn to_toml(&self) -> toml_edit::Value {
        match self {
            Value::Bool(value) => (*value).into(),
            Value::Int(value) => (*value).into(),
            Value::Text(value) => value.as_str().into(),
            Value::List(items) => {
                toml_edit::Value::Array(items.iter().map(String::as_str).collect())
            }
        }
    }

    pub fn shown(&self) -> String {
        self.to_toml().to_string().trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(key: &str) -> &'static Setting {
        find(key).unwrap_or_else(|| panic!("{key} is not registered"))
    }

    fn text(value: &str) -> Raw {
        Raw::Text(value.to_string())
    }

    #[test]
    fn registry_keys_are_unique_and_documented() {
        let mut keys: Vec<&str> = all().iter().map(|setting| setting.key.as_str()).collect();
        let count = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), count);
        assert!(all().iter().all(|setting| !setting.summary.is_empty()));
    }

    #[test]
    fn every_default_passes_its_own_validation() {
        for setting in all() {
            let Some(default) = &setting.default else {
                continue;
            };
            let raw = match default {
                Value::Bool(value) => Raw::Bool(*value),
                Value::Int(value) => Raw::Int(*value),
                Value::Text(value) => text(value),
                Value::List(items) => Raw::List(items.iter().map(|item| text(item)).collect()),
            };
            assert_eq!(
                setting.coerce(&raw),
                Ok((default.clone(), None)),
                "{}",
                setting.key
            );
        }
    }

    #[test]
    fn density_picks_the_defaults_of_the_sizes() {
        let radius = setting("theme.radius");
        assert_eq!(radius.default_for(MODERN), Some(&Value::Int(8)));
        assert_eq!(radius.default_for(COMPACT), Some(&Value::Int(4)));
        let hidden = setting("view.show_hidden");
        assert_eq!(hidden.default_for(COMPACT), hidden.default.as_ref());
        for (key, value) in COMPACT_DEFAULTS {
            let Value::Int(number) = value else {
                panic!("{key} is not a number");
            };
            assert_eq!(
                setting(key).coerce(&Raw::Int(*number)),
                Ok((value.clone(), None)),
                "{key}"
            );
        }
        let mut values = BTreeMap::new();
        assert_eq!(density(&values), MODERN);
        values.insert("view.density".to_string(), Value::Text(COMPACT.to_string()));
        assert_eq!(density(&values), COMPACT);
        assert!(
            setting("view.density")
                .coerce(&text("compakt"))
                .unwrap_err()
                .contains("did you mean \"compact\"")
        );
    }

    #[test]
    fn sidebar_order_fills_in_and_rejects_strangers() {
        let order = setting("sidebar.order");
        let Ok((Value::List(items), None)) =
            order.coerce(&Raw::List(vec![text("trash"), text("home"), text("trash")]))
        else {
            panic!("order did not coerce");
        };
        assert_eq!(&items[..3], ["trash", "home", "desktop"]);
        assert_eq!(items.len(), PLACE_ENTRIES.len());
        let Ok((Value::List(items), None)) = order.coerce(&Raw::List(vec![
            text("home"),
            text("~/Code"),
            text("trash"),
        ])) else {
            panic!("a bookmarked folder was refused");
        };
        assert_eq!(&items[..4], ["home", "~/Code", "trash", "desktop"]);
        let wrong = order.coerce(&Raw::List(vec![text("hom")])).unwrap_err();
        assert!(wrong.contains("did you mean \"home\""), "{wrong}");
    }

    #[test]
    fn blur_areas_take_any_of_their_names_and_read_the_old_choices() {
        let areas = setting("theme.blur_areas");
        let list =
            |names: &[&str]| Value::List(names.iter().map(|name| name.to_string()).collect());
        assert_eq!(
            areas.coerce(&Raw::List(vec![
                text("top_bar"),
                text("files"),
                text("files")
            ])),
            Ok((list(&["files", "top_bar"]), None))
        );
        assert_eq!(areas.coerce(&Raw::List(Vec::new())), Ok((list(&[]), None)));
        assert_eq!(areas.coerce(&text("files")), Ok((list(&["files"]), None)));
        for (old, now) in [
            ("sidebar", &["sidebar"][..]),
            ("colours", BLUR_AREAS),
            ("content", &["files"]),
            ("both", &["files", "sidebar"]),
        ] {
            let (value, note) = areas.coerce(&text(old)).unwrap();
            assert_eq!(value, list(now), "{old}");
            assert!(note.is_some_and(|note| note.contains("is a list now")));
        }
        let wrong = areas.coerce(&Raw::List(vec![text("file")])).unwrap_err();
        assert!(wrong.contains("did you mean \"files\""), "{wrong}");
    }

    #[test]
    fn pinned_folders_need_a_full_location() {
        let pinned = setting("sidebar.pinned");
        assert_eq!(
            pinned.coerce(&Raw::List(vec![
                text("~/Projects"),
                text("/srv"),
                text("sftp://host/x"),
                text("/srv")
            ])),
            Ok((
                Value::List(vec![
                    "~/Projects".into(),
                    "/srv".into(),
                    "sftp://host/x".into()
                ]),
                None
            ))
        );
        assert!(pinned.coerce(&Raw::List(vec![text("Projects")])).is_err());
        assert!(!is_location("://x"));
    }

    #[test]
    fn registry_covers_every_area() {
        for key in [
            "appearance",
            "view.default",
            "sort.by",
            "cache.max_entries",
            "window.width",
            "service.renderer",
            "keys.new_tab",
            "theme.radius",
            "theme.palette",
            "language",
            "theme.accent",
            "theme.light.accent",
            "theme.dark.ground",
        ] {
            assert!(find(key).is_some(), "{key}");
        }
        assert!(find("view").is_none());
        assert!(is_section("view"));
        assert!(is_section("theme"));
        assert!(is_section("theme.dark"));
        assert!(!is_section("the"));
        assert!(!is_section("view.default"));
    }

    #[test]
    fn sections_and_names_split_on_the_last_dot() {
        assert_eq!(setting("appearance").section(), "");
        assert_eq!(setting("appearance").name(), "appearance");
        assert_eq!(setting("theme.dark.ground").section(), "theme.dark");
        assert_eq!(setting("theme.dark.ground").name(), "ground");
    }

    #[test]
    fn numbers_are_clamped_into_their_range() {
        let size = setting("view.list_icon_size");
        assert_eq!(size.coerce(&Raw::Int(24)), Ok((Value::Int(24), None)));
        let (value, note) = size.coerce(&Raw::Int(500)).unwrap();
        assert_eq!(value, Value::Int(64));
        assert_eq!(
            note.as_deref(),
            Some("view.list_icon_size = 500 is outside 12 to 64; using 64")
        );
        let (value, note) = size.coerce(&Raw::Int(-3)).unwrap();
        assert_eq!(value, Value::Int(12));
        assert!(note.is_some());
    }

    #[test]
    fn wrong_types_are_rejected_with_what_is_expected() {
        assert_eq!(
            setting("view.show_hidden")
                .coerce(&text("yes"))
                .unwrap_err(),
            "view.show_hidden expects true or false"
        );
        assert_eq!(
            setting("window.width")
                .coerce(&Raw::Other("float"))
                .unwrap_err(),
            "window.width expects a whole number from 320 to 7680"
        );
    }

    #[test]
    fn choices_suggest_the_closest_name() {
        assert_eq!(
            setting("view.default").coerce(&text("gird")).unwrap_err(),
            "view.default = \"gird\" is not one of \"list\" or \"grid\"; did you mean \"grid\"?"
        );
        assert_eq!(
            setting("sort.by").coerce(&text("colour")).unwrap_err(),
            "sort.by = \"colour\" is not one of \"name\", \"size\", \"modified\" or \"type\""
        );
    }

    #[test]
    fn keys_accept_one_key_or_a_list() {
        let reload = setting("keys.reload");
        assert_eq!(
            reload.coerce(&text("<ctrl>R")),
            Ok((Value::List(vec!["<Control>r".to_string()]), None))
        );
        assert_eq!(
            reload.coerce(&Raw::List(vec![text("F5"), text("F5"), text("<Alt>r")])),
            Ok((
                Value::List(vec!["F5".to_string(), "<Alt>r".to_string()]),
                None
            ))
        );
        assert_eq!(
            reload.coerce(&Raw::List(Vec::new())),
            Ok((Value::List(Vec::new()), None))
        );
        for empty in ["", "  "] {
            assert_eq!(
                reload.coerce(&text(empty)),
                Ok((Value::List(Vec::new()), None))
            );
        }
        assert!(reload.coerce(&Raw::List(vec![text("")])).is_err());
        assert!(
            reload
                .coerce(&text("r"))
                .unwrap_err()
                .starts_with("keys.reload: ")
        );
        assert!(reload.coerce(&Raw::List(vec![Raw::Int(5)])).is_err());
    }

    #[test]
    fn colours_are_checked() {
        let accent = setting("theme.dark.accent");
        assert_eq!(
            accent.coerce(&text("#FFAA00")),
            Ok((Value::Text("#ffaa00".to_string()), None))
        );
        assert!(
            accent
                .coerce(&text("orange"))
                .unwrap_err()
                .starts_with("theme.dark.accent: ")
        );
    }

    #[test]
    fn values_print_as_toml() {
        assert_eq!(Value::Bool(true).shown(), "true");
        assert_eq!(Value::Int(48).shown(), "48");
        assert_eq!(Value::Text("a b".to_string()).shown(), "\"a b\"");
        assert_eq!(
            Value::List(vec!["F5".to_string(), "<Control>r".to_string()]).shown(),
            "[\"F5\", \"<Control>r\"]"
        );
    }

    #[test]
    fn suggestions_need_to_be_close() {
        let names = ["default", "show_hidden", "folders_first"];
        assert_eq!(
            suggest("show_hiden", names.into_iter()),
            Some("show_hidden")
        );
        assert_eq!(suggest("zoom", names.into_iter()), None);
    }
}
