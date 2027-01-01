use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::Config;
use crate::config::check;
use crate::config::icon_themes;
use crate::config::palettes::{self, Palette, Palettes};
use crate::config::settings::{self, Kind, Setting, Value};
use crate::config::store;
use crate::locale::{self, fill, heading, noop, tr};
use crate::places::{Places, pinned_file, pinned_text};
use crate::ui::blur;
use crate::ui::motion;
use crate::ui::reorder::{self, Moved};

const SPIN_DELAY: Duration = Duration::from_millis(400);
const PREVIEW_DELAY: Duration = Duration::from_millis(120);
const PICKED_FROM_A_LIST: &[&str] = &[
    "language",
    "window.titlebar",
    "mouse.button_4",
    "mouse.button_5",
];

struct Group {
    title: &'static str,
    keys: &'static [&'static str],
    compact: bool,
}

struct PageSpec {
    id: &'static str,
    title: &'static str,
    icon: &'static str,
    summary: &'static str,
    holds: fn(&str) -> bool,
    groups: &'static [Group],
}

const fn group(title: &'static str, keys: &'static [&'static str]) -> Group {
    Group {
        title,
        keys,
        compact: false,
    }
}

const fn compact(title: &'static str, keys: &'static [&'static str]) -> Group {
    Group {
        title,
        keys,
        compact: true,
    }
}

const PAGES: &[PageSpec] = &[
    PageSpec {
        id: "view",
        title: noop("View"),
        icon: "view-list-symbolic",
        summary: noop("How folders are laid out and sorted."),
        holds: |key| {
            (key.starts_with("view.") && key != "view.density") || key.starts_with("sort.")
        },
        groups: &[
            group(
                noop("Layout"),
                &[
                    "view.default",
                    "view.remember_folders",
                    "view.typing",
                    "view.show_hidden",
                    "view.folders_first",
                ],
            ),
            group(
                noop("Icons"),
                &[
                    "view.thumbnails",
                    "view.wheel_zoom",
                    "view.list_icon_size",
                    "view.grid_icon_size",
                ],
            ),
            group(
                noop("Sorting"),
                &["sort.by", "sort.order", "sort.keep_scroll"],
            ),
        ],
    },
    PageSpec {
        id: "sidebar",
        title: noop("Sidebar"),
        icon: "sidebar-show-symbolic",
        summary: noop("What the sidebar shows, and how wide it is."),
        holds: |key| key.starts_with("sidebar."),
        groups: &[
            group(
                noop("Sidebar"),
                &["sidebar.show", "sidebar.width", "sidebar.drag_to_pin"],
            ),
            compact(
                noop("Places"),
                &[
                    "sidebar.home",
                    "sidebar.desktop",
                    "sidebar.downloads",
                    "sidebar.documents",
                    "sidebar.music",
                    "sidebar.pictures",
                    "sidebar.videos",
                    "sidebar.templates",
                    "sidebar.public",
                    "sidebar.bookmarks",
                    "sidebar.trash",
                ],
            ),
            compact(noop("Sections"), &["sidebar.network", "sidebar.devices"]),
        ],
    },
    PageSpec {
        id: "appearance",
        title: noop("Appearance"),
        icon: "preferences-desktop-appearance-symbolic",
        summary: noop("Theme, type, shape and motion."),
        holds: |key| {
            matches!(
                key,
                "appearance"
                    | "view.density"
                    | "language"
                    | "theme.font_family"
                    | "theme.font_size"
                    | "theme.radius"
                    | "theme.row_spacing"
                    | "theme.icon_theme"
                    | "window.titlebar"
                    | "motion.selection"
                    | "motion.scrolling"
                    | "motion.transitions"
            )
        },
        groups: &[
            group(
                noop("Theme"),
                &["appearance", "view.density", "theme.icon_theme"],
            ),
            group(noop("Window"), &["window.titlebar"]),
            group(noop("Language"), &["language"]),
            group(noop("Text"), &["theme.font_family", "theme.font_size"]),
            group(noop("Shape"), &["theme.radius", "theme.row_spacing"]),
            group(
                noop("Motion"),
                &["motion.selection", "motion.scrolling", "motion.transitions"],
            ),
        ],
    },
    PageSpec {
        id: "colours",
        title: noop("Colours"),
        icon: "color-select-symbolic",
        summary: noop("Pick a palette, then change any colour on top of it. Changes show at once."),
        holds: |key| {
            key == "theme.palette"
                || key == "theme.blur"
                || key == "theme.blur_areas"
                || key.starts_with("theme.dark.")
                || key.starts_with("theme.light.")
        },
        groups: &[group(noop("Window"), &["theme.blur", "theme.blur_areas"])],
    },
    PageSpec {
        id: "keys",
        title: noop("Shortcuts"),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        summary: noop(
            "Separate several shortcuts with commas, like F5, <Control>r. Clear one to leave the action without a shortcut.",
        ),
        holds: |key| key.starts_with("keys.") || key.starts_with("mouse."),
        groups: &[
            group(
                noop("Mouse"),
                &[
                    "mouse.button_4",
                    "mouse.button_5",
                    "mouse.middle_click_folder",
                    "mouse.middle_click_tab",
                ],
            ),
            compact(
                noop("Windows and tabs"),
                &[
                    "keys.new_window",
                    "keys.close_window",
                    "keys.new_tab",
                    "keys.close_tab",
                    "keys.next_tab",
                    "keys.previous_tab",
                ],
            ),
            compact(
                noop("Moving around"),
                &[
                    "keys.back",
                    "keys.forward",
                    "keys.up",
                    "keys.home",
                    "keys.reload",
                    "keys.edit_location",
                    "keys.open_terminal",
                    "keys.search",
                ],
            ),
            compact(
                noop("View"),
                &[
                    "keys.list_view",
                    "keys.grid_view",
                    "keys.toggle_hidden",
                    "keys.toggle_sidebar",
                    "keys.preferences",
                ],
            ),
        ],
    },
    PageSpec {
        id: "advanced",
        title: noop("Advanced"),
        icon: "preferences-other-symbolic",
        summary: noop("Window size, caching, the terminal, network, drawing and updates."),
        holds: |key| {
            key.starts_with("window.")
                || key.starts_with("cache.")
                || key.starts_with("service.")
                || key.starts_with("history.")
                || key.starts_with("terminal.")
                || key.starts_with("network.")
                || key.starts_with("compress.")
                || key.starts_with("update.")
        },
        groups: &[
            group(noop("New windows"), &["window.width", "window.height"]),
            group(
                noop("Cache"),
                &[
                    "cache.max_folders",
                    "cache.max_entries",
                    "cache.thumbnail_memory",
                ],
            ),
            group(noop("History"), &["history.enabled", "history.keep_days"]),
            group(noop("Terminal"), &["terminal.command", "terminal.menu"]),
            group(
                noop("Network"),
                &["network.auto_connect", "network.own_dialogs"],
            ),
            group(noop("Compress"), &["compress.name_after_folder"]),
            group(
                noop("Running"),
                &["service.stay_running", "service.idle_release"],
            ),
            group(noop("Updates"), &["update.check"]),
            group(noop("Drawing"), &["service.renderer"]),
        ],
    },
    PageSpec {
        id: "config",
        title: noop("Config"),
        icon: "text-x-generic-symbolic",
        summary: noop("Edit config.toml as text. Saving checks it, then restarts Raf to apply it."),
        holds: |_| false,
        groups: &[],
    },
];

const EDITOR_DELAY: Duration = Duration::from_millis(300);

const TITLES: &[(&str, &str)] = &[
    ("appearance", noop("Theme")),
    ("view.default", noop("Default view")),
    ("view.remember_folders", noop("Remember each folder's view")),
    ("view.density", noop("Density")),
    ("view.list_icon_size", noop("List icons")),
    ("view.grid_icon_size", noop("Grid icons")),
    ("sort.by", noop("Sort by")),
    ("sort.order", noop("Order")),
    ("sidebar.show", noop("Show the sidebar")),
    ("theme.font_family", noop("Font")),
    ("theme.radius", noop("Corner radius")),
    ("theme.blur_areas", noop("Blur behind")),
    ("cache.max_folders", noop("Cached folders")),
    ("cache.max_entries", noop("Cached entries")),
    ("cache.thumbnail_memory", noop("Picture memory")),
    ("service.renderer", noop("Renderer")),
    (
        "service.idle_release",
        noop("Minutes before freeing memory"),
    ),
    ("history.enabled", noop("Keep a history")),
    ("history.keep_days", noop("Days to keep")),
    ("motion.selection", noop("Animate the selection")),
    ("motion.scrolling", noop("Smooth scrolling")),
    ("motion.transitions", noop("Animate pages and buttons")),
    ("terminal.command", noop("Terminal")),
    ("terminal.menu", noop("Open in terminal in menus")),
    (
        "compress.name_after_folder",
        noop("Name archives after their folder"),
    ),
    ("view.wheel_zoom", noop("Zoom with Ctrl and the wheel")),
    ("sort.keep_scroll", noop("Keep the scroll position")),
    ("sidebar.drag_to_pin", noop("Pin by dragging")),
    ("mouse.button_4", noop("Mouse button 4")),
    ("mouse.button_5", noop("Mouse button 5")),
    (
        "mouse.middle_click_folder",
        noop("Middle click on a folder"),
    ),
    ("mouse.middle_click_tab", noop("Middle click on a tab")),
    ("network.auto_connect", noop("Connect typed addresses")),
    ("network.own_dialogs", noop("Raf's own sign-in dialogs")),
    ("update.check", noop("Look for new releases")),
];

const ICONS: &[(&str, &str)] = &[
    ("sidebar.home", "user-home-symbolic"),
    ("sidebar.desktop", "user-desktop-symbolic"),
    ("sidebar.downloads", "folder-download-symbolic"),
    ("sidebar.templates", "folder-templates-symbolic"),
    ("sidebar.public", "folder-publicshare-symbolic"),
    ("sidebar.documents", "folder-documents-symbolic"),
    ("sidebar.music", "folder-music-symbolic"),
    ("sidebar.pictures", "folder-pictures-symbolic"),
    ("sidebar.videos", "folder-videos-symbolic"),
    ("sidebar.bookmarks", "user-bookmarks-symbolic"),
    ("sidebar.trash", "user-trash-symbolic"),
    ("sidebar.network", "network-workgroup-symbolic"),
    ("sidebar.devices", "drive-harddisk-symbolic"),
];

#[cfg(test)]
fn page_of(key: &str) -> Option<&'static str> {
    PAGES
        .iter()
        .find(|page| (page.holds)(key))
        .map(|page| page.id)
}

fn capitalised(words: &str) -> String {
    let mut letters = words.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => String::new(),
    }
}

