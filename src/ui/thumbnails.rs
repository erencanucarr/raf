use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use gtk::gdk;
use gtk::gdk::subclass::prelude::*;
use gtk::gdk_pixbuf::{Colorspace, InterpType, Pixbuf, PixbufLoader};
use gtk::gio;
use gtk::glib;
use gtk::graphene;
use gtk::prelude::*;

use crate::folder::entry::{ContentType, Entry};
use crate::operations::tools;
use crate::ui::icons::icon_for;
use crate::ui::preview::{Kind, fitted, kind_for};

const SIDE: i32 = 256;
const SMALLEST_SIDE: i32 = 8;
const THREADS: u32 = 8;
const GENERATORS: usize = 4;
const TIME_LIMIT: &str = "10s";
const SETTLE_SECONDS: i64 = 2;
const SLOT_BYTES: usize = 16 * 1024;
const MEGABYTE: usize = 1024 * 1024;
const LARGEST_IMAGE: u64 = 256 * 1024 * 1024;
const DRAWN_FORMAT: gdk::MemoryFormat = gdk::MemoryFormat::B8g8r8a8Premultiplied;
const PDF_THUMBNAILER: &str = "[Thumbnailer Entry]
Exec=pdftoppm -singlefile -png -scale-to %s %i %p
MimeType=application/pdf";

static WORKERS: LazyLock<glib::ThreadPool> = LazyLock::new(|| {
    glib::ThreadPool::shared(Some(THREADS)).expect("a shared pool starts without a thread")
});
static TURNS: LazyLock<(Sender<()>, Receiver<()>)> =
    LazyLock::new(|| async_channel::bounded(GENERATORS));
static THUMBNAILERS: LazyLock<HashMap<String, Vec<String>>> = LazyLock::new(installed);
static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static RECENT: RefCell<Vec<Thumbnail>> = RefCell::default();
    static SHOWN: Cell<bool> = const { Cell::new(true) };
    static BUDGET: Cell<usize> = const { Cell::new(16 * MEGABYTE) };
    static LIVE: RefCell<Vec<glib::WeakRef<Thumbnail>>> = RefCell::default();
}

pub struct Source {
    file: gio::File,
    modified: i64,
    content_type: Arc<ContentType>,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Thumbnail {
        pub source: OnceCell<Arc<Source>>,
        pub image: glib::WeakRef<gtk::Image>,
        pub side: Cell<i32>,
        pub picture: RefCell<Option<gdk::Texture>>,
        pub load: RefCell<Option<glib::JoinHandle<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Thumbnail {
        const NAME: &'static str = "RafThumbnail";
        type Type = super::Thumbnail;
        type Interfaces = (gdk::Paintable,);
    }

    impl ObjectImpl for Thumbnail {
        fn dispose(&self) {
            if let Some(load) = self.load.take() {
                load.abort();
            }
        }
    }

    impl PaintableImpl for Thumbnail {
        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            let Some(image) = self.image.upgrade() else {
                return;
            };
            let shown = SHOWN.get();
            if shown {
                self.obj().request(width as i32 * image.scale_factor());
            }
            match &*self.picture.borrow() {
                Some(picture) if shown => draw(picture, snapshot, width, height),
                _ => icon(&image, self.obj().source(), width as i32)
                    .snapshot(snapshot, width, height),
            }
        }
    }
}

glib::wrapper! {
    pub struct Thumbnail(ObjectSubclass<imp::Thumbnail>) @implements gdk::Paintable;
}

impl Thumbnail {
    fn new(image: &gtk::Image, source: Source) -> Self {
        let thumbnail: Self = glib::Object::new();
        thumbnail.imp().image.set(Some(image));
        thumbnail.imp().source.get_or_init(|| Arc::new(source));
        LIVE.with_borrow_mut(|live| {
            if live.len() == live.capacity() {
                live.retain(|known| known.upgrade().is_some());
            }
            live.push(thumbnail.downgrade());
        });
        thumbnail
    }

    fn source(&self) -> &Arc<Source> {
        let source = self.imp().source.get();
        source.expect("thumbnails are always created with a source")
    }

    fn shows(&self, source: &Source) -> bool {
        let own = self.source();
        own.modified == source.modified && own.file.equal(&source.file)
    }

