use std::cell::{Cell, RefCell};

use gtk::gdk;

use crate::config::Density;

const BASE: &str = include_str!("style.css");
const MODERN: &str = include_str!("modern.css");
const PLAIN: &str = "window.raf-window, window.raf-window .view { background-image: none; }";

pub struct Styles {
    tokens: gtk::CssProvider,
    base: gtk::CssProvider,
    motion: gtk::CssProvider,
    blur: gtk::CssProvider,
    user: gtk::CssProvider,
    shown_tokens: RefCell<String>,
    shown_density: Cell<Option<Density>>,
}

pub fn stylesheet(density: Density) -> String {
    match density {
        Density::Compact => BASE.to_string(),
        Density::Modern => format!("{BASE}\n{MODERN}"),
    }
}

impl Styles {
    pub fn install(display: &gdk::Display) -> Self {
        let tokens = gtk::CssProvider::new();
        let base = gtk::CssProvider::new();
        let motion = gtk::CssProvider::new();
        let blur = gtk::CssProvider::new();
        let user = gtk::CssProvider::new();
        let plain = gtk::CssProvider::new();
        plain.load_from_string(PLAIN);
        for (provider, priority) in [
            (&tokens, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION),
            (&base, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION),
            (&motion, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1),
            (&blur, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1),
            (&plain, gtk::STYLE_PROVIDER_PRIORITY_USER),
            (&user, gtk::STYLE_PROVIDER_PRIORITY_USER),
        ] {
            gtk::style_context_add_provider_for_display(display, provider, priority);
        }
        Self {
            tokens,
            base,
            motion,
            blur,
            user,
            shown_tokens: RefCell::default(),
            shown_density: Cell::new(None),
        }
    }

    pub fn set_density(&self, density: Density) {
        if self.shown_density.replace(Some(density)) == Some(density) {
            return;
        }
        self.base.load_from_string(&stylesheet(density));
    }

    pub fn set_tokens(&self, css: &str) {
        if *self.shown_tokens.borrow() == css {
            return;
        }
        self.tokens.load_from_string(css);
        self.shown_tokens.replace(css.to_string());
    }

    pub fn set_motion(&self, css: &str) {
        self.motion.load_from_string(css);
    }

    pub fn set_blur(&self, css: &str) {
        self.blur.load_from_string(css);
    }

    pub fn set_user_styles(&self, css: &str) {
        self.user.load_from_string(css);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn balanced(css: &str) -> bool {
        let mut depth = 0i32;
        for character in css.chars() {
            match character {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            if !(0..=1).contains(&depth) {
                return false;
            }
        }
        depth == 0
    }

    #[test]
    fn compact_is_the_plain_stylesheet() {
        assert_eq!(stylesheet(Density::Compact), BASE);
    }

    #[test]
    fn modern_layers_its_rules_after_the_plain_stylesheet() {
        let modern = stylesheet(Density::Modern);
        assert!(modern.starts_with(BASE));
        assert!(modern.ends_with(MODERN));
    }

    #[test]
    fn both_stylesheets_have_balanced_rules() {
        assert!(balanced(BASE));
        assert!(balanced(MODERN));
    }
}
