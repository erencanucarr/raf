use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::daemon::{running_pid, wait_until_stopped};
use super::{SUCCESS, USAGE, USAGE_ERROR};
use crate::service::app::APPLICATION_ID;
use crate::service::launcher;
use crate::service::update::{self, Install, Version};

const ARCH: &str = std::env::consts::ARCH;

struct Options {
    check: bool,
    yes: bool,
}

fn options(arguments: &[OsString]) -> Option<Options> {
    let mut options = Options {
        check: false,
        yes: false,
    };
    for argument in arguments {
        match argument.to_str()? {
            "--check" => options.check = true,
            "--yes" | "-y" => options.yes = true,
            _ => return None,
        }
    }
    Some(options)
}

fn confirm(question: &str, yes: bool) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "{question} Run raf update --yes to go ahead without being asked"
        ));
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|error| format!("cannot read the answer: {error}"))?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes" | "Yes"))
}

fn wait_until_running(limit: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if running_pid().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Restarts a running service on the new program, with its windows. A service older than
/// 0.5.0 cannot find a program that was replaced under it, so it is started here instead; it
/// reopens the same windows.
fn restart_service(program: &Path) {
    if running_pid().is_none() {
        return;
    }
    if !launcher::restart_running_service(APPLICATION_ID)
        || !wait_until_stopped(Duration::from_secs(5))
    {
        println!(
            "The running raf did not restart; run raf quit, then raf, to use the new version."
        );
        return;
    }
    if wait_until_running(Duration::from_secs(5)) {
        println!("The running raf restarted with the new version.");
        return;
    }
    let started = Command::new(program)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    if started.is_ok() && wait_until_running(Duration::from_secs(5)) {
        println!("The running raf restarted with the new version.");
    } else {
        println!("Start raf again to use the new version.");
    }
}

fn from_source(
    checkout: &Path,
    profile: &str,
    options: &Options,
    program: &Path,
) -> Result<u8, String> {
    let current = Version::current();
    println!(
        "raf {current}, built from the checkout in {}",
        checkout.display()
    );
    if options.check {
        if let Ok(latest) = update::latest() {
            println!("The latest release is {latest}.");
        }
        println!("raf update pulls the checkout and builds it again.");
        return Ok(SUCCESS);
    }
    if !confirm(
        &format!("Pull {} and build it again?", checkout.display()),
        options.yes,
    )? {
        return Ok(SUCCESS);
    }
    update::update_source(checkout, profile)?;
    println!("Built raf from {}.", checkout.display());
    restart_service(program);
    Ok(SUCCESS)
}

pub fn run(arguments: &[OsString]) -> Result<u8, String> {
    let Some(options) = options(arguments) else {
        eprintln!("{USAGE}");
        return Ok(USAGE_ERROR);
    };
    let program =
        std::env::current_exe().map_err(|error| format!("cannot find the raf program: {error}"))?;
    let install = update::detect(&program);
    if let Install::Source { checkout, profile } = &install {
        return from_source(checkout, profile, &options, &program);
    }
    let current = Version::current();
    let latest = update::latest()?;
    if latest <= current {
        println!("raf {current} is the latest release.");
        return Ok(SUCCESS);
    }
    println!("raf {latest} is out; this is {current}.");
    match &install {
        Install::Archive { program } => {
            if options.check {
                println!("raf update replaces {} with it.", program.display());
                return Ok(SUCCESS);
            }
            if !confirm(
                &format!("Replace {} with raf {latest}?", program.display()),
                options.yes,
            )? {
                return Ok(SUCCESS);
            }
            update::install_archive(program, latest, ARCH)?;
            println!("Installed raf {latest} in {}.", program.display());
            restart_service(program);
        }
        other => println!("{}", update::instructions(other, latest, ARCH)),
    }
    Ok(SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn options_are_read_and_others_refused() {
        let read = options(&words(&["--check", "-y"])).unwrap();
        assert!(read.check && read.yes);
        let none = options(&[]).unwrap();
        assert!(!none.check && !none.yes);
        assert!(options(&words(&["--force"])).is_none());
    }
}
