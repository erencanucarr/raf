use std::path::{Path, PathBuf};

use gtk::glib;

pub const SYSTEM: &str = "system";

const SKIPPED: [&str; 2] = ["hicolor", "default"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconTheme {
    pub id: String,
    pub name: String,
}

pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        glib::user_data_dir().join("icons"),
        glib::home_dir().join(".icons"),
    ];
    dirs.extend(
        glib::system_data_dirs()
            .into_iter()
            .map(|dir| dir.join("icons")),
    );
    dirs
}

fn shown_name(index: &str) -> Option<Option<String>> {
    let mut in_section = false;
    let mut name = None;
    let mut has_directories = false;
    let mut hidden = false;
    for line in index.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line == "[Icon Theme]";
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Name" => name = Some(value.to_string()).filter(|name| !name.is_empty()),
            "Directories" => has_directories = !value.is_empty(),
            "Hidden" => hidden = value == "true",
            _ => {}
        }
    }
    (has_directories && !hidden).then_some(name)
}

fn theme_in(dir: &Path) -> Option<IconTheme> {
    let id = dir.file_name()?.to_str()?.to_string();
    if SKIPPED.contains(&id.as_str()) || id == SYSTEM {
        return None;
    }
    let index = std::fs::read_to_string(dir.join("index.theme")).ok()?;
    let name = shown_name(&index)?.unwrap_or_else(|| id.clone());
    Some(IconTheme { id, name })
}

pub fn scan(dirs: &[PathBuf]) -> Vec<IconTheme> {
    let mut themes: Vec<IconTheme> = Vec::new();
    for dir in dirs {
        let Ok(children) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut found: Vec<IconTheme> = children
            .flatten()
            .filter_map(|child| theme_in(&child.path()))
            .filter(|theme| themes.iter().all(|kept| kept.id != theme.id))
            .collect();
        themes.append(&mut found);
    }
    themes.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    themes
}

pub fn installed() -> Vec<IconTheme> {
    scan(&search_dirs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(root: &Path, id: &str, index: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.theme"), index).unwrap();
    }

    #[test]
    fn icon_themes_are_found_named_and_deduplicated() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        theme(
            first.path(),
            "Papirus-Dark",
            "[Icon Theme]\nName=Papirus Dark\nDirectories=16x16/apps\n",
        );
        theme(
            first.path(),
            "breeze_cursors",
            "[Icon Theme]\nName=Breeze cursors\n",
        );
        theme(
            first.path(),
            "hicolor",
            "[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps\n",
        );
        theme(
            second.path(),
            "Papirus-Dark",
            "[Icon Theme]\nName=Other\nDirectories=16x16/apps\n",
        );
        theme(
            second.path(),
            "Adwaita",
            "[Icon Theme]\nDirectories=scalable/places\n[scalable/places]\nName=Wrong\n",
        );
        theme(
            second.path(),
            "secret",
            "[Icon Theme]\nName=Secret\nHidden=true\nDirectories=a\n",
        );
        std::fs::create_dir_all(second.path().join("empty")).unwrap();
        let found = scan(&[
            first.path().to_path_buf(),
            first.path().join("absent"),
            second.path().to_path_buf(),
        ]);
        assert_eq!(
            found,
            [
                IconTheme {
                    id: "Adwaita".into(),
                    name: "Adwaita".into()
                },
                IconTheme {
                    id: "Papirus-Dark".into(),
                    name: "Papirus Dark".into()
                },
            ]
        );
    }

    #[test]
    fn themes_in_the_data_and_home_folders_are_installed() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "themes_in_the_data_and_home_folders_are_installed",
            |_, _| {},
        ) else {
            return;
        };
        let index = "[Icon Theme]\nName=Shown\nDirectories=16\n";
        theme(&root.join("data/icons"), "one", index);
        theme(&root.join(".icons"), "two", index);
        let mut ids: Vec<String> = installed().into_iter().map(|theme| theme.id).collect();
        ids.sort();
        assert_eq!(ids, ["one", "two"]);
    }
}
