use std::path::Path;
use std::process::{Command, Output};

fn command(program: &Path, home: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/raf-test-bus",
        );
    command
}

fn raf(home: &Path, arguments: &[&str]) -> Output {
    command(Path::new(env!("CARGO_BIN_EXE_raf")), home, arguments)
        .output()
        .unwrap()
}

/// Puts a shell script named `name` in `home/bin`. Tests make that folder the whole `PATH`,
/// so no real program of that name can run.
fn fake_program(home: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let folder = home.join("bin");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn raf_with_fakes(home: &Path, arguments: &[&str]) -> Output {
    command(Path::new(env!("CARGO_BIN_EXE_raf")), home, arguments)
        .env("PATH", home.join("bin"))
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn set_then_get_round_trips_through_the_file() {
    let home = tempfile::tempdir().unwrap();
    let set = raf(home.path(), &["config", "set", "view.default", "grid"]);
    assert!(set.status.success());
    assert_eq!(stdout(&set), "view.default = \"grid\"\n");
    let get = raf(home.path(), &["config", "get", "view.default"]);
    assert_eq!(stdout(&get), "\"grid\"\n");
    let written = std::fs::read_to_string(home.path().join("config/raf/config.toml")).unwrap();
    assert_eq!(written, "[view]\ndefault = \"grid\"\n");
    let unset = raf(home.path(), &["config", "unset", "view.default"]);
    assert_eq!(stdout(&unset), "view.default = \"list\"\n");
    let left = std::fs::read_to_string(home.path().join("config/raf/config.toml")).unwrap();
    assert_eq!(left, "");
}

#[test]
fn check_fails_on_errors_and_passes_on_warnings() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("bad.toml");
    std::fs::write(&file, "[view]\ndefault = \"tree\"\n").unwrap();
    let bad = raf(home.path(), &["config", "check", file.to_str().unwrap()]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(stdout(&bad).contains("error: view.default = \"tree\""));
    std::fs::write(&file, "[view]\nshow_hiden = true\n").unwrap();
    let warned = raf(home.path(), &["config", "check", file.to_str().unwrap()]);
    assert_eq!(warned.status.code(), Some(0));
    assert!(stdout(&warned).contains("did you mean view.show_hidden?"));
}

#[test]
fn the_template_is_a_valid_config() {
    let home = tempfile::tempdir().unwrap();
    let template = raf(home.path(), &["config", "template"]);
    assert!(template.status.success());
    let file = home.path().join("template.toml");
    std::fs::write(&file, &template.stdout).unwrap();
    let checked = raf(home.path(), &["config", "check", file.to_str().unwrap()]);
    assert_eq!(stdout(&checked), format!("{}: ok\n", file.display()));
}

#[test]
fn service_commands_report_a_missing_service() {
    let home = tempfile::tempdir().unwrap();
    for command in ["ping", "quit"] {
        let output = raf(home.path(), &[command]);
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("raf is not running"));
    }
}

#[test]
fn the_log_lives_in_the_state_folder() {
    let home = tempfile::tempdir().unwrap();
    let path = raf(home.path(), &["log", "--path"]);
    assert_eq!(
        stdout(&path),
        format!("{}\n", home.path().join("state/raf/raf.log").display())
    );
    let state = home.path().join("state/raf");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("raf.log"), "one\ntwo\nthree\n").unwrap();
    let tail = raf(home.path(), &["log", "-n", "2"]);
    assert_eq!(stdout(&tail), "two\nthree\n");
}

