//! Finding and installing new releases. Raf only installs a release itself where it owns the
//! program: an unpacked release archive or a build from a checkout. Anything a package manager
//! installed is left to that package manager; Raf prints the command instead. See
//! docs/decisions/0019-updates.md.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk::glib;

pub const REPOSITORY: &str = "https://github.com/erencanucarr/raf";
/// How often the service looks for a new release while `update.check` is on.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const LOOKUP_SECONDS: &str = "20";
const DOWNLOAD_SECONDS: &str = "600";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Reads "0.4.0" or "v0.4.0"; anything after a "-" or "+" is ignored.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        let text = text.split(['-', '+']).next()?;
        let mut parts = text.split('.').map(|part| part.parse::<u64>().ok());
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }

    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("the package version is x.y.z")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The version in the address GitHub sends `/releases/latest` to: `.../releases/tag/v0.4.0`.
pub fn version_in_release_url(url: &str) -> Option<Version> {
    let (_, tag) = url.trim().rsplit_once("/releases/tag/")?;
    Version::parse(tag.trim_end_matches('/'))
}

/// The command that asks GitHub where the latest release is, without its API: no key, no
/// limit, and nothing to parse but an address. The first word is the program.
pub fn latest_command() -> Vec<String> {
    [
        "curl",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--max-time",
        LOOKUP_SECONDS,
        "--output",
        "/dev/null",
        "--write-out",
        "%{url_effective}",
    ]
    .iter()
    .map(|word| word.to_string())
    .chain([format!("{REPOSITORY}/releases/latest")])
    .collect()
}

