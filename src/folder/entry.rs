use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ContentType {
    pub name: Box<str>,
    pub description: Box<str>,
    pub icon_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The child's real name, then, when it shows under another name, a NUL and that name, as
    /// in the trash, where gvfs names an item from another drive after its place in that
    /// drive's .Trash folder. A file name never holds a NUL, and one buffer keeps Entry as
    /// small as before: folders move many of them while sorting and merging.
    file_name: OsString,
    folded_name: Option<Box<str>>,
    kind: EntryKind,
    hidden: bool,
    /// Where the shown name starts in `file_name`, or 0 when there is none. It sits in what was
    /// padding.
    shown_from: u32,
    size: u64,
    modified: i64,
    content_type: Arc<ContentType>,
}

impl Entry {
    pub fn new(
        file_name: OsString,
        kind: EntryKind,
        hidden: bool,
        size: u64,
        modified: i64,
        content_type: Arc<ContentType>,
    ) -> Self {
        let folded = file_name.to_string_lossy().to_lowercase();
        let folded_name =
            (file_name.to_str() != Some(folded.as_str())).then(|| folded.into_boxed_str());
        Self {
            file_name,
            folded_name,
            shown_from: 0,
            kind,
            hidden,
            size,
            modified,
            content_type,
        }
    }

    /// Shows the entry as `name`, while `file_name` stays the child's real name for opening,
    /// renaming and its URI. Sorting and finding by typing follow the shown name.
    pub fn shown_as(mut self, name: &str) -> Self {
        let real = self.file_name();
        let Ok(shown_from) = u32::try_from(real.len() + 1) else {
            return self;
        };
        if self.shown_from != 0 || real.to_str() == Some(name) {
            return self;
        }
        self.file_name.push("\0");
        self.file_name.push(name);
        self.shown_from = shown_from;
        // Always set, so `sort_key` stays one branch for every entry.
        self.folded_name = Some(name.to_lowercase().into_boxed_str());
        self
    }

    /// The real name of the child in its folder.
    pub fn file_name(&self) -> &OsStr {
        match self.shown_from {
            0 => &self.file_name,
            from => OsStr::from_bytes(&self.file_name.as_bytes()[..from as usize - 1]),
        }
    }

    pub fn display_name(&self) -> Cow<'_, str> {
        match self.shown_from {
            0 => self.file_name.to_string_lossy(),
            from => String::from_utf8_lossy(&self.file_name.as_bytes()[from as usize..]),
        }
    }

    pub fn sort_key(&self) -> &str {
        match &self.folded_name {
            Some(folded) => folded,
            None => self.file_name.to_str().unwrap_or_default(),
        }
    }

    pub fn is_directory(&self) -> bool {
        self.kind == EntryKind::Directory
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn modified(&self) -> i64 {
        self.modified
    }

    pub fn content_type(&self) -> &Arc<ContentType> {
        &self.content_type
    }
}

#[cfg(test)]
pub fn sample_content_type(name: &str) -> Arc<ContentType> {
    Arc::new(ContentType {
        name: name.into(),
        description: name.into(),
        icon_names: Vec::new(),
    })
}

#[cfg(test)]
pub fn sample(name: &str, kind: EntryKind, size: u64, modified: i64) -> Entry {
    Entry::new(
        OsString::from(name),
        kind,
        name.starts_with('.'),
        size,
        modified,
        sample_content_type("application/octet-stream"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn a_shown_name_is_displayed_sorted_and_found_but_the_file_name_stays() {
        let trashed = "\\run\\media\\u\\USB\\.Trash-1000\\files\\Drv1.txt";
        let entry = sample(trashed, EntryKind::File, 1, 0).shown_as("Drv1.txt");
        assert_eq!(entry.file_name(), trashed);
        assert_eq!(entry.display_name(), "Drv1.txt");
        assert_eq!(entry.sort_key(), "drv1.txt");
        let lower = sample("x", EntryKind::File, 1, 0).shown_as("notes");
        assert_eq!(
            (lower.display_name().as_ref(), lower.sort_key()),
            ("notes", "notes")
        );
        let same = sample("Same", EntryKind::File, 1, 0);
        assert_eq!(same.clone().shown_as("Same"), same);
    }

    /// Folders sort and merge thousands of entries by moving them; a bigger one measurably
    /// slows that down.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn an_entry_stays_small() {
        assert_eq!(std::mem::size_of::<Entry>(), 72);
    }

    #[test]
    fn sort_key_is_the_lowercased_display_name() {
        let entry = sample("ReadMe.TXT", EntryKind::File, 0, 0);
        assert_eq!(entry.sort_key(), "readme.txt");
        assert_eq!(entry.display_name(), "ReadMe.TXT");
    }

    #[test]
    fn lowercase_names_need_no_separate_sort_key() {
        let entry = sample("notes.txt", EntryKind::File, 0, 0);
        assert_eq!(entry.folded_name, None);
        assert_eq!(entry.sort_key(), "notes.txt");
    }

    #[test]
    fn invalid_utf8_names_stay_intact() {
        let raw = OsString::from_vec(vec![b'a', 0xff, b'b']);
        let entry = Entry::new(
            raw.clone(),
            EntryKind::File,
            false,
            0,
            0,
            sample_content_type("x"),
        );
        assert_eq!(entry.file_name(), raw.as_os_str());
        assert_eq!(entry.display_name(), "a\u{fffd}b");
        assert_eq!(entry.sort_key(), "a\u{fffd}b");
    }
}