#[test]
fn misuse_prints_the_usage_and_exits_2() {
    let home = tempfile::tempdir().unwrap();
    for arguments in [
        &["ping", "now"][..],
        &["service", "restart"],
        &["log", "-n"],
        &["config", "frobnicate"],
        &["palette", "paint"],
        &["actions", "paint"],
    ] {
        let output = raf(home.path(), arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
    }
}

#[test]
fn a_palette_from_the_template_is_listed_checked_and_chosen() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("config/raf/palettes");
    std::fs::create_dir_all(&folder).unwrap();
    let template = raf(home.path(), &["palette", "template", "nord"]);
    assert!(template.status.success());
    std::fs::write(folder.join("mine.toml"), &template.stdout).unwrap();
    let checked = raf(home.path(), &["palette", "check"]);
    assert_eq!(
        stdout(&checked),
        format!("{}: ok\n", folder.join("mine.toml").display())
    );
    let set = raf(home.path(), &["config", "set", "theme.palette", "mine"]);
    assert!(set.status.success());
    let listed = stdout(&raf(home.path(), &["palette", "list"]));
    assert!(listed.starts_with("  system  "), "{listed}");
    assert!(listed.contains("\n* mine "), "{listed}");
    std::fs::write(folder.join("mine.toml"), "[dark]\naccent = \"red\"\n").unwrap();
    let broken = raf(home.path(), &["config", "check"]);
    assert_eq!(broken.status.code(), Some(1));
    assert!(stdout(&broken).contains("mine.toml: line 2: error: dark.accent"));
    let missing = raf(home.path(), &["palette", "template", "absent"]);
    assert_eq!(missing.status.code(), Some(1));
}

#[test]
fn without_a_desktop_the_system_palette_shows_graphite() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("config/raf")).unwrap();
    std::fs::write(home.path().join("config/raf/config.toml"), "").unwrap();
    let ground = raf(home.path(), &["config", "get", "theme.dark.ground"]);
    assert_eq!(stdout(&ground), "\"#0a0a0c\"\n");
    let listed = stdout(&raf(home.path(), &["palette", "list"]));
    assert!(listed.starts_with("* system  "), "{listed}");
    let template = raf(home.path(), &["palette", "template", "system"]);
    assert!(template.status.success());
    assert!(stdout(&template).contains("# Started from the system palette.\n"));
}

#[test]
fn actions_are_listed_and_checked() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("config/raf/actions");
    let empty = raf(home.path(), &["actions", "check"]);
    assert!(empty.status.success());
    assert!(stdout(&empty).ends_with("actions: no action files\n"));
    std::fs::create_dir_all(&folder).unwrap();
    // Modes set outright: an action folder or file others can write is refused.
    let chmod = |path: &Path, mode| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    chmod(&folder, 0o755);
    std::fs::write(
        folder.join("code.toml"),
        "name = \"Open in VS Code\"\ncommand = \"code {paths}\"\nwhere = \"both\"\n",
    )
    .unwrap();
    chmod(&folder.join("code.toml"), 0o644);
    let checked = raf(home.path(), &["actions", "check"]);
    assert!(checked.status.success());
    assert_eq!(
        stdout(&checked),
        format!("{}: ok\n", folder.join("code.toml").display())
    );
    let listed = stdout(&raf(home.path(), &["actions"]));
    assert_eq!(listed, "code.toml  Open in VS Code  both; anything\n");
    std::fs::write(
        folder.join("bad.toml"),
        "name = \"Bad\"\ncommand = \"x {paths}s\"\n",
    )
    .unwrap();
    chmod(&folder.join("bad.toml"), 0o644);
    let broken = raf(home.path(), &["actions", "check"]);
    assert_eq!(broken.status.code(), Some(1));
    assert!(stdout(&broken).contains("bad.toml: line 2: error: {paths} must be a whole argument"));
}

const FAKE_SYSTEMCTL: &str = r#"
echo "$*" >> "$HOME/calls"
case "$*" in
    *"cat raf.service"*) [ -e "$XDG_CONFIG_HOME/systemd/user/raf.service" ] ;;
    *"is-active graphical-session.target"*) echo active ;;
    *"is-active"*) echo inactive; exit 3 ;;
    *"enable --now"*) [ ! -e "$HOME/refuse" ] || { echo "access denied" >&2; exit 1; } ;;
esac
"#;

#[test]
fn enabling_the_service_writes_a_unit_and_disabling_removes_it() {
    let home = tempfile::tempdir().unwrap();
    fake_program(home.path(), "systemctl", FAKE_SYSTEMCTL);
    let unit = home.path().join("config/systemd/user/raf.service");
    let enabled = raf_with_fakes(home.path(), &["service", "enable"]);
    assert!(enabled.status.success(), "{enabled:?}");
    let text = std::fs::read_to_string(&unit).unwrap();
    assert!(text.contains(&format!(
        "ExecStart={} --gapplication-service\n",
        env!("CARGO_BIN_EXE_raf")
    )));
    let calls = std::fs::read_to_string(home.path().join("calls")).unwrap();
    let reload = calls.find("daemon-reload").unwrap();
    assert!(reload < calls.find("enable --now raf.service").unwrap());

    let disabled = raf_with_fakes(home.path(), &["service", "disable"]);
    assert!(disabled.status.success(), "{disabled:?}");
    assert!(!unit.exists());
}