    fn recalled(&self, side: i32) -> Option<Self> {
        RECENT.with_borrow(|recent| {
            let mut known = recent.iter();
            known
                .find(|known| known.imp().side.get() >= side && known.shows(self.source()))
                .cloned()
        })
    }

    fn request(&self, side: i32) {
        if side <= self.imp().side.get() {
            return;
        }
        let known = self.recalled(side);
        self.imp().side.set(side);
        if let Some(known) = known {
            return self.keep(known.imp().picture.borrow().clone());
        }
        let load = load(self.downgrade(), Arc::downgrade(self.source()), side);
        let load = glib::spawn_future_local(load);
        if let Some(smaller) = self.imp().load.replace(Some(load)) {
            smaller.abort();
        }
    }

    fn keep(&self, picture: Option<gdk::Texture>) {
        self.imp().load.take();
        self.imp().picture.replace(picture);
        let evicted = RECENT.with_borrow_mut(|recent| {
            recent.retain(|known| !known.shows(self.source()));
            recent.push(self.clone());
            evict(recent, BUDGET.get(), Self::bytes, |old| !old.is_seen())
        });
        evicted.iter().for_each(Self::release);
    }

    fn release(&self) {
        self.imp().load.take();
        self.imp().side.set(0);
        self.imp().picture.take();
    }

    fn bytes(&self) -> usize {
        let picture = self.imp().picture.borrow();
        let pixels = picture
            .as_ref()
            .map_or(0, |picture| picture.width() * picture.height());
        SLOT_BYTES + pixels as usize * 4
    }

    fn is_seen(&self) -> bool {
        let image = self.imp().image.upgrade();
        image.is_some_and(|image| {
            image.is_mapped() && image.paintable().as_ref() == Some(self.upcast_ref())
        })
    }
}

struct Turn;

