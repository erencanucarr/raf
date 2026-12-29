use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::locale::tr;

pub type Moved = Rc<dyn Fn(String, String, bool)>;

thread_local! {
    static REORDERING: RefCell<Option<gdk::Drag>> = const { RefCell::new(None) };
}

pub fn is_reorder(drop: &gdk::Drop) -> bool {
    let Some(drag) = drop.drag() else {
        return false;
    };
    REORDERING.with(|current| current.borrow().as_ref() == Some(&drag))
}

pub fn moved(items: &[String], from: &str, to: &str, after: bool) -> Vec<String> {
    if from == to {
        return items.to_vec();
    }
    let mut out: Vec<String> = items.iter().filter(|item| *item != from).cloned().collect();
    if !items.iter().any(|item| item == from) {
        return items.to_vec();
    }
    let index = match out.iter().position(|item| item == to) {
        Some(index) if after => index + 1,
        Some(index) => index,
        None => out.len(),
    };
    out.insert(index, from.to_string());
    out
}

fn payload(list: &str, name: &str) -> String {
    format!("raf-reorder\n{list}\n{name}")
}

fn parse<'a>(value: &'a str, list: &str) -> Option<&'a str> {
    let rest = value.strip_prefix("raf-reorder\n")?;
    let (from_list, name) = rest.split_once('\n')?;
    (from_list == list).then_some(name)
}

pub fn mark(line: &impl IsA<gtk::Widget>, after: Option<bool>) {
    line.remove_css_class("raf-drop-above");
    line.remove_css_class("raf-drop-below");
    match after {
        Some(true) => line.add_css_class("raf-drop-below"),
        Some(false) => line.add_css_class("raf-drop-above"),
        None => {}
    }
}

pub fn handle() -> gtk::Image {
    let image = gtk::Image::from_icon_name("list-drag-handle-symbolic");
    image.add_css_class("raf-pref-handle");
    image.set_tooltip_text(Some(tr("Drag to reorder")));
    image
}

pub fn reorderable(
    line: &impl IsA<gtk::Widget>,
    list: &'static str,
    name: String,
    on_move: &Moved,
) {
    reorderable_when(line, list, name, on_move, || true);
}

pub fn reorderable_when(
    line: &impl IsA<gtk::Widget>,
    list: &'static str,
    name: String,
    on_move: &Moved,
    allowed: fn() -> bool,
) {
    let source = gtk::DragSource::new();
    source.set_actions(gdk::DragAction::MOVE);
    let offered = payload(list, &name);
    source.connect_prepare(move |_, _, _| {
        allowed().then(|| gdk::ContentProvider::for_value(&offered.to_value()))
    });
    let line = line.upcast_ref::<gtk::Widget>();
    let dragged = line.downgrade();
    source.connect_drag_begin(move |source, drag| {
        REORDERING.with(|current| current.replace(Some(drag.clone())));
        if let Some(line) = dragged.upgrade() {
            line.add_css_class("raf-dragging");
            let paintable = gtk::WidgetPaintable::new(Some(&line));
            source.set_icon(Some(&paintable), 24, line.height() / 2);
        }
    });
    let ended = line.downgrade();
    source.connect_drag_end(move |_, _, _| {
        REORDERING.with(|current| current.replace(None));
        if let Some(line) = ended.upgrade() {
            line.remove_css_class("raf-dragging");
        }
    });
    line.add_controller(source);

    let target = gtk::DropTarget::new(glib::Type::STRING, gdk::DragAction::MOVE);
    target.set_preload(true);
    target.connect_accept(|_, drop| is_reorder(drop));
    let below = Rc::new(Cell::new(false));
    let accepts = move |target: &gtk::DropTarget| {
        target
            .value()
            .and_then(|value| value.get::<String>().ok())
            .is_some_and(|value| parse(&value, list).is_some())
    };
    let hovered = line.downgrade();
    let side = Rc::clone(&below);
    let hover = move |target: &gtk::DropTarget, y: f64| {
        let Some(line) = hovered.upgrade() else {
            return gdk::DragAction::empty();
        };
        if !accepts(target) {
            mark(&line, None);
            return gdk::DragAction::empty();
        }
        let after = y > f64::from(line.height()) / 2.0;
        side.set(after);
        mark(&line, Some(after));
        gdk::DragAction::MOVE
    };
    let entering = hover.clone();
    target.connect_enter(move |target, _, y| entering(target, y));
    target.connect_motion(move |target, _, y| hover(target, y));
    let left = line.downgrade();
    target.connect_leave(move |_| {
        if let Some(line) = left.upgrade() {
            mark(&line, None);
        }
    });
    let dropped = line.downgrade();
    let on_move = Rc::clone(on_move);
    target.connect_drop(move |_, value, _, _| {
        if let Some(line) = dropped.upgrade() {
            mark(&line, None);
        }
        let Some(from) = value.get::<String>().ok() else {
            return false;
        };
        let Some(from) = parse(&from, list) else {
            return false;
        };
        on_move(from.to_string(), name.clone(), below.get());
        true
    });
    line.add_controller(target);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn items_move_before_or_after_their_target() {
        let items = names(&["home", "desktop", "downloads", "trash"]);
        assert_eq!(
            moved(&items, "home", "downloads", true),
            names(&["desktop", "downloads", "home", "trash"])
        );
        assert_eq!(
            moved(&items, "trash", "home", false),
            names(&["trash", "home", "desktop", "downloads"])
        );
        assert_eq!(moved(&items, "home", "home", true), items);
        assert_eq!(moved(&items, "stranger", "home", true), items);
        assert_eq!(parse(&payload("places", "home"), "places"), Some("home"));
        assert_eq!(parse(&payload("pinned", "home"), "places"), None);
    }
}
