use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gtk::glib;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Archive {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SevenZip,
}

pub const ARCHIVES: [Archive; 7] = [
    Archive::Zip,
    Archive::Tar,
    Archive::TarGz,
    Archive::TarBz2,
    Archive::TarXz,
    Archive::TarZst,
    Archive::SevenZip,
];

impl Archive {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::TarBz2 => ".tar.bz2",
            Self::TarXz => ".tar.xz",
            Self::TarZst => ".tar.zst",
            Self::SevenZip => ".7z",
        }
    }

    pub fn takes_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip)
    }

    fn tar_flag(self) -> Option<&'static str> {
        match self {
            Self::TarGz => Some("-z"),
            Self::TarBz2 => Some("-j"),
            Self::TarXz => Some("-J"),
            Self::TarZst => Some("--zstd"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Image,
    Pdf,
    Office,
}

const IMAGE_TARGETS: &[&str] = &["jpg", "png", "webp", "avif", "heic", "tiff", "bmp", "pdf"];
const PDF_TARGETS: &[&str] = &["png", "jpg", "tiff"];
const OFFICE_TARGETS: &[&str] = &["pdf"];
const SINGLE_FRAME: &[&str] = &["jpg", "png", "avif", "heic", "bmp"];

pub const SEVEN_ZIP: &[&str] = &["7zz", "7z", "7za"];
pub const BSDTAR: &[&str] = &["bsdtar"];
pub const ANY_TAR: &[&str] = &["bsdtar", "tar"];
pub const MAGICK: &[&str] = &["magick"];
pub const PDFTOPPM: &[&str] = &["pdftoppm"];
pub const OFFICE: &[&str] = &["soffice", "libreoffice"];
pub const TAR: &[&str] = &["tar"];

// bsdtar asks for a passphrase on the terminal when an archive is encrypted
// and it has none. Giving it this one keeps it from asking: an encrypted
// archive then fails with "Incorrect passphrase" and Raf asks the user.
pub(super) const NO_PASSWORD: &str = "raf-no-password";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packed {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    SevenZip,
    Rar,
    Gz,
    Bz2,
    Xz,
    Zst,
}

const PACKED_NAMES: &[(&str, Packed)] = &[
    (".tar.gz", Packed::TarGz),
    (".tgz", Packed::TarGz),
    (".tar.bz2", Packed::TarBz2),
    (".tbz2", Packed::TarBz2),
    (".tbz", Packed::TarBz2),
    (".tar.xz", Packed::TarXz),
    (".txz", Packed::TarXz),
    (".tar.zst", Packed::TarZst),
    (".tzst", Packed::TarZst),
    (".tar", Packed::Tar),
    (".zip", Packed::Zip),
    (".7z", Packed::SevenZip),
    (".rar", Packed::Rar),
    (".gz", Packed::Gz),
    (".bz2", Packed::Bz2),
    (".xz", Packed::Xz),
    (".zst", Packed::Zst),
];

const PACKED_TYPES: &[(&str, Packed)] = &[
    ("application/zip", Packed::Zip),
    ("application/x-zip-compressed", Packed::Zip),
    ("application/x-tar", Packed::Tar),
    ("application/x-compressed-tar", Packed::TarGz),
    ("application/x-bzip-compressed-tar", Packed::TarBz2),
    ("application/x-bzip2-compressed-tar", Packed::TarBz2),
    ("application/x-xz-compressed-tar", Packed::TarXz),
    ("application/x-zstd-compressed-tar", Packed::TarZst),
    ("application/x-7z-compressed", Packed::SevenZip),
    ("application/vnd.rar", Packed::Rar),
    ("application/x-rar", Packed::Rar),
    ("application/x-rar-compressed", Packed::Rar),
    ("application/gzip", Packed::Gz),
    ("application/x-gzip", Packed::Gz),
    ("application/x-bzip", Packed::Bz2),
    ("application/x-bzip2", Packed::Bz2),
    ("application/x-xz", Packed::Xz),
    ("application/zstd", Packed::Zst),
    ("application/x-zstd", Packed::Zst),
];

impl Packed {
    pub fn takes_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZip | Self::Rar)
    }

    fn decompressor(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Gz => Some(&["gzip"]),
            Self::Bz2 => Some(&["bzip2"]),
            Self::Xz => Some(&["xz"]),
            Self::Zst => Some(&["zstd"]),
            _ => None,
        }
    }

    fn tar_flag(self) -> Option<&'static str> {
        match self {
            Self::TarGz => Some("-z"),
            Self::TarBz2 => Some("-j"),
            Self::TarXz => Some("-J"),
            Self::TarZst => Some("--zstd"),
            _ => None,
        }
    }
}

