use std::fmt::Write;

use super::system::{READABLE, Rgba};

pub struct Token {
    pub name: &'static str,
    pub light: &'static str,
    pub dark: &'static str,
    pub summary: &'static str,
}

const fn token(
    name: &'static str,
    light: &'static str,
    dark: &'static str,
    summary: &'static str,
) -> Token {
    Token {
        name,
        light,
        dark,
        summary,
    }
}

pub const TOKENS: &[Token] = &[
    token(
        "ground",
        "#f7f7f8",
        "#0a0a0c",
        "Background of the file list.",
    ),
    token(
        "panel",
        "#eeeef0",
        "#0e0e10",
        "Background of the toolbar, tab bar, column headers and status bar.",
    ),
    token(
        "raised",
        "#ffffff",
        "#151618",
        "Background of the location field and tooltips.",
    ),
    token(
        "hover",
        "#ebebee",
        "#161618",
        "Background under the pointer.",
    ),
    token(
        "select",
        "#ece2d2",
        "#2f2618",
        "Background of selected entries.",
    ),
    token(
        "select_raised",
        "#e3d1b5",
        "#4c3b21",
        "Background of selected entries in the focused view.",
    ),
    token("rule", "#dddee2", "#232427", "Lines between panels."),
    token(
        "edge",
        "#cfd0d5",
        "#26272a",
        "Borders of fields and the scrollbar handle.",
    ),
    token("text", "#1c1d21", "#e6e7ea", "Text."),
    token(
        "bright",
        "#0a0a0c",
        "#f7f8f8",
        "Text of selected entries and the active tab.",
    ),
    token(
        "dim",
        "#6b7079",
        "#8a8f98",
        "Secondary text: sizes, types, dates, the status bar.",
    ),
    token(
        "accent",
        "#b5791a",
        "#e5ae52",
        "Focus, the active tab and the caret.",
    ),
    token(
        "mounted",
        "#3f8a2e",
        "#8fc46a",
        "Dot beside a mounted drive or network location.",
    ),
];

/// The tokens a palette may leave out to have them follow its accent.
pub const SELECTION: [&str; 2] = ["select", "select_raised"];

/// How much of the accent tints the ground under selected entries: less while
/// the view does not have the focus, more while it does.
const TINT: [f64; 2] = [0.17, 0.3];

/// The selection made from the ground and the accent, for `select` and
/// `select_raised`. Where selected names would be hard to read on the tint, a
/// neutral shade of the text is used instead.
pub fn tinted_selection(colours: &Colours) -> Option<[String; 2]> {
    let colour = |token: &str| colours.get(token).and_then(Rgba::parse);
    let ground = colour("ground")?;
    let accent = colour("accent")?.over(ground);
    let bright = colour("bright")?.over(ground);
    let tinted = TINT.map(|amount| ground.mix(accent, amount));
    let chosen = if bright.contrast(tinted[1]) >= READABLE {
        tinted
    } else {
        let text = colour("text")?.over(ground);
        [ground.mix(text, 0.1), ground.mix(text, 0.18)]
    };
    Some(chosen.map(Rgba::hex))
}