#[test]
fn a_unit_raf_did_not_write_is_left_alone() {
    let home = tempfile::tempdir().unwrap();
    fake_program(home.path(), "systemctl", FAKE_SYSTEMCTL);
    let folder = home.path().join("config/systemd/user");
    std::fs::create_dir_all(&folder).unwrap();
    let unit = folder.join("raf.service");
    let mine = "[Service]\nExecStart=/opt/raf\n";
    std::fs::write(&unit, mine).unwrap();
    for action in ["enable", "disable"] {
        let output = raf_with_fakes(home.path(), &["service", action]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(std::fs::read_to_string(&unit).unwrap(), mine, "{action}");
    }
}

#[test]
fn a_refused_enable_fails_with_the_reason() {
    let home = tempfile::tempdir().unwrap();
    fake_program(home.path(), "systemctl", FAKE_SYSTEMCTL);
    std::fs::write(home.path().join("refuse"), "").unwrap();
    let output = raf_with_fakes(home.path(), &["service", "enable"]);
    assert_eq!(output.status.code(), Some(1));
    let shown = String::from_utf8_lossy(&output.stderr);
    assert!(shown.contains("could not enable raf.service"), "{shown}");
}

const FAKE_CURL: &str = r#"
[ ! -e "$HOME/offline" ] || { echo "no route to host" >&2; exit 7; }
printf 'https://github.com/erencanucarr/raf/releases/tag/v%s' "$(read -r v < "$HOME/latest"; echo "$v")"
"#;

/// A home with the built program linked in at `place`, and fake network and build tools. The
/// program must not run from the real target folder, where `raf update` finds this checkout.
fn home_with_program(place: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let program = home.path().join(place);
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::hard_link(env!("CARGO_BIN_EXE_raf"), &program).unwrap();
    fake_program(home.path(), "curl", FAKE_CURL);
    for name in ["git", "cargo"] {
        let script = format!(
            "echo \"{name} $* in $PWD\" >> \"$HOME/calls\"\n[ ! -e \"$HOME/{name}-fails\" ]\n"
        );
        fake_program(home.path(), name, &script);
    }
    std::fs::write(home.path().join("latest"), "99.0.0\n").unwrap();
    (home, program)
}

fn update(home: &Path, program: &Path, arguments: &[&str]) -> Output {
    command(program, home, arguments)
        .env("PATH", home.join("bin"))
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_copied_out_build_is_told_how_to_update() {
    let (home, program) = home_with_program("apps/raf");
    let newer = update(home.path(), &program, &["update"]);
    assert!(newer.status.success(), "{newer:?}");
    assert!(stdout(&newer).contains("raf 99.0.0 is out"));
    assert!(stdout(&newer).contains("was built from source"));

    std::fs::write(home.path().join("latest"), "0.0.1\n").unwrap();
    let current = update(home.path(), &program, &["update"]);
    assert!(stdout(&current).contains("is the latest release"));

    std::fs::write(home.path().join("offline"), "").unwrap();
    let offline = update(home.path(), &program, &["update"]);
    assert_eq!(offline.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&offline.stderr).contains("no route to host"));
    assert!(!home.path().join("calls").exists());
}

#[test]
fn a_checkout_is_pulled_and_built_only_when_agreed() {
    let (home, program) = home_with_program("src/target/release/raf");
    let checkout = home.path().join("src");
    std::fs::create_dir(checkout.join(".git")).unwrap();
    std::fs::write(checkout.join("Cargo.toml"), "[package]\nname = \"raf\"\n").unwrap();
    let calls = home.path().join("calls");

    let check = update(home.path(), &program, &["update", "--check"]);
    assert!(stdout(&check).contains("The latest release is 99.0.0."));
    let unasked = update(home.path(), &program, &["update"]);
    assert_eq!(unasked.status.code(), Some(1));
    assert!(!calls.exists());

    let agreed = update(home.path(), &program, &["update", "--yes"]);
    assert!(agreed.status.success(), "{agreed:?}");
    let pull = format!(
        "git -C {} pull --ff-only in {}\n",
        checkout.display(),
        home.path().display()
    );
    let build = format!("cargo build --locked --release in {}\n", checkout.display());
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        pull.clone() + &build
    );

    std::fs::remove_file(&calls).unwrap();
    std::fs::write(home.path().join("git-fails"), "").unwrap();
    let failed = update(home.path(), &program, &["update", "--yes"]);
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), pull);
}