pub fn latest() -> Result<Version, String> {
    let words = latest_command();
    let output = Command::new(&words[0])
        .args(&words[1..])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| missing_curl(&error))?;
    if !output.status.success() {
        return Err(format!(
            "cannot reach {REPOSITORY}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let url = String::from_utf8_lossy(&output.stdout);
    version_in_release_url(&url).ok_or_else(|| format!("no release found at {url}"))
}

fn missing_curl(error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "curl is needed to look for a new release; install it and try again".to_string()
    } else {
        format!("cannot run curl: {error}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Dpkg,
    Rpm,
    Pacman,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// In the Nix store, which nothing but Nix may change.
    Nix,
    /// Installed by a package manager, as the named package.
    Package { manager: Manager, name: String },
    /// Built from a checkout of the repository: `<checkout>/target/<profile>/raf`.
    Source { checkout: PathBuf, profile: String },
    /// Unpacked from a release archive into a folder the user can write.
    Archive { program: PathBuf },
    /// Built from source and copied out of its checkout, which Raf cannot find again.
    Built { program: PathBuf },
    /// Somewhere the user cannot write, and no package manager claims.
    Unwritable { program: PathBuf },
}

/// The checkout and the build profile when `program` is `<checkout>/target/<profile>/raf` and
/// `<checkout>` is a git checkout of Raf.
pub fn source_checkout(program: &Path) -> Option<(PathBuf, String)> {
    let profile_folder = program.parent()?;
    let profile = profile_folder.file_name()?.to_str()?.to_string();
    let target = profile_folder.parent()?;
    if target.file_name()? != "target" {
        return None;
    }
    let checkout = target.parent()?;
    let manifest = std::fs::read_to_string(checkout.join("Cargo.toml")).ok()?;
    let is_raf = manifest
        .lines()
        .any(|line| line.replace(' ', "") == "name=\"raf\"");
    (is_raf && checkout.join(".git").exists()).then(|| (checkout.to_path_buf(), profile))
}

/// Whether this program was built by the release workflow, which sets `RAF_RELEASE`. Only
/// such a program may be replaced by a release archive: a build of your own stays yours.
pub const RELEASE_BUILD: bool = option_env!("RAF_RELEASE").is_some();

/// Works out how `program` was installed. `owner` names the package manager and package that
/// own a file, `writable` says whether the user can replace a file in a folder, and `released`
/// whether the program came from a release archive.
pub fn detect_with(
    program: &Path,
    owner: impl Fn(&Path) -> Option<(Manager, String)>,
    writable: impl Fn(&Path) -> bool,
    released: bool,
) -> Install {
    if program.starts_with("/nix/store") {
        return Install::Nix;
    }
    if let Some((checkout, profile)) = source_checkout(program) {
        return Install::Source { checkout, profile };
    }
    if let Some((manager, name)) = owner(program) {
        return Install::Package { manager, name };
    }
    let program = program.to_path_buf();
    if !released {
        return Install::Built { program };
    }
    match program.parent() {
        Some(folder) if writable(folder) => Install::Archive { program },
        _ => Install::Unwritable { program },
    }
}

pub fn detect(program: &Path) -> Install {
    detect_with(program, package_owner, can_write_in, RELEASE_BUILD)
}

/// Whether the update notification may install the release itself: only for a release
/// archive in a folder of the user's. A build from source takes long and prints much, so it
/// stays with raf update in a terminal, and packages stay with their package manager.
pub fn installs_from_notification(install: &Install) -> bool {
    matches!(install, Install::Archive { .. })
}

fn first_line(command: &mut Command) -> Option<String> {
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().next().map(|line| line.trim().to_string())
}

fn package_owner(program: &Path) -> Option<(Manager, String)> {
    let found = |name: &str| glib::find_program_in_path(name).is_some();
    if found("pacman")
        && let Some(name) = first_line(Command::new("pacman").arg("-Qqo").arg(program))
    {
        return Some((Manager::Pacman, name));
    }
    if found("dpkg-query")
        && let Some(line) = first_line(Command::new("dpkg-query").arg("-S").arg(program))
        && let Some((name, _)) = line.split_once(':')
    {
        return Some((Manager::Dpkg, name.trim().to_string()));
    }
    if found("rpm")
        && let Some(name) = first_line(
            Command::new("rpm")
                .args(["-qf", "--queryformat", "%{NAME}\n"])
                .arg(program),
        )
    {
        return Some((Manager::Rpm, name));
    }
    None
}

fn can_write_in(folder: &Path) -> bool {
    let probe = folder.join(format!(".raf-update-{}", std::process::id()));
    let made = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    if made {
        let _ = std::fs::remove_file(&probe);
    }
    made
}

fn debian_arch(arch: &str) -> &str {
    match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

pub fn download_base(version: Version) -> String {
    format!("{REPOSITORY}/releases/download/v{version}")
}

pub fn archive_name(version: Version, arch: &str) -> String {
    format!("raf-v{version}-{arch}-linux.tar.gz")
}

/// What to run to install `version` where Raf does not install it itself.
pub fn instructions(install: &Install, version: Version, arch: &str) -> String {
    let base = download_base(version);
    match install {
        Install::Nix => "Update the raf input of your flake and rebuild:\n  \
             nix flake update raf\n\
             With nix profile instead:\n  \
             nix profile upgrade raf"
            .to_string(),
        Install::Package {
            manager: Manager::Dpkg,
            ..
        } => {
            let file = format!("raf_{version}-1_{}.deb", debian_arch(arch));
            format!(
                "Install the new package:\n  curl -LO {base}/{file}\n  sudo apt install ./{file}"
            )
        }
        Install::Package {
            manager: Manager::Rpm,
            ..
        } => format!(
            "Install the new package:\n  sudo dnf install {base}/raf-{version}-1.{arch}.rpm"
        ),
        Install::Package {
            manager: Manager::Pacman,
            name,
        } => match name.as_str() {
            "raf-bin" | "raf-git" => {
                let folder = if name == "raf-bin" {
                    "arch-bin"
                } else {
                    "arch"
                };
                format!(
                    "In your clone of {REPOSITORY}:\n  git pull\n  cd packaging/{folder}\n  makepkg -si"
                )
            }
            other => format!(
                "Update the {other} package the way you installed it, with pacman or your AUR helper."
            ),
        },
        Install::Unwritable { program } => {
            let archive = archive_name(version, arch);
            format!(
                "{} is not yours to replace. Download {base}/{archive}, check it against {base}/{archive}.sha256, and put its raf there, or run raf update as a user who can write it.",
                program.display()
            )
        }
        Install::Built { program } => format!(
            "{} was built from source. Pull and build your checkout again, then copy the new raf over it, or run raf update from target/release/raf in the checkout.",
            program.display()
        ),
        Install::Source { .. } | Install::Archive { .. } => String::new(),
    }
}

/// The checksum for `name` in a `sha256sum` file.
pub fn checksum_in(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let sum = words.next()?;
        let file = words.next()?.trim_start_matches('*');
        (file == name && sum.len() == 64 && sum.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| sum.to_ascii_lowercase())
    })
}

pub fn sha256_of(path: &Path) -> Result<String, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let mut checksum = glib::Checksum::new(glib::ChecksumType::Sha256)
        .ok_or_else(|| "cannot compute a SHA-256 checksum".to_string())?;
    checksum.update(&bytes);
    checksum
        .string()
        .map(|sum| sum.to_ascii_lowercase())
        .ok_or_else(|| "cannot compute a SHA-256 checksum".to_string())
}

fn run(command: &mut Command, what: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("cannot run {what}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{what} failed ({status})"))
    }
}