pub fn parse_colour(text: &str) -> Result<String, String> {
    let digits = text.trim().strip_prefix('#').unwrap_or_default();
    let is_hex = digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    if is_hex && matches!(digits.len(), 3 | 6 | 8) {
        Ok(format!("#{}", digits.to_ascii_lowercase()))
    } else {
        Err(format!(
            "\"{text}\" is not a colour; use \"#RRGGBB\" or \"#RRGGBBAA\""
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Colours {
    pub colours: Vec<(&'static str, String)>,
}

impl Colours {
    pub fn default_for(dark: bool) -> Self {
        Self {
            colours: TOKENS
                .iter()
                .map(|token| {
                    let colour = if dark { token.dark } else { token.light };
                    (token.name, colour.to_string())
                })
                .collect(),
        }
    }

    pub fn get(&self, token: &str) -> Option<&str> {
        self.colours
            .iter()
            .find(|(name, _)| *name == token)
            .map(|(_, colour)| colour.as_str())
    }

    pub fn set(&mut self, token: &str, colour: &str) {
        if let Some((_, kept)) = self.colours.iter_mut().find(|(name, _)| *name == token) {
            *kept = colour.to_string();
        }
    }

    /// Whether this selection colour is the one made from the ground and the
    /// accent, so it changes with them.
    pub fn follows_accent(&self, token: &str) -> bool {
        let made = tinted_selection(self).and_then(|tinted| {
            SELECTION
                .iter()
                .zip(tinted)
                .find(|(name, _)| **name == token)
                .map(|(_, colour)| colour)
        });
        made.is_some_and(|colour| self.get(token) == Some(colour.as_str()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub palette: String,
    pub light: Colours,
    pub dark: Colours,
    pub own_light: Vec<(&'static str, String)>,
    pub own_dark: Vec<(&'static str, String)>,
    pub font_family: String,
    pub font_size: i64,
    pub radius: i64,
    pub row_spacing: i64,
    pub icon_theme: String,
    pub blur: bool,
    pub blur_areas: BlurAreas,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurAreas {
    pub files: bool,
    pub sidebar: bool,
    pub top_bar: bool,
}

impl BlurAreas {
    pub const ALL: Self = Self {
        files: true,
        sidebar: true,
        top_bar: true,
    };
    pub const NONE: Self = Self {
        files: false,
        sidebar: false,
        top_bar: false,
    };

    pub fn from_names(names: &[String]) -> Self {
        let has = |wanted: &str| names.iter().any(|name| name == wanted);
        Self {
            files: has("files"),
            sidebar: has("sidebar"),
            top_bar: has("top_bar"),
        }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            palette: "system".to_string(),
            light: Colours::default_for(false),
            dark: Colours::default_for(true),
            own_light: Vec::new(),
            own_dark: Vec::new(),
            font_family: String::new(),
            font_size: 0,
            radius: 8,
            row_spacing: 6,
            icon_theme: super::icon_themes::SYSTEM.to_string(),
            blur: false,
            blur_areas: BlurAreas::ALL,
        }
    }
}

fn css_string(text: &str) -> String {
    let escaped: String = text
        .chars()
        .filter(|character| !character.is_control())
        .flat_map(|character| match character {
            '"' | '\\' => vec!['\\', character],
            _ => vec![character],
        })
        .collect();
    format!("\"{escaped}\"")
}

impl Theme {
    pub fn css(&self, dark: bool) -> String {
        self.css_of(if dark { &self.dark } else { &self.light })
    }

    pub fn layered(base: &Colours, own: &[(&'static str, String)]) -> Colours {
        let mut colours = base.clone();
        for (token, colour) in own {
            colours.set(token, colour);
        }
        // A selection colour made from the accent is made again from the new
        // accent and ground, unless it is set on top.
        if let Some(tinted) = tinted_selection(&colours) {
            for (token, colour) in SELECTION.iter().zip(tinted) {
                let set = own.iter().any(|(name, _)| name == token);
                if !set && base.follows_accent(token) {
                    colours.set(token, &colour);
                }
            }
        }
        colours
    }

    pub fn on(&self, base: &Colours, dark: bool) -> Colours {
        Self::layered(
            base,
            if dark {
                &self.own_dark
            } else {
                &self.own_light
            },
        )
    }

    pub fn css_of(&self, palette: &Colours) -> String {
        let mut css = String::from(":root {\n");
        for (name, colour) in &palette.colours {
            let _ = writeln!(css, "  --raf-{}: {colour};", name.replace('_', "-"));
        }
        let _ = writeln!(css, "  --raf-radius: {}px;", self.radius);
        let _ = writeln!(css, "  --raf-row-spacing: {}px;", self.row_spacing);
        css.push_str("}\n");
        if !self.font_family.is_empty() || self.font_size > 0 {
            css.push_str("window.raf-window {\n");
            if !self.font_family.is_empty() {
                let _ = writeln!(css, "  font-family: {};", css_string(&self.font_family));
            }
            if self.font_size > 0 {
                let _ = writeln!(css, "  font-size: {}pt;", self.font_size);
            }
            css.push_str("}\n");
        }
        css
    }

    pub fn blurred(&self) -> BlurAreas {
        if self.blur {
            self.blur_areas
        } else {
            BlurAreas::NONE
        }
    }

    /// Styles that let each part paint its own colour, so the blur behind
    /// the window shows through. Empty where the desktop cannot blur, so the
    /// window keeps its usual colours there.
    pub fn blur_css(&self, supported: bool) -> &'static str {
        if self.blur && supported { PARTED } else { "" }
    }
}

const PARTED: &str = "\
window.raf-window.raf-parted {
  background-color: transparent;
  --raf-list-header: transparent;
}
window.raf-parted notebook.raf-tabs > stack,
window.raf-parted stack.raf-pref-pages,
window.raf-parted .raf-statusbar,
window.raf-parted .raf-picker-bar {
  background-color: var(--raf-ground);
}
window.raf-parted scrolledwindow.raf-sidebar > viewport {
  background-color: transparent;
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_validated_and_lowercased() {
        assert_eq!(parse_colour("#E5AE52").unwrap(), "#e5ae52");
        assert_eq!(parse_colour(" #abc ").unwrap(), "#abc");
        assert_eq!(parse_colour("#11223344").unwrap(), "#11223344");
        for wrong in ["e5ae52", "#12345", "#gggggg", "red", ""] {
            assert!(parse_colour(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn default_tokens_are_valid_colours() {
        for token in TOKENS {
            assert_eq!(parse_colour(token.light).as_deref(), Ok(token.light));
            assert_eq!(parse_colour(token.dark).as_deref(), Ok(token.dark));
        }
    }

    #[test]
    fn dark_defaults_match_the_graphite_palette() {
        let dark = Colours::default_for(true);
        let colour = |name: &str| {
            dark.colours
                .iter()
                .find(|(token, _)| *token == name)
                .map(|(_, colour)| colour.as_str())
        };
        assert_eq!(colour("ground"), Some("#0a0a0c"));
        assert_eq!(colour("panel"), Some("#0e0e10"));
        assert_eq!(colour("raised"), Some("#151618"));
        assert_eq!(colour("select"), Some("#2f2618"));
        assert_eq!(colour("select_raised"), Some("#4c3b21"));
        assert_eq!(colour("rule"), Some("#232427"));
        assert_eq!(colour("edge"), Some("#26272a"));
        assert_eq!(colour("text"), Some("#e6e7ea"));
        assert_eq!(colour("bright"), Some("#f7f8f8"));
        assert_eq!(colour("dim"), Some("#8a8f98"));
        assert_eq!(colour("accent"), Some("#e5ae52"));
    }

    #[test]
    fn graphite_selection_is_its_ground_tinted_with_its_accent() {
        for dark in [false, true] {
            let graphite = Colours::default_for(dark);
            for token in SELECTION {
                assert!(graphite.follows_accent(token), "{token}, dark {dark}");
            }
        }
    }

    #[test]
    fn the_selection_follows_an_accent_set_on_top_but_not_over_its_own_colour() {
        let graphite = Colours::default_for(true);
        let blue = Theme::layered(&graphite, &[("accent", "#3070ff".to_string())]);
        assert_eq!(blue.get("select"), Some("#101b35"));
        assert_eq!(blue.get("select_raised"), Some("#152955"));
        assert!(blue.follows_accent("select") && blue.follows_accent("select_raised"));
        let own = Theme::layered(
            &graphite,
            &[
                ("accent", "#3070ff".to_string()),
                ("select", "#333333".to_string()),
            ],
        );
        assert_eq!(own.get("select"), Some("#333333"));
        assert_eq!(own.get("select_raised"), Some("#152955"));
        let mut fixed = graphite.clone();
        fixed.set("select", "#202020");
        let kept = Theme::layered(&fixed, &[("accent", "#3070ff".to_string())]);
        assert_eq!(kept.get("select"), Some("#202020"));
        assert_eq!(kept.get("select_raised"), Some("#152955"));
    }

    #[test]
    fn a_selection_its_names_cannot_be_read_on_is_a_neutral_shade() {
        let mut dark = Colours::default_for(true);
        dark.set("ground", "#808080");
        dark.set("accent", "#ffffff");
        dark.set("text", "#000000");
        let [select, raised] = tinted_selection(&dark).unwrap();
        assert_eq!(select, "#737373");
        assert_eq!(raised, "#696969");
    }

    #[test]
    fn css_declares_every_token_as_a_variable() {
        let theme = Theme::default();
        let dark = theme.css(true);
        assert!(dark.contains("--raf-ground: #0a0a0c;"));
        assert!(dark.contains("--raf-select-raised: #4c3b21;"));
        assert!(dark.contains("--raf-radius: 8px;"));
        assert!(dark.contains("--raf-row-spacing: 6px;"));
        assert!(!dark.contains("font-family"));
        assert!(theme.css(false).contains("--raf-ground: #f7f7f8;"));
    }

    #[test]
    fn blur_does_not_add_a_client_side_filter() {
        let plain = Theme::default();
        let blurred = Theme {
            blur: true,
            ..Theme::default()
        };
        for dark in [false, true] {
            assert_eq!(plain.css(dark), blurred.css(dark));
        }
    }

    #[test]
    fn the_window_keeps_its_colours_where_blur_cannot_show() {
        let on = Theme {
            blur: true,
            ..Theme::default()
        };
        assert!(on.blur_css(false).is_empty());
        assert!(!on.blur_css(true).is_empty());
    }

    #[test]
    fn the_window_paints_no_colour_behind_its_parts_while_blur_is_on() {
        let off = Theme::default();
        assert!(off.blur_css(true).is_empty());
        assert_eq!(off.blurred(), BlurAreas::NONE);
        let on = Theme {
            blur: true,
            blur_areas: BlurAreas::from_names(&["sidebar".to_string()]),
            ..Theme::default()
        };
        assert!(on.blur_css(true).contains("background-color: transparent;"));
        assert_eq!(
            on.blurred(),
            BlurAreas {
                sidebar: true,
                ..BlurAreas::NONE
            }
        );
    }

    #[test]
    fn fonts_are_only_set_when_configured() {
        let theme = Theme {
            font_family: "Inter \"Display\"".to_string(),
            font_size: 11,
            ..Theme::default()
        };
        let css = theme.css(true);
        assert!(css.contains("font-family: \"Inter \\\"Display\\\"\";"));
        assert!(css.contains("font-size: 11pt;"));
    }
}
