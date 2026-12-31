use std::path::Path;
use std::process::{Command, Output};

fn raf(home: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_raf"))
        .args(arguments)
        .env_clear()
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/raf-test-bus",
        )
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