fn packed_suffix(name: &str) -> Option<(usize, Packed)> {
    let lower = name.to_ascii_lowercase();
    PACKED_NAMES
        .iter()
        .find(|(suffix, _)| lower.len() > suffix.len() && lower.ends_with(suffix))
        .map(|(suffix, packed)| (suffix.len(), *packed))
}

pub fn packed_of(name: &str, content_type: &str) -> Option<Packed> {
    packed_suffix(name).map(|(_, packed)| packed).or_else(|| {
        PACKED_TYPES
            .iter()
            .find(|(kind, _)| *kind == content_type)
            .map(|(_, packed)| *packed)
    })
}

pub fn extracted_name(name: &str) -> String {
    match packed_suffix(name) {
        Some((length, _)) => name[..name.len() - length].to_string(),
        None => stem(name).to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    Empty,
    Item(String),
    Folder(String),
}

// A lone hidden item still goes into a folder: placed directly, an archive
// could drop a .bashrc, .profile or .git into the folder without the user
// seeing it arrive.
pub fn placement(names: &[String], base: &str) -> Placement {
    match names {
        [] => Placement::Empty,
        [one] if !one.starts_with('.') => Placement::Item(one.clone()),
        _ => Placement::Folder(base.to_string()),
    }
}

// What tools say when they skip an entry that would land outside the folder
// they extract into. 7-Zip names the entry after the message, the others
// before it.
const REFUSALS: &[&str] = &[
    "path contains '..'",
    "path is absolute",
    "cannot extract through symlink",
    "member name contains '..'",
    "removing leading",
    "dangerous link",
    "dangerous symbolic link",
];

// Finds a refused entry in what a tool said: Some(Some(entry)) names it,
// Some(None) when the tool did not say which one, None when nothing was
// refused.
pub fn refused_entry(said: &str) -> Option<Option<String>> {
    said.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let (at, refusal) = REFUSALS
            .iter()
            .find_map(|refusal| lower.find(refusal).map(|at| (at, *refusal)))?;
        let entry = if refusal.starts_with("dangerous") {
            line[at..].split(" : ").nth(1).unwrap_or("")
        } else {
            let before = ["bsdtar: ", "tar: ", "ERROR: "]
                .iter()
                .fold(&line[..at], |text, prefix| {
                    text.strip_prefix(prefix).unwrap_or(text)
                });
            before.trim_end().trim_end_matches(':')
        };
        let entry = entry.trim();
        Some((!entry.is_empty()).then(|| entry.to_string()))
    })
}

// libarchive ends many messages with the errno it did not have.
pub fn plain_message(line: &str) -> &str {
    line.strip_suffix(": Unknown error -1")
        .unwrap_or(line)
        .trim_end()
}

pub fn asks_password(said: &str) -> bool {
    let said = said.to_ascii_lowercase();
    // 7-Zip's words, then libarchive's for zip, 7z and rar: encrypted
    // headers or contents, a missing or wrong passphrase, and encryption it
    // cannot read at all. In every case 7-Zip with a password may open it.
    [
        "wrong password",
        "can not open encrypted archive",
        "cannot open encrypted archive",
        "passphrase required",
        "incorrect passphrase",
        "is encrypted, but currently not supported",
        "encrypted file is unsupported",
        "reading encrypted data is not currently supported",
        "encryption is not supported",
        "rar encryption support unavailable",
        "decryption is unsupported",
    ]
    .iter()
    .any(|sign| said.contains(sign))
}