fn english_title(setting: &Setting) -> Option<String> {
    if setting.key.starts_with("keys.tab_") {
        return None;
    }
    if let Some((_, title)) = TITLES.iter().find(|(key, _)| *key == setting.key) {
        return Some(title.to_string());
    }
    Some(capitalised(&setting.name().replace('_', " ")))
}

pub fn title_of(setting: &Setting) -> String {
    match english_title(setting) {
        Some(title) => tr(&title).to_string(),
        None => numbered_tab(setting.name()),
    }
}

fn numbered_tab(name: &str) -> String {
    fill(
        tr("Tab {number}"),
        &[("number", &name.trim_start_matches("tab_"))],
    )
}

fn english_choice(choice: &str) -> Option<String> {
    match choice {
        "gl" => Some("GL".to_string()),
        tab if tab.starts_with("tab_") => None,
        code if locale::name_of(code).is_some() => None,
        other => Some(capitalised(&other.replace('_', " "))),
    }
}

pub fn choice_label(choice: &str) -> String {
    match english_choice(choice) {
        Some(label) => tr(&label).to_string(),
        None if choice.starts_with("tab_") => numbered_tab(choice),
        None => locale::name_of(choice).unwrap_or(choice).to_string(),
    }
}

pub fn colour_text(rgba: &gdk::RGBA) -> String {
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut text = format!(
        "#{:02x}{:02x}{:02x}",
        byte(rgba.red()),
        byte(rgba.green()),
        byte(rgba.blue())
    );
    if byte(rgba.alpha()) != 255 {
        text.push_str(&format!("{:02x}", byte(rgba.alpha())));
    }
    text
}

fn with_alpha(colour: gdk::RGBA, alpha: f32) -> gdk::RGBA {
    gdk::RGBA::new(colour.red(), colour.green(), colour.blue(), alpha)
}

fn opacity_line(opacity: &gtk::Adjustment) -> gtk::Box {
    let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(opacity));
    scale.set_hexpand(true);
    scale.set_digits(0);
    scale.set_draw_value(true);
    scale.set_value_pos(gtk::PositionType::Right);
    scale.set_format_value_func(|_, value| format!("{value:.0}%"));
    let name = label(tr("Opacity"), "raf-opacity-name");
    scale.update_relation(&[gtk::accessible::Relation::LabelledBy(&[name.upcast_ref()])]);
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.add_css_class("raf-opacity");
    line.append(&name);
    line.append(&scale);
    line
}

#[allow(deprecated)]
fn place_opacity(chooser: &gtk::ColorChooserWidget, content: &gtk::Box, opacity: &gtk::Adjustment) {
    let below = opacity_line(opacity);
    below.add_css_class("below");
    content.append(&below);
    let palette = chooser.first_child().and_downcast::<gtk::Box>();
    let custom = palette.as_ref().and_then(|palette| {
        std::iter::successors(palette.first_child(), |child| child.next_sibling())
            .find(|child| child.is::<gtk::Label>())
    });
    if let (Some(palette), Some(custom)) = (palette, custom) {
        let between = opacity_line(opacity);
        palette.insert_child_after(&between, custom.prev_sibling().as_ref());
        chooser
            .bind_property("show-editor", &below, "visible")
            .sync_create()
            .build();
    }
}

pub fn input_of(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Text(text) => text.clone(),
        Value::List(items) => items.join(", "),
    }
}

struct ColourPick {
    button: gtk::Button,
    swatch: gtk::DrawingArea,
    rgba: Rc<Cell<gdk::RGBA>>,
}

impl ColourPick {
    fn new() -> Self {
        let rgba = Rc::new(Cell::new(gdk::RGBA::BLACK));
        let swatch = gtk::DrawingArea::new();
        swatch.add_css_class("raf-colour-swatch");
        swatch.set_overflow(gtk::Overflow::Hidden);
        swatch.set_content_width(40);
        swatch.set_content_height(20);
        let shown = Rc::clone(&rgba);
        swatch.set_draw_func(move |_, cairo, width, height| {
            let colour = shown.get();
            if colour.alpha() < 1.0 {
                let square = 5;
                for row in 0..=height / square {
                    for column in 0..=width / square {
                        let shade = if (row + column) % 2 == 0 { 0.8 } else { 0.55 };
                        cairo.set_source_rgb(shade, shade, shade);
                        cairo.rectangle(
                            f64::from(column * square),
                            f64::from(row * square),
                            f64::from(square),
                            f64::from(square),
                        );
                        let _ = cairo.fill();
                    }
                }
            }
            cairo.set_source_rgba(
                f64::from(colour.red()),
                f64::from(colour.green()),
                f64::from(colour.blue()),
                f64::from(colour.alpha()),
            );
            cairo.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
            let _ = cairo.fill();
            cairo.set_source_rgba(0.5, 0.5, 0.5, 0.25);
            cairo.set_line_width(2.0);
            cairo.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
            let _ = cairo.stroke();
        });
        let button = gtk::Button::new();
        button.add_css_class("raf-colour-button");
        button.set_child(Some(&swatch));
        Self {
            button,
            swatch,
            rgba,
        }
    }

    fn set(&self, rgba: gdk::RGBA) {
        self.rgba.set(rgba);
        self.swatch.queue_draw();
    }
}

enum Control {
    Switch(gtk::Switch),
    Spin(gtk::SpinButton),
    Segments(Vec<gtk::ToggleButton>, &'static [&'static str]),
    Several(Vec<gtk::ToggleButton>, &'static [&'static str]),
    Entry(gtk::Entry),
    Colour(ColourPick, gtk::Label),
    Pick(gtk::DropDown, Vec<String>),
}

struct Row {
    setting: &'static Setting,
    control: Control,
    reset: gtk::Button,
    line: gtk::Box,
    pending: Cell<Option<glib::SourceId>>,
}

struct SidebarLists {
    places: gtk::Box,
    lines: Vec<(String, gtk::Box)>,
    reset: gtk::Button,
    pinned: gtk::Box,
    shown_pins: RefCell<Vec<(String, bool)>>,
}

struct Editor {
    view: gtk::TextView,
    problems: gtk::Label,
    save: gtk::Button,
    dirty: Cell<bool>,
    loaded: RefCell<String>,
    pending: Cell<Option<glib::SourceId>>,
}

pub struct Preferences {
    window: gtk::Window,
    editor: Editor,
    path: PathBuf,
    rows: RefCell<Vec<Rc<Row>>>,
    palettes: RefCell<Rc<Palettes>>,
    palette_tiles: gtk::FlowBox,
    tiles: RefCell<Vec<(String, gtk::Button)>>,
    navigation: gtk::ListBox,
    banner: gtk::Label,
    message: gtk::Label,
    status: gtk::Box,
    pages: gtk::Stack,
    updating: Cell<bool>,
    sidebar: RefCell<Option<SidebarLists>>,
    places: Rc<Places>,
    me: RefCell<Weak<Preferences>>,
}

fn icon_theme_control() -> Control {
    let themes = icon_themes::installed();
    let mut ids = vec![icon_themes::SYSTEM.to_string()];
    let mut names = vec![tr("System").to_string()];
    for theme in themes {
        ids.push(theme.id);
        names.push(theme.name);
    }
    let shown: Vec<&str> = names.iter().map(String::as_str).collect();
    Control::Pick(gtk::DropDown::from_strings(&shown), ids)
}

