mod actions;
mod config;
mod daemon;
mod logs;
mod palette;
mod update;

use std::ffi::OsString;

pub const SUCCESS: u8 = 0;
pub const FAILURE: u8 = 1;
pub const USAGE_ERROR: u8 = 2;

pub const USAGE: &str = "\
Usage:
  raf [FOLDER|URI]...           open a window, with a tab for each folder
  raf daemon                    run the service yourself; windows start it on demand
  raf ping                      check whether the service is running
  raf quit                      stop the service
  raf service enable            start the service with your session
  raf service disable           start it on demand again
  raf service status            show the unit and whether the service runs
  raf log [-n N] [--follow]     show the last lines of the service log
  raf log --path | --report     print the log's path, or a block for a bug report
  raf config check [FILE]       check the config file and list what is wrong
  raf config get KEY            print the value of a setting
  raf config set KEY VALUE      change a setting, keeping comments and layout
  raf config unset KEY          remove a setting so its default applies
  raf config template           print a commented config with every default
  raf palette list              list the built-in palettes and your own
  raf palette template [NAME]   print a palette to start your own from
  raf palette check [FILE]      check your palette files and list what is wrong
  raf actions [list]            list your custom actions and what is wrong with them
  raf actions check [FILE]      check your action files and list what is wrong
  raf update [--yes]            install the latest release, or say how to
  raf update --check            say whether a newer release is out
  raf --version                 print the version";

pub enum Command {
    Done(u8),
    RunService,
    OpenWindows,
}

fn text(argument: &OsString) -> Result<&str, String> {
    argument
        .to_str()
        .ok_or_else(|| "arguments must be valid UTF-8".to_string())
}

fn finish(outcome: Result<u8, String>) -> u8 {
    outcome.unwrap_or_else(|problem| {
        eprintln!("raf: {problem}");
        FAILURE
    })
}

pub fn parse(arguments: &[OsString]) -> Command {
    let Some(first) = arguments.first().and_then(|word| word.to_str()) else {
        return Command::OpenWindows;
    };
    let rest = &arguments[1..];
    match first {
        "config" => Command::Done(config::run(rest)),
        "palette" => Command::Done(palette::run(rest)),
        "actions" => Command::Done(actions::run(rest)),
        "daemon" if rest.is_empty() => Command::RunService,
        "ping" if rest.is_empty() => Command::Done(finish(daemon::ping())),
        "quit" if rest.is_empty() => Command::Done(finish(daemon::quit())),
        "service" => Command::Done(finish(daemon::service(rest))),
        "log" => Command::Done(finish(logs::run(rest))),
        "update" => Command::Done(finish(update::run(rest))),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Command::Done(SUCCESS)
        }
        "daemon" | "ping" | "quit" => {
            eprintln!("{USAGE}");
            Command::Done(USAGE_ERROR)
        }
        _ => Command::OpenWindows,
    }
}
