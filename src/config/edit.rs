use toml_edit::{DocumentMut, Item, Table, TableLike};

use super::check;
use super::settings::{self, Kind, Raw, Setting};

fn known(key: &str) -> Result<&'static Setting, String> {
    if let Some(what) = settings::retired(key) {
        return Err(format!("{key} is no longer read: {what}"));
    }
    settings::find(key).ok_or_else(|| {
        let keys = settings::all().iter().map(|setting| setting.key.as_str());
        match settings::suggest(key, keys) {
            Some(close) => format!("unknown key {key}; did you mean {close}?"),
            None => format!("unknown key {key}; `raf config template` lists every key"),
        }
    })
}

pub fn get(text: &str, key: &str) -> Result<String, String> {
    let setting = known(key)?;
    let checked = check::check(text);
    match checked
        .values
        .get(key)
        .or(setting.default_for(settings::density(&checked.values)))
    {
        Some(value) => Ok(value.shown()),
        None => Ok(String::new()),
    }
}

fn unquoted(input: &str) -> &str {
    let input = input.trim();
    input
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(input)
}

fn list_input(text: &str) -> Raw {
    if let Ok(toml_edit::Value::Array(items)) = text.parse::<toml_edit::Value>() {
        return Raw::List(
            items
                .iter()
                .map(|item| match item.as_str() {
                    Some(text) => Raw::Text(text.to_string()),
                    None => Raw::Other("a non-string item"),
                })
                .collect(),
        );
    }
    if text.is_empty() {
        return Raw::List(Vec::new());
    }
    Raw::List(vec![Raw::Text(text.to_string())])
}

pub fn raw_from_input(kind: Kind, input: &str) -> Raw {
    let text = unquoted(input);
    match kind {
        Kind::Bool => match text {
            "true" => Raw::Bool(true),
            "false" => Raw::Bool(false),
            _ => Raw::Text(text.to_string()),
        },
        Kind::Int { .. } => text
            .parse()
            .map_or_else(|_| Raw::Text(text.to_string()), Raw::Int),
        Kind::Choice(_) | Kind::Text | Kind::Colour => Raw::Text(text.to_string()),
        Kind::Order(_) => list_input(text),
        Kind::Several(_) if !text.is_empty() && !text.contains(['[', ',']) => {
            Raw::Text(text.to_string())
        }
        Kind::Keys | Kind::Several(_) => Raw::List(
            text.trim_matches(['[', ']'])
                .split(',')
                .map(unquoted)
                .filter(|item| !item.is_empty())
                .map(|item| Raw::Text(item.to_string()))
                .collect(),
        ),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub note: Option<String>,
}

fn section_table<'d>(root: &'d mut Table, section: &str) -> Result<&'d mut Table, String> {
    let mut table = root;
    let mut path = String::new();
    for name in section.split('.').filter(|name| !name.is_empty()) {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(name);
        let item = table.entry(name).or_insert_with(|| {
            let mut created = Table::new();
            created.set_implicit(true);
            Item::Table(created)
        });
        table = item.as_table_mut().ok_or_else(|| {
            format!("{path} is not written as a [{path}] table; edit the file by hand")
        })?;
    }
    Ok(table)
}

pub fn set(text: &str, key: &str, input: &str) -> Result<Edited, String> {
    let setting = known(key)?;
    let (value, note) = setting.coerce(&raw_from_input(setting.kind, input))?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|_| "the config file has a syntax error; run `raf config check`".to_string())?;
    let table = section_table(document.as_table_mut(), setting.section())?;
    let mut replacement = value.to_toml();
    match table.get_mut(setting.name()) {
        Some(Item::Value(existing)) => {
            *replacement.decor_mut() = existing.decor().clone();
            *existing = replacement;
        }
        Some(_) => {
            return Err(format!(
                "{key} is written as a table; edit the file by hand"
            ));
        }
        None => {
            table.insert(setting.name(), Item::Value(replacement));
        }
    }
    Ok(Edited {
        text: document.to_string(),
        note,
    })
}