impl Turn {
    async fn wait() -> Self {
        let _ = TURNS.0.send(()).await;
        Self
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = TURNS.1.try_recv();
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(prefix: &Path) -> Self {
        let mut path = prefix.as_os_str().to_os_string();
        let number = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
        path.push(format!("-{}-{number}.png", std::process::id()));
        Self(path.into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn set_shown(shown: bool) {
    if SHOWN.replace(shown) == shown {
        return;
    }
    LIVE.with_borrow_mut(|live| {
        live.retain(|known| known.upgrade().is_some());
        live.iter()
            .filter_map(glib::WeakRef::upgrade)
            .for_each(|known| known.invalidate_contents());
    });
}

pub fn set_budget(megabytes: usize) {
    BUDGET.set(megabytes.saturating_mul(MEGABYTE));
    let evicted = RECENT.with_borrow_mut(|recent| {
        evict(recent, BUDGET.get(), Thumbnail::bytes, |old| !old.is_seen())
    });
    evicted.iter().for_each(Thumbnail::release);
}

/// Lets go of every picture kept in memory that is not on screen, and says how many went.
/// Only the memory copies go: the files in ~/.cache/thumbnails stay, so a picture comes
/// back from there when its folder is shown again.
pub fn release_unseen() -> usize {
    let mut unseen =
        RECENT.with_borrow_mut(|recent| evict(recent, 0, Thumbnail::bytes, |old| !old.is_seen()));
    // A picture keep() pushed out of RECENT for a newer copy, or one still loading, is
    // only reachable through LIVE.
    let elsewhere: Vec<Thumbnail> = LIVE.with_borrow_mut(|live| {
        live.retain(|known| known.upgrade().is_some());
        live.iter()
            .filter_map(glib::WeakRef::upgrade)
            .filter(|known| !known.is_seen() && !unseen.contains(known))
            .filter(|known| {
                known.imp().picture.borrow().is_some() || known.imp().load.borrow().is_some()
            })
            .collect()
    });
    unseen.extend(elsewhere);
    let mut dropped = 0;
    for thumbnail in unseen {
        // A load left running would keep() its picture again once it finishes.
        if let Some(load) = thumbnail.imp().load.take() {
            load.abort();
        }
        dropped += usize::from(thumbnail.imp().picture.borrow().is_some());
        thumbnail.release();
    }
    dropped
}

pub fn show(
    image: &gtk::Image,
    entry: &Entry,
    folder: Option<gio::File>,
    location: impl Fn() -> Option<gio::File>,
) -> bool {
    let content_type = entry.content_type();
    if !matches!(
        kind_for(&content_type.name, entry.is_directory(), false),
        Kind::Image | Kind::Vector | Kind::Video | Kind::Pdf
    ) {
        return false;
    }
    let Some(location) = folder
        .or_else(location)
        .filter(|location| location.is_native() && !is_remote(location))
    else {
        return false;
    };
    let source = Source {
        file: location.child(entry.file_name()),
        modified: entry.modified(),
        content_type: Arc::clone(content_type),
    };
    image.set_paintable(Some(&Thumbnail::new(image, source)));
    true
}

fn is_remote(location: &gio::File) -> bool {
    let mounts = glib::user_runtime_dir().join("gvfs");
    location.path().is_some_and(|path| path.starts_with(mounts))
}

fn evict<T>(
    slots: &mut Vec<T>,
    limit: usize,
    bytes: impl Fn(&T) -> usize,
    may_go: impl Fn(&T) -> bool,
) -> Vec<T> {
    let mut total: usize = slots.iter().map(&bytes).sum();
    let crowded_out = slots.extract_if(.., |slot| {
        let goes = total > limit && may_go(slot);
        if goes {
            total -= bytes(slot);
        }
        goes
    });
    crowded_out.collect()
}

fn icon(image: &gtk::Image, source: &Source, size: i32) -> gtk::IconPaintable {
    gtk::IconTheme::for_display(&image.display()).lookup_by_gicon(
        &icon_for(&source.content_type),
        size,
        image.scale_factor(),
        image.direction(),
        gtk::IconLookupFlags::empty(),
    )
}

fn draw(picture: &gdk::Texture, snapshot: &gdk::Snapshot, width: f64, height: f64) {
    let Some(snapshot) = snapshot.downcast_ref::<gtk::Snapshot>() else {
        return;
    };
    let (across, down) = (f64::from(picture.width()), f64::from(picture.height()));
    let scale = (width / across).min(height / down).min(1.0);
    let (across, down) = (across * scale, down * scale);
    let left = ((width - across) / 2.0).floor() as f32;
    let top = ((height - down) / 2.0).floor() as f32;
    snapshot.save();
    snapshot.translate(&graphene::Point::new(left, top));
    picture.snapshot(snapshot, across, down);
    snapshot.restore();
}

async fn load(thumbnail: glib::WeakRef<Thumbnail>, source: Weak<Source>, side: i32) {
    let modified = source.upgrade().map_or(0, |source| source.modified);
    if let Some(wait) = settling(modified, glib::real_time() / 1_000_000) {
        glib::timeout_future(wait).await;
    }
    let mut picture = run(&source, side, cached).await;
    if picture.is_none() {
        let turn = Turn::wait().await;
        if let Some(thumbnail) = thumbnail.upgrade().filter(|thumbnail| !thumbnail.is_seen()) {
            return thumbnail.release();
        }
        let work = move |source: &Source| {
            let _turn = turn;
            generated(source)
        };
        picture = run(&source, side, work).await;
    }
    if let Some(thumbnail) = thumbnail.upgrade() {
        thumbnail.keep(picture);
        thumbnail.invalidate_contents();
    }
}

fn settling(modified: i64, now: i64) -> Option<Duration> {
    let left = SETTLE_SECONDS - (now - modified);
    (1..=SETTLE_SECONDS)
        .contains(&left)
        .then(|| Duration::from_secs(left as u64))
}

async fn run(
    source: &Weak<Source>,
    side: i32,
    work: impl FnOnce(&Source) -> Option<Vec<u8>> + Send + 'static,
) -> Option<gdk::Texture> {
    let wanted = Weak::clone(source);
    let work = move || shrunk(work(&*wanted.upgrade()?)?, side);
    WORKERS.push_future(work).ok()?.await.ok()?
}

fn shrunk(png: Vec<u8>, side: i32) -> Option<gdk::Texture> {
    let picture = gdk::Texture::from_bytes(&glib::Bytes::from_owned(png)).ok()?;
    let (across, down) = (picture.width(), picture.height());
    let (width, height) = fitted(across, down, side, false);
    let straight = gdk::MemoryFormat::R8g8b8a8;
    let (pixels, stride) = downloaded(&picture, straight);
    let stride = stride as i32;
    let shrunk = Pixbuf::from_bytes(&pixels, Colorspace::Rgb, true, 8, across, down, stride)
        .scale_simple(width, height, InterpType::Bilinear)?;
    let (pixels, stride) = (shrunk.read_pixel_bytes(), shrunk.rowstride() as usize);
    let picture = gdk::MemoryTexture::new(width, height, straight, &pixels, stride);
    let (pixels, stride) = downloaded(&picture, DRAWN_FORMAT);
    Some(gdk::MemoryTexture::new(width, height, DRAWN_FORMAT, &pixels, stride).upcast())
}

fn downloaded(picture: &impl IsA<gdk::Texture>, format: gdk::MemoryFormat) -> (glib::Bytes, usize) {
    let mut downloader = gdk::TextureDownloader::new(picture);
    downloader.set_format(format);
    downloader.download_bytes()
}

fn cache_folder() -> PathBuf {
    glib::user_cache_dir().join("thumbnails")
}

fn cache_path(uri: &str) -> Option<PathBuf> {
    let name = glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri)?;
    Some(cache_folder().join("large").join(format!("{name}.png")))
}

fn modified(path: &Path) -> Option<String> {
    Some(fs::metadata(path).ok()?.mtime().to_string())
}

fn png_text<'a>(png: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    loop {
        let (length, chunk) = rest.split_first_chunk::<4>()?;
        let length = u32::from_be_bytes(*length) as usize;
        let text = chunk
            .get(4..4 + length)?
            .strip_prefix(key.as_bytes())
            .and_then(|text| text.strip_prefix(b"\0"));
        if chunk.starts_with(b"tEXt") && text.is_some() {
            return text;
        }
        rest = chunk.get(length + 8..)?;
    }
}

fn cached(source: &Source) -> Option<Vec<u8>> {
    let png = fs::read(cache_path(&source.file.uri())?).ok()?;
    let is_current = png_text(&png, "Thumb::MTime")? == modified(&source.file.path()?)?.as_bytes();
    is_current.then_some(png)
}

fn generated(source: &Source) -> Option<Vec<u8>> {
    let (path, uri) = (source.file.path()?, source.file.uri());
    if path.starts_with(cache_folder()) {
        return None;
    }
    let before = modified(&path)?;
    let options = [
        ("compression", "1"),
        ("tEXt::Thumb::URI", &uri),
        ("tEXt::Thumb::MTime", &before),
    ];
    let png = drawn(&path, &source.content_type.name)?
        .save_to_bufferv("png", &options)
        .ok()?;
    if modified(&path)? == before {
        let _ = store(&png, &cache_path(&uri)?);
    }
    Some(png)
}

fn store(png: &[u8], path: &Path) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let draft = Scratch::new(path);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&draft.0)?
        .write_all(png)?;
    fs::rename(&draft.0, path)
}