fn control_for(setting: &Setting) -> Control {
    if setting.key == "theme.icon_theme" {
        return icon_theme_control();
    }
    if let Kind::Choice(choices) = setting.kind
        && PICKED_FROM_A_LIST.contains(&setting.key.as_str())
    {
        let names: Vec<String> = choices.iter().map(|choice| choice_label(choice)).collect();
        let shown: Vec<&str> = names.iter().map(String::as_str).collect();
        let ids = choices.iter().map(|choice| choice.to_string()).collect();
        return Control::Pick(gtk::DropDown::from_strings(&shown), ids);
    }
    match setting.kind {
        Kind::Bool => Control::Switch(gtk::Switch::new()),
        Kind::Int { min, max } => {
            let spin = gtk::SpinButton::with_range(min as f64, max as f64, 1.0);
            spin.set_numeric(true);
            spin.set_width_chars(if max > 9999 { 7 } else { 4 });
            Control::Spin(spin)
        }
        Kind::Choice(choices) => {
            let mut buttons: Vec<gtk::ToggleButton> = Vec::new();
            for choice in choices {
                let button = gtk::ToggleButton::with_label(&choice_label(choice));
                if let Some(first) = buttons.first() {
                    button.set_group(Some(first));
                }
                buttons.push(button);
            }
            Control::Segments(buttons, choices)
        }
        Kind::Several(choices) => {
            let buttons = choices
                .iter()
                .map(|choice| gtk::ToggleButton::with_label(&choice_label(choice)))
                .collect();
            Control::Several(buttons, choices)
        }
        Kind::Text | Kind::Keys | Kind::Order(_) | Kind::Paths => {
            let entry = gtk::Entry::new();
            entry.set_width_chars(if setting.kind == Kind::Keys { 32 } else { 22 });
            if setting.kind == Kind::Keys {
                entry.add_css_class("raf-pref-keys");
                entry.set_placeholder_text(Some(tr("No shortcut")));
                entry.set_secondary_icon_name(Some("edit-clear-symbolic"));
                entry.set_secondary_icon_tooltip_text(Some(tr("Clear the shortcut")));
            } else {
                entry.set_placeholder_text(Some(if setting.key == "terminal.command" {
                    tr("Automatic")
                } else {
                    tr("Desktop font")
                }));
            }
            Control::Entry(entry)
        }
        Kind::Colour => {
            let hex = gtk::Label::new(None);
            hex.add_css_class("raf-pref-hex");
            Control::Colour(ColourPick::new(), hex)
        }
    }
}

impl Control {
    fn widget(&self) -> gtk::Widget {
        match self {
            Self::Switch(switch) => switch.clone().upcast(),
            Self::Spin(spin) => spin.clone().upcast(),
            Self::Segments(buttons, _) | Self::Several(buttons, _) => {
                let frame = gtk::Box::new(gtk::Orientation::Horizontal, 2);
                frame.add_css_class("raf-segmented");
                if matches!(self, Self::Several(..)) {
                    frame.add_css_class("several");
                }
                for button in buttons {
                    frame.append(button);
                }
                frame.upcast()
            }
            Self::Entry(entry) => entry.clone().upcast(),
            Self::Colour(pick, hex) => {
                let pair = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                pair.append(hex);
                pair.append(&pick.button);
                pair.upcast()
            }
            Self::Pick(drop_down, _) => drop_down.clone().upcast(),
        }
    }

    fn show(&self, value: Option<&Value>) {
        match (self, value) {
            (Self::Switch(switch), Some(Value::Bool(flag))) => switch.set_active(*flag),
            (Self::Spin(spin), Some(Value::Int(number))) => spin.set_value(*number as f64),
            (Self::Segments(buttons, choices), Some(Value::Text(text))) => {
                if let Some(index) = choices.iter().position(|choice| choice == text) {
                    buttons[index].set_active(true);
                }
            }
            (Self::Several(buttons, choices), Some(Value::List(chosen))) => {
                for (button, choice) in buttons.iter().zip(*choices) {
                    button.set_active(chosen.iter().any(|name| name == choice));
                }
            }
            (Self::Entry(entry), Some(value)) => entry.set_text(&input_of(value)),
            (Self::Entry(entry), None) => entry.set_text(""),
            (Self::Colour(pick, hex), Some(Value::Text(text))) => {
                if let Ok(rgba) = gdk::RGBA::parse(text.as_str()) {
                    pick.set(rgba);
                }
                hex.set_text(text);
            }
            (Self::Pick(drop_down, ids), Some(Value::Text(text))) => {
                let index = ids.iter().position(|id| id == text).unwrap_or(0);
                drop_down.set_selected(u32::try_from(index).unwrap_or(0));
            }
            _ => {}
        }
    }

    fn input(&self) -> String {
        match self {
            Self::Switch(switch) => switch.is_active().to_string(),
            Self::Spin(spin) => (spin.value().round() as i64).to_string(),
            Self::Segments(buttons, choices) => buttons
                .iter()
                .position(|button| button.is_active())
                .and_then(|index| choices.get(index))
                .map_or_else(String::new, |choice| choice.to_string()),
            Self::Several(buttons, choices) => input_of(&Value::List(
                buttons
                    .iter()
                    .zip(*choices)
                    .filter(|(button, _)| button.is_active())
                    .map(|(_, choice)| choice.to_string())
                    .collect(),
            )),
            Self::Entry(entry) => entry.text().to_string(),
            Self::Colour(pick, _) => colour_text(&pick.rgba.get()),
            Self::Pick(drop_down, ids) => usize::try_from(drop_down.selected())
                .ok()
                .and_then(|index| ids.get(index))
                .or(ids.first())
                .cloned()
                .unwrap_or_default(),
        }
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class(class);
    label
}

fn card() -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
    card.add_css_class("raf-pref-card");
    card
}

impl Preferences {
    pub fn new(path: PathBuf, palettes: Rc<Palettes>, places: Rc<Places>) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_title(Some(tr("Raf Preferences")));
        blur::register(&window);
        window.add_css_class("raf-parted");
        window.add_css_class("raf-preferences");
        window.set_default_size(880, 640);

        let pages = gtk::Stack::new();
        pages.add_css_class("raf-pref-pages");
        pages.set_vexpand(true);
        pages.set_hexpand(true);
        motion::stack(&pages, gtk::StackTransitionType::Crossfade);
        pages.set_transition_duration(140);

        let banner = label("", "raf-pref-banner");
        banner.set_wrap(true);
        banner.set_visible(false);

