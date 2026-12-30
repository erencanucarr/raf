use std::borrow::Cow;
use std::sync::LazyLock;

use gtk::gio;
use gtk::gio::prelude::*;

use crate::locale::{fill, noop, tr};

const ALIASES: &[(&str, &str)] = &[("fish", "sftp")];

const BACKENDS: &[(&str, &str)] = &[
    ("smb", "gvfs-smb"),
    ("mtp", "gvfs-mtp"),
    ("afc", "gvfs-afc"),
    ("gphoto2", "gvfs-gphoto2"),
    ("nfs", "gvfs-nfs"),
    ("google-drive", "gvfs-google"),
];

const BUILT_IN: &[&str] = &["file", "resource"];

const LOCAL_PLACES: &[&str] = &["trash", "recent", "computer", "burn", "admin", "archive"];

const NETWORK_NEEDS_GVFS: &str =
    noop("Network locations need the gvfs package. Install it and restart Raf.");
const PLACE_NEEDS_GVFS: &str =
    noop("{scheme}:// needs the gvfs package. Install it and restart Raf.");
const NEEDS_GVFS_AND: &str = noop(
    "{scheme}:// addresses need the gvfs and {package} packages. Install them and restart Raf.",
);
const NEEDS_BACKEND: &str =
    noop("{scheme}:// addresses need the {package} package. Install it and restart Raf.");
const UNKNOWN: &str = noop("Raf cannot open {scheme}:// addresses.");

fn strip_scheme<'t>(text: &'t str, scheme: &str) -> Option<&'t str> {
    let (head, rest) = text.split_once("://")?;
    head.eq_ignore_ascii_case(scheme).then_some(rest)
}

