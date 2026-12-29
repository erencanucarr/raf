use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use gtk::gdk;
use gtk::gdk_pixbuf;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::folder::entry::ContentType;
use crate::locale::{fill, tr, tr_n};
use crate::operations::tools;
use crate::ui::icons::icon_for;

pub const TEXT_LIMIT: usize = 256 * 1024;
const SNIFF_LIMIT: usize = 8 * 1024;
const LARGEST_SIDE: i32 = 4096;
const VECTOR_SIDE: i32 = 1600;
const PAGE_SIDE: &str = "1600";
const COUNT_LIMIT: u64 = 100_000;
const READ_CHUNK: usize = 64 * 1024;
const ICON_SIZE: i32 = 128;
const ANIMATION_SIDE: i32 = 1600;
const ANIMATION_FRAMES: usize = 400;
const ANIMATION_BYTES: f64 = 192.0 * 1024.0 * 1024.0;
const ANIMATION_FILE: usize = 64 * 1024 * 1024;
const SHORTEST_DELAY: u32 = 20;
const DEFAULT_DELAY: u32 = 100;

static NEXT_PAGE: AtomicU64 = AtomicU64::new(0);

const TEXT_TYPES: &[&str] = &[
    "application/json",
    "application/ld+json",
    "application/xml",
    "application/javascript",
    "application/ecmascript",
    "application/x-shellscript",
    "application/x-sh",
    "application/toml",
    "application/x-yaml",
    "application/yaml",
    "application/sql",
    "application/x-desktop",
    "application/x-perl",
    "application/x-python",
    "application/x-ruby",
    "application/x-php",
    "application/x-awk",
    "application/x-m4",
    "application/x-subrip",
    "application/x-troff-man",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Image,
    Vector,
    Video,
    Audio,
    Pdf,
    Text,
    Unknown,
    Other,
}

pub fn kind_for(content_type: &str, is_directory: bool, inherits_text: bool) -> Kind {
    if is_directory || content_type == "inode/directory" {
        return Kind::Folder;
    }
    match content_type {
        "image/svg+xml" | "image/svg+xml-compressed" => return Kind::Vector,
        "application/pdf" => return Kind::Pdf,
        "application/ogg" => return Kind::Audio,
        "application/octet-stream" => return Kind::Unknown,
        _ => {}
    }
    if content_type.starts_with("image/") {
        Kind::Image
    } else if content_type.starts_with("video/") {
        Kind::Video
    } else if content_type.starts_with("audio/") {
        Kind::Audio
    } else if content_type.starts_with("text/")
        || inherits_text
        || TEXT_TYPES.contains(&content_type)
    {
        Kind::Text
    } else {
        Kind::Other
    }
}

pub fn text_from(bytes: &[u8], limit: usize, strict: bool) -> Option<(String, bool)> {
    let truncated = bytes.len() > limit;
    let kept = &bytes[..bytes.len().min(limit)];
    if kept[..kept.len().min(SNIFF_LIMIT)].contains(&0) {
        return None;
    }
    let kept = match std::str::from_utf8(kept) {
        Ok(_) => kept,
        Err(error) if error.error_len().is_none() => &kept[..error.valid_up_to()],
        Err(_) if strict => return None,
        Err(_) => kept,
    };
    if strict && kept.is_empty() {
        return None;
    }
    Some((String::from_utf8_lossy(kept).into_owned(), truncated))
}

pub fn fitted(width: i32, height: i32, largest: i32, enlarge: bool) -> (i32, i32) {
    let side = width.max(height);
    if side <= 0 || side == largest || (side < largest && !enlarge) {
        return (width, height);
    }
    let scale = f64::from(largest) / f64::from(side);
    let scaled = |length: i32| ((f64::from(length) * scale).round() as i32).max(1);
    (scaled(width), scaled(height))
}

#[derive(Clone)]
pub struct Item {
    pub file: gio::File,
    pub name: String,
    pub is_directory: bool,
    pub content_type: Arc<ContentType>,
    pub size: u64,
    pub modified: i64,
}

pub trait Source {
    fn count(&self) -> u32;
    fn item(&self, position: u32) -> Option<Item>;
    fn select(&self, position: u32);
    fn open(&self, position: u32);
}

pub type Keys = Vec<(gdk::Key, gdk::ModifierType)>;

struct Decoded {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    pixels: glib::Bytes,
    original: (i32, i32),
    frames: Vec<Frame>,
}

struct Frame {
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    pixels: glib::Bytes,
    delay: u32,
}

#[derive(Default)]
struct Summary {
    folders: u64,
    files: u64,
    bytes: u64,
    complete: bool,
}

struct Load {
    cancellable: gio::Cancellable,
    task: glib::JoinHandle<()>,
}

struct Leftover {
    process: gio::Subprocess,
    output: PathBuf,
}

impl Drop for Leftover {
    fn drop(&mut self) {
        self.process.force_exit();
        let _ = std::fs::remove_file(&self.output);
    }
}

