use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use super::Target;

pub const MOUNT_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Attempt {
    pub cancellable: gio::Cancellable,
    pub operation: gtk::MountOperation,
    timer: Rc<Cell<Option<glib::SourceId>>>,
    timed_out: Rc<Cell<bool>>,
}

/// The dialogs a mount, an unmount or an eject asks its questions in.
pub fn dialogs(parent: &impl IsA<gtk::Window>, own_dialogs: bool) -> gtk::MountOperation {
    let operation = gtk::MountOperation::new(Some(parent));
    if own_dialogs {
        crate::ui::mount_dialog::attach(&operation, parent.upcast_ref());
    }
    operation
}

fn pause(timer: &Cell<Option<glib::SourceId>>) {
    if let Some(id) = timer.take() {
        id.remove();
    }
}

impl Attempt {
    pub fn start(parent: &impl IsA<gtk::Window>, timeout: Duration, own_dialogs: bool) -> Self {
        let cancellable = gio::Cancellable::new();
        let operation = dialogs(parent, own_dialogs);
        let timer: Rc<Cell<Option<glib::SourceId>>> = Rc::default();
        let timed_out: Rc<Cell<bool>> = Rc::default();
        let id = glib::timeout_add_local_once(
            timeout,
            glib::clone!(
                #[strong]
                cancellable,
                #[strong]
                timer,
                #[strong]
                timed_out,
                move || {
                    timer.take();
                    timed_out.set(true);
                    cancellable.cancel();
                }
            ),
        );
        timer.set(Some(id));
        let waiting = Rc::clone(&timer);
        operation.connect_ask_password(move |_, _, _, _, _| pause(&waiting));
        let waiting = Rc::clone(&timer);
        operation.connect_local("ask-question", false, move |_| {
            pause(&waiting);
            None
        });
        Self {
            cancellable,
            operation,
            timer,
            timed_out,
        }
    }

    pub fn finish(&self) -> bool {
        pause(&self.timer);
        self.timed_out.get()
    }
}

/// A way to take a mounted drive or network location away.
#[derive(Clone)]
pub enum Removal {
    Unmount(gio::Mount),
    Disconnect(gio::Mount),
    Eject(gio::Drive),
    /// Unmounts everything on the drive and powers it off.
    PowerOff(gio::Drive),
}

impl Removal {
    /// What can be done now with a row under Network or Devices.
    pub fn choices(target: &Target) -> Vec<Self> {
        let (mount, drive) = match target {
            Target::Volume(volume) => (volume.get_mount(), volume.drive()),
            Target::File(root) => {
                let mount = gio::VolumeMonitor::get()
                    .mounts()
                    .into_iter()
                    .find(|mount| mount.root().equal(root));
                let drive = mount.as_ref().and_then(MountExt::drive);
                (mount, drive)
            }
        };
        let mut choices = Vec::new();
        if let Some(mount) = mount.filter(MountExt::can_unmount) {
            choices.push(if mount.root().is_native() {
                Self::Unmount(mount)
            } else {
                Self::Disconnect(mount)
            });
        }
        if let Some(drive) = drive {
            if drive.can_stop() && drive.start_stop_type() == gio::DriveStartStopType::Shutdown {
                choices.push(Self::PowerOff(drive));
            } else if drive.can_eject() {
                choices.push(Self::Eject(drive));
            }
        }
        choices
    }

    /// No time limit: writing what is still cached to a slow drive can take minutes.
    pub fn start(
        &self,
        operation: &gtk::MountOperation,
        done: impl FnOnce(Result<(), glib::Error>) + 'static,
    ) {
        let flags = gio::MountUnmountFlags::NONE;
        let (operation, never) = (Some(operation), gio::Cancellable::NONE);
        match self {
            Self::Unmount(mount) | Self::Disconnect(mount) => {
                mount.unmount_with_operation(flags, operation, never, done);
            }
            Self::Eject(drive) => drive.eject_with_operation(flags, operation, never, done),
            Self::PowerOff(drive) => drive.stop(flags, operation, never, done),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Connected,
    Cancelled,
    TimedOut,
    Failed(String),
}

pub fn outcome_of(result: &Result<(), glib::Error>, timed_out: bool) -> Outcome {
    match result {
        _ if timed_out => Outcome::TimedOut,
        Ok(()) => Outcome::Connected,
        Err(error) if error.matches(gio::IOErrorEnum::AlreadyMounted) => Outcome::Connected,
        Err(error)
            if error.matches(gio::IOErrorEnum::FailedHandled)
                || error.matches(gio::IOErrorEnum::Cancelled) =>
        {
            Outcome::Cancelled
        }
        Err(error) => Outcome::Failed(error.message().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(kind: gio::IOErrorEnum) -> Result<(), glib::Error> {
        Err(glib::Error::new(kind, "reason"))
    }

    #[test]
    fn mount_results_read_as_outcomes() {
        assert_eq!(outcome_of(&Ok(()), false), Outcome::Connected);
        assert_eq!(
            outcome_of(&failed(gio::IOErrorEnum::AlreadyMounted), false),
            Outcome::Connected
        );
        assert_eq!(
            outcome_of(&failed(gio::IOErrorEnum::FailedHandled), false),
            Outcome::Cancelled
        );
        assert_eq!(
            outcome_of(&failed(gio::IOErrorEnum::Cancelled), false),
            Outcome::Cancelled
        );
        assert_eq!(
            outcome_of(&failed(gio::IOErrorEnum::Cancelled), true),
            Outcome::TimedOut
        );
        assert_eq!(
            outcome_of(&failed(gio::IOErrorEnum::PermissionDenied), false),
            Outcome::Failed("reason".into())
        );
    }
}