fn download(url: &str, to: &Path) -> Result<(), String> {
    let mut command = Command::new("curl");
    command
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            DOWNLOAD_SECONDS,
            "--output",
        ])
        .arg(to)
        .arg(url)
        .stdin(Stdio::null());
    let output = command.output().map_err(|error| missing_curl(&error))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "cannot download {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Downloads the release archive for `version`, checks it, and puts its program in place of
/// `program`. Replacing by renaming leaves a running copy untouched until it restarts.
pub fn install_archive(program: &Path, version: Version, arch: &str) -> Result<(), String> {
    let work = glib::user_cache_dir().join("raf").join("update");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)
        .map_err(|error| format!("cannot create {}: {error}", work.display()))?;
    let name = archive_name(version, arch);
    let url = format!("{}/{name}", download_base(version));
    let archive = work.join(&name);
    let sums = work.join(format!("{name}.sha256"));
    download(&url, &archive)?;
    download(&format!("{url}.sha256"), &sums)?;
    let listed = std::fs::read_to_string(&sums)
        .ok()
        .and_then(|text| checksum_in(&text, &name))
        .ok_or_else(|| format!("{url}.sha256 holds no checksum for {name}"))?;
    let actual = sha256_of(&archive)?;
    if actual != listed {
        return Err(format!(
            "{name} does not match its checksum (expected {listed}, got {actual}); nothing was changed"
        ));
    }
    run(
        Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&work),
        "tar",
    )?;
    let unpacked = work.join(name.trim_end_matches(".tar.gz")).join("raf");
    let folder = program
        .parent()
        .ok_or_else(|| format!("{} has no folder", program.display()))?;
    let staged = folder.join(format!(".raf-update-{}", std::process::id()));
    std::fs::copy(&unpacked, &staged)
        .map_err(|error| format!("cannot write {}: {error}", staged.display()))?;
    use std::os::unix::fs::PermissionsExt;
    let placed = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
        .and_then(|()| std::fs::rename(&staged, program));
    if let Err(error) = placed {
        let _ = std::fs::remove_file(&staged);
        return Err(format!("cannot replace {}: {error}", program.display()));
    }
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}

/// Pulls the checkout and builds it again with the same profile, showing what git and cargo
/// print.
pub fn update_source(checkout: &Path, profile: &str) -> Result<(), String> {
    run(
        Command::new("git")
            .arg("-C")
            .arg(checkout)
            .args(["pull", "--ff-only"]),
        "git pull",
    )?;
    let mut build = Command::new("cargo");
    build.current_dir(checkout).args(["build", "--locked"]);
    match profile {
        "debug" => {}
        "release" => {
            build.arg("--release");
        }
        other => {
            build.args(["--profile", other]);
        }
    }
    run(&mut build, "cargo build")
}

fn state_file() -> PathBuf {
    crate::diagnostics::log::file_path().with_file_name("update")
}

/// What the service remembers between checks: when it last looked and the last release it
/// told about.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Checked {
    pub at: u64,
    pub told: Option<Version>,
}

