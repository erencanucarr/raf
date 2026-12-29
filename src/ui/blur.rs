//! Blur belongs to the compositor. Keep one request per mapped window,
//! changing it only when the setting or window geometry changes.
mod wayland;
use wayland::{Region, Wayland};

use gtk::{gdk, glib, prelude::*};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type Bounds = (i32, i32, i32, i32);

pub fn is_wayland() -> bool {
    gdk::Display::default().is_some_and(|display| display.is::<gdk_wayland::WaylandDisplay>())
}

thread_local! {
    static BACKEND: Option<Wayland> = gdk::Display::default()
        .and_downcast::<gdk_wayland::WaylandDisplay>()
        .and_then(|display| Wayland::connect(&display));
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static MAPPED: RefCell<Vec<Rc<WindowBlur>>> = const { RefCell::new(Vec::new()) };
}

pub fn supported() -> bool {
    BACKEND.with(|backend| backend.as_ref().is_some_and(Wayland::supported))
}

struct WindowBlur {
    window: glib::WeakRef<gtk::Window>,
    region: RefCell<Option<Region>>,
    geometry: Cell<Option<Bounds>>,
    layout: RefCell<Option<glib::SignalHandlerId>>,
}

impl WindowBlur {
    fn update(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if !ENABLED.get() {
            if self.region.take().is_some() {
                self.geometry.set(None);
                window.queue_draw();
            }
            return;
        }
        let Some(surface) = window.surface() else {
            return;
        };
        // Exclude the GTK client-side shadow. Wayland uses logical units.
        let (x, y) = window.surface_transform();
        let bounds = (
            x.round() as i32,
            y.round() as i32,
            window.width(),
            window.height(),
        );
        if bounds.2 <= 0 || bounds.3 <= 0 || self.geometry.get() == Some(bounds) {
            return;
        }
        let mut region = self.region.borrow_mut();
        if let Some(active) = region.as_ref() {
            active.resize(bounds);
        } else {
            *region = BACKEND.with(|backend| {
                backend
                    .as_ref()
                    .filter(|b| b.supported())?
                    .apply(&surface, bounds)
            });
            if region.is_none() {
                return;
            }
        }
        self.geometry.set(Some(bounds));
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
            geometry: Cell::new(None),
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

pub fn set_enabled(enabled: bool) {
    if ENABLED.replace(enabled) != enabled {
        MAPPED.with_borrow(|windows| {
            for blur in windows {
                blur.update();
            }
        });
    }
}