        let message = label("", "raf-pref-message");
        message.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        message.set_hexpand(true);
        let status = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status.add_css_class("raf-statusbar");
        status.append(&message);
        status.set_visible(false);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&banner);
        content.append(&pages);
        content.append(&status);

        let navigation = gtk::ListBox::new();
        navigation.add_css_class("raf-sidebar-list");
        navigation.set_selection_mode(gtk::SelectionMode::Single);
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        heading.add_css_class("raf-sidebar-heading");
        heading.append(&gtk::Label::new(Some(&locale::heading("Preferences"))));
        let where_label = label(&path.display().to_string(), "raf-pref-path");
        where_label.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        where_label.set_tooltip_text(Some(&path.display().to_string()));
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&heading);
        column.append(&navigation);
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        column.append(&spacer);
        column.append(&where_label);
        let side = gtk::ScrolledWindow::new();
        side.add_css_class("raf-sidebar");
        blur::mark(&side, blur::Part::Sidebar);
        side.set_hscrollbar_policy(gtk::PolicyType::Never);
        side.set_child(Some(&column));

        let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
        paned.add_css_class("raf-paned");
        paned.set_start_child(Some(&side));
        paned.set_end_child(Some(&content));
        paned.set_resize_start_child(false);
        paned.set_shrink_start_child(false);
        paned.set_position(196);
        window.set_child(Some(&paned));

        let view = gtk::TextView::new();
        view.set_monospace(true);
        view.set_wrap_mode(gtk::WrapMode::None);
        view.set_top_margin(12);
        view.set_bottom_margin(12);
        view.set_left_margin(14);
        view.set_right_margin(14);
        view.add_css_class("raf-pref-editor");
        let problems = label("", "raf-pref-problems");
        problems.set_wrap(true);
        let save = gtk::Button::with_label(tr("Save"));
        save.add_css_class("raf-pref-primary");
        save.set_tooltip_text(Some("Ctrl+S"));
        let editor = Editor {
            view,
            problems,
            save,
            dirty: Cell::new(false),
            loaded: RefCell::default(),
            pending: Cell::new(None),
        };

        let palette_tiles = gtk::FlowBox::new();
        palette_tiles.add_css_class("raf-pref-palettes");
        palette_tiles.set_selection_mode(gtk::SelectionMode::None);
        palette_tiles.set_homogeneous(true);
        palette_tiles.set_min_children_per_line(2);
        palette_tiles.set_max_children_per_line(6);
        palette_tiles.set_column_spacing(8);
        palette_tiles.set_row_spacing(8);

        let this = Rc::new(Self {
            window,
            editor,
            path,
            rows: RefCell::default(),
            palettes: RefCell::new(palettes),
            palette_tiles,
            tiles: RefCell::default(),
            navigation: navigation.clone(),
            banner,
            message,
            status,
            pages,
            updating: Cell::new(false),
            sidebar: RefCell::default(),
            places,
            me: RefCell::default(),
        });
        this.me.replace(Rc::downgrade(&this));
        this.build_pages(&navigation);
        this.refresh();
        this.follow_reachability();
        this
    }

    fn follow_reachability(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let store = self.places.pinned.clone();
        let handler = store.connect_items_changed(move |_, _, _, _| {
            if let Some(preferences) = weak.upgrade() {
                preferences.refresh();
            }
        });
        let handler = Cell::new(Some(handler));
        self.window.connect_destroy(move |_| {
            if let Some(handler) = handler.take() {
                store.disconnect(handler);
            }
        });
    }

    fn show_page(&self, id: &str) {
        let mut child = self.navigation.first_child();
        while let Some(widget) = child {
            if widget.widget_name() == id {
                if let Some(row) = widget.downcast_ref::<gtk::ListBoxRow>() {
                    self.navigation.select_row(Some(row));
                }
                return;
            }
            child = widget.next_sibling();
        }
    }

    pub fn widget(&self) -> &gtk::Window {
        &self.window
    }

    fn build_pages(self: &Rc<Self>, navigation: &gtk::ListBox) {
        for page in PAGES {
            let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            body.add_css_class("raf-pref-page");
            let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            header.add_css_class("raf-pref-header");
            let words = gtk::Box::new(gtk::Orientation::Vertical, 4);
            words.set_hexpand(true);
            words.append(&label(tr(page.title), "raf-pref-page-title"));
            let summary = label(tr(page.summary), "raf-pref-page-summary");
            summary.set_wrap(true);
            words.append(&summary);
            header.append(&words);
            body.append(&header);

            if page.id == "colours" {
                self.build_colours(&body, &header);
            } else if page.id == "config" {
                self.build_editor(&body, &header);
            } else {
                self.build_groups(page, &body);
            }
            if page.id == "advanced" {
                self.build_actions(&body);
            }

            let clamp = gtk::Box::new(gtk::Orientation::Vertical, 0);
            clamp.set_halign(gtk::Align::Fill);
            clamp.append(&body);
            let scroller = gtk::ScrolledWindow::new();
            scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
            scroller.set_child(Some(&clamp));
            self.pages.add_named(&scroller, Some(page.id));

            let entry = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            entry.append(&gtk::Image::from_icon_name(page.icon));
            entry.append(&gtk::Label::new(Some(tr(page.title))));
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&entry));
            row.set_widget_name(page.id);
            navigation.append(&row);
        }
        let pages = self.pages.clone();
        navigation.connect_row_selected(move |list, selected| {
            let mut child = list.first_child();
            while let Some(widget) = child {
                widget.remove_css_class("current");
                child = widget.next_sibling();
            }
            if let Some(row) = selected {
                row.add_css_class("current");
                pages.set_visible_child_name(&row.widget_name());
            }
        });
        navigation.select_row(navigation.row_at_index(0).as_ref());
    }

    fn build_groups(self: &Rc<Self>, page: &PageSpec, body: &gtk::Box) {
        let mut placed: Vec<&str> = Vec::new();
        for spec in page.groups {
            let members: Vec<&'static Setting> = spec
                .keys
                .iter()
                .filter_map(|key| settings::find(key))
                .collect();
            if members.is_empty() {
                continue;
            }
            placed.extend(members.iter().map(|setting| setting.key.as_str()));
            if page.id == "sidebar" && spec.title == "Places" {
                self.append_sidebar_lists(body, &members);
            } else {
                self.append_group(body, spec.title, &members, spec.compact);
            }
        }
        let rest: Vec<&'static Setting> = settings::all()
            .iter()
            .filter(|setting| setting.default.is_some())
            .filter(|setting| !matches!(setting.kind, Kind::Order(_) | Kind::Paths))
            .filter(|setting| (page.holds)(&setting.key))
            .filter(|setting| !placed.contains(&setting.key.as_str()))
            .collect();
        if !rest.is_empty() {
            let title = if page.id == "keys" {
                noop("Tabs")
            } else {
                noop("More")
            };
            self.append_group(body, title, &rest, true);
        }
    }

    fn build_colours(self: &Rc<Self>, body: &gtk::Box, header: &gtk::Box) {
        self.build_palettes(body);
        if blur::is_wayland() {
            self.append_group(
                body,
                "Window",
                &["theme.blur", "theme.blur_areas"]
                    .into_iter()
                    .filter_map(settings::find)
                    .collect::<Vec<_>>(),
                false,
            );
        }
        let variants = gtk::Stack::new();
        motion::stack(&variants, gtk::StackTransitionType::Crossfade);
        variants.set_transition_duration(140);
        let switcher = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        switcher.add_css_class("raf-segmented");
        switcher.set_valign(gtk::Align::Center);
        let mut first: Option<gtk::ToggleButton> = None;
        for (variant, title, group) in [
            ("dark", noop("Dark"), noop("Dark colours")),
            ("light", noop("Light"), noop("Light colours")),
        ] {
            let members: Vec<&'static Setting> = settings::all()
                .iter()
                .filter(|setting| setting.section() == format!("theme.{variant}"))
                .collect();
            let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
            self.append_group(&holder, group, &members, true);
            variants.add_named(&holder, Some(variant));

            let button = gtk::ToggleButton::with_label(tr(title));
            if let Some(leader) = &first {
                button.set_group(Some(leader));
            } else {
                button.set_active(true);
                first = Some(button.clone());
            }
            let stack = variants.clone();
            button.connect_toggled(move |button| {
                if button.is_active() {
                    stack.set_visible_child_name(variant);
                }
            });
            switcher.append(&button);
        }
        header.append(&switcher);
        body.append(&variants);
    }

    fn build_palettes(self: &Rc<Self>, body: &gtk::Box) {
        body.append(&label(&heading("Palette"), "raf-pref-group"));
        let surface = card();
        surface.add_css_class("raf-pref-palette-card");
        surface.append(&self.palette_tiles);

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("raf-pref-row");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&label(tr("Your own palettes"), "raf-pref-title"));
        let summary = label(
            tr(
                "A .toml file in the palettes folder shows up here as soon as it is saved. raf palette template prints one to start from.",
            ),
            "raf-pref-summary",
        );
        summary.set_wrap(true);
        text.append(&summary);
        line.append(&text);
        let open = gtk::Button::with_label(tr("Open folder"));
        open.add_css_class("raf-pref-button");
        open.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(self);
        open.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                preferences.open_own_folder("palettes");
            }
        });
        line.append(&open);
        surface.append(&line);
        body.append(&surface);
        self.fill_palettes();
    }

    fn fill_palettes(self: &Rc<Self>) {
        self.palette_tiles.remove_all();
        let mut tiles = Vec::new();
        for palette in self.palettes.borrow().iter() {
            let tile = palette_tile(palette);
            let weak = Rc::downgrade(self);
            let name = palette.name.clone();
            tile.connect_clicked(move |_| {
                if let Some(preferences) = weak.upgrade() {
                    preferences.choose_palette(&name);
                }
            });
            self.palette_tiles.append(&tile);
            if let Some(child) = tile.parent() {
                child.set_focusable(false);
            }
            tiles.push((palette.name.clone(), tile));
        }
        self.tiles.replace(tiles);
    }

    pub fn set_palettes(self: &Rc<Self>, palettes: Rc<Palettes>) -> bool {
        if **self.palettes.borrow() == *palettes {
            return false;
        }
        self.palettes.replace(palettes);
        self.fill_palettes();
        true
    }

    fn build_actions(self: &Rc<Self>, body: &gtk::Box) {
        body.append(&label(&heading("Actions"), "raf-pref-group"));
        let surface = card();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("raf-pref-row");
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&label(tr("Custom actions"), "raf-pref-title"));
        let summary = label(
            tr(
                "A .toml file in the actions folder adds a command to the right-click menu as soon as it is saved.",
            ),
            "raf-pref-summary",
        );
        summary.set_wrap(true);
        text.append(&summary);
        line.append(&text);
        let open = gtk::Button::with_label(tr("Open actions folder"));
        open.add_css_class("raf-pref-button");
        open.set_valign(gtk::Align::Center);
        let weak = Rc::downgrade(self);
        open.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                preferences.open_own_folder("actions");
            }
        });
        line.append(&open);
        surface.append(&line);
        body.append(&surface);
    }

    /// A folder next to the config file, such as palettes or actions.
    fn own_folder(&self, name: &str) -> PathBuf {
        self.path.parent().map_or_else(
            || crate::config::config_directory().join(name),
            |folder| folder.join(name),
        )
    }

    fn open_own_folder(&self, name: &str) {
        let folder = self.own_folder(name);
        if let Err(error) = std::fs::create_dir_all(&folder) {
            self.say(Err(format!("cannot create {}: {error}", folder.display())));
            return;
        }
        if let Some(application) = self.window.application() {
            application.open(&[gio::File::for_path(&folder)], "");
        }
    }

    fn choose_palette(&self, name: &str) {
        if self.updating.get() {
            return;
        }
        let text = store::read(&self.path).unwrap_or_default();
        if chosen_palette(&check::check(&text).values) == name {
            return;
        }
        let outcome = store::set(&self.path, "theme.palette", name).map(|written| written.note);
        self.finish("theme.palette", outcome);
    }

    fn shown_value(&self, setting: &'static Setting, values: &check::Values) -> Option<Value> {
        if let Some(value) = values.get(&setting.key) {
            return Some(value.clone());
        }
        let variant = setting.section().strip_prefix("theme.");
        if let Some(variant @ ("dark" | "light")) = variant {
            let shared = values.get(&format!("theme.{}", setting.name()));
            if shared.is_some() {
                return shared.cloned();
            }
            // The colour in use, with your own on top: the selection can be
            // made from an accent you set.
            let theme = Config::with_palettes(values, &self.palettes.borrow()).theme;
            let colours = if variant == "dark" {
                &theme.dark
            } else {
                &theme.light
            };
            let colour = colours.get(setting.name()).unwrap_or_default();
            return Some(Value::Text(colour.to_string()));
        }
        setting.default_for(settings::density(values)).cloned()
    }

    fn build_editor(self: &Rc<Self>, body: &gtk::Box, header: &gtk::Box) {
        let editor = &self.editor;
        let revert = gtk::Button::with_label(tr("Revert"));
        revert.add_css_class("raf-pref-button");
        revert.set_tooltip_text(Some(tr("Throw away your edits and load the file again")));
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_valign(gtk::Align::Center);
        actions.append(&revert);
        actions.append(&editor.save);
        header.append(&actions);

        let scroller = gtk::ScrolledWindow::new();
        scroller.set_child(Some(&editor.view));
        scroller.set_min_content_height(380);
        scroller.set_vexpand(true);
        let surface = card();
        surface.add_css_class("raf-pref-editor-card");
        surface.append(&scroller);
        body.append(&surface);
        body.append(&editor.problems);

        let weak = Rc::downgrade(self);
        editor.view.buffer().connect_changed(move |_| {
            if let Some(preferences) = weak.upgrade() {
                preferences.edited();
            }
        });
        let weak = Rc::downgrade(self);
        revert.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                preferences.editor.dirty.set(false);
                preferences.load_editor(true);
            }
        });
        let weak = Rc::downgrade(self);
        editor.save.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                preferences.save_editor();
            }
        });
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_scope(gtk::ShortcutScope::Global);
        let weak = Rc::downgrade(self);
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>s"),
            Some(gtk::CallbackAction::new(move |_, _| {
                if let Some(preferences) = weak.upgrade()
                    && preferences.pages.visible_child_name().as_deref() == Some("config")
                {
                    preferences.save_editor();
                }
                glib::Propagation::Stop
            })),
        ));
        self.window.add_controller(shortcuts);
    }

    fn editor_text(&self) -> String {
        let buffer = self.editor.view.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string()
    }

    fn load_editor(&self, force: bool) {
        let text = store::read(&self.path).unwrap_or_default();
        if !force && (self.editor.dirty.get() || *self.editor.loaded.borrow() == text) {
            return;
        }
        self.updating.set(true);
        self.editor.view.buffer().set_text(&text);
        self.updating.set(false);
        self.editor.loaded.replace(text);
        self.editor.dirty.set(false);
        self.show_problems();
    }

    fn edited(self: &Rc<Self>) {
        if self.updating.get() {
            return;
        }
        self.editor.dirty.set(true);
        if let Some(id) = self.editor.pending.take() {
            id.remove();
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(EDITOR_DELAY, move || {
            if let Some(preferences) = weak.upgrade() {
                preferences.editor.pending.take();
                preferences.show_problems();
            }
        });
        self.editor.pending.set(Some(id));
    }

    fn show_problems(&self) -> bool {
        let checked = check::check(&self.editor_text());
        let broken = check::has_errors(&checked.diagnostics);
        let lines: Vec<String> = checked
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect();
        let problems = &self.editor.problems;
        if lines.is_empty() {
            problems.set_text(tr("No problems found."));
        } else {
            problems.set_text(&lines.join("\n"));
        }
        if broken {
            problems.add_css_class("raf-pref-error");
        } else {
            problems.remove_css_class("raf-pref-error");
        }
        self.editor.save.set_sensitive(!broken);
        !broken
    }

    fn save_editor(self: &Rc<Self>) {
        if !self.show_problems() {
            self.say(Err(tr("Fix the errors before saving").to_string()));
            return;
        }
        let weak = Rc::downgrade(self);
        confirm(&self.window, move |apply| {
            let Some(preferences) = weak.upgrade() else {
                return;
            };
            if !apply {
                preferences.editor.view.grab_focus();
                return;
            }
            let text = preferences.editor_text();
            match store::replace(&preferences.path, &text) {
                Ok(()) => {
                    preferences.editor.loaded.replace(text);
                    preferences.editor.dirty.set(false);
                    let _ = preferences.window.activate_action("app.restart", None);
                }
                Err(problem) => preferences.say(Err(problem)),
            }
        });
    }

    fn say(&self, outcome: Result<String, String>) {
        self.status.set_visible(true);
        match outcome {
            Ok(text) => {
                self.message.set_text(&text);
                self.message.remove_css_class("raf-pref-error");
            }
            Err(problem) => {
                self.message.set_text(&problem);
                self.message.add_css_class("raf-pref-error");
            }
        }
    }

    fn append_group(
        self: &Rc<Self>,
        body: &gtk::Box,
        title: &str,
        members: &[&'static Setting],
        compact: bool,
    ) {
        body.append(&label(&heading(title), "raf-pref-group"));
        let surface = card();
        for setting in members {
            surface.append(&self.build_row(setting, compact));
        }
        body.append(&surface);
    }

    fn write_list(&self, key: &str, items: Vec<String>) {
        let outcome =
            store::set(&self.path, key, &Value::List(items).shown()).map(|written| written.note);
        self.finish(key, outcome);
    }

    fn list_value(&self, key: &str) -> Vec<String> {
        let text = store::read(&self.path).unwrap_or_default();
        match check::check(&text)
            .values
            .get(key)
            .or(settings::find(key).and_then(|setting| setting.default.as_ref()))
        {
            Some(Value::List(items)) => items.clone(),
            _ => Vec::new(),
        }
    }

    fn append_sidebar_lists(self: &Rc<Self>, body: &gtk::Box, members: &[&'static Setting]) {
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let title = label(&heading("Places"), "raf-pref-group");
        title.set_hexpand(true);
        top.append(&title);
        let reset = gtk::Button::with_label(tr("Reset order"));
        reset.add_css_class("raf-pref-link");
        reset.set_valign(gtk::Align::End);
        top.append(&reset);
        body.append(&top);
        let places = card();
        let weak = Rc::downgrade(self);
        let on_move: Moved = Rc::new(move |from, to, after| {
            if let Some(preferences) = weak.upgrade() {
                let order = preferences.list_value("sidebar.order");
                let changed = reorder::moved(&order, &from, &to, after);
                if changed != order {
                    preferences.write_list("sidebar.order", changed);
                }
            }
        });
        let mut lines = Vec::new();
        for setting in members {
            let line = self.build_row(setting, true);
            line.prepend(&reorder::handle());
            let name = setting.name().to_string();
            reorder::reorderable(&line, "places", name.clone(), &on_move);
            places.append(&line);
            lines.push((name, line));
        }
        body.append(&places);
        let weak = Rc::downgrade(self);
        reset.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                let outcome = store::unset(&preferences.path, "sidebar.order");
                preferences.finish(
                    "sidebar.order",
                    outcome
                        .map(|()| Some(tr("The sidebar uses its usual order again").to_string())),
                );
            }
        });

        body.append(&label(&heading("Pinned"), "raf-pref-group"));
        let pinned = card();
        body.append(&pinned);
        self.sidebar.replace(Some(SidebarLists {
            places,
            lines,
            reset,
            pinned,
            shown_pins: RefCell::default(),
        }));
    }

    fn pinned_row(&self, text: &str, on_move: &Moved) -> gtk::Box {
        let home = gtk::gio::File::for_path(glib::home_dir());
        let file = pinned_file(text, &home);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("raf-pref-row");
        line.append(&reorder::handle());
        let icon = gtk::Image::from_icon_name(if file.is_native() {
            "folder-symbolic"
        } else {
            "folder-remote-symbolic"
        });
        icon.add_css_class("raf-pref-icon");
        line.append(&icon);
        let words = gtk::Box::new(gtk::Orientation::Vertical, 2);
        words.set_hexpand(true);
        words.set_valign(gtk::Align::Center);
        let name = file
            .basename()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty() && name != "/")
            .unwrap_or_else(|| text.to_string());
        words.append(&label(&name, "raf-pref-title"));
        let place = label(&pinned_text(&file, &home), "raf-pref-summary");
        place.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        words.append(&place);
        if self.places.is_unreachable(&file) {
            line.add_css_class("raf-pref-unreachable");
            let note = label(
                tr("Not reachable now; it returns to the sidebar when it is."),
                "raf-pref-summary",
            );
            note.set_wrap(true);
            words.append(&note);
        }
        line.append(&words);
        let remove = gtk::Button::from_icon_name("window-close-symbolic");
        remove.set_tooltip_text(Some(tr("Remove from sidebar")));
        remove.set_valign(gtk::Align::Center);
        remove.add_css_class("raf-pref-reset");
        line.append(&remove);
        let weak = self.me.borrow().clone();
        let gone = text.to_string();
        remove.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                let mut pinned = preferences.list_value("sidebar.pinned");
                pinned.retain(|item| *item != gone);
                preferences.write_list("sidebar.pinned", pinned);
            }
        });
        reorder::reorderable(&line, "pinned", text.to_string(), on_move);
        line
    }

    fn show_sidebar_lists(&self, values: &check::Values) {
        let borrowed = self.sidebar.borrow();
        let Some(lists) = borrowed.as_ref() else {
            return;
        };
        let order_set = values.get("sidebar.order").is_some();
        let order = match values
            .get("sidebar.order")
            .or(settings::find("sidebar.order").and_then(|setting| setting.default.as_ref()))
        {
            Some(Value::List(items)) => items.clone(),
            _ => Vec::new(),
        };
        let mut previous: Option<gtk::Box> = None;
        for name in &order {
            if let Some((_, line)) = lists.lines.iter().find(|(entry, _)| entry == name) {
                lists.places.reorder_child_after(line, previous.as_ref());
                previous = Some(line.clone());
            }
        }
        lists.reset.set_visible(order_set);

        let pins = match values.get("sidebar.pinned") {
            Some(Value::List(items)) => items.clone(),
            _ => Vec::new(),
        };
        let home = gtk::gio::File::for_path(glib::home_dir());
        let state: Vec<(String, bool)> = pins
            .iter()
            .map(|text| {
                let unreachable = self.places.is_unreachable(&pinned_file(text, &home));
                (text.clone(), unreachable)
            })
            .collect();
        if *lists.shown_pins.borrow() == state && lists.pinned.first_child().is_some() {
            return;
        }
        lists.shown_pins.replace(state);
        while let Some(child) = lists.pinned.first_child() {
            lists.pinned.remove(&child);
        }
        if pins.is_empty() {
            let empty = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            empty.add_css_class("raf-pref-row");
            let hint = label(
                tr("Right-click a folder and choose Pin to sidebar."),
                "raf-pref-summary",
            );
            hint.set_wrap(true);
            empty.append(&hint);
            lists.pinned.append(&empty);
            return;
        }
        let weak = self.me.borrow().clone();
        let on_move: Moved = Rc::new(move |from, to, after| {
            if let Some(preferences) = weak.upgrade() {
                let pinned = preferences.list_value("sidebar.pinned");
                let changed = reorder::moved(&pinned, &from, &to, after);
                if changed != pinned {
                    preferences.write_list("sidebar.pinned", changed);
                }
            }
        });
        for text in &pins {
            lists.pinned.append(&self.pinned_row(text, &on_move));
        }
    }

    fn build_row(self: &Rc<Self>, setting: &'static Setting, compact: bool) -> gtk::Box {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.add_css_class("raf-pref-row");
        line.set_tooltip_text(Some(&setting.key));
        if compact {
            line.add_css_class("compact");
        }
        if let Some((_, icon)) = ICONS.iter().find(|(key, _)| *key == setting.key) {
            let image = gtk::Image::from_icon_name(icon);
            image.add_css_class("raf-pref-icon");
            line.append(&image);
        }
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        text.append(&label(&title_of(setting), "raf-pref-title"));
        let unavailable = setting.key == "theme.blur" && !blur::supported();
        if !compact {
            let summary = label(
                if unavailable {
                    tr(
                        "This desktop does not currently offer background blur. Transparent colours still work.",
                    )
                } else {
                    tr(&setting.summary)
                },
                "raf-pref-summary",
            );
            summary.set_wrap(true);
            text.append(&summary);
        }
        line.append(&text);

        let reset = gtk::Button::from_icon_name("edit-undo-symbolic");
        reset.set_tooltip_text(Some(tr("Use the default")));
        reset.set_valign(gtk::Align::Center);
        reset.add_css_class("raf-pref-reset");
        line.append(&reset);

        let control = control_for(setting);
        let widget = control.widget();
        if unavailable {
            widget.set_sensitive(false);
        }
        widget.set_valign(gtk::Align::Center);
        line.append(&widget);

        let row = Rc::new(Row {
            setting,
            control,
            reset: reset.clone(),
            line: line.clone(),
            pending: Cell::new(None),
        });
        self.connect_row(&row);
        let weak = Rc::downgrade(self);
        let key = setting.key.clone();
        reset.connect_clicked(move |_| {
            if let Some(preferences) = weak.upgrade() {
                let outcome = store::unset(&preferences.path, &key);
                preferences.finish(
                    &key,
                    outcome
                        .map(|()| Some(fill(tr("{key} now uses its default"), &[("key", &key)]))),
                );
            }
        });
        self.rows.borrow_mut().push(row);
        line
    }

    fn connect_row(self: &Rc<Self>, row: &Rc<Row>) {
        let weak = Rc::downgrade(self);
        let target = Rc::downgrade(row);
        let commit = move || {
            if let (Some(preferences), Some(row)) = (weak.upgrade(), target.upgrade()) {
                preferences.commit(&row);
            }
        };
        match &row.control {
            Control::Switch(switch) => {
                switch.connect_active_notify(move |_| commit());
            }
            Control::Segments(buttons, _) => {
                for button in buttons {
                    let chosen = commit.clone();
                    button.connect_toggled(move |button| {
                        if button.is_active() {
                            chosen();
                        }
                    });
                }
            }
            Control::Several(buttons, _) => {
                for button in buttons {
                    let chosen = commit.clone();
                    button.connect_toggled(move |_| chosen());
                }
            }
            Control::Colour(pick, _) => {
                let weak = Rc::downgrade(self);
                let target = Rc::downgrade(row);
                pick.button.connect_clicked(move |_| {
                    if let (Some(preferences), Some(row)) = (weak.upgrade(), target.upgrade()) {
                        preferences.pick_colour(&row);
                    }
                });
            }
            Control::Pick(drop_down, _) => {
                drop_down.connect_selected_notify(move |_| commit());
            }
            Control::Entry(entry) => {
                let on_enter = commit.clone();
                entry.connect_activate(move |_| on_enter());
                let on_clear = commit.clone();
                entry.connect_icon_release(move |entry, position| {
                    if position == gtk::EntryIconPosition::Secondary {
                        entry.set_text("");
                        on_clear();
                    }
                });
                let focus = gtk::EventControllerFocus::new();
                focus.connect_leave(move |_| commit());
                entry.add_controller(focus);
            }
            Control::Spin(spin) => {
                let delayed = Rc::downgrade(row);
                spin.connect_value_changed(move |_| {
                    let Some(row) = delayed.upgrade() else {
                        return;
                    };
                    if let Some(id) = row.pending.take() {
                        id.remove();
                    }
                    let later = commit.clone();
                    let waiting = Rc::downgrade(&row);
                    let id = glib::timeout_add_local_once(SPIN_DELAY, move || {
                        if let Some(row) = waiting.upgrade() {
                            row.pending.take();
                        }
                        later();
                    });
                    row.pending.set(Some(id));
                });
            }
        }
    }

    #[allow(deprecated)]
    fn pick_colour(self: &Rc<Self>, row: &Rc<Row>) {
        let Control::Colour(pick, _) = &row.control else {
            return;
        };
        let original = pick.rgba.get();
        let alpha = Rc::new(Cell::new(original.alpha()));
        let before = store::read(&self.path).ok();
        let wrote = Rc::new(Cell::new(false));
        let dialog = gtk::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .resizable(false)
            .title(tr("Pick a colour"))
            .build();
        dialog.add_css_class("raf-preferences");
        dialog.add_css_class("raf-colour-dialog");
        let bar = gtk::HeaderBar::new();
        bar.set_show_title_buttons(false);
        let cancel = gtk::Button::with_label(tr("Cancel"));
        let choose = gtk::Button::with_label(tr("Choose"));
        choose.add_css_class("suggested-action");
        bar.pack_start(&cancel);
        bar.pack_end(&choose);
        dialog.set_titlebar(Some(&bar));
        let chooser = gtk::ColorChooserWidget::new();
        chooser.set_use_alpha(false);
        chooser.set_rgba(&with_alpha(original, 1.0));
        chooser.set_margin_top(12);
        chooser.set_margin_bottom(12);
        chooser.set_margin_start(12);
        chooser.set_margin_end(12);
        let opacity = gtk::Adjustment::new(
            f64::from(original.alpha() * 100.0).round(),
            0.0,
            100.0,
            1.0,
            10.0,
            0.0,
        );
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&chooser);
        place_opacity(&chooser, &content, &opacity);
        dialog.set_child(Some(&content));
        let escape = gtk::ShortcutController::new();
        escape.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Escape"),
            Some(gtk::NamedAction::new("window.close")),
        ));
        dialog.add_controller(escape);

        let preview = {
            let weak = Rc::downgrade(self);
            let target = Rc::downgrade(row);
            let wrote = Rc::clone(&wrote);
            move |rgba: gdk::RGBA| {
                let (Some(preferences), Some(row)) = (weak.upgrade(), target.upgrade()) else {
                    return;
                };
                if let Control::Colour(pick, _) = &row.control {
                    pick.set(rgba);
                }
                if let Some(id) = row.pending.take() {
                    id.remove();
                }
                let later = Rc::downgrade(&preferences);
                let waiting = Rc::downgrade(&row);
                let wrote = Rc::clone(&wrote);
                let id = glib::timeout_add_local_once(PREVIEW_DELAY, move || {
                    if let (Some(preferences), Some(row)) = (later.upgrade(), waiting.upgrade()) {
                        row.pending.take();
                        wrote.set(true);
                        preferences.commit(&row);
                    }
                });
                row.pending.set(Some(id));
            }
        };
        let settle = {
            let weak = Rc::downgrade(self);
            let target = Rc::downgrade(row);
            move |rgba: gdk::RGBA| {
                let (Some(preferences), Some(row)) = (weak.upgrade(), target.upgrade()) else {
                    return;
                };
                if let Some(id) = row.pending.take() {
                    id.remove();
                }
                if let Control::Colour(pick, _) = &row.control {
                    pick.set(rgba);
                }
                preferences.commit(&row);
            }
        };

        let on_colour = preview.clone();
        let kept = Rc::clone(&alpha);
        chooser.connect_rgba_notify(move |chooser| {
            on_colour(with_alpha(chooser.rgba(), kept.get()));
        });
        let shown = chooser.downgrade();
        let kept = Rc::clone(&alpha);
        opacity.connect_value_changed(move |opacity| {
            kept.set((opacity.value() / 100.0) as f32);
            if let Some(chooser) = shown.upgrade() {
                preview(with_alpha(chooser.rgba(), kept.get()));
            }
        });
        let chosen = Rc::new(Cell::new(false));
        let accept = {
            let chosen = Rc::clone(&chosen);
            let settle = settle.clone();
            let dialog = dialog.downgrade();
            let chooser = chooser.downgrade();
            move || {
                let (Some(dialog), Some(chooser)) = (dialog.upgrade(), chooser.upgrade()) else {
                    return;
                };
                chosen.set(true);
                settle(with_alpha(chooser.rgba(), alpha.get()));
                dialog.close();
            }
        };
        let on_choose = accept.clone();
        choose.connect_clicked(move |_| on_choose());
        chooser.connect_color_activated(move |_, _| accept());
        let closing = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = closing.upgrade() {
                dialog.close();
            }
        });
        let weak = Rc::downgrade(self);
        let target = Rc::downgrade(row);
        dialog.connect_close_request(move |_| {
            if !chosen.get()
                && let (Some(preferences), Some(row)) = (weak.upgrade(), target.upgrade())
            {
                preferences.keep_colour(&row, original, wrote.get(), before.as_deref());
            }
            glib::Propagation::Proceed
        });
        dialog.present();
    }

    fn keep_colour(&self, row: &Row, original: gdk::RGBA, wrote: bool, before: Option<&str>) {
        if let Some(id) = row.pending.take() {
            id.remove();
        }
        if let Control::Colour(pick, _) = &row.control {
            pick.set(original);
        }
        let Some(before) = before.filter(|_| wrote) else {
            return;
        };
        let key = &row.setting.key;
        let outcome = store::replace(&self.path, before)
            .map(|()| Some(fill(tr("{key} is unchanged"), &[("key", key)])));
        self.finish(key, outcome);
    }

    fn commit(&self, row: &Row) {
        if self.updating.get() {
            return;
        }
        let input = row.control.input();
        let text = store::read(&self.path).unwrap_or_default();
        let current = self
            .shown_value(row.setting, &check::check(&text).values)
            .as_ref()
            .map(input_of);
        if current.as_deref() == Some(input.as_str()) {
            return;
        }
        let outcome = store::set(&self.path, &row.setting.key, &input).map(|written| written.note);
        self.finish(&row.setting.key, outcome);
    }

    fn finish(&self, key: &str, outcome: Result<Option<String>, String>) {
        self.say(
            outcome.map(|note| note.unwrap_or_else(|| fill(tr("Saved {key}"), &[("key", &key)]))),
        );
        self.refresh();
    }

    pub fn refresh(&self) {
        let managed = store::is_managed(&self.path);
        let text = store::read(&self.path).unwrap_or_default();
        let checked = check::check(&text);
        let broken = check::has_errors(&checked.diagnostics);
        let palette = chosen_palette(&checked.values);
        let palette_broken = self
            .palettes
            .borrow()
            .find(&palette)
            .is_some_and(|found| found.has_errors());
        if managed {
            self.banner.set_text(tr(
                "This config is written by Home Manager, so it is shown read-only. Change programs.raf.settings instead.",
            ));
        } else if broken {
            self.banner.set_text(tr(
                "config.toml has errors, so Raf keeps the last good settings. Run raf config check to see them.",
            ));
        } else if palette_broken {
            self.banner.set_text(&fill(
                tr("The palette {palette} has errors, so Raf keeps the previous colours. Run raf config check to see them."),
                &[("palette", &palette)],
            ));
        }
        self.banner.set_visible(managed || broken || palette_broken);
        self.pages.set_sensitive(!managed);
        self.editor.view.set_editable(!managed);
        self.load_editor(false);

        let blur_is_on = settings::find("theme.blur")
            .and_then(|setting| self.shown_value(setting, &checked.values))
            == Some(Value::Bool(true));
        self.updating.set(true);
        for row in self.rows.borrow().iter() {
            let set_in_file = checked.values.get(&row.setting.key);
            row.control
                .show(self.shown_value(row.setting, &checked.values).as_ref());
            row.reset
                .set_opacity(if set_in_file.is_some() { 1.0 } else { 0.0 });
            if row.setting.key == "theme.blur_areas" {
                row.line.set_visible(blur_is_on);
            }
            row.reset.set_can_target(set_in_file.is_some());
            row.reset.set_can_focus(set_in_file.is_some());
            if set_in_file.is_some() {
                row.line.add_css_class("changed");
            } else {
                row.line.remove_css_class("changed");
            }
        }
        self.show_sidebar_lists(&checked.values);
        let chosen = self
            .palettes
            .borrow()
            .chosen(&chosen_palette(&checked.values))
            .name
            .clone();
        for (name, tile) in self.tiles.borrow().iter() {
            if *name == chosen {
                tile.add_css_class("current");
            } else {
                tile.remove_css_class("current");
            }
        }
        self.updating.set(false);
    }
}