pub fn source_of(content_type: &str) -> Option<Source> {
    if content_type == "application/pdf" {
        return Some(Source::Pdf);
    }
    if content_type.starts_with("image/") {
        return Some(Source::Image);
    }
    let office = content_type.starts_with("application/vnd.oasis.opendocument.")
        || content_type.starts_with("application/vnd.openxmlformats-officedocument.")
        || matches!(
            content_type,
            "application/msword"
                | "application/vnd.ms-excel"
                | "application/vnd.ms-powerpoint"
                | "application/rtf"
                | "text/rtf"
        );
    office.then_some(Source::Office)
}

pub fn targets(source: Source) -> &'static [&'static str] {
    match source {
        Source::Image => IMAGE_TARGETS,
        Source::Pdf => PDF_TARGETS,
        Source::Office => OFFICE_TARGETS,
    }
}

pub fn format_label(format: &str) -> &'static str {
    match format {
        "jpg" => "JPEG",
        "png" => "PNG",
        "webp" => "WebP",
        "avif" => "AVIF",
        "heic" => "HEIC",
        "tiff" => "TIFF",
        "bmp" => "BMP",
        "pdf" => "PDF",
        _ => "",
    }
}

fn magick_format(format: &str) -> &'static str {
    match format {
        "jpg" => "JPEG",
        "png" => "PNG",
        "webp" => "WEBP",
        "avif" => "AVIF",
        "heic" => "HEIC",
        "tiff" => "TIFF",
        "bmp" => "BMP",
        _ => "PDF",
    }
}

pub fn program(names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(glib::find_program_in_path)
}

pub fn can_compress(format: Archive, password: bool) -> bool {
    let probe = |names: &[&str]| program(names);
    compress_command(format, Path::new("a"), &[], password.then_some(""), probe).is_some()
}

pub fn can_extract(format: Packed) -> bool {
    let probe = |names: &[&str]| program(names);
    extract_command(format, Path::new("a"), Path::new("b"), "c", None, probe).is_some()
}

pub fn can_convert(source: Source) -> bool {
    program(match source {
        Source::Image => MAGICK,
        Source::Pdf => PDFTOPPM,
        Source::Office => OFFICE,
    })
    .is_some()
}

pub fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

