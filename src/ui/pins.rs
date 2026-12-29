use gtk::gio;
use gtk::prelude::*;

use crate::config::settings::Value;
use crate::config::{config_file, store};
use crate::places::{pinned_file, pinned_text};
use crate::service::runtime::Runtime;

pub fn is_pinned(runtime: &Runtime, folder: &gio::File) -> bool {
    runtime
        .config()
        .sidebar
        .pinned
        .iter()
        .any(|text| pinned_file(text, &runtime.home).equal(folder))
}

pub fn with_pinned(current: &[String], home: &gio::File, folders: &[gio::File]) -> Vec<String> {
    let mut pinned = current.to_vec();
    for folder in folders {
        let present = pinned
            .iter()
            .any(|text| pinned_file(text, home).equal(folder));
        if !present {
            pinned.push(pinned_text(folder, home));
        }
    }
    pinned
}

pub fn without_pinned(current: &[String], home: &gio::File, folders: &[gio::File]) -> Vec<String> {
    current
        .iter()
        .filter(|text| {
            let file = pinned_file(text, home);
            !folders.iter().any(|folder| folder.equal(&file))
        })
        .cloned()
        .collect()
}

pub fn placed(
    current: &[String],
    home: &gio::File,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> Vec<String> {
    let at = anchor
        .and_then(|(file, after)| {
            current
                .iter()
                .position(|text| pinned_file(text, home).equal(file))
                .map(|index| index + usize::from(after))
        })
        .unwrap_or(current.len());
    let mut kept = Vec::new();
    let mut index = at;
    for (position, text) in current.iter().enumerate() {
        let file = pinned_file(text, home);
        if folders.iter().any(|folder| folder.equal(&file)) {
            if position < at {
                index -= 1;
            }
        } else {
            kept.push(text.clone());
        }
    }
    let mut added: Vec<String> = Vec::new();
    for folder in folders {
        let text = pinned_text(folder, home);
        if !added.contains(&text) {
            added.push(text);
        }
    }
    kept.splice(index..index, added);
    kept
}

pub fn place(
    runtime: &Runtime,
    folders: &[gio::File],
    anchor: Option<(&gio::File, bool)>,
) -> Result<(), String> {
    let config = runtime.config();
    let changed = placed(&config.sidebar.pinned, &runtime.home, folders, anchor);
    if changed == config.sidebar.pinned {
        return Ok(());
    }
    write(changed)
}

pub fn write(pinned: Vec<String>) -> Result<(), String> {
    store::set(
        &config_file(),
        "sidebar.pinned",
        &Value::List(pinned).shown(),
    )
    .map(|_| ())
}

pub fn pin(runtime: &Runtime, folders: &[gio::File]) -> Result<(), String> {
    let config = runtime.config();
    write(with_pinned(&config.sidebar.pinned, &runtime.home, folders))
}

pub fn unpin(runtime: &Runtime, folders: &[gio::File]) -> Result<(), String> {
    let config = runtime.config();
    write(without_pinned(
        &config.sidebar.pinned,
        &runtime.home,
        folders,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinning_adds_once_and_unpinning_removes() {
        let home = gio::File::for_path("/home/u");
        let projects = gio::File::for_path("/home/u/Projects");
        let srv = gio::File::for_path("/srv");
        let current = vec!["~/Projects".to_string()];
        assert_eq!(
            with_pinned(&current, &home, &[projects.clone(), srv.clone()]),
            ["~/Projects", "/srv"]
        );
        assert_eq!(
            without_pinned(&current, &home, &[projects]),
            Vec::<String>::new()
        );
        assert_eq!(without_pinned(&current, &home, &[srv]), ["~/Projects"]);
    }

    #[test]
    fn dropped_folders_land_at_the_line_once() {
        let home = gio::File::for_path("/home/u");
        let at = |path: &str| gio::File::for_path(path);
        let current: Vec<String> = ["~/a", "~/b", "~/c"].map(String::from).to_vec();
        let new = at("/srv");
        assert_eq!(
            placed(&current, &home, std::slice::from_ref(&new), None),
            ["~/a", "~/b", "~/c", "/srv"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                std::slice::from_ref(&new),
                Some((&at("/home/u/b"), false))
            ),
            ["~/a", "/srv", "~/b", "~/c"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/home/u/c"), true))
            ),
            ["~/b", "~/c", "~/a"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/c")],
                Some((&at("/home/u/a"), false))
            ),
            ["~/c", "~/a", "~/b"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/b")],
                Some((&at("/home/u/b"), true))
            ),
            current
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/home/u/b"), false))
            ),
            current
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/c"), new.clone(), new],
                Some((&at("/home/u/b"), true))
            ),
            ["~/a", "~/b", "~/c", "/srv"]
        );
        assert_eq!(
            placed(
                &current,
                &home,
                &[at("/home/u/a")],
                Some((&at("/gone"), true))
            ),
            ["~/b", "~/c", "~/a"]
        );
    }
}
