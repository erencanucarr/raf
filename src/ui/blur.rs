mod wayland;
use wayland::{Region, Wayland};

use gtk::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::config::theme::BlurAreas;

type Bounds = (i32, i32, i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    Add(Bounds),
    Cut(Bounds),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Sidebar,
    TopBar,
}

fn pieces(whole: Bounds, parts: &[(Part, Bounds)], areas: BlurAreas) -> Vec<Piece> {
    let chosen = |part: Part| match part {
        Part::Sidebar => areas.sidebar,
        Part::TopBar => areas.top_bar,
    };
    let mut pieces = Vec::with_capacity(parts.len() + 1);
    if areas.files {
        pieces.push(Piece::Add(whole));
    }
    for (part, bounds) in parts {
        match (areas.files, chosen(*part)) {
            (true, false) => pieces.push(Piece::Cut(*bounds)),
            (false, true) => pieces.push(Piece::Add(*bounds)),
            _ => {}
        }
    }
    pieces
}

pub fn is_wayland() -> bool {
    gdk::Display::default().is_some_and(|display| display.is::<gdk_wayland::WaylandDisplay>())
}

thread_local! {
    static BACKEND: Option<Wayland> = gdk::Display::default()
        .and_downcast::<gdk_wayland::WaylandDisplay>()
        .and_then(|display| Wayland::connect(&display));
    static AREAS: Cell<BlurAreas> = const { Cell::new(BlurAreas::NONE) };
    static PARTS: RefCell<Vec<(glib::WeakRef<gtk::Widget>, Part)>> = const { RefCell::new(Vec::new()) };
    static MAPPED: RefCell<Vec<Rc<WindowBlur>>> = const { RefCell::new(Vec::new()) };
}

pub fn supported() -> bool {
    BACKEND.with(|backend| backend.as_ref().is_some_and(Wayland::supported))
}

struct WindowBlur {
    window: glib::WeakRef<gtk::Window>,
    region: RefCell<Option<Region>>,
    pieces: RefCell<Vec<Piece>>,
    layout: RefCell<Option<glib::SignalHandlerId>>,
}

impl WindowBlur {
    fn update(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some(surface) = window.surface() else {
            return;
        };
        let (x, y) = window.surface_transform();
        let whole = (
            x.round() as i32,
            y.round() as i32,
            window.width(),
            window.height(),
        );
        if whole.2 <= 0 || whole.3 <= 0 {
            return;
        }
        let areas = AREAS.get();
        let parts = if areas == BlurAreas::NONE {
            Vec::new()
        } else {
            parts_of(&window, (x, y))
        };
        let pieces = pieces(whole, &parts, areas);
        if *self.pieces.borrow() == pieces {
            return;
        }
        let mut region = self.region.borrow_mut();
        if pieces.is_empty() {
            *region = None;
        } else if let Some(active) = region.as_ref() {
            active.set(&pieces);
        } else {
            *region = BACKEND.with(|backend| {
                backend
                    .as_ref()
                    .filter(|b| b.supported())?
                    .apply(&surface, &pieces)
            });
            if region.is_none() {
                return;
            }
        }
        self.pieces.replace(pieces);
        wayland::commit_next_frame(&surface);
        window.queue_draw();
    }
}

pub fn register(window: &impl IsA<gtk::Window>) {
    let window = window.as_ref();
    window.add_css_class("raf-window");
    if !is_wayland() {
        return;
    }
    window.connect_map(|w| {
        let Some(surface) = w.surface() else { return };
        let blur = Rc::new(WindowBlur {
            window: w.downgrade(),
            region: RefCell::new(None),
            pieces: RefCell::default(),
            layout: RefCell::new(None),
        });
        let weak = Rc::downgrade(&blur);
        let id = surface.connect_layout(move |_, _, _| {
            if let Some(blur) = weak.upgrade() {
                blur.update();
            }
        });
        blur.layout.replace(Some(id));
        blur.update();
        MAPPED.with_borrow_mut(|windows| windows.push(blur));
    });
    window.connect_unmap(|w| {
        MAPPED.with_borrow_mut(|windows| {
            windows.retain(|blur| {
                let Some(win) = blur.window.upgrade() else {
                    return false;
                };
                if win != *w {
                    return true;
                }
                if let (Some(surface), Some(id)) = (w.surface(), blur.layout.take()) {
                    surface.disconnect(id);
                }
                false
            })
        });
    });
}

pub fn mark(widget: &impl IsA<gtk::Widget>, part: Part) {
    PARTS.with_borrow_mut(|parts| {
        parts.retain(|(widget, _)| widget.upgrade().is_some());
        parts.push((widget.upcast_ref().downgrade(), part));
    });
}

fn parts_of(window: &gtk::Window, (left, top): (f64, f64)) -> Vec<(Part, Bounds)> {
    PARTS.with_borrow(|parts| {
        parts
            .iter()
            .filter_map(|(widget, part)| {
                let widget = widget.upgrade().filter(|widget| widget.is_mapped())?;
                if widget.root()?.upcast_ref::<gtk::Widget>() != window.upcast_ref::<gtk::Widget>()
                {
                    return None;
                }
                let bounds = widget.compute_bounds(window)?;
                let x = (left + f64::from(bounds.x())).round() as i32;
                let y = (top + f64::from(bounds.y())).round() as i32;
                let right = (left + f64::from(bounds.x() + bounds.width())).round() as i32;
                let bottom = (top + f64::from(bounds.y() + bounds.height())).round() as i32;
                (right > x && bottom > y).then_some((*part, (x, y, right - x, bottom - y)))
            })
            .collect()
    })
}

pub fn set_areas(areas: BlurAreas) {
    if AREAS.replace(areas) != areas {
        MAPPED.with_borrow(|windows| {
            for blur in windows {
                blur.update();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHOLE: Bounds = (10, 10, 800, 600);
    const SIDE: Bounds = (10, 10, 200, 600);
    const TOP: Bounds = (210, 10, 600, 40);
    const PARTS: &[(Part, Bounds)] = &[(Part::Sidebar, SIDE), (Part::TopBar, TOP)];

    fn areas(names: &[&str]) -> BlurAreas {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        BlurAreas::from_names(&names)
    }

    #[test]
    fn only_the_chosen_parts_are_blurred() {
        assert_eq!(pieces(WHOLE, PARTS, BlurAreas::ALL), [Piece::Add(WHOLE)]);
        assert_eq!(
            pieces(WHOLE, PARTS, areas(&["files"])),
            [Piece::Add(WHOLE), Piece::Cut(SIDE), Piece::Cut(TOP)]
        );
        assert_eq!(
            pieces(WHOLE, PARTS, areas(&["sidebar"])),
            [Piece::Add(SIDE)]
        );
        assert_eq!(
            pieces(WHOLE, PARTS, areas(&["sidebar", "top_bar"])),
            [Piece::Add(SIDE), Piece::Add(TOP)]
        );
        assert!(pieces(WHOLE, PARTS, BlurAreas::NONE).is_empty());
    }

    #[test]
    fn a_window_without_parts_follows_the_files() {
        assert_eq!(pieces(WHOLE, &[], areas(&["files"])), [Piece::Add(WHOLE)]);
        assert!(pieces(WHOLE, &[], areas(&["sidebar", "top_bar"])).is_empty());
    }
}