#[test]
fn choosing_an_absent_palette_or_icon_theme_warns_but_saves() {
    let home = tempfile::tempdir().unwrap();
    for (key, warning) in [
        ("theme.palette", "there is no palette"),
        ("theme.icon_theme", "there is no icon theme"),
    ] {
        let set = raf(home.path(), &["config", "set", key, "raf-absent"]);
        assert!(set.status.success(), "{set:?}");
        assert!(String::from_utf8_lossy(&set.stderr).contains(warning));
        let get = raf(home.path(), &["config", "get", key]);
        assert_eq!(stdout(&get), "\"raf-absent\"\n");
    }
}

#[test]
fn lists_are_set_from_toml_and_bad_keys_change_nothing() {
    let home = tempfile::tempdir().unwrap();
    let list = "[\"files\", \"sidebar\"]";
    let set = raf(home.path(), &["config", "set", "theme.blur_areas", list]);
    assert_eq!(stdout(&set), format!("theme.blur_areas = {list}\n"));
    let file = home.path().join("config/raf/config.toml");
    let before = std::fs::read_to_string(&file).unwrap();
    let mixed = raf(home.path(), &["config", "set", "theme.blur_areas", "[1]"]);
    assert_eq!(mixed.status.code(), Some(1));
    let unknown = raf(home.path(), &["config", "set", "view.absent", "1"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

#[test]
fn checking_without_a_config_file_passes() {
    let home = tempfile::tempdir().unwrap();
    let checked = raf(home.path(), &["config", "check"]);
    assert!(checked.status.success());
    assert!(stdout(&checked).contains("no config file; the defaults are in use"));
    assert!(!home.path().join("config/raf").exists());
}

#[test]
fn the_report_holds_the_version_the_check_and_both_logs() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("state/raf");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("raf.log.1"), "older\n").unwrap();
    std::fs::write(state.join("raf.log"), "newer\n").unwrap();
    let report = raf(home.path(), &["log", "--report"]);
    assert!(report.status.success());
    let text = stdout(&report);
    assert!(text.contains(&format!("raf {}\n", env!("CARGO_PKG_VERSION"))));
    assert!(text.contains("service: not running\n"), "{text}");
    assert!(text.ends_with("older\nnewer\n```\n"), "{text}");
}

#[test]
fn following_the_log_prints_new_lines_and_survives_rotation() {
    use std::io::{BufRead, Write};
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join("state/raf");
    std::fs::create_dir_all(&state).unwrap();
    let log = state.join("raf.log");
    std::fs::write(&log, "a line from before\n").unwrap();
    let mut child = command(
        Path::new(env!("CARGO_BIN_EXE_raf")),
        home.path(),
        &["log", "-f"],
    )
    .stdout(std::process::Stdio::piped())
    .spawn()
    .unwrap();
    let output = child.stdout.take().unwrap();
    let (sender, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(output)
            .lines()
            .map_while(Result::ok)
        {
            let _ = sender.send(line);
        }
    });
    let wait = |seconds| {
        lines
            .recv_timeout(std::time::Duration::from_secs(seconds))
            .ok()
    };
    let before = wait(10);
    // The position to follow from is read only after the old lines are printed, so a line
    // added too early is not shown. Numbered lines are added until one comes through.
    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    let mut added = None;
    for number in 0..40 {
        writeln!(file, "added {number}").unwrap();
        added = wait(1);
        if added.is_some() {
            break;
        }
    }
    std::fs::rename(&log, state.join("raf.log.1")).unwrap();
    std::fs::write(&log, "rotated\n").unwrap();
    // Numbered lines added while the first was on its way may still come before it.
    let rotated = std::iter::from_fn(|| wait(10)).find(|line| !line.starts_with("added "));
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(before.as_deref(), Some("a line from before"));
    assert!(added.is_some_and(|line| line.starts_with("added ")));
    assert_eq!(rotated.as_deref(), Some("rotated"));
}
