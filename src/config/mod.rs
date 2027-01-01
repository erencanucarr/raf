pub mod actions;
pub mod check;
pub mod edit;
pub mod icon_themes;
mod keys;
pub mod palettes;
pub mod settings;
pub mod store;
pub mod system;
pub mod template;
pub mod theme;

use std::path::PathBuf;

use crate::folder::sorting::{SortKey, SortOrder, SortSpec};
use crate::service::renderer::Renderer;
use palettes::Palettes;
use theme::Theme;

use check::{Diagnostic, Values};
use settings::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    List,
    Grid,
}

impl ViewMode {
    pub fn from_name(name: &str) -> Self {
        match name {
            "grid" => Self::Grid,
            _ => Self::List,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Grid => "grid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Modern,
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    Select,
    Filter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Titlebar {
    System,
    Toolbar,
    Raf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewConfig {
    pub default: ViewMode,
    pub remember_folders: bool,
    pub density: Density,
    pub typing: Typing,
    pub show_hidden: bool,
    pub folders_first: bool,
    pub thumbnails: bool,
    pub wheel_zoom: bool,
    pub list_icon_size: i32,
    pub grid_icon_size: i32,
}

impl ViewConfig {
    pub fn css(&self) -> String {
        format!(
            ":root {{\n  --raf-list-icon-size: {}px;\n  --raf-grid-icon-size: {}px;\n}}\n",
            self.list_icon_size, self.grid_icon_size
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionConfig {
    pub selection: bool,
    pub scrolling: bool,
    pub transitions: bool,
}

impl MotionConfig {
    pub fn css(&self) -> String {
        let mut css = String::new();
        if !self.selection {
            css.push_str("row, row > cell, gridview > child, flowbox > flowboxchild {\n  transition: none;\n}\n");
        }
        if !self.transitions {
            css.push_str(
                "*:not(row):not(cell):not(child):not(flowboxchild) {\n  transition: none;\n}\n",
            );
        }
        css
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortConfig {
    pub by: SortKey,
    pub order: SortOrder,
    pub keep_scroll: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheConfig {
    pub max_folders: usize,
    pub max_entries: usize,
    pub thumbnail_memory: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowConfig {
    pub width: i32,
    pub height: i32,
    pub titlebar: Titlebar,
}

pub const SIDEBAR_ENTRIES: [&str; 13] = [
    "home",
    "desktop",
    "downloads",
    "templates",
    "public",
    "documents",
    "music",
    "pictures",
    "videos",
    "bookmarks",
    "trash",
    "network",
    "devices",
];

pub const PLACE_ENTRIES: [&str; 11] = [
    "home",
    "desktop",
    "downloads",
    "templates",
    "public",
    "documents",
    "music",
    "pictures",
    "videos",
    "bookmarks",
    "trash",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarConfig {
    pub show: bool,
    pub width: i32,
    pub hidden: Vec<&'static str>,
    /// Names from `PLACE_ENTRIES`, and bookmarked folders with a place of their own.
    pub order: Vec<String>,
    pub pinned: Vec<String>,
    pub drag_to_pin: bool,
}

impl SidebarConfig {
    pub fn shows(&self, entry: &str) -> bool {
        !self.hidden.contains(&entry)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    pub renderer: Renderer,
    pub stay_running: bool,
    /// Minutes without a window before cached memory is let go; 0 never.
    pub idle_release: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryConfig {
    pub enabled: bool,
    pub keep_days: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressConfig {
    pub name_after_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalConfig {
    pub command: String,
    pub menu: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateConfig {
    pub check: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkConfig {
    pub auto_connect: bool,
    pub own_dialogs: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderMiddleClick {
    NewTab,
    NewWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabMiddleClick {
    Close,
    Duplicate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MouseConfig {
    /// The detailed action of mouse button 4, or none when it does nothing.
    pub button_4: Option<&'static str>,
    pub button_5: Option<&'static str>,
    pub middle_click_folder: FolderMiddleClick,
    pub middle_click_tab: TabMiddleClick,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub action: &'static str,
    pub accelerators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub appearance: Appearance,
    pub language: String,
    pub view: ViewConfig,
    pub mouse: MouseConfig,
    pub sort: SortConfig,
    pub cache: CacheConfig,
    pub window: WindowConfig,
    pub motion: MotionConfig,
    pub sidebar: SidebarConfig,
    pub service: ServiceConfig,
    pub history: HistoryConfig,
    pub terminal: TerminalConfig,
    pub compress: CompressConfig,
    pub network: NetworkConfig,
    pub update: UpdateConfig,
    pub keys: Vec<KeyBinding>,
    pub theme: Theme,
}

struct Reader<'v> {
    values: &'v Values,
    density: &'static str,
}

impl Reader<'_> {
    fn value(&self, key: &str) -> Option<&Value> {
        self.values
            .get(key)
            .or_else(|| settings::find(key)?.default_for(self.density))
    }

    fn flag(&self, key: &str) -> bool {
        matches!(self.value(key), Some(Value::Bool(true)))
    }

    fn number(&self, key: &str) -> i64 {
        match self.value(key) {
            Some(Value::Int(number)) => *number,
            _ => 0,
        }
    }

    fn pixels(&self, key: &str) -> i32 {
        i32::try_from(self.number(key)).unwrap_or(i32::MAX)
    }

    fn count(&self, key: &str) -> usize {
        usize::try_from(self.number(key)).unwrap_or(0)
    }

    fn text(&self, key: &str) -> &str {
        match self.value(key) {
            Some(Value::Text(text)) => text,
            _ => "",
        }
    }

    fn list(&self, key: &str) -> Vec<String> {
        match self.value(key) {
            Some(Value::List(items)) => items.clone(),
            _ => Vec::new(),
        }
    }

    fn action(&self, key: &str) -> Option<&'static str> {
        let name = self.text(key);
        keys::ACTIONS
            .iter()
            .find(|action| action.name == name)
            .map(|action| action.action)
    }

    fn own_colours(&self, variant: &str) -> Vec<(&'static str, String)> {
        theme::TOKENS
            .iter()
            .filter_map(|token| {
                let own = self.values.get(&format!("theme.{variant}.{}", token.name));
                let shared = self.values.get(&format!("theme.{}", token.name));
                match own.or(shared) {
                    Some(Value::Text(colour)) => Some((token.name, colour.clone())),
                    _ => None,
                }
            })
            .collect()
    }
}

impl Config {
    pub fn from_values(values: &Values) -> Self {
        Self::with_palettes(values, &Palettes::built_in())
    }

    pub fn with_palettes(values: &Values, palettes: &Palettes) -> Self {
        let read = Reader {
            values,
            density: settings::density(values),
        };
        let palette = read.text("theme.palette").to_string();
        let base = palettes.chosen(&palette);
        let own_light = read.own_colours("light");
        let own_dark = read.own_colours("dark");
        Self {
            appearance: match read.text("appearance") {
                "light" => Appearance::Light,
                "dark" => Appearance::Dark,
                _ => Appearance::Auto,
            },
            language: read.text("language").to_string(),
            view: ViewConfig {
                default: ViewMode::from_name(read.text("view.default")),
                remember_folders: read.flag("view.remember_folders"),
                density: match read.density {
                    settings::COMPACT => Density::Compact,
                    _ => Density::Modern,
                },
                typing: match read.text("view.typing") {
                    "filter" => Typing::Filter,
                    _ => Typing::Select,
                },
                show_hidden: read.flag("view.show_hidden"),
                folders_first: read.flag("view.folders_first"),
                thumbnails: read.flag("view.thumbnails"),
                wheel_zoom: read.flag("view.wheel_zoom"),
                list_icon_size: read.pixels("view.list_icon_size"),
                grid_icon_size: read.pixels("view.grid_icon_size"),
            },
            mouse: MouseConfig {
                button_4: read.action("mouse.button_4"),
                button_5: read.action("mouse.button_5"),
                middle_click_folder: match read.text("mouse.middle_click_folder") {
                    "new_window" => FolderMiddleClick::NewWindow,
                    _ => FolderMiddleClick::NewTab,
                },
                middle_click_tab: match read.text("mouse.middle_click_tab") {
                    "duplicate" => TabMiddleClick::Duplicate,
                    _ => TabMiddleClick::Close,
                },
            },
            sort: SortConfig {
                by: SortKey::from_name(read.text("sort.by")),
                order: SortOrder::from_name(read.text("sort.order")),
                keep_scroll: read.flag("sort.keep_scroll"),
            },
            cache: CacheConfig {
                max_folders: read.count("cache.max_folders"),
                max_entries: read.count("cache.max_entries"),
                thumbnail_memory: read.count("cache.thumbnail_memory"),
            },
            window: WindowConfig {
                width: read.pixels("window.width"),
                height: read.pixels("window.height"),
                titlebar: match read.text("window.titlebar") {
                    "toolbar" => Titlebar::Toolbar,
                    "raf" => Titlebar::Raf,
                    _ => Titlebar::System,
                },
            },
            motion: MotionConfig {
                selection: read.flag("motion.selection"),
                scrolling: read.flag("motion.scrolling"),
                transitions: read.flag("motion.transitions"),
            },
            sidebar: SidebarConfig {
                show: read.flag("sidebar.show"),
                width: read.pixels("sidebar.width"),
                hidden: SIDEBAR_ENTRIES
                    .into_iter()
                    .filter(|entry| !read.flag(&format!("sidebar.{entry}")))
                    .collect(),
                order: read.list("sidebar.order"),
                pinned: read.list("sidebar.pinned"),
                drag_to_pin: read.flag("sidebar.drag_to_pin"),
            },
            service: ServiceConfig {
                renderer: Renderer::from_name(read.text("service.renderer")),
                stay_running: read.flag("service.stay_running"),
                idle_release: u32::try_from(read.number("service.idle_release")).unwrap_or(0),
            },
            history: HistoryConfig {
                enabled: read.flag("history.enabled"),
                keep_days: read.number("history.keep_days"),
            },
            terminal: TerminalConfig {
                command: read.text("terminal.command").to_string(),
                menu: read.flag("terminal.menu"),
            },
            compress: CompressConfig {
                name_after_folder: read.flag("compress.name_after_folder"),
            },
            network: NetworkConfig {
                auto_connect: read.flag("network.auto_connect"),
                own_dialogs: read.flag("network.own_dialogs"),
            },
            update: UpdateConfig {
                check: read.flag("update.check"),
            },
            keys: keys::ACTIONS
                .iter()
                .map(|action| KeyBinding {
                    action: action.action,
                    accelerators: read.list(&format!("keys.{}", action.name)),
                })
                .collect(),
            theme: Theme {
                light: Theme::layered(base.colours(false), &own_light),
                dark: Theme::layered(base.colours(true), &own_dark),
                own_light,
                own_dark,
                palette,
                font_family: read.text("theme.font_family").to_string(),
                font_size: read.number("theme.font_size"),
                radius: read.number("theme.radius"),
                row_spacing: read.number("theme.row_spacing"),
                icon_theme: read.text("theme.icon_theme").to_string(),
                blur: read.flag("theme.blur"),
                blur_areas: theme::BlurAreas::from_names(&read.list("theme.blur_areas")),
            },
        }
    }

    pub fn read(text: &str) -> (Self, Vec<Diagnostic>) {
        let checked = check::check(text);
        (Self::from_values(&checked.values), checked.diagnostics)
    }

    pub fn read_with(text: &str, palettes: &Palettes) -> (Self, Vec<Diagnostic>) {
        let checked = check::check_with_palettes(text, &palettes.names());
        (
            Self::with_palettes(&checked.values, palettes),
            checked.diagnostics,
        )
    }

    pub fn sort_spec(&self) -> SortSpec {
        SortSpec {
            key: self.sort.by,
            order: self.sort.order,
            folders_first: self.view.folders_first,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::from_values(&Values::new())
    }
}

pub fn config_directory() -> PathBuf {
    gtk::glib::user_config_dir().join("raf")
}

pub fn config_file() -> PathBuf {
    config_directory().join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme::Colours;

    #[test]
    fn empty_file_gives_defaults() {
        let (config, diagnostics) = Config::read("");
        assert!(diagnostics.is_empty());
        assert_eq!(config, Config::default());
        assert_eq!(config.appearance, Appearance::Auto);
        assert_eq!(config.language, "auto");
        assert_eq!(config.view.default, ViewMode::List);
        assert!(!config.view.show_hidden);
        assert_eq!(config.sort_spec(), SortSpec::default());
        assert_eq!(config.cache.max_folders, 24);
        assert_eq!(config.cache.max_entries, 120_000);
        assert_eq!(config.cache.thumbnail_memory, 16);
        assert_eq!((config.window.width, config.window.height), (960, 640));
        assert!(config.sidebar.show);
        assert_eq!(config.sidebar.width, 200);
        assert!(config.sidebar.hidden.is_empty());
        let (hidden, _) = Config::read("[sidebar]\ntemplates = false\nnetwork = false\n");
        assert_eq!(hidden.sidebar.hidden, ["templates", "network"]);
        assert!(hidden.sidebar.shows("home"));
        assert_eq!(config.theme, Theme::default());
        assert_eq!(config.keys.len(), keys::ACTIONS.len());
    }

    #[test]
    fn every_area_is_read() {
        let (config, diagnostics) = Config::read(
            r##"
            appearance = "light"

            [view]
            default = "grid"
            show_hidden = true
            folders_first = false
            list_icon_size = 24
            grid_icon_size = 64

            [sort]
            by = "modified"
            order = "descending"

            [cache]
            max_folders = 4
            max_entries = 1000
            thumbnail_memory = 8

            [window]
            width = 1200
            height = 800

            [keys]
            new_tab = "<Super>t"
            reload = []

            [theme]
            font_family = "Inter"
            font_size = 11
            radius = 0
            row_spacing = 6
            "##,
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(config.appearance, Appearance::Light);
        assert_eq!(config.view.default, ViewMode::Grid);
        assert!(config.view.show_hidden);
        assert_eq!(config.view.list_icon_size, 24);
        assert_eq!(config.view.grid_icon_size, 64);
        assert_eq!(
            config.sort_spec(),
            SortSpec {
                key: SortKey::Modified,
                order: SortOrder::Descending,
                folders_first: false,
            }
        );
        assert_eq!(config.cache.max_folders, 4);
        assert_eq!(config.cache.max_entries, 1000);
        assert_eq!(config.cache.thumbnail_memory, 8);
        assert_eq!((config.window.width, config.window.height), (1200, 800));
        let binding = |action: &str| {
            config
                .keys
                .iter()
                .find(|binding| binding.action == action)
                .map(|binding| binding.accelerators.clone())
        };
        assert_eq!(binding("win.new-tab"), Some(vec!["<Super>t".to_string()]));
        assert_eq!(binding("win.reload"), Some(Vec::new()));
        assert_eq!(binding("win.go-back"), Some(vec!["<Alt>Left".to_string()]));
        assert_eq!(config.theme.font_family, "Inter");
        assert_eq!(config.theme.font_size, 11);
        assert_eq!(config.theme.radius, 0);
        assert_eq!(config.theme.row_spacing, 6);
    }

    fn colour<'p>(palette: &'p Colours, name: &str) -> &'p str {
        palette
            .colours
            .iter()
            .find(|(token, _)| *token == name)
            .map(|(_, colour)| colour.as_str())
            .unwrap_or_default()
    }

    #[test]
    fn shared_colours_apply_to_both_appearances_unless_overridden() {
        let (config, diagnostics) = Config::read(
            "[theme]\naccent = \"#112233\"\ndim = \"#444444\"\n[theme.dark]\naccent = \"#aabbcc\"\n",
        );
        assert!(diagnostics.is_empty());
        assert_eq!(colour(&config.theme.light, "accent"), "#112233");
        assert_eq!(colour(&config.theme.dark, "accent"), "#aabbcc");
        assert_eq!(colour(&config.theme.light, "dim"), "#444444");
        assert_eq!(colour(&config.theme.dark, "dim"), "#444444");
        assert_eq!(colour(&config.theme.dark, "ground"), "#0a0a0c");
        assert_eq!(colour(&config.theme.light, "ground"), "#f7f7f8");
    }

    #[test]
    fn the_palette_comes_first_and_theme_colours_override_it() {
        let (config, diagnostics) = Config::read(
            "[theme]\npalette = \"nord\"\ndim = \"#444444\"\n[theme.dark]\naccent = \"#aabbcc\"\n",
        );
        assert!(diagnostics.is_empty());
        assert_eq!(config.theme.palette, "nord");
        assert_eq!(colour(&config.theme.dark, "ground"), "#2e3440");
        assert_eq!(colour(&config.theme.light, "ground"), "#eceff4");
        assert_eq!(colour(&config.theme.dark, "accent"), "#aabbcc");
        assert_eq!(colour(&config.theme.light, "accent"), "#5e81ac");
        assert_eq!(colour(&config.theme.light, "dim"), "#444444");
    }

    #[test]
    fn the_system_palette_is_the_default_and_your_colours_go_on_top_of_it() {
        let (config, diagnostics) =
            Config::read("[theme]\naccent = \"#112233\"\n[theme.dark]\nground = \"#000000\"\n");
        assert!(diagnostics.is_empty());
        assert_eq!(config.theme.palette, palettes::SYSTEM);
        let mut desktop = Colours::default_for(true);
        desktop.set("ground", "#1b1e20");
        desktop.set("text", "#fcfcfc");
        let shown = config.theme.on(&desktop, true);
        assert_eq!(colour(&shown, "ground"), "#000000");
        assert_eq!(colour(&shown, "accent"), "#112233");
        assert_eq!(colour(&shown, "text"), "#fcfcfc");
        let light = config.theme.on(&Colours::default_for(false), false);
        assert_eq!(colour(&light, "ground"), "#f7f7f8");
        assert_eq!(colour(&light, "accent"), "#112233");
    }

    #[test]
    fn an_unknown_palette_warns_and_uses_graphite() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("mine.toml"),
            "[dark]\nground = \"#010203\"\n",
        )
        .unwrap();
        let palettes = Palettes::load(directory.path());
        let (config, diagnostics) = Config::read_with("[theme]\npalette = \"mine\"\n", &palettes);
        assert!(diagnostics.is_empty());
        assert_eq!(colour(&config.theme.dark, "ground"), "#010203");
        assert_eq!(colour(&config.theme.light, "ground"), "#f7f7f8");
        let (config, diagnostics) = Config::read_with("[theme]\npalette = \"mien\"\n", &palettes);
        assert_eq!(
            diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            [
                "line 2: warning: theme.palette = \"mien\" is not a palette; using \"graphite\"; did you mean \"mine\"?"
            ]
        );
        assert!(!check::has_errors(&diagnostics));
        assert_eq!(config.theme.dark, Theme::default().dark);
    }

    fn sizes(config: &Config) -> (i32, i32, i64, i64) {
        (
            config.view.list_icon_size,
            config.view.grid_icon_size,
            config.theme.radius,
            config.theme.row_spacing,
        )
    }

    #[test]
    fn modern_is_the_default_density_and_compact_brings_back_the_dense_sizes() {
        let (modern, _) = Config::read("");
        assert_eq!(modern.view.density, Density::Modern);
        assert_eq!(sizes(&modern), (20, 64, 8, 6));
        let (compact, diagnostics) = Config::read("[view]\ndensity = \"compact\"\n");
        assert!(diagnostics.is_empty());
        assert_eq!(compact.view.density, Density::Compact);
        assert_eq!(sizes(&compact), (16, 48, 4, 2));
    }

    #[test]
    fn each_kind_of_motion_turns_off_on_its_own() {
        let (moving, _) = Config::read("[motion]\nselection = true\n");
        assert_eq!(
            moving.motion,
            MotionConfig {
                selection: true,
                scrolling: true,
                transitions: true,
            }
        );
        assert_eq!(moving.motion.css(), "");
        let (still, diagnostics) = Config::read("[motion]\nselection = false\n");
        assert!(diagnostics.is_empty());
        assert!(still.motion.scrolling && still.motion.transitions);
        let css = still.motion.css();
        assert!(css.starts_with("row, row > cell, gridview > child"));
        assert!(!css.contains(":not(row)"));
        let (calm, _) = Config::read("[motion]\ntransitions = false\nscrolling = false\n");
        assert!(!calm.motion.selection && !calm.motion.scrolling);
        assert!(calm.motion.css().contains("*:not(row)"));
    }

    #[test]
    fn newer_features_are_on_until_turned_off() {
        let config = Config::default();
        assert!(config.view.wheel_zoom);
        assert!(config.view.remember_folders);
        assert!(config.sort.keep_scroll);
        assert!(config.sidebar.drag_to_pin);
        assert!(config.terminal.menu);
        assert_eq!(
            config.network,
            NetworkConfig {
                auto_connect: true,
                own_dialogs: true,
            }
        );
        let (off, diagnostics) = Config::read(
            "[view]\nwheel_zoom = false\nremember_folders = false\n[sort]\nkeep_scroll = false\n[sidebar]\ndrag_to_pin = false\n[terminal]\nmenu = false\n[network]\nauto_connect = false\nown_dialogs = false\n",
        );
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(!off.view.wheel_zoom);
        assert!(!off.view.remember_folders);
        assert!(!off.sort.keep_scroll);
        assert!(!off.sidebar.drag_to_pin);
        assert!(!off.terminal.menu);
        assert!(!off.network.auto_connect && !off.network.own_dialogs);
        assert_eq!(off.sort_spec(), config.sort_spec());
    }

    #[test]
    fn an_empty_key_means_no_shortcut() {
        let (config, diagnostics) = Config::read("[keys]\nopen_terminal = \"\"\nreload = \"F5\"\n");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let binding = |action: &str| {
            config
                .keys
                .iter()
                .find(|binding| binding.action == action)
                .map(|binding| binding.accelerators.clone())
        };
        assert_eq!(binding("win.open-terminal"), Some(Vec::new()));
        assert_eq!(binding("win.reload"), Some(vec!["F5".to_string()]));
        assert_eq!(binding("win.new-tab"), Some(vec!["<Control>t".to_string()]));
    }

    #[test]
    fn sizes_you_set_win_over_the_density() {
        let (compact, _) = Config::read(
            "[view]\ndensity = \"compact\"\nlist_icon_size = 24\n[theme]\nradius = 10\n",
        );
        assert_eq!(sizes(&compact), (24, 48, 10, 2));
        let (modern, _) = Config::read("[view]\ngrid_icon_size = 48\n[theme]\nrow_spacing = 2\n");
        assert_eq!(sizes(&modern), (20, 48, 8, 2));
        assert!(modern.view.css().contains("--raf-grid-icon-size: 48px;"));
        assert!(modern.view.css().contains("--raf-list-icon-size: 20px;"));
    }

    #[test]
    fn an_unknown_density_is_an_error_and_keeps_modern() {
        let (config, diagnostics) = Config::read("[view]\ndensity = \"roomy\"\n");
        assert!(check::has_errors(&diagnostics));
        assert_eq!(config.view.density, Density::Modern);
        assert_eq!(sizes(&config), (20, 64, 8, 6));
    }

    #[test]
    fn rejected_values_fall_back_to_defaults() {
        let (config, diagnostics) =
            Config::read("[view]\ndefault = \"tree\"\nshow_hidden = true\n");
        assert!(check::has_errors(&diagnostics));
        assert_eq!(config.view.default, ViewMode::List);
        assert!(config.view.show_hidden);
    }

    #[test]
    fn the_mouse_buttons_go_back_and_forward_unless_told_otherwise() {
        let (config, _) = Config::read("");
        assert_eq!(config.mouse.button_4, Some("win.go-back"));
        assert_eq!(config.mouse.button_5, Some("win.go-forward"));
        assert_eq!(config.mouse.middle_click_folder, FolderMiddleClick::NewTab);
        assert_eq!(config.mouse.middle_click_tab, TabMiddleClick::Close);

        let (config, diagnostics) = Config::read(concat!(
            "[mouse]\nbutton_4 = \"nothing\"\nbutton_5 = \"tab_2\"\n",
            "middle_click_folder = \"new_window\"\nmiddle_click_tab = \"duplicate\"\n",
        ));
        assert!(diagnostics.is_empty());
        assert_eq!(config.mouse.button_4, None);
        assert_eq!(config.mouse.button_5, Some("win.select-tab(1)"));
        assert_eq!(
            config.mouse.middle_click_folder,
            FolderMiddleClick::NewWindow
        );
        assert_eq!(config.mouse.middle_click_tab, TabMiddleClick::Duplicate);

        let (config, diagnostics) = Config::read("[mouse]\nbutton_4 = \"fly\"\n");
        assert!(check::has_errors(&diagnostics));
        assert_eq!(config.mouse.button_4, Some("win.go-back"));
    }

    #[test]
    fn every_action_of_a_mouse_button_can_be_run() {
        for action in keys::ACTIONS {
            assert!(
                gtk::gio::Action::parse_detailed_name(action.action).is_ok(),
                "{}",
                action.action
            );
        }
    }

    fn documented_names() -> Vec<String> {
        let keys = keys::ACTIONS
            .iter()
            .filter(|action| !action.name.starts_with("tab_"))
            .map(|action| action.name.to_string());
        let tokens = theme::TOKENS.iter().map(|token| token.name.to_string());
        let plain = settings::all()
            .iter()
            .filter(|setting| {
                !setting.key.starts_with("keys.") && !setting.key.starts_with("theme.")
            })
            .map(|setting| setting.key.clone());
        let metrics = [
            "palette",
            "font_family",
            "font_size",
            "radius",
            "row_spacing",
            "icon_theme",
            "blur",
            "blur_areas",
        ]
        .map(String::from);
        plain.chain(keys).chain(tokens).chain(metrics).collect()
    }

    fn missing_from(document: &str) -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(document);
        let text = std::fs::read_to_string(&path).unwrap();
        let names = |name: &str| {
            [
                format!("<code>{name}</code>"),
                format!("`{name}`"),
                format!("\"{name}\""),
            ]
        };
        documented_names()
            .into_iter()
            .filter(|name| {
                let forms = names(name)
                    .into_iter()
                    .chain(names(&format!("theme.{name}")));
                !forms.into_iter().any(|form| text.contains(&form))
            })
            .collect()
    }

    #[test]
    fn the_configuration_reference_names_every_setting() {
        assert_eq!(missing_from("docs/CONFIG.md"), Vec::<String>::new());
    }

    #[test]
    fn the_guide_names_every_setting() {
        assert_eq!(missing_from("site/index.html"), Vec::<String>::new());
    }
}