fn chosen_palette(values: &check::Values) -> String {
    match values.get("theme.palette") {
        Some(Value::Text(name)) => name.clone(),
        _ => palettes::SYSTEM.to_string(),
    }
}

const PREVIEW_TOKENS: [&str; 7] = [
    "ground",
    "panel",
    "rule",
    "select_raised",
    "text",
    "dim",
    "accent",
];

fn preview_colours(palette: &Palette, dark: bool) -> Vec<gdk::RGBA> {
    PREVIEW_TOKENS
        .iter()
        .map(|token| gdk::RGBA::parse(palette.colour(dark, token)).unwrap_or(gdk::RGBA::BLACK))
        .collect()
}

fn rounded(cr: &gtk::cairo::Context, x: f64, y: f64, width: f64, height: f64, radius: f64) {
    let radius = radius.min(width / 2.0).min(height / 2.0);
    let quarter = std::f64::consts::FRAC_PI_2;
    cr.new_sub_path();
    cr.arc(x + width - radius, y + radius, radius, -quarter, 0.0);
    cr.arc(
        x + width - radius,
        y + height - radius,
        radius,
        0.0,
        quarter,
    );
    cr.arc(
        x + radius,
        y + height - radius,
        radius,
        quarter,
        2.0 * quarter,
    );
    cr.arc(x + radius, y + radius, radius, 2.0 * quarter, 3.0 * quarter);
    cr.close_path();
}

