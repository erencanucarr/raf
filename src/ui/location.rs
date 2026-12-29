use std::ffi::OsString;
use std::path::Path;

use gtk::gio;
use gtk::gio::prelude::*;

use crate::places::network::rewrite_address;

#[derive(Debug)]
pub struct ShowRequest {
    pub folder: gio::File,
    pub items: Vec<OsString>,
}

pub fn file_from_reference(reference: &str) -> Option<gio::File> {
    let reference = reference.trim();
    if reference.is_empty() {
        None
    } else if reference.starts_with('/') {
        Some(gio::File::for_path(reference))
    } else if reference.contains("://") {
        Some(gio::File::for_uri(&rewrite_address(reference)))
    } else {
        None
    }
}

fn position_of(files: &[gio::File], wanted: &gio::File) -> Option<usize> {
    files.iter().position(|file| file.equal(wanted))
}

pub fn folders_to_show(references: &[String]) -> Vec<gio::File> {
    let mut folders = Vec::new();
    for file in references
        .iter()
        .filter_map(|text| file_from_reference(text))
    {
        if position_of(&folders, &file).is_none() {
            folders.push(file);
        }
    }
    folders
}

pub fn items_to_show(references: &[String]) -> Vec<ShowRequest> {
    let mut requests: Vec<ShowRequest> = Vec::new();
    for file in references
        .iter()
        .filter_map(|text| file_from_reference(text))
    {
        let (folder, item) = match (file.parent(), file.basename()) {
            (Some(parent), Some(name)) => (parent, Some(name.into_os_string())),
            _ => (file, None),
        };
        let existing = requests
            .iter()
            .position(|request| request.folder.equal(&folder));
        let request = match existing {
            Some(position) => &mut requests[position],
            None => {
                requests.push(ShowRequest {
                    folder,
                    items: Vec::new(),
                });
                requests.last_mut().expect("a request was just pushed")
            }
        };
        if let Some(item) = item
            && !request.items.contains(&item)
        {
            request.items.push(item);
        }
    }
    requests
}

pub fn parse_location(text: &str, home: &Path, base: Option<&gio::File>) -> Option<gio::File> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text == "~" {
        return Some(gio::File::for_path(home));
    }
    if let Some(below_home) = text.strip_prefix("~/") {
        return Some(gio::File::for_path(home.join(below_home)));
    }
    file_from_reference(text).or_else(|| base.map(|folder| folder.resolve_relative_path(text)))
}

pub fn display_location(file: &gio::File) -> String {
    match file.path() {
        Some(path) => path.to_string_lossy().into_owned(),
        None => file.uri().to_string(),
    }
}

pub fn short_title(file: &gio::File) -> String {
    match file.basename() {
        Some(name) if file.has_parent(gio::File::NONE) => name.to_string_lossy().into_owned(),
        _ => display_location(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn uris(files: &[gio::File]) -> Vec<String> {
        files.iter().map(|file| file.uri().to_string()).collect()
    }

    #[test]
    fn references_accept_uris_and_absolute_paths() {
        let from_uri = file_from_reference("file:///tmp/a%20b").unwrap();
        assert_eq!(from_uri.path().unwrap(), Path::new("/tmp/a b"));
        let from_path = file_from_reference("/tmp/a b").unwrap();
        assert_eq!(from_path.uri(), "file:///tmp/a%20b");
        assert!(file_from_reference("").is_none());
        assert!(file_from_reference("   ").is_none());
        assert!(file_from_reference("relative/path").is_none());
    }

    #[test]
    fn show_folders_keeps_order_and_drops_duplicates() {
        let folders = folders_to_show(&strings(&[
            "file:///home/u/Music",
            "file:///tmp",
            "/home/u/Music",
            "",
        ]));
        assert_eq!(uris(&folders), ["file:///home/u/Music", "file:///tmp"]);
    }

    #[test]
    fn show_items_groups_by_parent_folder() {
        let requests = items_to_show(&strings(&[
            "file:///home/u/Downloads/a.pdf",
            "file:///home/u/Music/song%20one.flac",
            "file:///home/u/Downloads/b.zip",
            "file:///home/u/Downloads/a.pdf",
        ]));
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].folder.uri(), "file:///home/u/Downloads");
        assert_eq!(requests[0].items, ["a.pdf", "b.zip"]);
        assert_eq!(requests[1].folder.uri(), "file:///home/u/Music");
        assert_eq!(requests[1].items, ["song one.flac"]);
    }

    #[test]
    fn show_items_on_the_root_shows_the_root() {
        let requests = items_to_show(&strings(&["file:///"]));
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].folder.uri(), "file:///");
        assert!(requests[0].items.is_empty());
    }

    #[test]
    fn show_items_ignores_unusable_references() {
        assert!(items_to_show(&strings(&["", "not a uri"])).is_empty());
    }

    #[test]
    fn typed_locations_expand_home_and_relative_paths() {
        let home = Path::new("/home/u");
        let base = gio::File::for_path("/srv/data");
        let parse = |text: &str| parse_location(text, home, Some(&base)).map(|file| file.uri());
        assert_eq!(parse("~").unwrap(), "file:///home/u");
        assert_eq!(parse("~/Music").unwrap(), "file:///home/u/Music");
        assert_eq!(parse(" /etc ").unwrap(), "file:///etc");
        assert_eq!(parse("sftp://host/dir").unwrap(), "sftp://host/dir");
        assert_eq!(
            parse("fish://me@host:2222/srv").unwrap(),
            "sftp://me@host:2222/srv"
        );
        assert_eq!(parse("sub/dir").unwrap(), "file:///srv/data/sub/dir");
        assert_eq!(parse("..").unwrap(), "file:///srv");
        assert!(parse("").is_none());
        assert!(parse_location("sub", home, None).is_none());
    }

    #[test]
    fn titles_and_display_locations() {
        let folder = gio::File::for_path("/home/u/My Music");
        assert_eq!(display_location(&folder), "/home/u/My Music");
        assert_eq!(short_title(&folder), "My Music");
        assert_eq!(short_title(&gio::File::for_path("/")), "/");
        let remote = gio::File::for_uri("sftp://host/srv/files");
        assert_eq!(short_title(&remote), "files");
    }
}
