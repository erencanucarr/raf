mod cli;
mod config;
mod diagnostics;
mod folder;
mod locale;
mod operations;
#[cfg(test)]
mod perf;
mod places;
mod service;
#[cfg(test)]
mod testing;
mod ui;
use std::ffi::OsString;

use gtk::glib;

fn main() -> glib::ExitCode {
    service::media::find_installed_plugins();
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match cli::parse(&arguments) {
        cli::Command::Done(code) => glib::ExitCode::from(code),
        cli::Command::RunService => {
            service::app::run(&[OsString::from("--gapplication-service")], true)
        }
        cli::Command::OpenWindows => service::app::run(&arguments, false),
    }
}