fn paint(cr: &gtk::cairo::Context, colour: &gdk::RGBA) {
    cr.set_source_rgba(
        f64::from(colour.red()),
        f64::from(colour.green()),
        f64::from(colour.blue()),
        f64::from(colour.alpha()),
    );
    let _ = cr.fill();
}

fn draw_half(cr: &gtk::cairo::Context, x: f64, width: f64, height: f64, colours: &[gdk::RGBA]) {
    let [ground, panel, rule, select, text, dim, accent] = colours else {
        return;
    };
    cr.rectangle(x, 0.0, width, height);
    paint(cr, ground);
    let bar = (height * 0.24).round();
    cr.rectangle(x, 0.0, width, bar);
    paint(cr, panel);
    cr.rectangle(x, bar, width, 1.0);
    paint(cr, rule);
    rounded(cr, x + width - 14.0, bar / 2.0 - 3.0, 6.0, 6.0, 3.0);
    paint(cr, accent);
    let row = (height - bar - 1.0) / 3.0;
    for index in 0..3 {
        let top = bar + 1.0 + row * f64::from(index);
        if index == 1 {
            cr.rectangle(x, top + 1.0, width, row - 2.0);
            paint(cr, select);
            cr.rectangle(x, top + 1.0, 2.0, row - 2.0);
            paint(cr, accent);
        }
        let middle = top + row / 2.0 - 1.5;
        rounded(cr, x + 10.0, middle, width * 0.42, 3.0, 1.5);
        paint(cr, text);
        rounded(cr, x + width * 0.62, middle, width * 0.24, 3.0, 1.5);
        paint(cr, dim);
    }
}

