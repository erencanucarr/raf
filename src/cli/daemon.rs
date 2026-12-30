use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

use super::{SUCCESS, USAGE, USAGE_ERROR};
use crate::service::app::APPLICATION_ID;
use crate::service::launcher;

const UNIT: &str = "raf.service";
const WRITTEN_MARK: &str = "X-Raf-Written=true";

fn bus_call(method: &str, name: &str) -> Result<glib::Variant, glib::Error> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    connection.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        method,
        Some(&(name,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2000,
        gio::Cancellable::NONE,
    )
}

pub fn running_pid() -> Option<u32> {
    let owned = bus_call("NameHasOwner", APPLICATION_ID)
        .ok()?
        .get::<(bool,)>()?
        .0;
    if !owned {
        return None;
    }
    let pid = bus_call("GetConnectionUnixProcessID", APPLICATION_ID)
        .ok()
        .and_then(|reply| reply.get::<(u32,)>())
        .map_or(0, |(pid,)| pid);
    Some(pid)
}

pub fn ping() -> Result<u8, String> {
    match running_pid() {
        Some(pid) => {
            println!("raf is running (pid {pid})");
            Ok(SUCCESS)
        }
        None => Err("raf is not running".to_string()),
    }
}

pub fn wait_until_stopped(limit: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if running_pid().is_none() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    running_pid().is_none()
}

pub fn quit() -> Result<u8, String> {
    if running_pid().is_none() {
        return Err("raf is not running".to_string());
    }
    launcher::stop_running_service(APPLICATION_ID);
    if wait_until_stopped(Duration::from_secs(3)) {
        println!("raf stopped");
        Ok(SUCCESS)
    } else {
        Err("raf did not stop within 3 seconds".to_string())
    }
}

fn systemctl(arguments: &[&str]) -> Result<(bool, String), String> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .output()
        .map_err(|error| format!("cannot run systemctl: {error}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    }
    Ok((output.status.success(), text))
}

fn written_unit_path() -> PathBuf {
    glib::user_config_dir()
        .join("systemd")
        .join("user")
        .join(UNIT)
}

pub fn unit_text(program: &str) -> String {
    format!(
        "[Unit]\n\
         Description=Raf file manager service\n\
         PartOf=graphical-session.target\n\
         After=graphical-session.target\n\
         {WRITTEN_MARK}\n\
         \n\
         [Service]\n\
         Type=dbus\n\
         BusName={APPLICATION_ID}\n\
         ExecStart={program} --gapplication-service\n\
         Restart=on-failure\n\
         \n\
         [Install]\n\
         WantedBy=graphical-session.target\n"
    )
}

fn unit_exists() -> Result<bool, String> {
    Ok(systemctl(&["cat", UNIT])?.0)
}

fn we_wrote_the_unit() -> bool {
    std::fs::read_to_string(written_unit_path()).is_ok_and(|text| text.contains(WRITTEN_MARK))
}

fn enable() -> Result<u8, String> {
    if !unit_exists()? {
        let program = std::env::current_exe()
            .map_err(|error| format!("cannot find the raf program: {error}"))?;
        let path = written_unit_path();
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)
                .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        }
        std::fs::write(&path, unit_text(&program.display().to_string()))
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        systemctl(&["daemon-reload"])?;
        println!("wrote {}", path.display());
    }
    let (active, _) = systemctl(&["is-active", UNIT])?;
    if !active && running_pid().is_some() {
        launcher::stop_running_service(APPLICATION_ID);
        if !wait_until_stopped(Duration::from_secs(3)) {
            return Err("the running raf did not stop; run raf quit and try again".to_string());
        }
    }
    let (enabled, message) = systemctl(&["enable", "--now", UNIT])?;
    if !enabled {
        return Err(format!("systemctl could not enable {UNIT}: {message}"));
    }
    let (session, _) = systemctl(&["is-active", "graphical-session.target"])?;
    if !session {
        eprintln!(
            "raf: graphical-session.target is not active in this session, so the service will not start at login; raf still starts on demand"
        );
    }
    println!("raf starts with your session");
    Ok(SUCCESS)
}

fn disable() -> Result<u8, String> {
    let (disabled, message) = systemctl(&["disable", "--now", UNIT])?;
    if !disabled && unit_exists()? {
        return Err(format!("systemctl could not disable {UNIT}: {message}"));
    }
    if we_wrote_the_unit() {
        let path = written_unit_path();
        std::fs::remove_file(&path)
            .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
        systemctl(&["daemon-reload"])?;
        println!("removed {}", path.display());
    }
    println!("raf starts on demand");
    Ok(SUCCESS)
}

fn status() -> Result<u8, String> {
    let (_, path) = systemctl(&["show", "--property=FragmentPath", "--value", UNIT])?;
    let (_, enabled) = systemctl(&["is-enabled", UNIT])?;
    let (_, active) = systemctl(&["is-active", UNIT])?;
    let path = if path.is_empty() {
        "none".to_string()
    } else {
        path
    };
    println!("unit:    {path}");
    println!("enabled: {enabled}");
    println!("active:  {active}");
    match running_pid() {
        Some(pid) => println!("service: running (pid {pid})"),
        None => println!("service: not running"),
    }
    Ok(SUCCESS)
}

pub fn service(arguments: &[std::ffi::OsString]) -> Result<u8, String> {
    match arguments.first().and_then(|word| word.to_str()) {
        Some("enable") if arguments.len() == 1 => enable(),
        Some("disable") if arguments.len() == 1 => disable(),
        Some("status") if arguments.len() == 1 => status(),
        _ => {
            eprintln!("{USAGE}");
            Ok(USAGE_ERROR)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_written_unit_runs_the_program_and_carries_the_mark() {
        let text = unit_text("/usr/bin/raf");
        assert!(text.contains("ExecStart=/usr/bin/raf --gapplication-service\n"));
        assert!(text.contains("BusName=dev.erencan.Raf\n"));
        assert!(text.contains(WRITTEN_MARK));
        assert!(text.ends_with("WantedBy=graphical-session.target\n"));
    }
}
