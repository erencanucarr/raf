use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::config::palettes::Palettes;
use crate::config::system::{self, Found, Rgba};

const PLAIN_THEMES: [&str; 3] = ["", "Default", "Adwaita"];
const BUNDLED_THEMES: [&str; 6] = [
    "Default-dark",
    "Default-hc",
    "Default-hc-dark",
    "Adwaita-dark",
    "HighContrast",
    "HighContrastInverse",
];
const QUIET_TIME: Duration = Duration::from_millis(150);
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME: &str = "color-scheme";
const GNOME_INTERFACE: &str = "org.gnome.desktop.interface";
const PORTAL_TIMEOUT_MS: i32 = 2000;

pub struct Signals<'a> {
    pub portal: Option<u32>,
    pub gnome: Option<&'a str>,
    pub on_gnome: bool,
    pub theme: &'a str,
    pub prefer_dark_theme: bool,
}

pub fn prefers_dark(signals: &Signals) -> bool {
    match signals.portal {
        Some(1) => return true,
        Some(2) => return false,
        _ => {}
    }
    match signals.gnome {
        Some("prefer-dark") => return true,
        Some("prefer-light") => return false,
        Some("default") if signals.on_gnome => return false,
        _ => {}
    }
    let theme = signals.theme.to_ascii_lowercase();
    if signals.prefer_dark_theme || theme.ends_with("-dark") {
        return true;
    }
    !theme.ends_with("-light")
}

pub struct Desktop {
    probe: gtk::Label,
    fresh: gtk::CssProvider,
    monitor: RefCell<Option<gio::FileMonitor>>,
    portal: Rc<Cell<Option<u32>>>,
    portal_signal: Rc<RefCell<Option<gio::SignalSubscription>>>,
    gnome: RefCell<Option<gio::Settings>>,
}

fn gtk_folder() -> PathBuf {
    glib::user_config_dir().join("gtk-4.0")
}

fn defines_colours(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .is_ok_and(|text| text.contains("@define-color") || text.contains("@import"))
}

fn is_installed(theme: &str) -> bool {
    let mut folders = vec![
        glib::user_data_dir().join("themes"),
        glib::home_dir().join(".themes"),
    ];
    folders.extend(
        glib::system_data_dirs()
            .into_iter()
            .map(|folder| folder.join("themes")),
    );
    BUNDLED_THEMES.contains(&theme)
        || folders
            .iter()
            .any(|folder| folder.join(theme).join("gtk-4.0").is_dir())
}

fn on_gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktops| {
        desktops
            .split(':')
            .any(|desktop| desktop.eq_ignore_ascii_case("gnome"))
    })
}

fn rgba(colour: gtk::gdk::RGBA) -> Rgba {
    Rgba {
        red: f64::from(colour.red()),
        green: f64::from(colour.green()),
        blue: f64::from(colour.blue()),
        alpha: f64::from(colour.alpha()),
    }
}

fn scheme_of(value: &glib::Variant) -> Option<u32> {
    let mut value = value.clone();
    while value.is_type(glib::VariantTy::VARIANT)
        && let Some(inner) = value.as_variant()
    {
        value = inner;
    }
    value.get::<u32>()
}

async fn read_portal(connection: &gio::DBusConnection) -> Option<u32> {
    let arguments = (APPEARANCE, COLOR_SCHEME).to_variant();
    for method in ["ReadOne", "Read"] {
        match connection
            .call_future(
                Some(PORTAL),
                PORTAL_PATH,
                PORTAL_SETTINGS,
                method,
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                PORTAL_TIMEOUT_MS,
            )
            .await
        {
            Ok(reply) => return scheme_of(&reply.child_value(0)),
            Err(error) if error.matches(gio::DBusError::UnknownMethod) => {}
            Err(_) => return None,
        }
    }
    None
}

fn gtk_scheme(settings: &gtk::Settings) -> Option<u32> {
    match settings.gtk_interface_color_scheme() {
        gtk::InterfaceColorScheme::Dark => Some(1),
        gtk::InterfaceColorScheme::Light => Some(2),
        _ => None,
    }
}