fn palette_tile(palette: &Palette) -> gtk::Button {
    let dark = preview_colours(palette, true);
    let light = preview_colours(palette, false);
    let preview = gtk::DrawingArea::new();
    preview.set_content_width(148);
    preview.set_content_height(58);
    preview.set_hexpand(true);
    preview.add_css_class("raf-pref-palette-preview");
    preview.set_draw_func(move |_, cr, width, height| {
        let (width, height) = (f64::from(width), f64::from(height));
        rounded(cr, 0.0, 0.0, width, height, 7.0);
        cr.clip();
        let half = (width / 2.0).round();
        draw_half(cr, 0.0, half, height, &dark);
        draw_half(cr, half, width - half, height, &light);
    });
    let words = gtk::Box::new(gtk::Orientation::Vertical, 1);
    let title = if palette.is_system() {
        tr("System").to_string()
    } else {
        palette.title()
    };
    words.append(&label(&title, "raf-pref-title"));
    let origin = if palette.has_errors() {
        tr("Has errors")
    } else if palette.is_system() {
        tr("Follows the desktop")
    } else if palette.is_custom() {
        tr("Your own")
    } else {
        tr("Built in")
    };
    let origin = label(origin, "raf-pref-summary");
    if palette.has_errors() {
        origin.add_css_class("raf-pref-error");
    }
    words.append(&origin);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.append(&preview);
    column.append(&words);
    let tile = gtk::Button::new();
    tile.set_child(Some(&column));
    tile.add_css_class("raf-pref-palette");
    let tooltip = match &palette.origin {
        palettes::Origin::Custom(path) => path.display().to_string(),
        palettes::Origin::BuiltIn => format!("theme.palette = \"{}\"", palette.name),
    };
    tile.set_tooltip_text(Some(&tooltip));
    tile
}

