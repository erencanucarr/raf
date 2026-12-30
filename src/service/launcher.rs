use std::collections::HashMap;
use std::ffi::OsString;

use gtk::gio;
use gtk::gio::prelude::*;
use gtk::glib;

const APPLICATION_INTERFACE: &str = "org.freedesktop.Application";

type PlatformData = HashMap<String, glib::Variant>;

pub fn object_path(application_id: &str) -> String {
    format!("/{}", application_id.replace('.', "/").replace('-', "_"))
}

fn is_option(argument: &OsString) -> bool {
    argument.as_encoded_bytes().starts_with(b"-")
}

pub fn locations_to_open(arguments: &[OsString]) -> Option<Vec<String>> {
    if arguments.iter().any(is_option) {
        return None;
    }
    Some(
        arguments
            .iter()
            .map(|argument| gio::File::for_commandline_arg(argument).uri().to_string())
            .collect(),
    )
}

fn platform_data() -> PlatformData {
    let mut data = PlatformData::new();
    if let Ok(token) = std::env::var("XDG_ACTIVATION_TOKEN") {
        data.insert("activation-token".to_string(), token.to_variant());
    }
    if let Ok(startup_id) = std::env::var("DESKTOP_STARTUP_ID") {
        data.insert("desktop-startup-id".to_string(), startup_id.to_variant());
    }
    data
}

fn call_running_service(
    application_id: &str,
    method: &str,
    parameters: glib::Variant,
) -> Result<(), glib::Error> {
    let connection = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    connection
        .call_sync(
            Some(application_id),
            &object_path(application_id),
            APPLICATION_INTERFACE,
            method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
            gio::Cancellable::NONE,
        )
        .map(|_| ())
}

fn open_parameters(locations: Vec<String>, platform_data: PlatformData) -> glib::Variant {
    (locations, platform_data).to_variant()
}

pub fn show_in_running_service(application_id: &str, arguments: &[OsString]) -> bool {
    let Some(locations) = locations_to_open(arguments) else {
        return false;
    };
    let outcome = if locations.is_empty() {
        call_running_service(application_id, "Activate", (platform_data(),).to_variant())
    } else {
        call_running_service(
            application_id,
            "Open",
            open_parameters(locations, platform_data()),
        )
    };
    outcome.is_ok()
}

fn activate_in_running_service(application_id: &str, action: &str) -> bool {
    let no_parameters: Vec<glib::Variant> = Vec::new();
    let parameters = (action, no_parameters, platform_data()).to_variant();
    call_running_service(application_id, "ActivateAction", parameters).is_ok()
}

pub fn stop_running_service(application_id: &str) {
    let _ = activate_in_running_service(application_id, "quit");
}

/// Asks the running service to start again from its program, reopening its windows.
pub fn restart_running_service(application_id: &str) -> bool {
    activate_in_running_service(application_id, "restart")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn object_path_follows_the_application_id() {
        assert_eq!(object_path("dev.erencan.Raf"), "/dev/erencan/Raf");
        assert_eq!(object_path("org.example.my-app"), "/org/example/my_app");
    }

    #[test]
    fn plain_arguments_become_uris() {
        let locations = locations_to_open(&arguments(&["/tmp/a b", "sftp://host/dir"])).unwrap();
        assert_eq!(locations, ["file:///tmp/a%20b", "sftp://host/dir"]);
    }

    #[test]
    fn relative_paths_resolve_against_the_working_directory() {
        let locations = locations_to_open(&arguments(&["some/folder"])).unwrap();
        let expected = gio::File::for_path(std::env::current_dir().unwrap().join("some/folder"));
        assert_eq!(locations, [expected.uri().to_string()]);
    }

    #[test]
    fn open_sends_the_locations_and_the_platform_data() {
        let parameters = open_parameters(vec!["file:///tmp".to_string()], PlatformData::new());
        assert_eq!(parameters.type_().as_str(), "(asa{sv})");
        let (locations, _) = parameters.get::<(Vec<String>, PlatformData)>().unwrap();
        assert_eq!(locations, ["file:///tmp"]);
    }

    #[test]
    fn no_arguments_means_a_plain_activation() {
        assert_eq!(locations_to_open(&[]), Some(Vec::new()));
    }

    #[test]
    fn options_are_left_to_the_full_application() {
        assert_eq!(
            locations_to_open(&arguments(&["--gapplication-service"])),
            None
        );
        assert_eq!(locations_to_open(&arguments(&["/tmp", "--quit"])), None);
    }
}