impl Desktop {
    pub fn new() -> Self {
        let probe = gtk::Label::new(None);
        let fresh = gtk::CssProvider::new();
        #[allow(deprecated)]
        probe
            .style_context()
            .add_provider(&fresh, gtk::STYLE_PROVIDER_PRIORITY_USER + 1);
        let portal = gtk::Settings::default().as_ref().and_then(gtk_scheme);
        Self {
            probe,
            fresh,
            monitor: RefCell::default(),
            portal: Rc::new(Cell::new(portal)),
            portal_signal: Rc::default(),
            gnome: RefCell::default(),
        }
    }

    pub fn prefers_dark(&self, settings: &gtk::Settings) -> bool {
        let gnome = self
            .gnome
            .borrow()
            .as_ref()
            .map(|gnome| gnome.string(COLOR_SCHEME));
        let theme = settings.gtk_theme_name().unwrap_or_default();
        #[allow(deprecated)]
        let prefer_dark_theme = settings.is_gtk_application_prefer_dark_theme();
        prefers_dark(&Signals {
            portal: self.portal.get(),
            gnome: gnome.as_deref(),
            on_gnome: on_gnome(),
            theme: &theme,
            prefer_dark_theme,
        })
    }

    pub fn read(&self, settings: &gtk::Settings) -> Option<Found> {
        let user_css = gtk_folder().join("gtk.css");
        let defines = defines_colours(&user_css);
        if defines {
            self.fresh.load_from_path(&user_css);
        } else {
            self.fresh.load_from_string("");
        }
        let theme = settings.gtk_theme_name().unwrap_or_default();
        let themed = !PLAIN_THEMES.contains(&theme.as_str()) && is_installed(&theme);
        if !themed && !defines && !on_gnome() {
            return None;
        }
        #[allow(deprecated)]
        let context = self.probe.style_context();
        #[allow(deprecated)]
        let lookup = |name: &str| context.lookup_color(name).map(rgba);
        system::read(&lookup)
    }

    pub fn watch(&self, changed: impl Fn() + 'static) {
        let Some(settings) = gtk::Settings::default() else {
            return;
        };
        let scheduled = Rc::new(Cell::new(false));
        let changed = Rc::new(changed);
        let schedule = Rc::new(move |delay: Duration| {
            if scheduled.replace(true) {
                return;
            }
            let scheduled = Rc::clone(&scheduled);
            let changed = Rc::clone(&changed);
            glib::timeout_add_local_once(delay, move || {
                scheduled.set(false);
                changed();
            });
        });
        for property in ["gtk-theme-name", "gtk-application-prefer-dark-theme"] {
            let schedule = Rc::clone(&schedule);
            settings.connect_notify_local(Some(property), move |_, _| schedule(Duration::ZERO));
        }
        let now = Rc::clone(&schedule);
        self.follow_gnome(move || now(Duration::ZERO));
        let now = Rc::clone(&schedule);
        self.follow_portal(Rc::new(move || now(Duration::ZERO)));
        let monitor = gio::File::for_path(gtk_folder())
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok();
        if let Some(monitor) = &monitor {
            monitor.connect_changed(move |_, _, _, _| schedule(QUIET_TIME));
        }
        self.monitor.replace(monitor);
    }

    fn follow_gnome(&self, changed: impl Fn() + 'static) {
        let has_key = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(GNOME_INTERFACE, true))
            .is_some_and(|schema| schema.has_key(COLOR_SCHEME));
        if !has_key {
            return;
        }
        let gnome = gio::Settings::new(GNOME_INTERFACE);
        gnome.connect_changed(Some(COLOR_SCHEME), move |_, _| changed());
        self.gnome.replace(Some(gnome));
    }

    fn follow_portal(&self, changed: Rc<dyn Fn()>) {
        let portal = Rc::clone(&self.portal);
        let portal_signal = Rc::clone(&self.portal_signal);
        glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let watched = Rc::clone(&portal);
            let notify = Rc::clone(&changed);
            let subscription = connection.subscribe_to_signal(
                None,
                Some(PORTAL_SETTINGS),
                Some("SettingChanged"),
                Some(PORTAL_PATH),
                Some(APPEARANCE),
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let parameters = signal.parameters;
                    if parameters.n_children() != 3
                        || parameters.child_value(1).str() != Some(COLOR_SCHEME)
                    {
                        return;
                    }
                    let scheme = scheme_of(&parameters.child_value(2));
                    if watched.replace(scheme) != scheme {
                        notify();
                    }
                },
            );
            portal_signal.replace(Some(subscription));
            if let Some(scheme) = read_portal(&connection).await
                && portal.replace(Some(scheme)) != Some(scheme)
            {
                changed();
            }
        });
    }
}

