use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::{fill, tr, tr_n};
use crate::ui::menus;

/// The tallest the list of apps grows before it scrolls.
const LIST_HEIGHT: i32 = 360;

/// What the menu opens: the files and their content types.
pub struct Chosen {
    pub files: Vec<gio::File>,
    pub types: Vec<String>,
}

/// Called with a message when an app could not be started.
pub type Failed = Rc<dyn Fn(String)>;

/// The ids that every list holds, in the order of the first list.
fn shared(lists: &[Vec<String>]) -> Vec<&str> {
    let Some((first, rest)) = lists.split_first() else {
        return Vec::new();
    };
    let mut kept: Vec<&str> = Vec::new();
    for id in first {
        if !kept.contains(&id.as_str()) && rest.iter().all(|list| list.contains(id)) {
            kept.push(id);
        }
    }
    kept
}

fn key(app: &gio::AppInfo) -> String {
    app.id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| app.name().to_string())
}

fn distinct(types: &[String]) -> Vec<&str> {
    let mut kept: Vec<&str> = Vec::new();
    for name in types {
        if !kept.contains(&name.as_str()) {
            kept.push(name);
        }
    }
    kept
}

/// The apps that can open every chosen type, the default one for the first type first.
pub fn recommended(types: &[String]) -> Vec<gio::AppInfo> {
    let types = distinct(types);
    let Some(first) = types.first() else {
        return Vec::new();
    };
    let mut leading: Vec<gio::AppInfo> = Vec::new();
    if let Some(default) = gio::AppInfo::default_for_type(first, false) {
        leading.push(default);
    }
    leading.extend(gio::AppInfo::recommended_for_type(first));
    let lists: Vec<Vec<String>> = std::iter::once(leading.iter().map(key).collect())
        .chain(types[1..].iter().map(|name| {
            gio::AppInfo::recommended_for_type(name)
                .iter()
                .map(key)
                .collect()
        }))
        .collect();
    shared(&lists)
        .into_iter()
        .filter_map(|id| leading.iter().find(|app| key(app) == id).cloned())
        .filter(gio::AppInfo::should_show)
        .collect()
}

/// Every installed app a menu would show, by name, without the ones in `left_out`.
fn others(left_out: &[gio::AppInfo]) -> Vec<gio::AppInfo> {
    let skipped: Vec<String> = left_out.iter().map(key).collect();
    let mut apps: Vec<(String, gio::AppInfo)> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show() && !skipped.contains(&key(app)))
        .map(|app| (app.name().to_lowercase(), app))
        .collect();
    apps.sort_by(|a, b| a.0.cmp(&b.0));
    apps.dedup_by(|a, b| key(&a.1) == key(&b.1));
    apps.into_iter().map(|(_, app)| app).collect()
}

/// Whether `app` matches a search: every word of `typed` is in its name, description or id.
fn matches(app: &gio::AppInfo, typed: &str) -> bool {
    let words: Vec<String> = typed.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return true;
    }
    let mut text = app.name().to_lowercase();
    if let Some(description) = app.description() {
        text.push(' ');
        text.push_str(&description.to_lowercase());
    }
    text.push(' ');
    text.push_str(&key(app).to_lowercase());
    words.iter().all(|word| text.contains(word.as_str()))
}

/// Opens `files` in `app`, reporting a failure through `failed`.
pub fn launch(app: &gio::AppInfo, files: &[gio::File], failed: Failed) {
    let launch_context = gdk::Display::default().map(|display| display.app_launch_context());
    if let Some(context) = &launch_context {
        crate::service::renderer::restore_launch_environment(context);
    }
    let uris: Vec<String> = files.iter().map(|file| file.uri().to_string()).collect();
    let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
    let app_name = app.name().to_string();
    let name = match files {
        [file] => file
            .basename()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.uri().to_string()),
        _ => fill(
            tr_n("{count} item", "{count} items", files.len() as u64),
            &[("count", &files.len().to_string())],
        ),
    };
    app.launch_uris_async(
        &uris,
        launch_context.as_ref(),
        gio::Cancellable::NONE,
        move |outcome| {
            if let Err(error) = outcome {
                failed(fill(
                    tr("Could not open {name} with {app}: {reason}"),
                    &[
                        ("name", &name),
                        ("app", &app_name),
                        ("reason", &error.message()),
                    ],
                ));
            }
        },
    );
}

