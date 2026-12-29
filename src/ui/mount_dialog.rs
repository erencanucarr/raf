use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{noop, tr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fields {
    pub user: bool,
    pub domain: bool,
    pub password: bool,
    pub anonymous: bool,
    pub saving: bool,
}

pub fn fields_for(flags: gio::AskPasswordFlags) -> Fields {
    Fields {
        user: flags.contains(gio::AskPasswordFlags::NEED_USERNAME),
        domain: flags.contains(gio::AskPasswordFlags::NEED_DOMAIN),
        password: flags.contains(gio::AskPasswordFlags::NEED_PASSWORD),
        anonymous: flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED),
        saving: flags.contains(gio::AskPasswordFlags::SAVING_SUPPORTED),
    }
}

pub fn split_message(message: &str) -> (String, Option<String>) {
    let message = message.trim();
    match message.split_once('\n') {
        Some((first, rest)) if !rest.trim().is_empty() => {
            (first.trim().to_string(), Some(rest.trim().to_string()))
        }
        Some((first, _)) => (first.trim().to_string(), None),
        None => (message.to_string(), None),
    }
}

pub fn question_layout(count: usize) -> (Option<usize>, Vec<usize>) {
    match count {
        0 => (None, Vec::new()),
        1 => (None, vec![0]),
        _ => (Some(count - 1), (0..count - 1).collect()),
    }
}

const SAVE_CHOICES: [(gio::PasswordSave, &str); 3] = [
    (
        gio::PasswordSave::Never,
        noop("Forget the password at once"),
    ),
    (
        gio::PasswordSave::ForSession,
        noop("Remember it until you log out"),
    ),
    (gio::PasswordSave::Permanently, noop("Remember it for good")),
];

pub fn attach(operation: &gtk::MountOperation, parent: &gtk::Window) {
    let parent = parent.downgrade();
    let asking = parent.clone();
    operation.connect_ask_password(move |operation, message, user, domain, flags| {
        if flags.contains(gio::AskPasswordFlags::TCRYPT) {
            return;
        }
        operation.stop_signal_emission_by_name("ask-password");
        ask_password(
            operation.upcast_ref(),
            asking.upgrade().as_ref(),
            message,
            user,
            domain,
            flags,
        );
    });
    operation.connect_local("ask-question", false, move |values| {
        let operation = values.first()?.get::<gio::MountOperation>().ok()?;
        let message = values.get(1)?.get::<String>().ok().unwrap_or_default();
        let choices = values.get(2)?.get::<Vec<String>>().ok().unwrap_or_default();
        operation.stop_signal_emission_by_name("ask-question");
        ask_question(&operation, parent.upgrade().as_ref(), &message, &choices);
        None
    });
}

struct Shell {
    window: gtk::Window,
    content: gtk::Box,
    bar: gtk::HeaderBar,
    replied: Rc<Cell<bool>>,
}

