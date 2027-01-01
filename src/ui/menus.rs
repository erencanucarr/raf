use gtk::gdk;
use gtk::prelude::*;

/// Places a right-click menu with its top left corner at the pointer, or its top right corner
/// when there is no room on the right, as most apps do. `x` and `y` are in the popover's parent.
///
/// Opening to the right with the top edges aligned lets GTK flip the menu to the left of the
/// pointer when it would not fit, and slide it up when it would run off the bottom. Left alone,
/// a popover opens centred under the pointer.
pub fn at_pointer(popover: &gtk::Popover, x: f64, y: f64) {
    popover.set_has_arrow(false);
    popover.set_position(gtk::PositionType::Right);
    popover.set_valign(gtk::Align::Start);
    popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
}

/// A menu row that closes the menu and runs something.
pub fn item(popover: &gtk::Popover, title: &str, run: impl Fn() + 'static) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    button.set_has_frame(false);
    if let Some(label) = button.child().and_downcast::<gtk::Label>() {
        label.set_xalign(0.0);
    }
    let shown = popover.downgrade();
    button.connect_clicked(move |_| {
        if let Some(popover) = shown.upgrade() {
            popover.popdown();
        }
        run();
    });
    button
}

/// The pages of a right-click menu, which slide sideways into each other and take the size
/// of the page shown. The first page added is the main one.
pub fn pages() -> gtk::Stack {
    let pages = gtk::Stack::new();
    super::motion::stack(&pages, gtk::StackTransitionType::SlideLeftRight);
    pages.set_vhomogeneous(false);
    pages.set_hhomogeneous(false);
    pages.set_interpolate_size(true);
    pages
}

/// A menu row that leads to another page of the menu: a title and an arrow, which leads the
/// title when the row goes back.
pub fn link(title: &str, icon: &str, leading: bool) -> gtk::Button {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let text = gtk::Label::new(Some(title));
    text.set_xalign(0.0);
    text.set_hexpand(true);
    let image = gtk::Image::from_icon_name(icon);
    if leading {
        row.append(&image);
        row.append(&text);
    } else {
        row.append(&text);
        row.append(&image);
    }
    let button = gtk::Button::new();
    button.set_has_frame(false);
    button.set_child(Some(&row));
    button
}