impl Checked {
    pub fn parse(text: &str) -> Self {
        let mut checked = Self::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("checked", at)) => checked.at = at.trim().parse().unwrap_or(0),
                Some(("told", version)) => checked.told = Version::parse(version),
                _ => {}
            }
        }
        checked
    }

    pub fn text(&self) -> String {
        let mut text = format!("checked={}\n", self.at);
        if let Some(told) = self.told {
            text.push_str(&format!("told={told}\n"));
        }
        text
    }

    pub fn load() -> Self {
        std::fs::read_to_string(state_file())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = state_file();
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(path, self.text());
    }

    /// Whether a day has passed since the last look, or the clock went back.
    pub fn due(&self, now: u64) -> bool {
        now < self.at || now - self.at >= CHECK_EVERY.as_secs()
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

pub fn forget() {
    let _ = std::fs::remove_file(state_file());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_read_and_compare() {
        assert_eq!(v("v0.4.0"), v("0.4.0"));
        assert_eq!(v("1.2.3-dev").to_string(), "1.2.3");
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.0"));
        assert_eq!(Version::parse("0.4"), None);
        assert_eq!(Version::parse("0.4.0.1"), None);
        assert_eq!(Version::parse("latest"), None);
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_latest_release_is_read_from_the_address() {
        assert_eq!(
            version_in_release_url("https://github.com/erencanucarr/raf/releases/tag/v0.5.0"),
            Some(v("0.5.0"))
        );
        assert_eq!(
            version_in_release_url("https://github.com/erencanucarr/raf/releases"),
            None
        );
    }

    #[test]
    fn the_nix_store_and_package_managers_keep_their_files() {
        let never = |_: &Path| false;
        assert_eq!(
            detect_with(
                Path::new("/nix/store/abc-raf-0.4.0/bin/raf"),
                |_| None,
                never,
                true
            ),
            Install::Nix
        );
        let owned = detect_with(
            Path::new("/usr/bin/raf"),
            |_| Some((Manager::Dpkg, "raf".to_string())),
            |_| true,
            false,
        );
        assert_eq!(
            owned,
            Install::Package {
                manager: Manager::Dpkg,
                name: "raf".to_string()
            }
        );
    }

    #[test]
    fn a_free_standing_program_is_replaced_only_where_it_can_be_written() {
        let program = Path::new("/home/me/.local/bin/raf");
        assert_eq!(
            detect_with(program, |_| None, |_| true, true),
            Install::Archive {
                program: program.to_path_buf()
            }
        );
        assert_eq!(
            detect_with(program, |_| None, |_| false, true),
            Install::Unwritable {
                program: program.to_path_buf()
            }
        );
        assert_eq!(
            detect_with(program, |_| None, |_| true, false),
            Install::Built {
                program: program.to_path_buf()
            }
        );
    }

    #[test]
    fn a_build_in_a_checkout_of_raf_is_a_source_install() {
        let folder = tempfile::tempdir().unwrap();
        let checkout = folder.path();
        std::fs::create_dir_all(checkout.join(".git")).unwrap();
        std::fs::create_dir_all(checkout.join("target/release")).unwrap();
        std::fs::write(checkout.join("Cargo.toml"), "[package]\nname = \"raf\"\n").unwrap();
        let program = checkout.join("target/release/raf");
        assert_eq!(
            detect_with(&program, |_| None, |_| true, false),
            Install::Source {
                checkout: checkout.to_path_buf(),
                profile: "release".to_string()
            }
        );
        std::fs::write(checkout.join("Cargo.toml"), "[package]\nname = \"other\"\n").unwrap();
        assert!(matches!(
            detect_with(&program, |_| None, |_| true, false),
            Install::Built { .. }
        ));
    }

    #[test]
    fn only_a_release_archive_updates_from_the_notification() {
        let program = PathBuf::from("/home/me/.local/bin/raf");
        assert!(installs_from_notification(&Install::Archive {
            program: program.clone()
        }));
        assert!(!installs_from_notification(&Install::Built {
            program: program.clone()
        }));
        assert!(!installs_from_notification(&Install::Unwritable {
            program
        }));
        assert!(!installs_from_notification(&Install::Nix));
        assert!(!installs_from_notification(&Install::Source {
            checkout: PathBuf::from("/src/raf"),
            profile: "release".to_string()
        }));
    }

    #[test]
    fn package_instructions_name_the_right_file() {
        let version = v("0.5.0");
        let deb = Install::Package {
            manager: Manager::Dpkg,
            name: "raf".to_string(),
        };
        let text = instructions(&deb, version, "aarch64");
        assert!(text.contains("/releases/download/v0.5.0/raf_0.5.0-1_arm64.deb"));
        assert!(text.contains("sudo apt install ./raf_0.5.0-1_arm64.deb"));
        let rpm = Install::Package {
            manager: Manager::Rpm,
            name: "raf".to_string(),
        };
        assert!(instructions(&rpm, version, "x86_64").contains("raf-0.5.0-1.x86_64.rpm"));
        let bin = Install::Package {
            manager: Manager::Pacman,
            name: "raf-bin".to_string(),
        };
        assert!(instructions(&bin, version, "x86_64").contains("packaging/arch-bin"));
        assert!(instructions(&Install::Nix, version, "x86_64").contains("nix flake update raf"));
    }

    #[test]
    fn checksums_are_found_by_file_name() {
        let sum = "698d9b9c0dafdab5ebccb1a212723bf0e560281557412bcae0a98263c8e17617";
        let text = format!("{sum}  raf-v0.4.0-x86_64-linux.tar.gz\n");
        assert_eq!(
            checksum_in(&text, "raf-v0.4.0-x86_64-linux.tar.gz").as_deref(),
            Some(sum)
        );
        assert_eq!(checksum_in(&text, "raf-v0.4.0-aarch64-linux.tar.gz"), None);
        assert_eq!(checksum_in("abc  raf.tar.gz\n", "raf.tar.gz"), None);
    }

    #[test]
    fn sha256_matches_a_known_value() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("abc");
        std::fs::write(&file, "abc").unwrap();
        assert_eq!(
            sha256_of(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn the_check_state_survives_a_round_trip_and_waits_a_day() {
        let checked = Checked {
            at: 1_000,
            told: Some(v("0.5.0")),
        };
        assert_eq!(Checked::parse(&checked.text()), checked);
        assert_eq!(Checked::parse("garbage"), Checked::default());
        assert!(!checked.due(1_000 + 60));
        assert!(checked.due(1_000 + CHECK_EVERY.as_secs()));
        assert!(checked.due(10));
    }

    /// A `curl` that copies from `$RAF_TEST_ROOT/served` instead of the network.
    const FAKE_CURL: &str = r#"#!/bin/sh
while [ $# -gt 1 ]; do
    [ "$1" != --output ] || to=$2
    shift
done
cp "$RAF_TEST_ROOT/served/${1##*/}" "$to"
"#;

    /// Runs in a child process, so that `PATH` and the cache folder can be temporary ones.
    #[test]
    fn a_release_replaces_the_program_only_when_its_checksum_matches() {
        use std::os::unix::fs::PermissionsExt;
        let fake_curl = |root: &Path, command: &mut Command| {
            let bin = root.join("bin");
            std::fs::create_dir(&bin).unwrap();
            std::fs::write(bin.join("curl"), FAKE_CURL).unwrap();
            std::fs::set_permissions(bin.join("curl"), std::fs::Permissions::from_mode(0o755))
                .unwrap();
            let mut path = bin.into_os_string();
            path.push(":");
            path.push(std::env::var_os("PATH").unwrap());
            command.env("PATH", path);
        };
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "a_release_replaces_the_program_only_when_its_checksum_matches",
            fake_curl,
        ) else {
            return;
        };
        let served = root.join("served");
        let name = archive_name(v("9.0.0"), "x86_64");
        let folder = name.trim_end_matches(".tar.gz");
        std::fs::create_dir_all(served.join(folder)).unwrap();
        std::fs::write(served.join(folder).join("raf"), "new").unwrap();
        let archive = served.join(&name);
        run(
            Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(&served)
                .arg(folder),
            "tar",
        )
        .unwrap();
        let apps = root.join("apps");
        std::fs::create_dir(&apps).unwrap();
        let program = apps.join("raf");
        std::fs::write(&program, "old").unwrap();
        let install = || install_archive(&program, v("9.0.0"), "x86_64");
        let sums = served.join(format!("{name}.sha256"));

        assert!(install().unwrap_err().contains("cannot download"));
        std::fs::write(&sums, format!("{}  {name}\n", "0".repeat(64))).unwrap();
        assert!(install().unwrap_err().contains("does not match"));
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "old");

        let sum = sha256_of(&archive).unwrap();
        std::fs::write(&sums, format!("{sum}  {name}\n")).unwrap();
        install().unwrap();
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "new");
        let mode = std::fs::metadata(&program).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(std::fs::read_dir(&apps).unwrap().count(), 1);
        assert!(!root.join("cache/raf/update").exists());
    }

    #[test]
    fn probing_a_folder_leaves_nothing_behind() {
        let folder = tempfile::tempdir().unwrap();
        assert!(can_write_in(folder.path()));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        assert!(!can_write_in(&folder.path().join("absent")));
    }

    #[test]
    fn the_check_state_is_saved_and_loaded() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "the_check_state_is_saved_and_loaded",
            |_, _| {},
        ) else {
            return;
        };
        assert_eq!(Checked::load(), Checked::default());
        let checked = Checked {
            at: 42,
            told: Some(v("0.5.0")),
        };
        checked.save();
        assert_eq!(Checked::load(), checked);
        assert!(root.join("state/raf/update").exists());
    }
}