fn app_row(app: &gio::AppInfo) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let image = match app.icon() {
        Some(icon) => gtk::Image::from_gicon(&icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    image.set_pixel_size(16);
    let text = gtk::Label::new(Some(&app.name()));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    text.set_max_width_chars(36);
    row.append(&image);
    row.append(&text);
    if let Some(description) = app.description() {
        row.set_tooltip_text(Some(&description));
    }
    row
}

fn scroller(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_propagate_natural_height(true);
    scroller.set_propagate_natural_width(true);
    scroller.set_max_content_height(LIST_HEIGHT);
    scroller.set_child(Some(child));
    scroller
}

/// The pages of the "Open with" menu.
///
/// It holds the menu's widgets weakly: the buttons it makes keep it alive, and they must not
/// keep the menu alive in turn.
pub struct Pages {
    pub stack: glib::WeakRef<gtk::Stack>,
    pub popover: glib::WeakRef<gtk::Popover>,
    pub failed: Failed,
}

impl Pages {
    fn back(&self, title: &str, to: &'static str) -> gtk::Button {
        let back = menus::link(title, "pan-start-symbolic", true);
        let stack = self.stack.clone();
        back.connect_clicked(move |_| {
            if let Some(stack) = stack.upgrade() {
                stack.set_visible_child_name(to);
            }
        });
        back
    }

    fn app_button(&self, app: &gio::AppInfo, files: &Rc<Vec<gio::File>>) -> gtk::Button {
        let button = gtk::Button::new();
        button.set_has_frame(false);
        button.set_child(Some(&app_row(app)));
        let app = app.clone();
        let files = Rc::clone(files);
        let popover = self.popover.clone();
        let failed = Rc::clone(&self.failed);
        button.connect_clicked(move |_| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            launch(&app, &files, Rc::clone(&failed));
        });
        button
    }

    /// Adds the pages to the stack and returns the row that opens them from the main page.
    pub fn add(self, chosen: Chosen) -> Option<gtk::Button> {
        let stack = self.stack.upgrade()?;
        let files = Rc::new(chosen.files);
        let suggested = recommended(&chosen.types);

        let page = gtk::Box::new(gtk::Orientation::Vertical, 2);
        page.append(&self.back(tr("Open with"), "main"));
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for app in &suggested {
            list.append(&self.app_button(app, &files));
        }
        if suggested.is_empty() {
            let none = gtk::Label::new(Some(tr("No suggested app for this selection")));
            none.set_xalign(0.0);
            none.add_css_class("raf-menu-note");
            list.append(&none);
        }
        page.append(&scroller(&list));
        page.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let other = menus::link(tr("Other app…"), "pan-end-symbolic", false);
        page.append(&other);
        stack.add_named(&page, Some("open-with"));

        let rest = gtk::Box::new(gtk::Orientation::Vertical, 2);
        rest.append(&self.back(tr("Other app…"), "open-with"));
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some(tr("Search apps")));
        search.update_property(&[gtk::accessible::Property::Label(tr("Search apps"))]);
        search.add_css_class("raf-archive-name");
        rest.append(&search);
        rest.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let found = gtk::Box::new(gtk::Orientation::Vertical, 2);
        rest.append(&scroller(&found));
        stack.add_named(&rest, Some("other-apps"));

        // Listing every installed app waits until it is asked for.
        let rows: Rc<RefCell<Vec<(gio::AppInfo, gtk::Button)>>> = Rc::default();
        let filled = Cell::new(false);
        let filling = Rc::clone(&rows);
        let found = found.downgrade();
        let focus = search.downgrade();
        let pages = self;
        other.connect_clicked(move |_| {
            let (Some(found), Some(stack)) = (found.upgrade(), pages.stack.upgrade()) else {
                return;
            };
            if !filled.replace(true) {
                for app in others(&suggested) {
                    let button = pages.app_button(&app, &files);
                    found.append(&button);
                    filling.borrow_mut().push((app, button));
                }
            }
            stack.set_visible_child_name("other-apps");
            if let Some(search) = focus.upgrade() {
                search.grab_focus();
            }
        });
        let filtering = Rc::clone(&rows);
        search.connect_search_changed(move |search| {
            let typed = search.text();
            for (app, button) in filtering.borrow().iter() {
                button.set_visible(matches(app, &typed));
            }
        });
        search.connect_activate(move |_| {
            let shown = rows
                .borrow()
                .iter()
                .find(|(_, button)| button.is_visible())
                .map(|(_, button)| button.clone());
            if let Some(button) = shown {
                button.emit_clicked();
            }
        });

        let open = menus::link(tr("Open with"), "pan-end-symbolic", false);
        let stack = stack.downgrade();
        open.connect_clicked(move |_| {
            if let Some(stack) = stack.upgrade() {
                stack.set_visible_child_name("open-with");
            }
        });
        Some(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn shared_keeps_the_first_order() {
        let lists = vec![
            ids(&["gimp.desktop", "eog.desktop", "krita.desktop"]),
            ids(&["krita.desktop", "gimp.desktop"]),
        ];
        assert_eq!(shared(&lists), vec!["gimp.desktop", "krita.desktop"]);
    }

    #[test]
    fn shared_drops_repeats() {
        let lists = vec![ids(&["eog.desktop", "gimp.desktop", "eog.desktop"])];
        assert_eq!(shared(&lists), vec!["eog.desktop", "gimp.desktop"]);
    }

    #[test]
    fn shared_of_nothing_is_empty() {
        assert!(shared(&[]).is_empty());
        let lists = vec![ids(&["a.desktop"]), ids(&[])];
        assert!(shared(&lists).is_empty());
    }

    #[test]
    fn distinct_types_keep_order() {
        let types = ids(&["image/png", "image/jpeg", "image/png"]);
        assert_eq!(distinct(&types), vec!["image/png", "image/jpeg"]);
    }
}
