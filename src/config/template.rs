use std::fmt::Write;

use super::palettes;
use super::settings::{self, Kind, Setting};

const HEADER: &str = "\
# Raf configuration.
# Every line below is commented out and shows the default value.
# Remove the leading \"# \" of a line to change it; Raf applies the file as soon as it is saved.
# Check the file with: raf config check
";

const SHARED_COLOURS_NOTE: &str = "\
# A colour token from [theme.light] and [theme.dark] can also be set here,
# for both appearances at once, for example: accent = \"#e5ae52\"
";

fn allowed(kind: Kind) -> Option<String> {
    match kind {
        Kind::Int { min, max } => Some(format!("{min} to {max}")),
        Kind::Choice(choices) => Some(
            choices
                .iter()
                .map(|choice| format!("\"{choice}\""))
                .collect::<Vec<_>>()
                .join(", "),
        ),
        Kind::Keys => Some("a key or a list of keys; \"\" or [] means no shortcut".to_string()),
        Kind::Order(names) => Some(format!(
            "these names in any order, and bookmarked folders: {}",
            names.join(", ")
        )),
        Kind::Several(names) => Some(format!("any of these names: {}", names.join(", "))),
        Kind::Paths => Some("full paths, ~/..., or URIs".to_string()),
        Kind::Bool | Kind::Text | Kind::Colour => None,
    }
}

fn entry(out: &mut String, setting: &Setting) {
    let Some(default) = &setting.default else {
        return;
    };
    let _ = writeln!(out, "# {}", setting.summary);
    if let Some(allowed) = allowed(setting.kind) {
        let _ = writeln!(out, "# Allowed: {allowed}");
    }
    if setting.key == "theme.palette" {
        let names: Vec<String> = palettes::built_in_names()
            .map(|name| format!("\"{name}\""))
            .collect();
        let _ = writeln!(out, "# Built in: {}", names.join(", "));
        let _ = writeln!(out, "# Start your own with: raf palette template");
    }
    if let Some(compact) = setting.compact_default() {
        let _ = writeln!(
            out,
            "# With view.density = \"compact\" the default is {}",
            compact.shown()
        );
    }
    let _ = writeln!(out, "# {} = {}", setting.name(), default.shown());
}

pub fn template() -> String {
    let mut out = String::from(HEADER);
    let mut section = "";
    for setting in settings::all() {
        if setting.default.is_none() {
            continue;
        }
        out.push('\n');
        if setting.section() != section {
            section = setting.section();
            let _ = writeln!(out, "[{section}]");
            if section.starts_with("theme.") {
                let _ = writeln!(out, "# Colours as \"#RRGGBB\" or \"#RRGGBBAA\".\n");
            }
        }
        entry(&mut out, setting);
        if setting.key == "theme.icon_theme" {
            out.push('\n');
            out.push_str(SHARED_COLOURS_NOTE);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::config::check;

    fn uncommented(template: &str) -> String {
        template
            .lines()
            .map(|line| match line.strip_prefix("# ") {
                Some(rest)
                    if rest
                        .split_once(" = ")
                        .is_some_and(|(name, _)| !name.contains(' ')) =>
                {
                    rest
                }
                _ => line,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_template_itself_sets_nothing() {
        let checked = check::check(&template());
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        assert!(checked.values.is_empty());
    }

    #[test]
    fn uncommenting_everything_gives_the_defaults() {
        let text = uncommented(&template());
        let checked = check::check(&text);
        assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
        let with_defaults = settings::all()
            .iter()
            .filter(|setting| setting.default.is_some())
            .count();
        assert_eq!(checked.values.len(), with_defaults);
        for (key, value) in &checked.values {
            assert_eq!(
                Some(value),
                settings::find(key).and_then(|s| s.default.as_ref()),
                "{key}"
            );
        }
        let mut config = Config::from_values(&checked.values);
        config.theme.own_light.clear();
        config.theme.own_dark.clear();
        assert_eq!(config, Config::default());
    }

    #[test]
    fn the_template_documents_ranges_and_choices() {
        let template = template();
        assert!(template.contains(
            "# Icon size in the list view, in pixels. Its default depends on the density.\n# Allowed: 12 to 64\n# With view.density = \"compact\" the default is 16\n# list_icon_size = 20\n"
        ));
        assert!(template.contains("# Allowed: \"list\", \"grid\"\n# default = \"list\"\n"));
        assert!(template.contains("\n[keys]\n"));
        assert!(template.contains("# reload = [\"F5\", \"<Control>r\"]\n"));
        assert!(template.contains("\n[theme.dark]\n"));
        assert!(template.contains("# ground = \"#0a0a0c\"\n"));
        assert!(template.starts_with("# Raf configuration.\n"));
    }

    #[test]
    fn top_level_keys_come_before_the_first_table() {
        let template = template();
        let appearance = template.find("# appearance = \"auto\"").unwrap();
        let first_table = template.find("\n[").unwrap();
        assert!(appearance < first_table);
    }
}