pub fn rewrite_address(text: &str) -> Cow<'_, str> {
    ALIASES
        .iter()
        .find_map(|(alias, scheme)| {
            strip_scheme(text, alias).map(|rest| Cow::Owned(format!("{scheme}://{rest}")))
        })
        .unwrap_or(Cow::Borrowed(text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Gvfs { network: bool },
    GvfsAnd(&'static str),
    Backend(&'static str),
    Unknown,
}

pub fn missing_support<S: AsRef<str>>(scheme: &str, supported: &[S]) -> Option<Missing> {
    let scheme = scheme.to_ascii_lowercase();
    if supported
        .iter()
        .any(|known| known.as_ref().eq_ignore_ascii_case(&scheme))
    {
        return None;
    }
    let package = BACKENDS
        .iter()
        .find(|(name, _)| *name == scheme)
        .map(|(_, package)| *package);
    let has_gvfs = supported
        .iter()
        .any(|known| !BUILT_IN.contains(&known.as_ref().to_ascii_lowercase().as_str()));
    Some(match (has_gvfs, package) {
        (false, None) => Missing::Gvfs {
            network: !LOCAL_PLACES.contains(&scheme.as_str()),
        },
        (false, Some(package)) => Missing::GvfsAnd(package),
        (true, Some(package)) => Missing::Backend(package),
        (true, None) => Missing::Unknown,
    })
}

impl Missing {
    fn template(&self) -> &'static str {
        match self {
            Self::Gvfs { network: true } => NETWORK_NEEDS_GVFS,
            Self::Gvfs { network: false } => PLACE_NEEDS_GVFS,
            Self::GvfsAnd(_) => NEEDS_GVFS_AND,
            Self::Backend(_) => NEEDS_BACKEND,
            Self::Unknown => UNKNOWN,
        }
    }

    fn package(&self) -> &'static str {
        match self {
            Self::GvfsAnd(package) | Self::Backend(package) => package,
            _ => "",
        }
    }

    fn fill_in(&self, template: &str, scheme: &str) -> String {
        let scheme = scheme.to_ascii_lowercase();
        fill(
            template,
            &[("scheme", &scheme), ("package", &self.package())],
        )
    }

    pub fn english(&self, scheme: &str) -> String {
        self.fill_in(self.template(), scheme)
    }

    pub fn shown(&self, scheme: &str) -> String {
        self.fill_in(tr(self.template()), scheme)
    }
}

pub struct Unsupported {
    pub logged: String,
    pub shown: String,
}

/// The address schemes GIO can open, read once for the whole run.
///
/// GIO builds its own list on first use without a lock, so two threads that
/// ask at the same moment can free the list while the other is still reading
/// it. Asking only here, once, keeps that from happening when folders open on
/// several threads, as they do in the tests.
static SUPPORTED: LazyLock<Vec<String>> = LazyLock::new(|| {
    gio::Vfs::default()
        .supported_uri_schemes()
        .iter()
        .map(ToString::to_string)
        .collect()
});

/// Reads the schemes GIO can open now, on the main thread, before any other
/// thread starts. GIO's list is then built once and is safe to read from any
/// thread, including from GIO or GTK themselves.
pub fn read_supported_schemes() {
    LazyLock::force(&SUPPORTED);
}

pub fn unsupported(file: &gio::File) -> Option<Unsupported> {
    let scheme = file.uri_scheme()?;
    let missing = missing_support(&scheme, &SUPPORTED)?;
    Some(Unsupported {
        logged: missing.english(&scheme),
        shown: missing.shown(&scheme),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WITHOUT_GVFS: &[&str] = &["file", "resource"];
    const WITH_GVFS: &[&str] = &["file", "resource", "sftp", "ftp", "trash", "dav"];

    #[test]
    fn fish_addresses_become_sftp_and_keep_the_rest() {
        assert_eq!(
            rewrite_address("fish://me@host:2222/srv/my files"),
            "sftp://me@host:2222/srv/my files"
        );
        assert_eq!(rewrite_address("FISH://host"), "sftp://host");
        assert_eq!(rewrite_address("sftp://host/x"), "sftp://host/x");
        assert_eq!(rewrite_address("/tmp/fish://x"), "/tmp/fish://x");
        assert!(matches!(rewrite_address("smb://h/s"), Cow::Borrowed(_)));
    }

    #[test]
    fn supported_schemes_need_nothing() {
        assert_eq!(missing_support("file", WITHOUT_GVFS), None);
        assert_eq!(missing_support("SFTP", WITH_GVFS), None);
    }

    #[test]
    fn without_gvfs_the_message_names_gvfs() {
        assert_eq!(
            missing_support("sftp", WITHOUT_GVFS),
            Some(Missing::Gvfs { network: true })
        );
        assert_eq!(
            missing_support("trash", WITHOUT_GVFS),
            Some(Missing::Gvfs { network: false })
        );
        assert_eq!(
            missing_support("smb", WITHOUT_GVFS),
            Some(Missing::GvfsAnd("gvfs-smb"))
        );
        assert_eq!(
            missing_support("sftp", WITHOUT_GVFS)
                .unwrap()
                .english("sftp"),
            "Network locations need the gvfs package. Install it and restart Raf."
        );
        assert_eq!(
            missing_support("smb", WITHOUT_GVFS).unwrap().english("SMB"),
            "smb:// addresses need the gvfs and gvfs-smb packages. Install them and restart Raf."
        );
    }

    #[test]
    fn with_gvfs_a_missing_backend_is_named() {
        assert_eq!(
            missing_support("smb", WITH_GVFS),
            Some(Missing::Backend("gvfs-smb"))
        );
        assert_eq!(
            missing_support("mtp", WITH_GVFS).unwrap().english("mtp"),
            "mtp:// addresses need the gvfs-mtp package. Install it and restart Raf."
        );
        assert_eq!(missing_support("gopher", WITH_GVFS), Some(Missing::Unknown));
        assert_eq!(
            Missing::Unknown.english("gopher"),
            "Raf cannot open gopher:// addresses."
        );
    }

    #[test]
    fn plain_paths_are_never_unsupported() {
        assert!(unsupported(&gio::File::for_path("/tmp")).is_none());
    }

    #[test]
    fn folders_opening_on_many_threads_at_once_read_the_schemes_safely() {
        use std::sync::{Arc, Barrier};
        // Before the fix this crashed in most runs where these threads were
        // the first to ask GIO for its schemes.
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    assert!(unsupported(&gio::File::for_path("/tmp")).is_none());
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }
}