struct Preview {
    window: gtk::Window,
    name: gtk::Label,
    info: gtk::Label,
    body: gtk::Box,
    source: Box<dyn Source>,
    keys: Keys,
    position: Cell<u32>,
    generation: Cell<u64>,
    current: RefCell<Option<Item>>,
    load: RefCell<Option<Load>>,
    media: RefCell<Option<gtk::MediaFile>>,
    animation: RefCell<Option<glib::SourceId>>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.add_css_class(class);
    label
}

fn reason(error: &glib::Error) -> String {
    error.message().to_string()
}

pub fn short_reason(message: &str) -> String {
    let first = message.lines().next().unwrap_or_default();
    let tail = first
        .rsplit_once(": ")
        .map_or(first, |(_, tail)| tail)
        .trim();
    if tail.is_empty() { first.trim() } else { tail }.to_string()
}

fn modified_text(modified: i64) -> String {
    glib::DateTime::from_unix_local(modified)
        .and_then(|moment| moment.format("%Y-%m-%d %H:%M"))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

fn info_line(item: &Item, dimensions: Option<(i32, i32)>) -> String {
    let mut parts = vec![item.content_type.description.to_string()];
    if !item.is_directory {
        parts.push(glib::format_size(item.size).to_string());
    }
    if let Some((width, height)) = dimensions {
        parts.push(format!("{width} × {height}"));
    }
    parts.join(" · ")
}

fn decode(
    file: &gio::File,
    enlarge: bool,
    cancellable: &gio::Cancellable,
) -> Result<Decoded, String> {
    let stream = file
        .read(Some(cancellable))
        .map_err(|error| reason(&error))?;
    let loader = gdk_pixbuf::PixbufLoader::new();
    let original = Rc::new(Cell::new((0, 0)));
    let seen = Rc::clone(&original);
    loader.connect_size_prepared(move |loader, width, height| {
        seen.set((width, height));
        let largest = if enlarge { VECTOR_SIDE } else { LARGEST_SIDE };
        let wanted = fitted(width, height, largest, enlarge);
        if wanted != (width, height) {
            loader.set_size(wanted.0, wanted.1);
        }
    });
    let mut kept: Option<Vec<u8>> = (!enlarge).then(Vec::new);
    loop {
        let chunk = stream
            .read_bytes(READ_CHUNK, Some(cancellable))
            .map_err(|error| reason(&error))?;
        if chunk.is_empty() {
            break;
        }
        if let Some(bytes) = kept.as_mut() {
            let starts = bytes.is_empty();
            bytes.extend_from_slice(&chunk);
            if (starts && !may_animate(bytes)) || bytes.len() > ANIMATION_FILE {
                kept = None;
            }
        }
        if let Err(error) = loader.write_bytes(&chunk) {
            let _ = loader.close();
            return Err(reason(&error));
        }
    }
    loader.close().map_err(|error| reason(&error))?;
    let animation = loader
        .animation()
        .filter(|animation| !animation.is_static_image());
    let pixbuf = animation
        .as_ref()
        .and_then(first_frame)
        .or_else(|| loader.pixbuf())
        .ok_or_else(|| tr("The image is empty.").to_string())?;
    let mut decoded = Decoded {
        width: pixbuf.width(),
        height: pixbuf.height(),
        stride: usize::try_from(pixbuf.rowstride()).unwrap_or_default(),
        alpha: pixbuf.has_alpha(),
        pixels: pixbuf.read_pixel_bytes(),
        original: original.get(),
        frames: Vec::new(),
    };
    let (width, height) = decoded.original;
    if width.max(height) <= LARGEST_SIDE {
        decoded.frames = kept
            .as_deref()
            .and_then(frame_count)
            .zip(animation)
            .map(|(count, animation)| frames_of(&animation, count, cancellable))
            .unwrap_or_default();
    }
    Ok(decoded)
}

fn first_frame(animation: &gdk_pixbuf::PixbufAnimation) -> Option<gdk_pixbuf::Pixbuf> {
    let shown = animation
        .iter(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1)))
        .pixbuf();
    let (width, height) = fitted(shown.width(), shown.height(), LARGEST_SIDE, false);
    if (width, height) == (shown.width(), shown.height()) {
        Some(shown)
    } else {
        shown.scale_simple(width, height, gdk_pixbuf::InterpType::Bilinear)
    }
}