fn drawn(path: &Path, content_type: &str) -> Option<Pixbuf> {
    match kind_for(content_type, false, false) {
        Kind::Image => decoded(path, false),
        Kind::Vector => decoded(path, true),
        _ => None,
    }
    .or_else(|| from_thumbnailer(path, THUMBNAILERS.get(content_type)?))
    .filter(|picture| picture.width().max(picture.height()) >= SMALLEST_SIDE)
}

fn decoded(path: &Path, enlarge: bool) -> Option<Pixbuf> {
    let about = fs::metadata(path).ok()?;
    if !about.is_file() || about.len() > LARGEST_IMAGE {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    let loader = PixbufLoader::new();
    loader.connect_size_prepared(move |loader, width, height| {
        let (width, height) = fitted(width, height, SIDE, enlarge);
        loader.set_size(width, height);
    });
    let written = loader.write(&bytes);
    let closed = loader.close();
    written.and(closed).ok()?;
    loader.pixbuf()?.apply_embedded_orientation()
}

fn from_thumbnailer(path: &Path, command: &[String]) -> Option<Pixbuf> {
    let output = Scratch::new(&glib::user_runtime_dir().join("raf-thumbnail"));
    let words = command.iter().map(|word| expanded(word, path, &output.0));
    let finished = Command::new("timeout")
        .args(["-s", "KILL", TIME_LIMIT])
        .args(words)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    finished
        .ok()?
        .success()
        .then(|| decoded(&output.0, false))?
}

fn expanded(word: &str, path: &Path, output: &Path) -> OsString {
    let mut expanded = OsString::new();
    let mut letters = word.chars();
    while let Some(letter) = letters.next() {
        if letter != '%' {
            expanded.push(letter.encode_utf8(&mut [0; 4]));
            continue;
        }
        match letters.next() {
            Some('i') => expanded.push(path),
            Some('u') => expanded.push(gio::File::for_path(path).uri()),
            Some('o') => expanded.push(output),
            Some('p') => expanded.push(output.with_extension("")),
            Some('s') => expanded.push(SIDE.to_string()),
            Some('%') => expanded.push("%"),
            _ => {}
        }
    }
    expanded
}

fn installed() -> HashMap<String, Vec<String>> {
    let mut folders = vec![glib::user_data_dir()];
    folders.extend(glib::system_data_dirs());
    let mut paths = Vec::new();
    for folder in folders {
        let listed = fs::read_dir(folder.join("thumbnailers"));
        let mut found: Vec<PathBuf> = listed
            .into_iter()
            .flatten()
            .flatten()
            .map(|file| file.path())
            .collect();
        found.sort();
        paths.extend(found);
    }
    let texts = paths
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok());
    let mut thumbnailers = HashMap::new();
    for text in texts.chain([PDF_THUMBNAILER.to_string()]) {
        let (types, command) = parsed(&text).unwrap_or_default();
        for name in types {
            thumbnailers.entry(name).or_insert_with(|| command.clone());
        }
    }
    thumbnailers
}