pub fn unset(text: &str, key: &str) -> Result<String, String> {
    // A retired key can still be removed, which is how the move of pinned folders drops it.
    let (section, name) = match (settings::retired(key), key.rsplit_once('.')) {
        (Some(_), Some(parts)) => parts,
        _ => {
            let setting = known(key)?;
            (setting.section(), setting.name())
        }
    };
    let mut document: DocumentMut = text
        .parse()
        .map_err(|_| "the config file has a syntax error; run `raf config check`".to_string())?;
    // Table-like, so an inline `sidebar = { ... }` loses the key as a [sidebar] table does.
    let mut table: &mut dyn TableLike = document.as_table_mut();
    let mut owners: Vec<String> = Vec::new();
    for part in section.split('.').filter(|part| !part.is_empty()) {
        match table.get_mut(part).and_then(Item::as_table_like_mut) {
            Some(inner) => table = inner,
            None => return Ok(text.to_string()),
        }
        owners.push(part.to_string());
    }
    if table.remove(name).is_none() {
        return Ok(text.to_string());
    }
    while let Some(last) = owners.pop() {
        let mut parent: &mut dyn TableLike = document.as_table_mut();
        for name in &owners {
            parent = parent
                .get_mut(name)
                .and_then(Item::as_table_like_mut)
                .ok_or_else(|| format!("{name} is not a table"))?;
        }
        let empty = parent
            .get(&last)
            .and_then(Item::as_table_like)
            .is_some_and(|table| table.is_empty());
        if !empty {
            break;
        }
        parent.remove(&last);
    }
    Ok(document.to_string().trim_start_matches('\n').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMENTED: &str = "# my settings\nappearance = \"dark\"  # always dark\n\n[view]\n# the grid is nicer\ndefault   =   \"list\"   # for now\nshow_hidden = false\n\n[theme.dark]\naccent = \"#e5ae52\"\n";

    #[test]
    fn get_returns_the_file_value_or_the_default() {
        assert_eq!(get(COMMENTED, "appearance").unwrap(), "\"dark\"");
        assert_eq!(get(COMMENTED, "view.grid_icon_size").unwrap(), "64");
        assert_eq!(get("", "view.show_hidden").unwrap(), "false");
        assert_eq!(get("", "keys.reload").unwrap(), "[\"F5\", \"<Control>r\"]");
        assert_eq!(get("", "theme.dark.ground").unwrap(), "\"#0a0a0c\"");
        assert_eq!(get("", "theme.accent").unwrap(), "");
    }

    #[test]
    fn get_gives_the_default_of_the_chosen_density() {
        let compact = "[view]\ndensity = \"compact\"\n";
        assert_eq!(get("", "view.density").unwrap(), "\"modern\"");
        assert_eq!(get(compact, "view.density").unwrap(), "\"compact\"");
        assert_eq!(get(compact, "view.list_icon_size").unwrap(), "16");
        assert_eq!(get(compact, "theme.radius").unwrap(), "4");
        assert_eq!(get("", "theme.radius").unwrap(), "8");
        let chosen = "[view]\ndensity = \"compact\"\nlist_icon_size = 24\n";
        assert_eq!(get(chosen, "view.list_icon_size").unwrap(), "24");
        assert_eq!(get(chosen, "view.grid_icon_size").unwrap(), "48");
    }

    #[test]
    fn unset_removes_the_key_and_tables_left_empty() {
        let text = "appearance = \"dark\"\n\n[theme.dark]\naccent = \"#e5ae52\"\n";
        assert_eq!(
            unset(text, "theme.dark.accent").unwrap(),
            "appearance = \"dark\"\n"
        );
        assert_eq!(
            unset(text, "appearance").unwrap(),
            "[theme.dark]\naccent = \"#e5ae52\"\n"
        );
        assert_eq!(unset(text, "view.default").unwrap(), text);
        assert!(unset(text, "nonsense").is_err());
    }

    #[test]
    fn retired_keys_can_be_removed_but_not_set() {
        let text = "[sidebar]\nwidth = 200\npinned = [\"~/a\"]\n";
        assert_eq!(
            unset(text, "sidebar.pinned").unwrap(),
            "[sidebar]\nwidth = 200\n"
        );
        assert_eq!(
            unset("sidebar = { pinned = [], width = 200 }\n", "sidebar.pinned").unwrap(),
            "sidebar = { width = 200 }\n"
        );
        assert_eq!(
            unset("sidebar = { pinned = [] }\n", "sidebar.pinned").unwrap(),
            ""
        );
        let refused = set(text, "sidebar.drag_to_pin", "true").unwrap_err();
        assert!(refused.contains("no longer read"), "{refused}");
    }

    #[test]
    fn get_rejects_unknown_keys_with_a_suggestion() {
        assert_eq!(
            get("", "view.show_hiden").unwrap_err(),
            "unknown key view.show_hiden; did you mean view.show_hidden?"
        );
        assert!(
            get("", "nonsense")
                .unwrap_err()
                .contains("raf config template")
        );
    }

    #[test]
    fn set_replaces_a_value_and_keeps_comments_and_spacing() {
        let edited = set(COMMENTED, "view.default", "grid").unwrap();
        assert_eq!(
            edited.text,
            COMMENTED.replace(
                "default   =   \"list\"   # for now",
                "default   =   \"grid\"   # for now"
            )
        );
        assert_eq!(edited.note, None);
        let edited = set(COMMENTED, "appearance", "light").unwrap();
        assert_eq!(
            edited.text,
            COMMENTED.replace("\"dark\"  # always dark", "\"light\"  # always dark")
        );
    }

    #[test]
    fn set_adds_a_key_to_an_existing_table() {
        let edited = set(COMMENTED, "view.grid_icon_size", "64").unwrap();
        assert_eq!(
            edited.text,
            COMMENTED.replace(
                "show_hidden = false\n",
                "show_hidden = false\ngrid_icon_size = 64\n"
            )
        );
    }

    #[test]
    fn set_creates_missing_tables() {
        let edited = set(COMMENTED, "sort.by", "size").unwrap();
        assert!(edited.text.starts_with(COMMENTED));
        assert!(edited.text.ends_with("\n[sort]\nby = \"size\"\n"));
        let edited = set("", "theme.light.accent", "#123456").unwrap();
        assert_eq!(edited.text, "[theme.light]\naccent = \"#123456\"\n");
        let edited = set("", "appearance", "dark").unwrap();
        assert_eq!(edited.text, "appearance = \"dark\"\n");
    }

    #[test]
    fn set_result_always_passes_the_check() {
        for (key, input) in [
            ("view.show_hidden", "true"),
            ("cache.max_entries", "50000"),
            ("keys.reload", "F5, <Control><Shift>r"),
            ("keys.new_window", ""),
            ("theme.font_family", "JetBrains Mono"),
            ("theme.accent", "\"#FF0000\""),
        ] {
            let edited = set(COMMENTED, key, input).unwrap();
            let checked = check::check(&edited.text);
            assert!(
                checked.diagnostics.is_empty(),
                "{key}: {:?}",
                checked.diagnostics
            );
            assert!(checked.values.contains_key(key), "{key}");
        }
        assert_eq!(
            get(
                &set("", "keys.reload", "F5, <ctrl><shift>R").unwrap().text,
                "keys.reload"
            )
            .unwrap(),
            "[\"F5\", \"<Control><Shift>r\"]"
        );
        for cleared in ["[]", "", "\"\""] {
            assert_eq!(
                get(
                    &set(
                        "[keys]\nnew_window = \"<Control>n\"\n",
                        "keys.new_window",
                        cleared
                    )
                    .unwrap()
                    .text,
                    "keys.new_window"
                )
                .unwrap(),
                "[]",
                "{cleared}"
            );
        }
    }

    #[test]
    fn set_clamps_and_says_so() {
        let edited = set("", "view.list_icon_size", "500").unwrap();
        assert_eq!(edited.text, "[view]\nlist_icon_size = 64\n");
        assert_eq!(
            edited.note.as_deref(),
            Some("view.list_icon_size = 500 is outside 12 to 64; using 64")
        );
    }

    #[test]
    fn set_rejects_bad_values_and_broken_files() {
        assert_eq!(
            set("", "view.show_hidden", "maybe").unwrap_err(),
            "view.show_hidden expects true or false"
        );
        assert!(set("", "window.width", "wide").is_err());
        assert!(set("", "view.default", "tree").is_err());
        assert!(set("", "theme.accent", "red").is_err());
        assert!(
            set("[view\n", "view.default", "grid")
                .unwrap_err()
                .contains("syntax error")
        );
        assert!(set("view = { default = \"list\" }\n", "view.default", "grid").is_err());
    }

    #[test]
    fn blur_areas_are_set_from_names_a_list_or_an_old_choice() {
        for (input, written, noted) in [
            ("files, top_bar", "[\"files\", \"top_bar\"]", false),
            ("[\"sidebar\"]", "[\"sidebar\"]", false),
            ("files", "[\"files\"]", false),
            ("", "[]", false),
            ("both", "[\"files\", \"sidebar\"]", true),
        ] {
            let edited = set("", "theme.blur_areas", input).unwrap();
            assert_eq!(edited.text, format!("[theme]\nblur_areas = {written}\n"));
            assert_eq!(edited.note.is_some(), noted, "{input}");
        }
        assert!(set("", "theme.blur_areas", "top bar").is_err());
    }
}
