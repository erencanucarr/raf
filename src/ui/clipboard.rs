use gtk::gdk;
use gtk::gio;
use gtk::glib;
use std::cell::{Cell, RefCell};

use gtk::prelude::*;

const GNOME: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";
const URI_LIST: &str = "text/uri-list";
const PLAIN: &str = "text/plain;charset=utf-8";

thread_local! {
    static HOLD: RefCell<Option<gio::ApplicationHoldGuard>> = const { RefCell::new(None) };
    static WATCHED: Cell<bool> = const { Cell::new(false) };
}

fn hold_while_owned(clipboard: &gdk::Clipboard) {
    if !WATCHED.replace(true) {
        clipboard.connect_changed(|clipboard| {
            if !clipboard.is_local() {
                let released = HOLD.with_borrow_mut(Option::take);
                drop(released);
            }
        });
    }
    if let Some(application) = gio::Application::default() {
        let previous = HOLD.with_borrow_mut(|hold| hold.replace(application.hold()));
        drop(previous);
    }
}

pub fn gnome_payload(files: &[gio::File], cut: bool) -> String {
    let mut text = String::from(if cut { "cut" } else { "copy" });
    for file in files {
        text.push('\n');
        text.push_str(&file.uri());
    }
    text
}

pub fn uri_list(files: &[gio::File]) -> String {
    files
        .iter()
        .map(|file| format!("{}\r\n", file.uri()))
        .collect()
}

pub fn parse_gnome(text: &str) -> Option<(Vec<gio::File>, bool)> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let cut = match lines.next()? {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let files: Vec<gio::File> = lines.map(gio::File::for_uri).collect();
    (!files.is_empty()).then_some((files, cut))
}

pub fn parse_uri_list(text: &str) -> Vec<gio::File> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(gio::File::for_uri)
        .collect()
}

pub fn put(clipboard: &gdk::Clipboard, files: &[gio::File], cut: bool) {
    let bytes = |text: String| glib::Bytes::from_owned(text.into_bytes());
    let mut providers = vec![
        gdk::ContentProvider::for_bytes(GNOME, &bytes(gnome_payload(files, cut))),
        gdk::ContentProvider::for_bytes(URI_LIST, &bytes(uri_list(files))),
        gdk::ContentProvider::for_bytes(PLAIN, &bytes(path_text(files))),
    ];
    if cut {
        providers.push(gdk::ContentProvider::for_bytes(
            KDE_CUT,
            &bytes("1".to_string()),
        ));
    }
    if clipboard
        .set_content(Some(&gdk::ContentProvider::new_union(&providers)))
        .is_ok()
    {
        hold_while_owned(clipboard);
    }
}

pub fn path_text(files: &[gio::File]) -> String {
    files
        .iter()
        .map(|file| {
            file.path()
                .map_or_else(|| file.uri().to_string(), |path| path.display().to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn put_text(clipboard: &gdk::Clipboard, text: &str) {
    clipboard.set_text(text);
    hold_while_owned(clipboard);
}

async fn read(clipboard: &gdk::Clipboard, mime: &str) -> Option<String> {
    let (stream, _) = clipboard
        .read_future(&[mime], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let sink = gio::MemoryOutputStream::new_resizable();
    sink.splice_future(
        &stream,
        gio::OutputStreamSpliceFlags::CLOSE_SOURCE | gio::OutputStreamSpliceFlags::CLOSE_TARGET,
        glib::Priority::DEFAULT,
    )
    .await
    .ok()?;
    let data = sink.steal_as_bytes();
    Some(String::from_utf8_lossy(&data).into_owned())
}

pub async fn take(clipboard: &gdk::Clipboard) -> Option<(Vec<gio::File>, bool)> {
    let formats = clipboard.formats();
    if formats.contain_mime_type(GNOME)
        && let Some(found) = read(clipboard, GNOME)
            .await
            .as_deref()
            .and_then(parse_gnome)
    {
        return Some(found);
    }
    if formats.contain_mime_type(URI_LIST) {
        let files = parse_uri_list(&read(clipboard, URI_LIST).await?);
        if files.is_empty() {
            return None;
        }
        let cut = formats.contain_mime_type(KDE_CUT)
            && read(clipboard, KDE_CUT).await.as_deref().map(str::trim) == Some("1");
        return Some((files, cut));
    }
    None
}

pub fn holds_files(clipboard: &gdk::Clipboard) -> bool {
    let formats = clipboard.formats();
    formats.contain_mime_type(GNOME) || formats.contain_mime_type(URI_LIST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_round_trip() {
        let files = vec![
            gio::File::for_path("/tmp/a b.txt"),
            gio::File::for_path("/tmp/ç.png"),
        ];
        let (back, cut) = parse_gnome(&gnome_payload(&files, true)).unwrap();
        assert!(cut);
        assert_eq!(back.len(), 2);
        assert!(back[0].equal(&files[0]) && back[1].equal(&files[1]));
        let (_, cut) = parse_gnome(&gnome_payload(&files, false)).unwrap();
        assert!(!cut);
        let listed = parse_uri_list(&format!("# comment\r\n{}", uri_list(&files)));
        assert_eq!(listed.len(), 2);
        assert!(listed[1].equal(&files[1]));
    }

    #[test]
    fn paths_are_local_paths_or_uris_one_per_line() {
        let files = [
            gio::File::for_path("/tmp/a b.txt"),
            gio::File::for_uri("sftp://host/srv/c.txt"),
        ];
        assert_eq!(path_text(&files), "/tmp/a b.txt\nsftp://host/srv/c.txt");
    }

    #[test]
    fn unknown_or_empty_payloads_are_refused() {
        assert!(parse_gnome("move\nfile:///tmp/a").is_none());
        assert!(parse_gnome("copy\n").is_none());
        assert!(parse_gnome("").is_none());
        assert!(parse_uri_list("\r\n# only a comment\r\n").is_empty());
    }
}
