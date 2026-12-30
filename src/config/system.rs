use super::theme::{Colours, Theme};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

const WHITE: Rgba = Rgba::opaque(1.0, 1.0, 1.0);
const BLACK: Rgba = Rgba::opaque(0.0, 0.0, 0.0);

const GROUND: &[&str] = &[
    "view_bg_color",
    "theme_base_color",
    "window_bg_color",
    "theme_bg_color",
];
const PANEL: &[&str] = &["window_bg_color", "theme_bg_color"];
const RAISED: &[&str] = &["popover_bg_color", "card_bg_color"];
const TEXT: &[&str] = &[
    "view_fg_color",
    "theme_text_color",
    "window_fg_color",
    "theme_fg_color",
];
const ACCENT: &[&str] = &["accent_color", "accent_bg_color", "theme_selected_bg_color"];
const SELECTION: &[&str] = &["accent_bg_color", "theme_selected_bg_color", "accent_color"];

pub(super) const READABLE: f64 = 4.5;
const VISIBLE: f64 = 3.0;
const DISTINCT: f64 = 1.3;

impl Rgba {
    pub const fn opaque(red: f64, green: f64, blue: f64) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 1.0,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        let channel = |at: usize| {
            u8::from_str_radix(digits.get(at..at + 2)?, 16)
                .ok()
                .map(|value| f64::from(value) / 255.0)
        };
        match digits.len() {
            6 => Some(Self::opaque(channel(0)?, channel(2)?, channel(4)?)),
            8 => Some(Self {
                alpha: channel(6)?,
                ..Self::opaque(channel(0)?, channel(2)?, channel(4)?)
            }),
            3 => {
                let short = |at: usize| {
                    let digit = u8::from_str_radix(digits.get(at..=at)?, 16).ok()?;
                    Some(f64::from(digit * 17) / 255.0)
                };
                Some(Self::opaque(short(0)?, short(1)?, short(2)?))
            }
            _ => None,
        }
    }

    pub(super) fn over(self, under: Self) -> Self {
        let alpha = self.alpha.clamp(0.0, 1.0);
        let blend = |top: f64, bottom: f64| top * alpha + bottom * (1.0 - alpha);
        Self::opaque(
            blend(self.red, under.red),
            blend(self.green, under.green),
            blend(self.blue, under.blue),
        )
    }

    pub(super) fn mix(self, other: Self, amount: f64) -> Self {
        let blend = |from: f64, to: f64| from + (to - from) * amount;
        Self::opaque(
            blend(self.red, other.red),
            blend(self.green, other.green),
            blend(self.blue, other.blue),
        )
    }

    fn luminance(self) -> f64 {
        let linear = |channel: f64| {
            if channel <= 0.040_45 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }

    pub(super) fn contrast(self, other: Self) -> f64 {
        let (one, two) = (self.luminance(), other.luminance());
        (one.max(two) + 0.05) / (one.min(two) + 0.05)
    }

    fn standing_out_from(self, ground: Self) -> Self {
        let extreme = if ground.luminance() < 0.18 {
            WHITE
        } else {
            BLACK
        };
        (0..=20)
            .map(|step| self.mix(extreme, f64::from(step) / 20.0))
            .find(|shade| shade.contrast(ground) >= VISIBLE)
            .unwrap_or(extreme)
    }

    pub fn hex(self) -> String {
        let byte = |channel: f64| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!(
            "#{:02x}{:02x}{:02x}",
            byte(self.red),
            byte(self.green),
            byte(self.blue)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub colours: Colours,
    pub dark: bool,
}

fn first(lookup: &dyn Fn(&str) -> Option<Rgba>, names: &[&str]) -> Option<Rgba> {
    names.iter().find_map(|name| lookup(name))
}

fn graphite(dark: bool, token: &str) -> Rgba {
    Colours::default_for(dark)
        .get(token)
        .and_then(Rgba::parse)
        .unwrap_or(if dark { WHITE } else { BLACK })
}

pub fn read(lookup: &dyn Fn(&str) -> Option<Rgba>) -> Option<Found> {
    let backdrop = first(lookup, PANEL).map_or(WHITE, |panel| panel.over(WHITE));
    let ground = first(lookup, GROUND)?.over(backdrop);
    let text = first(lookup, TEXT)?.over(ground);
    if text.contrast(ground) < VISIBLE {
        return None;
    }
    let dark = ground.luminance() < text.luminance();
    let panel =
        first(lookup, PANEL).map_or_else(|| ground.mix(text, 0.04), |panel| panel.over(ground));
    let raised = first(lookup, RAISED).map_or_else(
        || {
            if dark {
                panel.mix(text, 0.07)
            } else {
                panel.mix(WHITE, 0.7)
            }
        },
        |raised| raised.over(panel),
    );
    let bright = text.mix(if dark { WHITE } else { BLACK }, 0.5);
    let tinted = first(lookup, SELECTION)
        .map(|selection| selection.over(ground))
        .map(|selection| (ground.mix(selection, 0.2), ground.mix(selection, 0.35)))
        .filter(|(_, raised)| bright.contrast(*raised) >= READABLE);
    let (select, select_raised) =
        tinted.unwrap_or_else(|| (ground.mix(text, 0.1), ground.mix(text, 0.18)));
    let edge = lookup("borders")
        .map(|borders| borders.over(panel))
        .filter(|borders| borders.contrast(ground) >= DISTINCT)
        .unwrap_or_else(|| panel.mix(text, 0.16));
    let accent = first(lookup, ACCENT)
        .map_or_else(|| graphite(dark, "accent"), |accent| accent.over(ground))
        .standing_out_from(ground);
    let mounted = lookup("success_color")
        .map_or_else(|| graphite(dark, "mounted"), |success| success.over(ground))
        .standing_out_from(ground);
    let chosen = [
        ("ground", ground),
        ("panel", panel),
        ("raised", raised),
        ("hover", ground.mix(text, 0.06)),
        ("select", select),
        ("select_raised", select_raised),
        ("rule", panel.mix(text, 0.1)),
        ("edge", edge),
        ("text", text),
        ("bright", bright),
        ("dim", ground.mix(text, 0.62)),
        ("accent", accent),
        ("mounted", mounted),
    ];
    let mut colours = Colours::default_for(dark);
    for (token, colour) in chosen {
        colours.set(token, &colour.hex());
    }
    Some(Found { colours, dark })
}

pub fn variants(found: Option<&Found>) -> (Colours, Colours) {
    let Some(found) = found else {
        return (Colours::default_for(false), Colours::default_for(true));
    };
    let graphite_colours = Colours::default_for(!found.dark);
    let ground = graphite(!found.dark, "ground");
    let accent = found
        .colours
        .get("accent")
        .and_then(Rgba::parse)
        .map(|accent| ("accent", accent.standing_out_from(ground).hex()));
    // Layered, so graphite's selection is tinted with the desktop accent too.
    let other = Theme::layered(&graphite_colours, accent.as_slice());
    if found.dark {
        (other, found.colours.clone())
    } else {
        (found.colours.clone(), other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::theme::TOKENS;

    fn theme(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<Rgba> {
        let pairs: Vec<(String, Rgba)> = pairs
            .iter()
            .map(|(name, colour)| (name.to_string(), Rgba::parse(colour).unwrap()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(kept, _)| kept == name)
                .map(|(_, colour)| *colour)
        }
    }

    fn get<'c>(found: &'c Found, token: &str) -> &'c str {
        found.colours.get(token).unwrap()
    }

    #[test]
    fn hex_colours_round_trip() {
        for text in ["#000000", "#ffffff", "#9b59b6", "#0a0a0c"] {
            assert_eq!(Rgba::parse(text).unwrap().hex(), text);
        }
        assert_eq!(Rgba::parse("#fff").unwrap().hex(), "#ffffff");
        assert_eq!(Rgba::parse("#ff000080").unwrap().alpha, 128.0 / 255.0);
        assert!(Rgba::parse("ffffff").is_none());
        assert!(Rgba::parse("#ggg").is_none());
    }

    #[test]
    fn new_names_come_before_old_ones() {
        let found = read(&theme(&[
            ("view_bg_color", "#1b1e20"),
            ("window_bg_color", "#2a2e32"),
            ("view_fg_color", "#fcfcfc"),
            ("accent_color", "#c08cff"),
            ("accent_bg_color", "#9b59b6"),
            ("theme_base_color", "#ffffff"),
            ("theme_text_color", "#000000"),
        ]))
        .unwrap();
        assert!(found.dark);
        assert_eq!(get(&found, "ground"), "#1b1e20");
        assert_eq!(get(&found, "panel"), "#2a2e32");
        assert_eq!(get(&found, "text"), "#fcfcfc");
        assert_eq!(get(&found, "accent"), "#c08cff");
        assert_eq!(get(&found, "mounted"), "#8fc46a");
        assert_eq!(found.colours.colours.len(), TOKENS.len());
    }

    #[test]
    fn old_names_are_enough() {
        let found = read(&theme(&[
            ("theme_bg_color", "#eff0f1"),
            ("theme_base_color", "#ffffff"),
            ("theme_text_color", "#232627"),
            ("theme_selected_bg_color", "#3daee9"),
            ("borders", "#bcbebf"),
        ]))
        .unwrap();
        assert!(!found.dark);
        assert_eq!(get(&found, "ground"), "#ffffff");
        assert_eq!(get(&found, "panel"), "#eff0f1");
        assert_eq!(get(&found, "edge"), "#bcbebf");
        assert_eq!(get(&found, "text"), "#232627");
        assert_eq!(get(&found, "bright"), "#121314");
        assert_eq!(get(&found, "accent"), "#379dd2");
        assert_ne!(get(&found, "select_raised"), get(&found, "ground"));
    }

    #[test]
    fn translucent_colours_are_laid_over_the_ground() {
        let found = read(&theme(&[
            ("view_bg_color", "#000000"),
            ("view_fg_color", "#ffffff"),
            ("card_bg_color", "#ffffff80"),
        ]))
        .unwrap();
        assert_eq!(get(&found, "panel"), "#0a0a0a");
        assert_eq!(get(&found, "raised"), "#858585");
    }

    #[test]
    fn unreadable_pairs_fall_back_or_are_shaded() {
        assert!(
            read(&theme(&[
                ("view_bg_color", "#808080"),
                ("view_fg_color", "#888888")
            ]))
            .is_none()
        );
        assert!(read(&theme(&[("view_bg_color", "#ffffff")])).is_none());
        let found = read(&theme(&[
            ("view_bg_color", "#202020"),
            ("view_fg_color", "#e0e0e0"),
            ("accent_bg_color", "#ffffff"),
            ("accent_color", "#222222"),
            ("success_color", "#202020"),
        ]))
        .unwrap();
        assert_eq!(get(&found, "select"), "#333333");
        assert_eq!(get(&found, "accent"), "#6f6f6f");
        assert_eq!(get(&found, "mounted"), "#6e6e6e");
    }

    #[test]
    fn the_other_appearance_is_graphite_with_the_desktop_accent() {
        let (light, dark) = variants(None);
        assert_eq!(light, Colours::default_for(false));
        assert_eq!(dark, Colours::default_for(true));
        let found = read(&theme(&[
            ("view_bg_color", "#1b1e20"),
            ("view_fg_color", "#fcfcfc"),
            ("accent_color", "#7a3fa0"),
        ]))
        .unwrap();
        let (light, dark) = variants(Some(&found));
        assert_eq!(dark, found.colours);
        assert_eq!(light.get("ground"), Some("#f7f7f8"));
        assert_eq!(light.get("accent"), Some("#8752aa"));
        assert!(light.follows_accent("select") && light.follows_accent("select_raised"));
        assert_ne!(
            light.get("select"),
            Colours::default_for(false).get("select")
        );
        let pale = read(&theme(&[
            ("view_bg_color", "#000000"),
            ("view_fg_color", "#ffffff"),
            ("accent_color", "#f0f0a0"),
        ]))
        .unwrap();
        assert_eq!(variants(Some(&pale)).0.get("accent"), Some("#909060"));
    }
}