fn parsed(text: &str) -> Option<(Vec<String>, Vec<String>)> {
    let file = glib::KeyFile::new();
    file.load_from_data(text, glib::KeyFileFlags::NONE).ok()?;
    let value = |key| file.string("Thumbnailer Entry", key).ok();
    let words = glib::shell_parse_argv(value("Exec")?).ok()?;
    let command: Option<Vec<String>> = words
        .into_iter()
        .map(|word| word.into_string().ok())
        .collect();
    let command = command?;
    let needed = value("TryExec");
    tools::program(&[needed.as_deref().unwrap_or(command.first()?)])?;
    let types = value("MimeType")?;
    let types = types.split_terminator(';').map(str::to_string);
    Some((types.collect(), command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::entry::sample_content_type;

    fn png(width: i32, height: i32) -> Vec<u8> {
        let stride = width as usize * 4;
        let pixels = glib::Bytes::from_owned(vec![200; stride * height as usize]);
        let format = gdk::MemoryFormat::R8g8b8a8;
        let picture = gdk::MemoryTexture::new(width, height, format, &pixels, stride);
        picture.save_to_png_bytes().to_vec()
    }

    fn chunk(name: &str, body: &str) -> Vec<u8> {
        let length = (body.len() as u32).to_be_bytes();
        [&length, name.as_bytes(), body.as_bytes(), &[0; 4]].concat()
    }

    #[test]
    fn thumbnails_are_named_as_the_freedesktop_specification_says() {
        let path = cache_path("file:///home/jens/photos/me.png").unwrap();
        assert!(path.ends_with("thumbnails/large/c6ee772d9e49320e97ec29a7eb5b1697.png"));
    }

    #[test]
    fn a_stored_thumbnail_says_which_version_it_shows() {
        let png = [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            chunk("IHDR", "thirteen byte"),
            chunk("tEXt", "Thumb::URI\0file:///a"),
            chunk("tEXt", "Thumb::MTime\x001700000000"),
        ]
        .concat();
        assert_eq!(png_text(&png, "Thumb::URI").unwrap(), b"file:///a");
        assert_eq!(png_text(&png, "Thumb::MTime").unwrap(), b"1700000000");
        assert!(png_text(&png, "Thumb::M").is_none());
        assert!(png_text(&png[..60], "Thumb::MTime").is_none());
        assert!(png_text(b"GIF89a", "Thumb::MTime").is_none());
    }

    #[test]
    fn a_thumbnailer_gets_its_arguments_without_a_shell() {
        let text = "[Thumbnailer Entry]\nTryExec=sh\nExec=sh -s %s --in=%i '%u %%' %o\nMimeType=video/mp4;video/webm;\n";
        let (types, command) = parsed(text).unwrap();
        assert_eq!(types, ["video/mp4", "video/webm"]);
        let path = Path::new("/tmp/-a $(b) 'c'.mp4");
        let words: Vec<OsString> = command
            .iter()
            .map(|word| expanded(word, path, Path::new("/run/out.png")))
            .collect();
        assert_eq!(
            words,
            [
                "sh",
                "-s",
                "256",
                "--in=/tmp/-a $(b) 'c'.mp4",
                "file:///tmp/-a%20$(b)%20'c'.mp4 %",
                "/run/out.png"
            ]
        );
        assert_eq!(
            expanded("%p%x", path, Path::new("/run/out.png")),
            "/run/out"
        );
        assert!(parsed(&text.replace("TryExec=sh", "TryExec=raf-no-such-program")).is_none());
        assert!(parsed("[Desktop Entry]\nExec=sh").is_none());
    }

    #[test]
    fn only_a_file_that_just_changed_has_to_settle() {
        assert_eq!(settling(100, 100), Some(Duration::from_secs(2)));
        assert_eq!(settling(100, 101), Some(Duration::from_secs(1)));
        assert_eq!(settling(100, 102), None);
        assert_eq!(settling(100, 90), None);
    }

    #[test]
    fn the_oldest_pictures_go_first_and_visible_ones_stay() {
        let mut slots = vec![(1, 40), (2, 40), (3, 40), (4, 40)];
        let bytes = |slot: &(i32, usize)| slot.1;
        assert!(evict(&mut slots, 160, bytes, |_| true).is_empty());
        assert_eq!(
            evict(&mut slots, 90, bytes, |slot| slot.0 != 1),
            [(2, 40), (3, 40)]
        );
        assert_eq!(slots, [(1, 40), (4, 40)]);
        assert!(evict(&mut slots, 0, bytes, |_| false).is_empty());
    }

    #[test]
    fn releasing_empties_the_memory_cache() {
        let pixels = glib::Bytes::from_owned(vec![0u8; 64 * 64 * 4]);
        let picture = gdk::MemoryTexture::new(64, 64, gdk::MemoryFormat::R8g8b8a8, &pixels, 64 * 4);
        let kept: Vec<Thumbnail> = (0..4)
            .map(|n| {
                let thumbnail: Thumbnail = glib::Object::new();
                LIVE.with_borrow_mut(|live| live.push(thumbnail.downgrade()));
                thumbnail.imp().source.get_or_init(|| {
                    Arc::new(Source {
                        file: gio::File::for_path(format!("/tmp/{n}.png")),
                        modified: 0,
                        content_type: sample_content_type("image/png"),
                    })
                });
                thumbnail.imp().side.set(64);
                thumbnail.keep(Some(picture.clone().upcast()));
                thumbnail
            })
            .collect();
        let replaced = RECENT.with_borrow_mut(|recent| recent.remove(3));
        assert!(replaced.imp().picture.borrow().is_some());
        assert_eq!(RECENT.with_borrow(Vec::len), 3);

        assert_eq!(release_unseen(), 4, "also the copy only LIVE knows");
        assert_eq!(RECENT.with_borrow(Vec::len), 0);
        for thumbnail in &kept {
            assert!(thumbnail.imp().picture.borrow().is_none());
            assert_eq!(thumbnail.imp().side.get(), 0, "asks again when drawn");
        }
        assert_eq!(release_unseen(), 0);
    }

    #[test]
    fn pictures_are_shrunk_but_never_enlarged() {
        let size = |picture: gdk::Texture| (picture.width(), picture.height());
        assert_eq!(size(shrunk(png(256, 128), 64).unwrap()), (64, 32));
        assert_eq!(size(shrunk(png(24, 12), 64).unwrap()), (24, 12));
        assert!(shrunk(b"no picture".to_vec(), 64).is_none());
    }

    #[test]
    fn a_thumbnail_is_stored_whole_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("large/a.png");
        store(b"old", &path).unwrap();
        store(b"new", &path).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_picture_nobody_waits_for_is_not_made() {
        let source = Arc::new(Source {
            file: gio::File::for_path("/tmp/a.png"),
            modified: 0,
            content_type: sample_content_type("image/png"),
        });
        let wanted = Arc::downgrade(&source);
        drop(source);
        let made = glib::MainContext::new().block_on(run(&wanted, 64, |_| panic!("made anyway")));
        assert!(made.is_none());
    }
}