fn shell(operation: &gio::MountOperation, parent: Option<&gtk::Window>, title: &str) -> Shell {
    let window = gtk::Window::builder()
        .modal(true)
        .resizable(false)
        .title(title)
        .build();
    window.set_transient_for(parent);
    window.add_css_class("raf-preferences");
    window.add_css_class("raf-mount-dialog");
    let bar = gtk::HeaderBar::new();
    bar.set_show_title_buttons(false);
    window.set_titlebar(Some(&bar));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.add_css_class("raf-mount-body");
    window.set_child(Some(&content));
    let replied = Rc::new(Cell::new(false));
    let keys = gtk::EventControllerKey::new();
    let closing = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            if let Some(window) = closing.upgrade() {
                window.close();
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(keys);
    let answered = Rc::clone(&replied);
    let aborting = operation.downgrade();
    window.connect_close_request(move |_| {
        if !answered.replace(true)
            && let Some(operation) = aborting.upgrade()
        {
            operation.reply(gio::MountOperationResult::Aborted);
        }
        glib::Propagation::Proceed
    });
    let answered = Rc::clone(&replied);
    let closing = window.downgrade();
    let handler = Rc::new(Cell::new(None));
    let disconnect = Rc::clone(&handler);
    let watched = operation.downgrade();
    handler.set(Some(operation.connect_aborted(move |_| {
        answered.set(true);
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    })));
    window.connect_destroy(move |_| {
        if let (Some(id), Some(operation)) = (disconnect.take(), watched.upgrade()) {
            operation.disconnect(id);
        }
    });
    Shell {
        window,
        content,
        bar,
        replied,
    }
}

fn text(text: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_max_width_chars(48);
    label.add_css_class(class);
    label
}

fn describe(content: &gtk::Box, message: &str) {
    let (heading, detail) = split_message(message);
    if !heading.is_empty() {
        content.append(&text(&heading, "raf-mount-heading"));
    }
    if let Some(detail) = detail {
        content.append(&text(&detail, "raf-mount-detail"));
    }
}

fn entry_row(grid: &gtk::Grid, row: i32, label: &str, entry: &impl IsA<gtk::Widget>) {
    let name = gtk::Label::new(Some(label));
    name.set_xalign(1.0);
    name.add_css_class("raf-mount-label");
    grid.attach(&name, 0, row, 1, 1);
    entry.set_hexpand(true);
    grid.attach(entry, 1, row, 1, 1);
}

fn ask_password(
    operation: &gio::MountOperation,
    parent: Option<&gtk::Window>,
    message: &str,
    default_user: &str,
    default_domain: &str,
    flags: gio::AskPasswordFlags,
) {
    let fields = fields_for(flags);
    let Shell {
        window,
        content,
        bar,
        replied,
    } = shell(operation, parent, tr("Sign in"));
    let cancel = gtk::Button::with_label(tr("Cancel"));
    let connect = gtk::Button::with_label(tr("Connect"));
    connect.add_css_class("suggested-action");
    bar.pack_start(&cancel);
    bar.pack_end(&connect);
    window.set_default_widget(Some(&connect));
    describe(&content, message);

    let anonymous = gtk::ToggleButton::with_label(tr("Anonymous"));
    let registered = gtk::ToggleButton::with_label(tr("Registered user"));
    if fields.anonymous {
        let kinds = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        kinds.add_css_class("linked");
        kinds.add_css_class("raf-mount-kinds");
        registered.set_group(Some(&anonymous));
        anonymous.set_active(true);
        kinds.append(&anonymous);
        kinds.append(&registered);
        content.append(&kinds);
    }

    let grid = gtk::Grid::new();
    grid.add_css_class("raf-mount-fields");
    grid.set_row_spacing(8);
    grid.set_column_spacing(12);
    let user = gtk::Entry::new();
    user.set_text(default_user);
    user.set_activates_default(true);
    let domain = gtk::Entry::new();
    domain.set_text(default_domain);
    domain.set_activates_default(true);
    let password = gtk::PasswordEntry::new();
    password.set_show_peek_icon(true);
    password.set_activates_default(true);
    let mut row = 0;
    if fields.user {
        entry_row(&grid, row, tr("User name"), &user);
        row += 1;
    }
    if fields.domain {
        entry_row(&grid, row, tr("Domain"), &domain);
        row += 1;
    }
    if fields.password {
        entry_row(&grid, row, tr("Password"), &password);
        row += 1;
    }

    let saving = gtk::Box::new(gtk::Orientation::Vertical, 4);
    saving.add_css_class("raf-mount-saving");
    let current = operation.password_save();
    let mut group: Option<gtk::CheckButton> = None;
    let mut choices = Vec::new();
    for (save, label) in SAVE_CHOICES {
        let choice = gtk::CheckButton::with_label(tr(label));
        choice.set_group(group.as_ref());
        choice.set_active(save == current);
        saving.append(&choice);
        group.get_or_insert_with(|| choice.clone());
        choices.push((save, choice));
    }
    if !choices.iter().any(|(_, choice)| choice.is_active())
        && let Some((_, first)) = choices.first()
    {
        first.set_active(true);
    }
    let details = gtk::Box::new(gtk::Orientation::Vertical, 0);
    if row > 0 {
        details.append(&grid);
    }
    if fields.saving && fields.password {
        details.append(&saving);
    }
    content.append(&details);
    if fields.anonymous {
        details.set_visible(false);
        let shown = details.downgrade();
        let focus = if fields.user {
            user.clone().upcast::<gtk::Widget>()
        } else {
            password.clone().upcast::<gtk::Widget>()
        };
        registered.connect_toggled(move |registered| {
            if let Some(details) = shown.upgrade() {
                details.set_visible(registered.is_active());
                if registered.is_active() {
                    focus.grab_focus();
                }
            }
        });
    }

    let first: Option<gtk::Widget> = match (fields.anonymous, fields.user, fields.password) {
        (true, _, _) => Some(connect.clone().upcast()),
        (false, true, _) if default_user.is_empty() => Some(user.clone().upcast()),
        (false, _, true) => Some(password.clone().upcast()),
        (false, true, false) => Some(user.clone().upcast()),
        _ => None,
    };
    let closing = window.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    let answering = operation.downgrade();
    let closing = window.downgrade();
    connect.connect_clicked(move |_| {
        let Some(operation) = answering.upgrade() else {
            return;
        };
        if replied.replace(true) {
            return;
        }
        if fields.anonymous && anonymous.is_active() {
            operation.set_anonymous(true);
        } else {
            operation.set_anonymous(false);
            if fields.user {
                operation.set_username(Some(&user.text()));
            }
            if fields.domain {
                operation.set_domain(Some(&domain.text()));
            }
            if fields.password {
                operation.set_password(Some(&password.text()));
                password.set_text("");
            }
            if fields.saving
                && let Some((save, _)) = choices.iter().find(|(_, choice)| choice.is_active())
            {
                operation.set_password_save(*save);
            }
        }
        operation.reply(gio::MountOperationResult::Handled);
        if let Some(window) = closing.upgrade() {
            window.close();
        }
    });
    window.present();
    if let Some(first) = first {
        first.grab_focus();
    }
}

fn ask_question(
    operation: &gio::MountOperation,
    parent: Option<&gtk::Window>,
    message: &str,
    choices: &[String],
) {
    let Shell {
        window,
        content,
        bar,
        replied,
    } = shell(operation, parent, tr("Please confirm"));
    describe(&content, message);
    let (start, end) = question_layout(choices.len());
    let answer = |index: usize| {
        let button = gtk::Button::with_label(&choices[index]);
        let answering = operation.downgrade();
        let closing = window.downgrade();
        let replied = Rc::clone(&replied);
        button.connect_clicked(move |_| {
            let Some(operation) = answering.upgrade() else {
                return;
            };
            if replied.replace(true) {
                return;
            }
            operation.set_choice(i32::try_from(index).unwrap_or_default());
            operation.reply(gio::MountOperationResult::Handled);
            if let Some(window) = closing.upgrade() {
                window.close();
            }
        });
        button
    };
    if let Some(index) = start {
        bar.pack_start(&answer(index));
    }
    let mut leading = None;
    for (position, index) in end.into_iter().enumerate() {
        let button = answer(index);
        if position == 0 {
            button.add_css_class("suggested-action");
            window.set_default_widget(Some(&button));
            leading = Some(button.clone());
        }
        bar.pack_end(&button);
    }
    window.present();
    if let Some(button) = leading {
        button.grab_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_choose_the_fields() {
        let flags = gio::AskPasswordFlags::NEED_PASSWORD
            | gio::AskPasswordFlags::NEED_USERNAME
            | gio::AskPasswordFlags::SAVING_SUPPORTED;
        assert_eq!(
            fields_for(flags),
            Fields {
                user: true,
                domain: false,
                password: true,
                anonymous: false,
                saving: true,
            }
        );
        let ftp = fields_for(
            gio::AskPasswordFlags::NEED_PASSWORD
                | gio::AskPasswordFlags::NEED_USERNAME
                | gio::AskPasswordFlags::ANONYMOUS_SUPPORTED,
        );
        assert!(ftp.anonymous);
        let smb =
            fields_for(gio::AskPasswordFlags::NEED_PASSWORD | gio::AskPasswordFlags::NEED_DOMAIN);
        assert!(smb.domain && !smb.user);
    }

    #[test]
    fn messages_split_into_heading_and_detail() {
        assert_eq!(
            split_message("Enter password for “can”:"),
            ("Enter password for “can”:".to_string(), None)
        );
        assert_eq!(
            split_message("Can’t verify the host\nThe key is new.\nGo on?"),
            (
                "Can’t verify the host".to_string(),
                Some("The key is new.\nGo on?".to_string())
            )
        );
        assert_eq!(split_message("One\n  "), ("One".to_string(), None));
    }

    #[test]
    fn the_last_choice_sits_apart_and_the_first_leads() {
        assert_eq!(question_layout(0), (None, vec![]));
        assert_eq!(question_layout(1), (None, vec![0]));
        assert_eq!(question_layout(2), (Some(1), vec![0]));
        assert_eq!(question_layout(3), (Some(2), vec![0, 1]));
    }
}