fn frames_of(
    animation: &gdk_pixbuf::PixbufAnimation,
    count: usize,
    cancellable: &gio::Cancellable,
) -> Vec<Frame> {
    if animation.is_static_image() {
        return Vec::new();
    }
    let Some((width, height)) = animation_size(animation.width(), animation.height(), count) else {
        return Vec::new();
    };
    let mut moment = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    let frames = animation.iter(Some(moment));
    let mut decoded = Vec::with_capacity(count);
    for _ in 0..count {
        if cancellable.is_cancelled() {
            return Vec::new();
        }
        let shown = frames.pixbuf();
        let scaled = if (shown.width(), shown.height()) == (width, height) {
            Some(shown)
        } else {
            shown.scale_simple(width, height, gdk_pixbuf::InterpType::Bilinear)
        };
        let Some(scaled) = scaled else {
            return Vec::new();
        };
        let held = frames
            .delay_time()
            .map(|delay| u32::try_from(delay.as_millis()).unwrap_or(u32::MAX));
        decoded.push(Frame {
            width,
            height,
            stride: usize::try_from(scaled.rowstride()).unwrap_or_default(),
            alpha: scaled.has_alpha(),
            pixels: scaled.read_pixel_bytes(),
            delay: frame_delay(held),
        });
        let Some(held) = held else {
            break;
        };
        moment += Duration::from_millis(u64::from(held));
        frames.advance(moment + Duration::from_millis(1));
    }
    if decoded.len() > 1 {
        decoded
    } else {
        Vec::new()
    }
}

fn may_animate(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF8") || bytes.starts_with(b"RIFF")
}

fn skip_blocks(bytes: &[u8], mut position: usize) -> Option<usize> {
    loop {
        let size = usize::from(*bytes.get(position)?);
        position += 1;
        if size == 0 {
            return Some(position);
        }
        position += size;
    }
}

fn colour_table(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3 << ((packed & 7) + 1)
    }
}

fn gif_frames(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a") {
        return None;
    }
    let mut position = 13 + colour_table(*bytes.get(10)?);
    let mut count = 0;
    loop {
        let next = match bytes.get(position) {
            Some(0x2c) => {
                let after = bytes
                    .get(position + 9)
                    .map(|packed| position + 11 + colour_table(*packed))
                    .and_then(|data| skip_blocks(bytes, data));
                count += usize::from(after.is_some());
                after
            }
            Some(0x21) => skip_blocks(bytes, position + 2),
            _ => None,
        };
        match next {
            Some(after) => position = after,
            None => break,
        }
    }
    Some(count)
}

fn webp_frames(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut position = 12;
    let mut count = 0;
    while let Some(header) = bytes.get(position..position + 8) {
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if &header[..4] == b"ANMF" {
            count += 1;
        }
        let size = usize::try_from(size).ok()?;
        position += 8 + size + size % 2;
    }
    Some(count)
}

pub fn frame_count(bytes: &[u8]) -> Option<usize> {
    gif_frames(bytes)
        .or_else(|| webp_frames(bytes))
        .filter(|count| *count > 1)
}

pub fn frame_delay(delay: Option<u32>) -> u32 {
    match delay {
        Some(delay) if delay >= SHORTEST_DELAY => delay,
        _ => DEFAULT_DELAY,
    }
}

pub fn animation_size(width: i32, height: i32, frames: usize) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 || width.max(height) > LARGEST_SIDE || frames > ANIMATION_FRAMES {
        return None;
    }
    let (width, height) = fitted(width, height, ANIMATION_SIDE, false);
    let needed = f64::from(width) * f64::from(height) * 4.0 * frames as f64;
    if needed <= ANIMATION_BYTES {
        return Some((width, height));
    }
    let scale = (ANIMATION_BYTES / needed).sqrt();
    let shrink = |length: i32| ((f64::from(length) * scale).floor() as i32).max(1);
    Some((shrink(width), shrink(height)))
}

fn frame_texture(frame: &Frame) -> gdk::Texture {
    let format = if frame.alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        frame.width,
        frame.height,
        format,
        &frame.pixels,
        frame.stride,
    )
    .upcast()
}

fn texture(decoded: &Decoded) -> gdk::Texture {
    let format = if decoded.alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        decoded.width,
        decoded.height,
        format,
        &decoded.pixels,
        decoded.stride,
    )
    .upcast()
}

fn read_start(
    file: &gio::File,
    limit: usize,
    cancellable: &gio::Cancellable,
) -> Result<Vec<u8>, String> {
    let stream = file
        .read(Some(cancellable))
        .map_err(|error| reason(&error))?;
    let mut bytes = Vec::new();
    while bytes.len() <= limit {
        let chunk = stream
            .read_bytes(READ_CHUNK, Some(cancellable))
            .map_err(|error| reason(&error))?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn count(folder: &gio::File, cancellable: &gio::Cancellable) -> Result<Summary, String> {
    let mut summary = Summary {
        complete: true,
        ..Summary::default()
    };
    let mut pending = vec![(folder.clone(), true)];
    let mut seen = 0;
    while let Some((next, direct)) = pending.pop() {
        if cancellable.is_cancelled() {
            break;
        }
        let children = match next.enumerate_children(
            "standard::type,standard::size",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancellable),
        ) {
            Ok(children) => children,
            Err(error) if direct => return Err(reason(&error)),
            Err(_) => continue,
        };
        while let Ok(Some(info)) = children.next_file(Some(cancellable)) {
            seen += 1;
            if seen > COUNT_LIMIT {
                summary.complete = false;
                return Ok(summary);
            }
            let is_folder = info.file_type() == gio::FileType::Directory;
            if direct {
                if is_folder {
                    summary.folders += 1;
                } else {
                    summary.files += 1;
                }
            }
            if is_folder {
                pending.push((next.child(info.name()), false));
            } else {
                summary.bytes += u64::try_from(info.size()).unwrap_or_default();
            }
        }
    }
    Ok(summary)
}

async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    gio::spawn_blocking(work).await.ok()
}