pub fn with_desktop_colours(palettes: &Palettes) -> Palettes {
    if palettes.system().is_none() || gtk::init().is_err() {
        return palettes.clone();
    }
    let Some(settings) = gtk::Settings::default() else {
        return palettes.clone();
    };
    let desktop = Desktop::new();
    let read = |scheme: gtk::InterfaceColorScheme, dark: bool| {
        settings.set_gtk_interface_color_scheme(scheme);
        let (light, dark_colours) = system::variants(desktop.read(&settings).as_ref());
        if dark { dark_colours } else { light }
    };
    let light = read(gtk::InterfaceColorScheme::Light, false);
    let dark = read(gtk::InterfaceColorScheme::Dark, true);
    palettes.with_system(light, dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing() -> Signals<'static> {
        Signals {
            portal: None,
            gnome: None,
            on_gnome: false,
            theme: "",
            prefer_dark_theme: false,
        }
    }

    #[test]
    fn with_no_preference_anywhere_it_is_dark() {
        assert!(prefers_dark(&nothing()));
        assert!(prefers_dark(&Signals {
            portal: Some(0),
            gnome: Some("default"),
            theme: "Adwaita",
            ..nothing()
        }));
    }

    #[test]
    fn the_portal_comes_first() {
        assert!(prefers_dark(&Signals {
            portal: Some(1),
            gnome: Some("prefer-light"),
            theme: "Breeze-Light",
            ..nothing()
        }));
        assert!(!prefers_dark(&Signals {
            portal: Some(2),
            gnome: Some("prefer-dark"),
            theme: "Adwaita-dark",
            prefer_dark_theme: true,
            ..nothing()
        }));
    }

    #[test]
    fn gsettings_decides_when_the_portal_has_no_preference() {
        assert!(prefers_dark(&Signals {
            portal: Some(0),
            gnome: Some("prefer-dark"),
            theme: "Breeze-Light",
            ..nothing()
        }));
        assert!(!prefers_dark(&Signals {
            gnome: Some("prefer-light"),
            theme: "Adwaita-dark",
            ..nothing()
        }));
    }

    #[test]
    fn the_gnome_default_style_is_light_only_on_gnome() {
        assert!(!prefers_dark(&Signals {
            gnome: Some("default"),
            on_gnome: true,
            ..nothing()
        }));
        assert!(prefers_dark(&Signals {
            gnome: Some("default"),
            ..nothing()
        }));
    }

    #[test]
    fn the_gtk_theme_decides_last() {
        assert!(prefers_dark(&Signals {
            theme: "Catppuccin-Mocha-Dark",
            ..nothing()
        }));
        assert!(prefers_dark(&Signals {
            theme: "Breeze-Light",
            prefer_dark_theme: true,
            ..nothing()
        }));
        assert!(!prefers_dark(&Signals {
            theme: "Orchis-Light",
            ..nothing()
        }));
        assert!(!prefers_dark(&Signals {
            theme: "Graphite-light",
            ..nothing()
        }));
    }

    #[test]
    fn portal_values_are_unwrapped_from_variants() {
        let once = 1u32.to_variant().to_variant();
        let twice = once.to_variant();
        assert_eq!(scheme_of(&once), Some(1));
        assert_eq!(scheme_of(&twice), Some(1));
        assert_eq!(scheme_of(&"dark".to_variant()), None);
    }

    #[test]
    fn themes_are_found_in_the_data_and_home_folders() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "themes_are_found_in_the_data_and_home_folders",
            |_, command| {
                command.env("XDG_CURRENT_DESKTOP", "ubuntu:GNOME");
            },
        ) else {
            return;
        };
        for theme in ["data/themes/Mine", ".themes/Yours"] {
            std::fs::create_dir_all(root.join(theme).join("gtk-4.0")).unwrap();
        }
        std::fs::create_dir_all(root.join(".themes/Old/gtk-3.0")).unwrap();
        assert!(is_installed("Mine"));
        assert!(is_installed("Yours"));
        assert!(!is_installed("Old"));
        assert!(on_gnome());
    }
}
