use gtk::gdk;
use gtk::gio;
use gtk::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Copy,
    Move,
    Link,
    Trash,
    Restore,
    Return,
    Create,
    Compress,
    Convert,
    Extract,
    Rename,
    Delete,
}

pub fn chosen_kind(modifiers: gdk::ModifierType, same_device: bool, into_trash: bool) -> Kind {
    let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
    let shift = modifiers.contains(gdk::ModifierType::SHIFT_MASK);
    if into_trash {
        return Kind::Trash;
    }
    match (control, shift) {
        (true, true) => Kind::Link,
        (true, false) => Kind::Copy,
        (false, true) => Kind::Move,
        (false, false) if same_device => Kind::Move,
        (false, false) => Kind::Copy,
    }
}

pub fn drag_action(kind: Kind) -> gdk::DragAction {
    match kind {
        Kind::Copy => gdk::DragAction::COPY,
        Kind::Link => gdk::DragAction::LINK,
        _ => gdk::DragAction::MOVE,
    }
}

pub fn kind_of_action(action: gdk::DragAction, into_trash: bool) -> Option<Kind> {
    if into_trash {
        return Some(Kind::Trash);
    }
    if action.contains(gdk::DragAction::MOVE) {
        Some(Kind::Move)
    } else if action.contains(gdk::DragAction::COPY) {
        Some(Kind::Copy)
    } else if action.contains(gdk::DragAction::LINK) {
        Some(Kind::Link)
    } else {
        None
    }
}

pub fn is_within(location: &gio::File, folder: &gio::File) -> bool {
    location.equal(folder) || location.has_prefix(folder)
}

pub fn is_really_within(location: &gio::File, folder: &gio::File) -> bool {
    if is_within(location, folder) {
        return true;
    }
    let (Some(location), Some(folder)) = (location.path(), folder.path()) else {
        return false;
    };
    match (
        std::fs::canonicalize(location),
        std::fs::canonicalize(folder),
    ) {
        (Ok(location), Ok(folder)) => location.starts_with(folder),
        _ => false,
    }
}

pub fn is_partial(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".raf-partial")
}

pub fn can_drop_into(sources: &[gio::File], destination: &gio::File, kind: Kind) -> bool {
    if sources.is_empty() {
        return false;
    }
    match kind {
        Kind::Trash
        | Kind::Restore
        | Kind::Return
        | Kind::Create
        | Kind::Link
        | Kind::Compress
        | Kind::Convert
        | Kind::Extract
        | Kind::Rename
        | Kind::Delete => true,
        Kind::Copy | Kind::Move => sources.iter().all(|source| !is_within(destination, source)),
    }
}

pub fn only_in(sources: &[gio::File], destination: &gio::File) -> bool {
    sources.iter().all(|source| {
        source
            .parent()
            .is_some_and(|parent| parent.equal(destination))
    })
}

pub(super) fn split_extension(name: &str) -> (&str, &str) {
    let visible = name.trim_start_matches('.');
    let hidden = name.len() - visible.len();
    let lower = visible.to_ascii_lowercase();
    for double in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(double) && lower.len() > double.len() {
            let cut = name.len() - double.len();
            return (&name[..cut], &name[cut..]);
        }
    }
    match visible.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(hidden + dot),
        _ => (name, ""),
    }
}

pub fn numbered_name(name: &str, number: u32, is_directory: bool) -> String {
    if is_directory {
        return format!("{name} ({number})");
    }
    let (stem, extension) = split_extension(name);
    format!("{stem} ({number}){extension}")
}

pub fn free_name(name: &str, is_directory: bool, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|number| numbered_name(name, number, is_directory))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_string())
}

pub fn partial_name(name: &str) -> String {
    format!(".{name}.raf-partial")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_choose_the_kind_like_other_file_managers() {
        let none = gdk::ModifierType::empty();
        let control = gdk::ModifierType::CONTROL_MASK;
        let shift = gdk::ModifierType::SHIFT_MASK;
        assert_eq!(chosen_kind(none, true, false), Kind::Move);
        assert_eq!(chosen_kind(none, false, false), Kind::Copy);
        assert_eq!(chosen_kind(control, true, false), Kind::Copy);
        assert_eq!(chosen_kind(shift, false, false), Kind::Move);
        assert_eq!(chosen_kind(control | shift, true, false), Kind::Link);
        assert_eq!(chosen_kind(control, true, true), Kind::Trash);
    }

    #[test]
    fn actions_and_kinds_map_both_ways() {
        for kind in [Kind::Copy, Kind::Move, Kind::Link] {
            assert_eq!(kind_of_action(drag_action(kind), false), Some(kind));
        }
        assert_eq!(
            kind_of_action(gdk::DragAction::COPY, true),
            Some(Kind::Trash)
        );
        assert_eq!(kind_of_action(gdk::DragAction::empty(), false), None);
    }

    #[test]
    fn a_folder_cannot_go_into_itself_but_into_a_sibling() {
        let projects = gio::File::for_path("/home/u/Projects");
        let a = projects.child("a");
        let b = projects.child("b");
        let sources = [a.clone()];
        assert!(can_drop_into(&sources, &b, Kind::Move));
        assert!(can_drop_into(
            &sources,
            &gio::File::for_path("/home/u"),
            Kind::Move
        ));
        assert!(!can_drop_into(&sources, &a, Kind::Move));
        assert!(!can_drop_into(&sources, &a.child("x"), Kind::Copy));
        assert!(can_drop_into(&sources, &a, Kind::Link));
        assert!(can_drop_into(&[projects.child("ab")], &a, Kind::Move));
        assert!(!can_drop_into(&[], &b, Kind::Copy));
        assert!(only_in(&sources, &projects));
        assert!(!only_in(&sources, &b));
    }

    #[test]
    fn numbered_names_keep_the_extension() {
        assert_eq!(numbered_name("photo.jpg", 1, false), "photo (1).jpg");
        assert_eq!(
            numbered_name("backup.tar.gz", 2, false),
            "backup (2).tar.gz"
        );
        assert_eq!(numbered_name(".bashrc", 1, false), ".bashrc (1)");
        assert_eq!(numbered_name(".config.toml", 1, false), ".config (1).toml");
        assert_eq!(numbered_name("notes", 3, false), "notes (3)");
        assert_eq!(numbered_name("v1.2", 1, true), "v1.2 (1)");
        let taken = ["a (1).txt", "a (2).txt"];
        assert_eq!(
            free_name("a.txt", false, |name| taken.contains(&name)),
            "a (3).txt"
        );
        assert_eq!(partial_name("a.txt"), ".a.txt.raf-partial");
    }
}