pub type Shared = Rc<RefCell<Option<Rc<Preferences>>>>;

fn confirm(parent: &gtk::Window, answer: impl Fn(bool) + 'static) {
    let dialog = gtk::Window::new();
    dialog.set_modal(true);
    dialog.set_transient_for(Some(parent));
    dialog.set_resizable(false);
    dialog.set_title(Some(tr("Apply the configuration")));
    blur::register(&dialog);
    dialog.add_css_class("raf-preferences");
    dialog.add_css_class("raf-confirm");

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("raf-confirm-body");
    content.append(&label(tr("Apply this configuration?"), "raf-confirm-title"));
    let detail = label(
        tr("Raf saves config.toml and restarts, then opens your folders again."),
        "raf-confirm-detail",
    );
    detail.set_wrap(true);
    detail.set_max_width_chars(52);
    content.append(&detail);

    let no = gtk::Button::with_label(tr("No"));
    no.add_css_class("raf-pref-button");
    let yes = gtk::Button::with_label(tr("Yes"));
    yes.add_css_class("raf-pref-primary");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.add_css_class("raf-confirm-buttons");
    buttons.append(&no);
    buttons.append(&yes);
    content.append(&buttons);
    dialog.set_child(Some(&content));
    dialog.set_default_widget(Some(&yes));

    let answer = Rc::new(answer);
    let answered = Rc::new(Cell::new(false));
    let choose = {
        let dialog = dialog.downgrade();
        let answered = Rc::clone(&answered);
        move |apply: bool| {
            if answered.replace(true) {
                return;
            }
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
            answer(apply);
        }
    };
    let on_yes = choose.clone();
    yes.connect_clicked(move |_| on_yes(true));
    let on_no = choose.clone();
    no.connect_clicked(move |_| on_no(false));
    let on_close = choose.clone();
    dialog.connect_close_request(move |_| {
        on_close(false);
        glib::Propagation::Proceed
    });
    let keys = gtk::EventControllerKey::new();
    let on_escape = choose;
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            on_escape(false);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(keys);
    dialog.present();
    yes.grab_focus();
}

pub fn present(
    shared: &Shared,
    path: PathBuf,
    palettes: Rc<Palettes>,
    places: Rc<Places>,
    application: &gtk::Application,
) {
    let existing = shared.borrow().clone();
    let preferences = existing.unwrap_or_else(|| {
        let created = Preferences::new(path, Rc::clone(&palettes), places);
        let holder: Weak<RefCell<Option<Rc<Preferences>>>> = Rc::downgrade(shared);
        created.widget().connect_close_request(move |_| {
            if let Some(holder) = holder.upgrade() {
                holder.replace(None);
            }
            crate::service::memory::release_soon();
            glib::Propagation::Proceed
        });
        shared.replace(Some(Rc::clone(&created)));
        created
    });
    preferences.set_palettes(palettes);
    preferences.widget().set_application(Some(application));
    let parent = application
        .active_window()
        .filter(|window| window != preferences.widget());
    if parent.is_some() {
        preferences.widget().set_transient_for(parent.as_ref());
    }
    preferences.widget().present();
}

pub fn rebuild(shared: &Shared, application: &gtk::Application) {
    let Some(open) = shared.borrow().clone() else {
        return;
    };
    let page = open.pages.visible_child_name();
    let draft = open.editor.dirty.get().then(|| open.editor_text());
    let path = open.path.clone();
    let palettes = Rc::clone(&open.palettes.borrow());
    let places = Rc::clone(&open.places);
    let parent = open.window.transient_for();
    open.window.close();
    drop(open);
    present(shared, path, palettes, places, application);
    let Some(fresh) = shared.borrow().clone() else {
        return;
    };
    if parent.is_some() {
        fresh.window.set_transient_for(parent.as_ref());
    }
    if let Some(page) = page {
        fresh.show_page(&page);
    }
    if let Some(draft) = draft {
        fresh.editor.view.buffer().set_text(&draft);
    }
}

#[cfg(test)]
pub fn registry_texts() -> Vec<String> {
    let mut texts = Vec::new();
    for setting in settings::all() {
        if setting.default.is_none() || setting.key == "theme.palette" {
            continue;
        }
        let Some(page) = PAGES.iter().find(|page| (page.holds)(&setting.key)) else {
            continue;
        };
        texts.extend(english_title(setting));
        let shows_summary = page
            .groups
            .iter()
            .any(|group| !group.compact && group.keys.contains(&setting.key.as_str()));
        if shows_summary {
            texts.push(setting.summary.clone());
        }
        if let Kind::Choice(choices) | Kind::Several(choices) = setting.kind {
            texts.extend(choices.iter().filter_map(|choice| english_choice(choice)));
        }
    }
    texts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_with_a_default_has_a_page() {
        for setting in settings::all() {
            if setting.default.is_some() {
                assert!(page_of(&setting.key).is_some(), "{}", setting.key);
            }
        }
        assert_eq!(page_of("theme.accent"), None);
        assert_eq!(page_of("sidebar.trash"), Some("sidebar"));
        assert_eq!(page_of("theme.dark.accent"), Some("colours"));
    }

    #[test]
    fn grouped_keys_exist_and_sit_on_their_page() {
        for page in PAGES {
            for spec in page.groups {
                for key in spec.keys {
                    if key.starts_with("keys.") && settings::find(key).is_none() {
                        continue;
                    }
                    assert!(settings::find(key).is_some(), "{key}");
                    assert_eq!(page_of(key), Some(page.id), "{key}");
                }
            }
        }
    }

    #[test]
    fn values_turn_back_into_the_input_set_reads() {
        assert_eq!(input_of(&Value::Bool(true)), "true");
        assert_eq!(input_of(&Value::Int(48)), "48");
        assert_eq!(
            input_of(&Value::List(vec!["F5".into(), "<Control>r".into()])),
            "F5, <Control>r"
        );
    }

    #[test]
    fn colours_are_written_as_hex() {
        assert_eq!(colour_text(&gdk::RGBA::new(1.0, 0.5, 0.0, 1.0)), "#ff8000");
        assert_eq!(
            colour_text(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.5)),
            "#00000080"
        );
    }

    #[test]
    fn titles_and_choices_read_as_words() {
        assert_eq!(
            title_of(settings::find("view.show_hidden").unwrap()),
            "Show hidden"
        );
        assert_eq!(
            title_of(settings::find("view.default").unwrap()),
            "Default view"
        );
        assert_eq!(title_of(settings::find("keys.tab_2").unwrap()), "Tab 2");
        assert_eq!(choice_label("gl"), "GL");
        assert_eq!(choice_label("tab_3"), "Tab 3");
        assert_eq!(choice_label("descending"), "Descending");
    }
}