fn extension_of(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn converted_name(name: &str, format: &str) -> String {
    let same = match extension_of(name).as_str() {
        "jpeg" => format == "jpg",
        "tif" => format == "tiff",
        other => other == format,
    };
    let word = if same { "stripped" } else { "converted" };
    format!("{} ({word}).{format}", stem(name))
}

pub fn page_name(name: &str, page: usize, format: &str) -> String {
    format!("{} (page {page}).{format}", stem(name))
}

pub fn archive_name(names: &[String], fallback: &str) -> String {
    match names {
        [one] => one.clone(),
        _ => fallback.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: PathBuf,
    pub arguments: Vec<OsString>,
    pub input: Option<String>,
    pub output: Option<PathBuf>,
}

fn command(program: PathBuf, arguments: Vec<OsString>, input: Option<String>) -> Command {
    Command {
        program,
        arguments,
        input,
        output: None,
    }
}

fn seven_zip(
    program: PathBuf,
    kind: &str,
    archive: &Path,
    names: &[OsString],
    password: Option<&str>,
) -> Command {
    let mut arguments: Vec<OsString> = vec!["a".into(), format!("-t{kind}").into()];
    if password.is_some() {
        arguments.push("-p".into());
        arguments.push(
            if kind == "7z" {
                "-mhe=on"
            } else {
                "-mem=AES256"
            }
            .into(),
        );
    }
    for switch in ["-spd", "-y", "-bd", "-bso0", "-bsp0", "--"] {
        arguments.push(switch.into());
    }
    arguments.push(archive.into());
    arguments.extend(names.iter().cloned());
    command(program, arguments, password.map(|text| format!("{text}\n")))
}

pub fn compress_command(
    format: Archive,
    archive: &Path,
    names: &[OsString],
    password: Option<&str>,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Option<Command> {
    if password.is_some() && !format.takes_password() {
        return None;
    }
    let kind = match format {
        Archive::SevenZip => Some("7z"),
        Archive::Zip if password.is_some() => Some("zip"),
        _ => None,
    };
    if let Some(kind) = kind {
        return find(SEVEN_ZIP).map(|program| seven_zip(program, kind, archive, names, password));
    }
    let tar = |program: PathBuf, extra: &[&str]| {
        let mut arguments: Vec<OsString> = vec!["-c".into(), "-f".into(), archive.into()];
        arguments.extend(extra.iter().map(OsString::from));
        arguments.push("--".into());
        arguments.extend(names.iter().cloned());
        command(program, arguments, None)
    };
    if format == Archive::Zip {
        return find(BSDTAR)
            .map(|program| tar(program, &["--format", "zip"]))
            .or_else(|| {
                find(SEVEN_ZIP).map(|program| seven_zip(program, "zip", archive, names, None))
            });
    }
    let extra: Vec<&str> = format.tar_flag().into_iter().collect();
    find(ANY_TAR).map(|program| tar(program, &extra))
}

fn seven_zip_extract(
    program: PathBuf,
    archive: &Path,
    into: &Path,
    password: Option<&str>,
) -> Command {
    let mut arguments: Vec<OsString> = vec!["x".into()];
    // A bare -p means "no password" when extracting, so 7-Zip never waits
    // for one; without it 7-Zip reads the password from standard input.
    if password.is_none() {
        arguments.push("-p".into());
    }
    for switch in ["-y", "-bd", "-bso0", "-bsp0"] {
        arguments.push(switch.into());
    }
    let mut output = OsString::from("-o");
    output.push(into);
    arguments.push(output);
    arguments.push("--".into());
    arguments.push(archive.into());
    command(program, arguments, password.map(|text| format!("{text}\n")))
}

// The arguments that make 7-Zip list an archive's entries with their details,
// including whether each one is encrypted. The bare -p keeps it from waiting
// for a password on an archive whose names are encrypted too.
pub fn seven_zip_listing(archive: &Path) -> Vec<OsString> {
    ["l", "-slt", "-p", "-bd", "--"]
        .into_iter()
        .map(OsString::from)
        .chain(std::iter::once(archive.as_os_str().to_owned()))
        .collect()
}

// Whether a 7-Zip listing (`7z l -slt`) shows an encrypted entry.
pub fn lists_encrypted(listing: &str) -> bool {
    listing.lines().any(|line| {
        line.split_once('=')
            .is_some_and(|(key, value)| key.trim() == "Encrypted" && value.trim() == "+")
    })
}

pub fn extract_command(
    format: Packed,
    archive: &Path,
    into: &Path,
    base: &str,
    password: Option<&str>,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Option<Command> {
    if password.is_some() {
        if !format.takes_password() {
            return None;
        }
        return find(SEVEN_ZIP).map(|program| seven_zip_extract(program, archive, into, password));
    }
    if let Some(names) = format.decompressor() {
        return find(names)
            .map(|program| {
                let arguments = vec!["-d".into(), "-c".into(), "--".into(), archive.into()];
                Command {
                    output: Some(into.join(base)),
                    ..command(program, arguments, None)
                }
            })
            .or_else(|| {
                find(SEVEN_ZIP).map(|program| seven_zip_extract(program, archive, into, None))
            });
    }
    let tar = |program: PathBuf, extra: &[&str]| {
        let mut arguments: Vec<OsString> = vec![
            "-x".into(),
            "-f".into(),
            archive.into(),
            "-C".into(),
            into.into(),
            "--no-same-owner".into(),
            "--no-same-permissions".into(),
        ];
        arguments.extend(extra.iter().map(OsString::from));
        command(program, arguments, None)
    };
    if let Some(program) = find(BSDTAR) {
        return Some(tar(program, &["--passphrase", NO_PASSWORD]));
    }
    if format.takes_password() {
        return find(SEVEN_ZIP).map(|program| seven_zip_extract(program, archive, into, None));
    }
    let extra: Vec<&str> = format.tar_flag().into_iter().collect();
    find(TAR).map(|program| tar(program, &extra))
}

pub fn image_command(
    input: &Path,
    output: &Path,
    format: &str,
    strip: bool,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Option<Command> {
    let program = find(MAGICK)?;
    let mut arguments: Vec<OsString> = vec![
        "-define".into(),
        "filename:literal=true".into(),
        input.into(),
    ];
    if SINGLE_FRAME.contains(&format) {
        arguments.push("-delete".into());
        arguments.push("1--1".into());
    }
    if strip {
        arguments.push("-auto-orient".into());
        arguments.push("-strip".into());
    }
    let mut target = OsString::from(format!("{}:", magick_format(format)));
    target.push(output);
    arguments.push(target);
    Some(command(program, arguments, None))
}

pub fn pdf_command(
    input: &Path,
    prefix: &Path,
    format: &str,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Option<Command> {
    let program = find(PDFTOPPM)?;
    let kind = match format {
        "jpg" => "-jpeg",
        "tiff" => "-tiff",
        _ => "-png",
    };
    let arguments = vec![
        "-r".into(),
        "150".into(),
        kind.into(),
        input.into(),
        prefix.into(),
    ];
    Some(command(program, arguments, None))
}

pub fn office_command(
    input: &Path,
    folder: &Path,
    profile: &Path,
    find: impl Fn(&[&str]) -> Option<PathBuf>,
) -> Option<Command> {
    let program = find(OFFICE)?;
    let profile = glib::filename_to_uri(profile, None).ok()?;
    let arguments = vec![
        format!("-env:UserInstallation={profile}").into(),
        "--headless".into(),
        "--convert-to".into(),
        "pdf".into(),
        "--outdir".into(),
        folder.into(),
        input.into(),
    ];
    Some(command(program, arguments, None))
}

pub fn page_number(name: &str) -> Option<usize> {
    let stem = stem(name);
    let digits = stem.rsplit('-').next()?;
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(names: &[&str]) -> Option<PathBuf> {
        Some(PathBuf::from(format!("/bin/{}", names[0])))
    }

    fn only(available: &'static [&'static str]) -> impl Fn(&[&str]) -> Option<PathBuf> {
        move |names: &[&str]| {
            names
                .iter()
                .find(|name| available.contains(name))
                .map(|name| PathBuf::from(format!("/bin/{name}")))
        }
    }

    fn words(command: &Command) -> Vec<String> {
        command
            .arguments
            .iter()
            .map(|word| word.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_listing_tells_whether_an_entry_is_encrypted() {
        let locked = "Path = a.zip\nType = zip\n\nPath = hidden.txt\nEncrypted = +\nSize = 1\n";
        let open = "Path = a.zip\nType = zip\n\nPath = plain.txt\nEncrypted = -\nSize = 1\n";
        assert!(lists_encrypted(locked));
        assert!(!lists_encrypted(open));
        assert!(!lists_encrypted(""));
    }

    #[test]
    fn tar_family_uses_one_flag_and_ends_options_before_names() {
        let names = [OsString::from("-dash.txt"), OsString::from("a b")];
        let made = compress_command(
            Archive::TarZst,
            Path::new("/x/.a.raf-partial"),
            &names,
            None,
            found,
        )
        .unwrap();
        assert_eq!(made.program, PathBuf::from("/bin/bsdtar"));
        assert_eq!(
            words(&made),
            [
                "-c",
                "-f",
                "/x/.a.raf-partial",
                "--zstd",
                "--",
                "-dash.txt",
                "a b"
            ]
        );
        let gnu =
            compress_command(Archive::TarGz, Path::new("o"), &names, None, only(&["tar"])).unwrap();
        assert_eq!(gnu.program, PathBuf::from("/bin/tar"));
        assert!(words(&gnu).contains(&"-z".to_string()));
    }

    #[test]
    fn zip_prefers_bsdtar_and_falls_back_to_seven_zip() {
        let names = [OsString::from("a")];
        let plain = compress_command(Archive::Zip, Path::new("o"), &names, None, found).unwrap();
        assert_eq!(
            words(&plain),
            ["-c", "-f", "o", "--format", "zip", "--", "a"]
        );
        let seven =
            compress_command(Archive::Zip, Path::new("o"), &names, None, only(&["7z"])).unwrap();
        assert_eq!(seven.program, PathBuf::from("/bin/7z"));
        assert_eq!(words(&seven)[..2], ["a", "-tzip"]);
        assert!(
            compress_command(Archive::Zip, Path::new("o"), &names, None, only(&["tar"])).is_none()
        );
    }

    #[test]
    fn passwords_go_through_stdin_never_the_command_line() {
        let names = [OsString::from("a")];
        let made = compress_command(
            Archive::SevenZip,
            Path::new("o"),
            &names,
            Some("s3cret"),
            found,
        )
        .unwrap();
        assert_eq!(made.program, PathBuf::from("/bin/7zz"));
        assert!(!words(&made).iter().any(|word| word.contains("s3cret")));
        assert!(words(&made).contains(&"-p".to_string()));
        assert!(words(&made).contains(&"-mhe=on".to_string()));
        assert_eq!(made.input.as_deref(), Some("s3cret\n"));
        let zip =
            compress_command(Archive::Zip, Path::new("o"), &names, Some("pw"), found).unwrap();
        assert!(words(&zip).contains(&"-mem=AES256".to_string()));
        assert!(
            compress_command(Archive::TarGz, Path::new("o"), &names, Some("pw"), found).is_none()
        );
    }

    #[test]
    fn images_convert_by_format_prefix_and_strip_on_request() {
        let made = image_command(
            Path::new("/p/photo[1].png"),
            Path::new("/p/.photo.raf-partial"),
            "jpg",
            true,
            found,
        )
        .unwrap();
        assert_eq!(
            words(&made),
            [
                "-define",
                "filename:literal=true",
                "/p/photo[1].png",
                "-delete",
                "1--1",
                "-auto-orient",
                "-strip",
                "JPEG:/p/.photo.raf-partial"
            ]
        );
        let kept =
            image_command(Path::new("/a.gif"), Path::new("/o"), "webp", false, found).unwrap();
        assert_eq!(
            words(&kept),
            ["-define", "filename:literal=true", "/a.gif", "WEBP:/o"]
        );
    }

    #[test]
    fn names_say_what_happened() {
        assert_eq!(converted_name("photo.png", "jpg"), "photo (converted).jpg");
        assert_eq!(converted_name("photo.JPEG", "jpg"), "photo (stripped).jpg");
        assert_eq!(converted_name(".hidden", "png"), ".hidden (converted).png");
        assert_eq!(page_name("doc.pdf", 3, "png"), "doc (page 3).png");
        assert_eq!(page_number("page-07.png"), Some(7));
        assert_eq!(archive_name(&["dir".to_string()], "Archive"), "dir");
        assert_eq!(
            archive_name(&["a".to_string(), "b".to_string()], "Archive"),
            "Archive"
        );
    }

    #[test]
    fn archives_are_known_by_name_or_content_type() {
        assert_eq!(packed_of("photos.tar.gz", ""), Some(Packed::TarGz));
        assert_eq!(packed_of("Photos.TGZ", ""), Some(Packed::TarGz));
        assert_eq!(packed_of("a.tar.zst", ""), Some(Packed::TarZst));
        assert_eq!(packed_of("a.tbz2", ""), Some(Packed::TarBz2));
        assert_eq!(packed_of("a.txz", ""), Some(Packed::TarXz));
        assert_eq!(packed_of("a.rar", ""), Some(Packed::Rar));
        assert_eq!(packed_of("notes.txt.gz", ""), Some(Packed::Gz));
        assert_eq!(packed_of("dump.zst", ""), Some(Packed::Zst));
        assert_eq!(packed_of("download", "application/zip"), Some(Packed::Zip));
        assert_eq!(
            packed_of("backup", "application/x-compressed-tar"),
            Some(Packed::TarGz)
        );
        assert_eq!(
            packed_of(
                "letter.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            ),
            None
        );
        assert_eq!(packed_of(".zip", "text/plain"), None);
        assert_eq!(packed_of("photo.png", "image/png"), None);
    }

    #[test]
    fn extracted_names_drop_the_archive_suffix() {
        assert_eq!(extracted_name("photos.tar.gz"), "photos");
        assert_eq!(extracted_name("Photos.TAR.XZ"), "Photos");
        assert_eq!(extracted_name("trip 2026.zip"), "trip 2026");
        assert_eq!(extracted_name("v1.2.7z"), "v1.2");
        assert_eq!(extracted_name("notes.txt.gz"), "notes.txt");
        assert_eq!(extracted_name("download"), "download");
        assert_eq!(extracted_name("data.bin"), "data");
    }

    #[test]
    fn one_top_level_item_lands_as_it_is() {
        let names = |list: &[&str]| list.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert_eq!(
            placement(&names(&["photos"]), "archive"),
            Placement::Item("photos".to_string())
        );
        assert_eq!(
            placement(&names(&["a.jpg", "b.jpg"]), "archive"),
            Placement::Folder("archive".to_string())
        );
        assert_eq!(
            placement(&names(&[".bashrc"]), "archive"),
            Placement::Folder("archive".to_string())
        );
        assert_eq!(placement(&[], "archive"), Placement::Empty);
    }

    #[test]
    fn extracting_prefers_bsdtar_and_never_lets_it_ask() {
        let made = extract_command(
            Packed::Zip,
            Path::new("/p/a.zip"),
            Path::new("/p/.a.zip.raf-partial"),
            "a",
            None,
            found,
        )
        .unwrap();
        assert_eq!(made.program, PathBuf::from("/bin/bsdtar"));
        assert_eq!(
            words(&made),
            [
                "-x",
                "-f",
                "/p/a.zip",
                "-C",
                "/p/.a.zip.raf-partial",
                "--no-same-owner",
                "--no-same-permissions",
                "--passphrase",
                NO_PASSWORD
            ]
        );
        assert!(!words(&made).contains(&"-P".to_string()));
        let seven = extract_command(
            Packed::Rar,
            Path::new("/p/-a.rar"),
            Path::new("/o"),
            "a",
            None,
            only(&["7z"]),
        )
        .unwrap();
        assert_eq!(
            words(&seven),
            [
                "x",
                "-p",
                "-y",
                "-bd",
                "-bso0",
                "-bsp0",
                "-o/o",
                "--",
                "/p/-a.rar"
            ]
        );
        assert!(!words(&seven).iter().any(|word| word.starts_with("-snl")));
        let gnu = extract_command(
            Packed::TarXz,
            Path::new("/p/a.tar.xz"),
            Path::new("/o"),
            "a",
            None,
            only(&["tar", "7z"]),
        )
        .unwrap();
        assert_eq!(gnu.program, PathBuf::from("/bin/tar"));
        assert!(words(&gnu).contains(&"-J".to_string()));
        assert!(words(&gnu).contains(&"--no-same-owner".to_string()));
        assert!(words(&gnu).contains(&"--no-same-permissions".to_string()));
        assert!(
            extract_command(
                Packed::SevenZip,
                Path::new("a"),
                Path::new("o"),
                "a",
                None,
                only(&["tar"])
            )
            .is_none()
        );
    }

    #[test]
    fn single_streams_decompress_into_a_file() {
        let made = extract_command(
            Packed::Gz,
            Path::new("/p/notes.txt.gz"),
            Path::new("/p/.part"),
            "notes.txt",
            None,
            found,
        )
        .unwrap();
        assert_eq!(made.program, PathBuf::from("/bin/gzip"));
        assert_eq!(words(&made), ["-d", "-c", "--", "/p/notes.txt.gz"]);
        assert_eq!(made.output, Some(PathBuf::from("/p/.part/notes.txt")));
        let seven = extract_command(
            Packed::Xz,
            Path::new("/p/a.xz"),
            Path::new("/o"),
            "a",
            None,
            only(&["7zz"]),
        )
        .unwrap();
        assert_eq!(words(&seven)[0], "x");
        assert_eq!(seven.output, None);
    }

    #[test]
    fn extracting_with_a_password_uses_seven_zip_and_stdin() {
        let made = extract_command(
            Packed::Zip,
            Path::new("/p/a.zip"),
            Path::new("/o"),
            "a",
            Some("s3cret"),
            found,
        )
        .unwrap();
        assert_eq!(made.program, PathBuf::from("/bin/7zz"));
        assert!(!words(&made).iter().any(|word| word.contains("s3cret")));
        assert!(!words(&made).contains(&"-p".to_string()));
        assert_eq!(made.input.as_deref(), Some("s3cret\n"));
        assert!(
            extract_command(
                Packed::TarGz,
                Path::new("a"),
                Path::new("o"),
                "a",
                Some("pw"),
                found
            )
            .is_none()
        );
        assert!(
            extract_command(
                Packed::Zip,
                Path::new("a"),
                Path::new("o"),
                "a",
                Some("pw"),
                only(&["bsdtar"])
            )
            .is_none()
        );
    }

    #[test]
    fn encrypted_archives_are_recognised_by_what_the_tools_say() {
        assert!(asks_password("ERROR: Wrong password : top/a.txt"));
        assert!(asks_password(
            "ERROR: a.7z\nCannot open encrypted archive. Wrong password?"
        ));
        assert!(asks_password(
            "top/a.txt: Incorrect passphrase: Unknown error -1"
        ));
        assert!(asks_password(
            "bsdtar: The archive header is encrypted, but currently not supported"
        ));
        assert!(asks_password(
            "secret.7z: hidden.txt: The file content is encrypted, but currently not supported"
        ));
        assert!(asks_password("a.rar: Encryption is not supported"));
        assert!(asks_password("RAR encryption support unavailable"));
        assert!(asks_password("a.txt: Passphrase required for this entry"));
        assert!(!asks_password(
            "bsdtar: Error opening archive: Unrecognized archive format"
        ));
    }

    #[test]
    fn refused_entries_are_named() {
        let named = |text: &str| refused_entry(text);
        assert_eq!(
            named(
                "bsdtar: Failed to set default locale\n../escape.txt: Path contains '..': Unknown error -1\nbsdtar: Error exit delayed from previous errors"
            ),
            Some(Some("../escape.txt".to_string()))
        );
        assert_eq!(
            named("/etc/passwd: Path is absolute"),
            Some(Some("/etc/passwd".to_string()))
        );
        assert_eq!(
            named("top/link/x: Cannot extract through symlink top/link"),
            Some(Some("top/link/x".to_string()))
        );
        assert_eq!(
            named("tar: ../evil: Member name contains '..'"),
            Some(Some("../evil".to_string()))
        );
        assert_eq!(
            named("tar: Removing leading `../' from member names"),
            Some(None)
        );
        assert_eq!(
            named("ERROR: Dangerous link path was ignored : top/link : /etc"),
            Some(Some("top/link".to_string()))
        );
        assert_eq!(named("ERROR: Wrong password : a.txt"), None);
        assert_eq!(
            plain_message("a.txt: Incorrect passphrase: Unknown error -1"),
            "a.txt: Incorrect passphrase"
        );
        assert_eq!(plain_message("plain words"), "plain words");
    }

    #[test]
    fn content_types_map_to_sources() {
        assert_eq!(source_of("image/png"), Some(Source::Image));
        assert_eq!(source_of("application/pdf"), Some(Source::Pdf));
        assert_eq!(
            source_of("application/vnd.oasis.opendocument.text"),
            Some(Source::Office)
        );
        assert_eq!(source_of("text/plain"), None);
        assert_eq!(targets(Source::Pdf), ["png", "jpg", "tiff"]);
    }

    #[test]
    fn office_files_convert_with_a_profile_of_their_own() {
        let make = |find: &dyn Fn(&[&str]) -> Option<PathBuf>| {
            office_command(
                Path::new("/in/my file.odt"),
                Path::new("/out"),
                Path::new("/tmp/a profile"),
                find,
            )
        };
        let made = make(&found).unwrap();
        assert_eq!(
            words(&made),
            [
                "-env:UserInstallation=file:///tmp/a%20profile",
                "--headless",
                "--convert-to",
                "pdf",
                "--outdir",
                "/out",
                "/in/my file.odt"
            ]
        );
        assert!(make(&|_| None).is_none());
    }

    #[test]
    fn every_target_has_a_label() {
        for source in [Source::Image, Source::Pdf, Source::Office] {
            assert!(!targets(source).is_empty());
            for target in targets(source) {
                assert_ne!(format_label(target), "", "{target}");
            }
        }
    }
}
