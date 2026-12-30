use std::cell::RefCell;
use std::path::PathBuf;

use gtk::gio;
use gtk::gio::prelude::*;
use toml_edit::{DocumentMut, Item, value};

use crate::config::{ViewMode, store};
use crate::diagnostics::log;
use crate::folder::sorting::{SortKey, SortOrder};

const MAX_FOLDERS: usize = 1000;

pub struct Looks {
    path: PathBuf,
    folders: RefCell<DocumentMut>,
}

impl Looks {
    pub fn load(path: PathBuf) -> Self {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        Self {
            path,
            folders: RefCell::new(text.parse().unwrap_or_default()),
        }
    }

    pub fn view(&self, folder: &gio::File) -> Option<ViewMode> {
        self.get(folder, "view")
            .map(|name| ViewMode::from_name(&name))
    }

    pub fn sort(&self, folder: &gio::File) -> Option<(SortKey, SortOrder)> {
        let key = SortKey::from_name(&self.get(folder, "sort_by")?);
        let order = SortOrder::from_name(&self.get(folder, "sort_order")?);
        Some((key, order))
    }

    pub fn set_view(&self, folder: &gio::File, view: ViewMode) {
        self.set(folder, &[("view", view.name())]);
    }

    pub fn set_sort(&self, folder: &gio::File, key: SortKey, order: SortOrder) {
        self.set(
            folder,
            &[("sort_by", key.name()), ("sort_order", order.name())],
        );
    }

    pub fn forget(&self) {
        self.folders.take();
        let _ = std::fs::remove_file(&self.path);
    }

    fn get(&self, folder: &gio::File, key: &str) -> Option<String> {
        let folders = self.folders.borrow();
        let look = folders.get(&folder.uri())?;
        Some(look.get(key)?.as_str()?.to_string())
    }

    fn set(&self, folder: &gio::File, values: &[(&str, &str)]) {
        let mut folders = self.folders.borrow_mut();
        let uri = folder.uri();
        let mut look = folders
            .remove(&uri)
            .and_then(|look| match look {
                Item::Table(table) => Some(table.into_inline_table()),
                look => look.into_value().ok()?.as_inline_table().cloned(),
            })
            .unwrap_or_default();
        for (key, value) in values {
            look.insert(*key, (*value).into());
        }
        look.fmt();
        folders.insert(&uri, value(look));
        while folders.len() > MAX_FOLDERS {
            let Some(oldest) = folders.iter().next().map(|(uri, _)| uri.to_string()) else {
                break;
            };
            folders.remove(&oldest);
        }
        if let Err(problem) = store::write(&self.path, &folders.to_string()) {
            log::warn(
                "folder",
                "cannot save how the folders are shown",
                &[("reason", &problem)],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str) -> gio::File {
        gio::File::for_path(path)
    }

    #[test]
    fn choices_survive_a_restart_and_stay_apart() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("raf").join("folders");
        let looks = Looks::load(path.clone());
        looks.set_view(&at("/a ç.b"), ViewMode::Grid);
        looks.set_sort(&at("/a ç.b"), SortKey::Modified, SortOrder::Descending);
        looks.set_sort(&at("/c"), SortKey::Name, SortOrder::Ascending);

        let looks = Looks::load(path);
        assert_eq!(looks.view(&at("/a ç.b")), Some(ViewMode::Grid));
        assert_eq!(
            looks.sort(&at("/a ç.b")),
            Some((SortKey::Modified, SortOrder::Descending))
        );
        assert_eq!(looks.view(&at("/c")), None);
        assert_eq!(
            looks.sort(&at("/c")),
            Some((SortKey::Name, SortOrder::Ascending))
        );
        assert_eq!(looks.sort(&at("/a ç.b/below")), None);
    }

    #[test]
    fn the_folders_changed_longest_ago_are_dropped() {
        let state = tempfile::tempdir().unwrap();
        let looks = Looks::load(state.path().join("folders"));
        for index in 0..MAX_FOLDERS {
            looks.set_view(&at(&format!("/{index}")), ViewMode::Grid);
        }
        looks.set_view(&at("/0"), ViewMode::List);
        looks.set_view(&at("/new"), ViewMode::Grid);
        assert_eq!(looks.view(&at("/0")), Some(ViewMode::List));
        assert_eq!(looks.view(&at("/1")), None);
        assert_eq!(looks.view(&at("/2")), Some(ViewMode::Grid));
        assert_eq!(looks.view(&at("/new")), Some(ViewMode::Grid));
    }

    #[test]
    fn a_file_over_the_limit_is_trimmed_to_it() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("folders");
        let text: String = (0..MAX_FOLDERS + 5)
            .map(|index| {
                format!(
                    "\"{}\" = {{ view = \"grid\" }}\n",
                    at(&format!("/{index}")).uri()
                )
            })
            .collect();
        std::fs::write(&path, text).unwrap();
        let looks = Looks::load(path.clone());
        looks.set_view(&at("/new"), ViewMode::Grid);
        assert_eq!(looks.folders.borrow().len(), MAX_FOLDERS);
        assert_eq!(looks.view(&at("/5")), None);
        assert_eq!(looks.view(&at("/6")), Some(ViewMode::Grid));
        assert_eq!(looks.view(&at("/new")), Some(ViewMode::Grid));
    }

    #[test]
    fn an_entry_written_as_a_table_keeps_its_other_keys() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("folders");
        let uri = at("/a").uri();
        std::fs::write(
            &path,
            format!(
                "[\"{uri}\"]\nview = \"grid\"\nsort_by = \"size\"\nsort_order = \"descending\"\n"
            ),
        )
        .unwrap();
        let looks = Looks::load(path.clone());
        looks.set_view(&at("/a"), ViewMode::List);
        let looks = Looks::load(path);
        assert_eq!(looks.view(&at("/a")), Some(ViewMode::List));
        assert_eq!(
            looks.sort(&at("/a")),
            Some((SortKey::Size, SortOrder::Descending))
        );
    }

    #[test]
    fn forgetting_deletes_the_file() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("folders");
        let looks = Looks::load(path.clone());
        looks.set_view(&at("/a"), ViewMode::Grid);
        assert!(path.exists());
        looks.forget();
        assert!(!path.exists());
        assert_eq!(looks.view(&at("/a")), None);
    }

    #[test]
    fn a_broken_file_reads_as_empty() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("folders");
        for text in ["this is [not toml", "\"file:///a\" = 3\n"] {
            std::fs::write(&path, text).unwrap();
            let looks = Looks::load(path.clone());
            assert_eq!(looks.view(&at("/a")), None);
            looks.set_view(&at("/a"), ViewMode::Grid);
            assert_eq!(looks.view(&at("/a")), Some(ViewMode::Grid));
        }
    }
}