fn centered(child: &impl IsA<gtk::Widget>) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_valign(gtk::Align::Center);
    holder.set_halign(gtk::Align::Center);
    holder.set_vexpand(true);
    holder.set_hexpand(true);
    holder.append(child);
    holder
}

pub fn show(parent: Option<&gtk::Window>, source: Box<dyn Source>, position: u32, keys: Keys) {
    let window = gtk::Window::new();
    window.set_transient_for(parent);
    window.set_modal(true);
    window.set_destroy_with_parent(true);
    crate::ui::blur::register(&window);
    window.add_css_class("raf-preview");
    let (width, height) = parent.map_or((900, 700), |parent| (parent.width(), parent.height()));
    window.set_default_size(
        (f64::from(width) * 0.8).round().max(480.0) as i32,
        (f64::from(height) * 0.85).round().max(360.0) as i32,
    );

    let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    header.add_css_class("raf-preview-header");
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 2);
    titles.set_hexpand(true);
    titles.set_valign(gtk::Align::Center);
    let name = label("", "raf-preview-name");
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    let info = label("", "raf-preview-info");
    info.set_xalign(0.0);
    info.set_ellipsize(gtk::pango::EllipsizeMode::End);
    titles.append(&name);
    titles.append(&info);
    header.append(&titles);
    let open = gtk::Button::with_label(tr("Open"));
    open.add_css_class("raf-pref-primary");
    open.set_valign(gtk::Align::Center);
    open.set_focus_on_click(false);
    header.append(&open);
    layout.append(&header);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    body.add_css_class("raf-preview-body");
    body.set_vexpand(true);
    layout.append(&body);
    window.set_child(Some(&layout));

    let preview = Rc::new(Preview {
        window: window.clone(),
        name,
        info,
        body,
        source,
        keys,
        position: Cell::new(position),
        generation: Cell::new(0),
        current: RefCell::default(),
        load: RefCell::default(),
        media: RefCell::default(),
        animation: RefCell::default(),
    });

    let weak = Rc::downgrade(&preview);
    open.connect_clicked(move |_| {
        if let Some(preview) = weak.upgrade() {
            preview.open();
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&preview);
    keys.connect_key_pressed(move |_, key, _, modifiers| match weak.upgrade() {
        Some(preview) => preview.handle_key(key, modifiers),
        None => glib::Propagation::Proceed,
    });
    window.add_controller(keys);
    let holding = Rc::clone(&preview);
    window.connect_close_request(move |_| {
        holding.stop();
        holding.current.replace(None);
        glib::Propagation::Proceed
    });

    preview.show_item(position);
    window.present();
    gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
}

impl Preview {
    fn handle_key(
        self: &Rc<Self>,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let held = modifiers
            & (gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::SHIFT_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK
                | gdk::ModifierType::META_MASK);
        let closes = self
            .keys
            .iter()
            .any(|(bound, mask)| bound.to_lower() == key.to_lower() && *mask == held);
        if key == gdk::Key::Escape || closes {
            self.window.close();
            return glib::Propagation::Stop;
        }
        if !held.is_empty() {
            return glib::Propagation::Proceed;
        }
        match key {
            gdk::Key::Left | gdk::Key::Up | gdk::Key::KP_Left | gdk::Key::KP_Up => self.step(-1),
            gdk::Key::Right | gdk::Key::Down | gdk::Key::KP_Right | gdk::Key::KP_Down => {
                self.step(1)
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => self.open(),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    }

    fn step(self: &Rc<Self>, delta: i64) {
        let next = i64::from(self.position.get()) + delta;
        let Ok(next) = u32::try_from(next) else {
            return;
        };
        if next >= self.source.count() {
            return;
        }
        self.source.select(next);
        self.show_item(next);
    }

    fn open(&self) {
        let position = self.position.get();
        self.window.close();
        self.source.open(position);
    }

    fn stop(&self) {
        if let Some(source) = self.animation.take() {
            source.remove();
        }
        if let Some(load) = self.load.take() {
            load.cancellable.cancel();
            load.task.abort();
        }
        if let Some(media) = self.media.take() {
            media.set_playing(false);
            glib::idle_add_local_once(move || drop(media));
        }
    }

    fn clear(&self) {
        while let Some(child) = self.body.first_child() {
            self.body.remove(&child);
        }
    }

    fn place(&self, child: &impl IsA<gtk::Widget>) {
        self.clear();
        self.body.append(child);
    }

    fn waiting(&self) {
        let spinner = gtk::Spinner::new();
        spinner.set_size_request(32, 32);
        spinner.start();
        self.place(&centered(&spinner));
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation.get() == generation
    }

    fn run<F: Future<Output = ()> + 'static>(
        self: &Rc<Self>,
        make: impl FnOnce(Rc<Self>, gio::Cancellable, u64) -> F,
    ) {
        let cancellable = gio::Cancellable::new();
        let generation = self.generation.get();
        let task = glib::spawn_future_local(make(Rc::clone(self), cancellable.clone(), generation));
        self.load.replace(Some(Load { cancellable, task }));
    }

    fn show_item(self: &Rc<Self>, position: u32) {
        self.stop();
        self.position.set(position);
        let Some(item) = self.source.item(position) else {
            self.window.close();
            return;
        };
        self.generation.set(self.generation.get() + 1);
        self.name.set_text(&item.name);
        self.window.set_title(Some(&item.name));
        self.info.set_text(&info_line(&item, None));
        self.current.replace(Some(item.clone()));
        let type_name = item.content_type.name.as_ref();
        let inherits_text = gio::content_type_is_a(type_name, "text/plain");
        match kind_for(type_name, item.is_directory, inherits_text) {
            Kind::Folder => self.show_folder(item),
            Kind::Image => self.show_image(item, false),
            Kind::Vector => self.show_image(item, true),
            Kind::Pdf => self.show_pdf(item),
            Kind::Video => self.show_media(item, true),
            Kind::Audio => self.show_media(item, false),
            Kind::Text => self.show_text(item, false),
            Kind::Unknown => self.show_text(item, true),
            Kind::Other => self.show_generic(&item, None),
        }
    }

    fn show_generic(&self, item: &Item, note: Option<String>) {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("raf-preview-card");
        let icon = gtk::Image::from_gicon(&icon_for(&item.content_type));
        icon.set_pixel_size(ICON_SIZE);
        column.append(&icon);
        let title = label(&item.name, "raf-preview-big");
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_justify(gtk::Justification::Center);
        title.set_max_width_chars(48);
        column.append(&title);
        let facts = gtk::Grid::new();
        facts.set_column_spacing(16);
        facts.set_row_spacing(6);
        facts.set_halign(gtk::Align::Center);
        let mut rows = vec![(tr("Type"), item.content_type.description.to_string())];
        if !item.is_directory {
            rows.push((tr("Size"), glib::format_size(item.size).to_string()));
        }
        rows.push((tr("Modified"), modified_text(item.modified)));
        for (row, (name, value)) in rows.into_iter().enumerate() {
            let row = i32::try_from(row).unwrap_or_default();
            let name = label(name, "raf-preview-fact");
            name.set_xalign(1.0);
            let value = label(&value, "raf-preview-value");
            value.set_xalign(0.0);
            value.set_selectable(true);
            facts.attach(&name, 0, row, 1, 1);
            facts.attach(&value, 1, row, 1, 1);
        }
        column.append(&facts);
        if let Some(note) = note {
            let note = label(&note, "raf-preview-note");
            note.set_wrap(true);
            note.set_justify(gtk::Justification::Center);
            note.set_max_width_chars(60);
            column.append(&note);
        }
        self.place(&centered(&column));
    }

    fn fall_back(&self, generation: u64, note: String) {
        if !self.is_current(generation) {
            return;
        }
        let item = self.current.borrow().clone();
        if let Some(item) = item {
            self.show_generic(&item, (!note.is_empty()).then_some(note));
        }
    }

    fn show_picture(self: &Rc<Self>, item: &Item, decoded: &Decoded, dimensions: bool) {
        let picture = gtk::Picture::for_paintable(&texture(decoded));
        picture.set_content_fit(gtk::ContentFit::ScaleDown);
        picture.set_can_shrink(true);
        picture.set_hexpand(true);
        picture.set_vexpand(true);
        self.place(&picture);
        if dimensions && decoded.original.0 > 0 {
            self.info.set_text(&info_line(item, Some(decoded.original)));
        }
        if decoded.frames.len() > 1 {
            let frames: Rc<Vec<(gdk::Texture, u32)>> = Rc::new(
                decoded
                    .frames
                    .iter()
                    .map(|frame| (frame_texture(frame), frame.delay))
                    .collect(),
            );
            picture.set_paintable(Some(&frames[0].0));
            self.animate(picture, frames, 0);
        }
    }

    fn animate(
        self: &Rc<Self>,
        picture: gtk::Picture,
        frames: Rc<Vec<(gdk::Texture, u32)>>,
        shown: usize,
    ) {
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        let delay = Duration::from_millis(u64::from(frames[shown].1));
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(preview) = weak.upgrade() else {
                return;
            };
            preview.animation.replace(None);
            if !preview.is_current(generation) {
                return;
            }
            let next = (shown + 1) % frames.len();
            picture.set_paintable(Some(&frames[next].0));
            preview.animate(picture, frames, next);
        });
        self.animation.replace(Some(source));
    }

    fn show_image(self: &Rc<Self>, item: Item, vector: bool) {
        self.waiting();
        self.run(move |preview, cancellable, generation| async move {
            let file = item.file.clone();
            let decoded = off_thread(move || decode(&file, vector, &cancellable)).await;
            if !preview.is_current(generation) {
                return;
            }
            match decoded {
                Some(Ok(decoded)) => preview.show_picture(&item, &decoded, true),
                Some(Err(error)) => preview.fall_back(
                    generation,
                    fill(tr("Cannot show it: {reason}"), &[("reason", &error)]),
                ),
                None => preview.fall_back(generation, String::new()),
            }
        });
    }

    fn show_pdf(self: &Rc<Self>, item: Item) {
        let (Some(program), Some(input)) = (tools::program(tools::PDFTOPPM), item.file.path())
        else {
            self.show_generic(
                &item,
                Some(tr("Install poppler-utils to see the first page.").to_string()),
            );
            return;
        };
        let prefix = glib::tmp_dir().join(format!(
            "raf-preview-{}-{}",
            std::process::id(),
            NEXT_PAGE.fetch_add(1, Ordering::Relaxed)
        ));
        let output = prefix.with_extension("png");
        let arguments: Vec<OsString> = vec![
            program.into(),
            "-f".into(),
            "1".into(),
            "-l".into(),
            "1".into(),
            "-singlefile".into(),
            "-png".into(),
            "-scale-to".into(),
            PAGE_SIDE.into(),
            input.into(),
            prefix.into(),
        ];
        let arguments: Vec<&std::ffi::OsStr> = arguments.iter().map(OsString::as_os_str).collect();
        let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
        let process = match gio::Subprocess::newv(&arguments, flags) {
            Ok(process) => process,
            Err(error) => {
                self.show_generic(
                    &item,
                    Some(fill(
                        tr("Cannot show it: {reason}"),
                        &[("reason", &reason(&error))],
                    )),
                );
                return;
            }
        };
        self.waiting();
        self.run(move |preview, cancellable, generation| async move {
            let leftover = Leftover {
                process: process.clone(),
                output: output.clone(),
            };
            let finished = process.wait_check_future().await;
            if !preview.is_current(generation) {
                return;
            }
            if let Err(error) = finished {
                preview.fall_back(
                    generation,
                    fill(
                        tr("Cannot show it: {reason}"),
                        &[("reason", &reason(&error))],
                    ),
                );
                return;
            }
            let page = gio::File::for_path(&output);
            let decoded = off_thread(move || decode(&page, false, &cancellable)).await;
            drop(leftover);
            if !preview.is_current(generation) {
                return;
            }
            match decoded {
                Some(Ok(decoded)) => preview.show_picture(&item, &decoded, false),
                Some(Err(error)) => preview.fall_back(
                    generation,
                    fill(tr("Cannot show it: {reason}"), &[("reason", &error)]),
                ),
                None => preview.fall_back(generation, String::new()),
            }
        });
    }

    fn show_media(self: &Rc<Self>, item: Item, video: bool) {
        let media = gtk::MediaFile::for_file(&item.file);
        if let Some(error) = media.error() {
            self.show_generic(
                &item,
                Some(fill(
                    tr("Cannot play it: {reason}"),
                    &[("reason", &short_reason(error.message()))],
                )),
            );
            return;
        }
        let generation = self.generation.get();
        let weak = Rc::downgrade(self);
        media.connect_notify_local(Some("error"), move |media, _| {
            let (Some(preview), Some(error)) = (weak.upgrade(), media.error()) else {
                return;
            };
            if !preview.is_current(generation) {
                return;
            }
            let failed = media.clone();
            glib::idle_add_local_once(move || drop(failed));
            if let Some(playing) = preview.media.take() {
                glib::idle_add_local_once(move || drop(playing));
            }
            preview.fall_back(
                generation,
                fill(
                    tr("Cannot play it: {reason}"),
                    &[("reason", &short_reason(error.message()))],
                ),
            );
        });
        if video {
            let player = gtk::Video::new();
            player.set_media_stream(Some(&media));
            player.set_hexpand(true);
            player.set_vexpand(true);
            self.place(&player);
            media.play();
        } else {
            let column = gtk::Box::new(gtk::Orientation::Vertical, 24);
            let icon = gtk::Image::from_gicon(&icon_for(&item.content_type));
            icon.set_pixel_size(ICON_SIZE);
            column.append(&icon);
            let controls = gtk::MediaControls::new(Some(&media));
            controls.set_size_request(360, -1);
            column.append(&controls);
            self.place(&centered(&column));
        }
        self.media.replace(Some(media));
    }

    fn show_text(self: &Rc<Self>, item: Item, sniff: bool) {
        self.waiting();
        self.run(move |preview, cancellable, generation| async move {
            let file = item.file.clone();
            let read = off_thread(move || {
                read_start(&file, TEXT_LIMIT, &cancellable)
                    .map(|bytes| text_from(&bytes, TEXT_LIMIT, sniff))
            })
            .await;
            if !preview.is_current(generation) {
                return;
            }
            match read {
                Some(Ok(Some((text, truncated)))) => preview.show_text_view(&text, truncated),
                Some(Ok(None)) => preview.fall_back(generation, String::new()),
                Some(Err(_)) if sniff => preview.fall_back(generation, String::new()),
                Some(Err(error)) => preview.fall_back(
                    generation,
                    fill(tr("Cannot read it: {reason}"), &[("reason", &error)]),
                ),
                None => preview.fall_back(generation, String::new()),
            }
        });
    }

    fn show_text_view(&self, text: &str, truncated: bool) {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let buffer = gtk::TextBuffer::new(None);
        buffer.set_text(text);
        let view = gtk::TextView::with_buffer(&buffer);
        view.set_editable(false);
        view.set_cursor_visible(false);
        view.set_monospace(true);
        view.set_wrap_mode(gtk::WrapMode::None);
        view.set_top_margin(10);
        view.set_bottom_margin(10);
        view.set_left_margin(12);
        view.set_right_margin(12);
        view.add_css_class("raf-preview-text");
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_child(Some(&view));
        scroller.set_vexpand(true);
        scroller.set_hexpand(true);
        scroller.add_css_class("raf-preview-scroller");
        column.append(&scroller);
        if truncated {
            let note = label(
                &fill(
                    tr("Only the first {size} are shown."),
                    &[("size", &glib::format_size(TEXT_LIMIT as u64))],
                ),
                "raf-preview-note",
            );
            note.set_xalign(0.0);
            column.append(&note);
        }
        self.place(&column);
    }

    fn show_folder(self: &Rc<Self>, item: Item) {
        self.waiting();
        self.run(move |preview, cancellable, generation| async move {
            let folder = item.file.clone();
            let summary = off_thread(move || count(&folder, &cancellable)).await;
            if !preview.is_current(generation) {
                return;
            }
            match summary {
                Some(Ok(summary)) => preview.show_summary(&item, &summary),
                Some(Err(error)) => preview.fall_back(
                    generation,
                    fill(tr("Cannot read it: {reason}"), &[("reason", &error)]),
                ),
                None => preview.fall_back(generation, String::new()),
            }
        });
    }

    fn show_summary(&self, item: &Item, summary: &Summary) {
        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.add_css_class("raf-preview-card");
        let icon = gtk::Image::from_gicon(&icon_for(&item.content_type));
        icon.set_pixel_size(ICON_SIZE);
        column.append(&icon);
        let title = label(&item.name, "raf-preview-big");
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        title.set_justify(gtk::Justification::Center);
        title.set_max_width_chars(48);
        column.append(&title);
        let items = summary.folders + summary.files;
        column.append(&label(
            &fill(
                tr_n("{count} item", "{count} items", items),
                &[("count", &items)],
            ),
            "raf-preview-value",
        ));
        let parts = [
            fill(
                tr_n("{count} folder", "{count} folders", summary.folders),
                &[("count", &summary.folders)],
            ),
            fill(
                tr_n("{count} file", "{count} files", summary.files),
                &[("count", &summary.files)],
            ),
            fill(
                tr("{size} in all"),
                &[("size", &glib::format_size(summary.bytes))],
            ),
        ];
        column.append(&label(&parts.join(" · "), "raf-preview-fact"));
        column.append(&label(
            &fill(
                tr("Modified {time}"),
                &[("time", &modified_text(item.modified))],
            ),
            "raf-preview-fact",
        ));
        if !summary.complete {
            column.append(&label(
                tr("There are too many items to count them all."),
                "raf-preview-note",
            ));
        }
        self.place(&centered(&column));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_pick_their_preview() {
        assert_eq!(kind_for("inode/directory", true, false), Kind::Folder);
        assert_eq!(kind_for("image/png", false, false), Kind::Image);
        assert_eq!(kind_for("image/webp", false, false), Kind::Image);
        assert_eq!(kind_for("image/svg+xml", false, true), Kind::Vector);
        assert_eq!(kind_for("video/mp4", false, false), Kind::Video);
        assert_eq!(kind_for("audio/flac", false, false), Kind::Audio);
        assert_eq!(kind_for("application/ogg", false, false), Kind::Audio);
        assert_eq!(kind_for("application/pdf", false, false), Kind::Pdf);
        assert_eq!(kind_for("text/rust", false, true), Kind::Text);
        assert_eq!(kind_for("text/x-log", false, false), Kind::Text);
        assert_eq!(kind_for("application/json", false, false), Kind::Text);
        assert_eq!(
            kind_for("application/x-shellscript", false, false),
            Kind::Text
        );
        assert_eq!(kind_for("application/x-ruby", false, true), Kind::Text);
        assert_eq!(kind_for("application/x-anything", false, true), Kind::Text);
        assert_eq!(
            kind_for("application/octet-stream", false, false),
            Kind::Unknown
        );
        assert_eq!(kind_for("application/zip", false, false), Kind::Other);
        assert_eq!(
            kind_for("application/x-executable", false, false),
            Kind::Other
        );
    }

    #[test]
    fn a_folder_wins_over_its_content_type() {
        assert_eq!(kind_for("application/x-zip", true, false), Kind::Folder);
    }

    #[test]
    fn text_is_cut_at_the_limit() {
        let (text, truncated) = text_from(b"hello world", 5, false).unwrap();
        assert_eq!(text, "hello");
        assert!(truncated);
        let (text, truncated) = text_from(b"hello", 5, false).unwrap();
        assert_eq!(text, "hello");
        assert!(!truncated);
    }

    #[test]
    fn a_character_split_by_the_limit_is_dropped() {
        let bytes = "aaç".as_bytes();
        let (text, truncated) = text_from(bytes, 3, false).unwrap();
        assert_eq!(text, "aa");
        assert!(truncated);
    }

    #[test]
    fn binary_is_not_text() {
        assert!(text_from(b"ELF\0\x01\x02", 100, false).is_none());
        assert!(text_from(b"\xff\xfe\x80abc", 100, true).is_none());
        assert!(text_from(b"", 100, true).is_none());
        assert_eq!(text_from(b"\xffabc", 100, false).unwrap().0, "\u{fffd}abc");
        assert_eq!(text_from(b"plain\n", 100, true).unwrap().0, "plain\n");
    }

    #[test]
    fn media_errors_keep_their_last_clause() {
        let gstreamer = "Error from element /GstPlayBin3:playbin3/GstDecodebin3:decodebin3-0: Your GStreamer installation is missing a plug-in.\nYour GStreamer installation is missing a plug-in.\nNo suitable plugins found";
        assert_eq!(
            short_reason(gstreamer),
            "Your GStreamer installation is missing a plug-in."
        );
        assert_eq!(short_reason("No such file"), "No such file");
        assert_eq!(short_reason("ends with: "), "ends with:");
    }

    fn gif(frames: usize) -> Vec<u8> {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&[1, 0, 1, 0, 0x80, 0, 0]);
        bytes.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
        bytes.extend_from_slice(&[0x21, 0xff, 11]);
        bytes.extend_from_slice(b"NETSCAPE2.0");
        bytes.extend_from_slice(&[3, 1, 0, 0, 0]);
        for _ in 0..frames {
            bytes.extend_from_slice(&[0x21, 0xf9, 4, 0, 10, 0, 0, 0]);
            bytes.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0x80]);
            bytes.extend_from_slice(&[0, 0, 0, 255, 255, 255]);
            bytes.extend_from_slice(&[2, 2, 0x44, 1, 0]);
        }
        bytes.push(0x3b);
        bytes
    }

    fn webp(chunks: &[&[u8; 4]]) -> Vec<u8> {
        let mut body = b"WEBP".to_vec();
        for chunk in chunks {
            body.extend_from_slice(*chunk);
            body.extend_from_slice(&3u32.to_le_bytes());
            body.extend_from_slice(&[1, 2, 3, 0]);
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn animated_gif_and_webp_frames_are_counted() {
        assert_eq!(frame_count(&gif(3)), Some(3));
        assert_eq!(frame_count(&gif(1)), None);
        let cut = gif(4);
        assert_eq!(frame_count(&cut[..cut.len() - 20]), Some(3));
        assert_eq!(
            frame_count(&webp(&[b"VP8X", b"ANIM", b"ANMF", b"ANMF"])),
            Some(2)
        );
        assert_eq!(frame_count(&webp(&[b"VP8 "])), None);
        assert_eq!(frame_count(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(frame_count(b"GIF89a"), None);
    }

    #[test]
    fn frame_delays_follow_the_browsers() {
        assert_eq!(frame_delay(Some(70)), 70);
        assert_eq!(frame_delay(Some(20)), 20);
        assert_eq!(frame_delay(Some(10)), 100);
        assert_eq!(frame_delay(Some(0)), 100);
        assert_eq!(frame_delay(None), 100);
    }

    #[test]
    fn animations_are_capped() {
        assert_eq!(animation_size(320, 240, 10), Some((320, 240)));
        assert_eq!(animation_size(3200, 1600, 10), Some((1600, 800)));
        assert_eq!(animation_size(5000, 100, 2), None);
        assert_eq!(animation_size(100, 100, 401), None);
        assert_eq!(animation_size(0, 100, 2), None);
        let (width, height) = animation_size(1600, 1600, 400).unwrap();
        assert!(width < 1600 && width == height);
        let bytes = f64::from(width) * f64::from(height) * 4.0 * 400.0;
        assert!(bytes <= 192.0 * 1024.0 * 1024.0);
    }

    #[test]
    fn images_shrink_to_fit_and_vectors_grow() {
        assert_eq!(fitted(8000, 4000, 4096, false), (4096, 2048));
        assert_eq!(fitted(640, 480, 4096, false), (640, 480));
        assert_eq!(fitted(48, 24, 1600, true), (1600, 800));
        assert_eq!(fitted(0, 0, 1600, true), (0, 0));
        assert_eq!(fitted(1, 5000, 4096, false), (1, 4096));
    }
}
