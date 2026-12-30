use gdk_wayland::{WaylandDisplay, WaylandSurface, prelude::*};
use std::cell::RefCell;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_compositor::WlCompositor,
        wl_region::WlRegion,
        wl_registry::{self, WlRegistry},
    },
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::{self as manager, ExtBackgroundEffectManagerV1 as Manager},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1 as Effect,
};

#[derive(Default)]
struct Events {
    blur: bool,
}
delegate_noop!(Events: ignore Effect);
delegate_noop!(Events: ignore WlRegion);

impl Dispatch<WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<Manager, ()> for Events {
    fn event(
        state: &mut Self,
        _: &Manager,
        event: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let manager::Event::Capabilities { flags } = event {
            let bits = match flags {
                WEnum::Value(value) => value.bits(),
                WEnum::Unknown(bits) => bits,
            };
            state.blur = bits & manager::Capability::Blur.bits() != 0;
        }
    }
}

pub struct Wayland {
    compositor: WlCompositor,
    manager: Manager,
    queue: RefCell<EventQueue<Events>>,
    events: RefCell<Events>,
}

impl Wayland {
    pub fn connect(display: &WaylandDisplay) -> Option<Self> {
        if !crate::service::renderer::owns_blur()
            || !display.query_registry(Manager::interface().name)
        {
            return None;
        }
        let compositor = display.wl_compositor()?;
        let conn = Connection::from_backend(compositor.backend().upgrade()?);
        let (globals, mut queue) = registry_queue_init::<Events>(&conn).ok()?;
        let manager = globals
            .bind::<Manager, _, _>(&queue.handle(), 1..=1, ())
            .ok()?;
        let mut events = Events::default();
        queue.roundtrip(&mut events).ok()?;
        Some(Self {
            compositor,
            manager,
            queue: RefCell::new(queue),
            events: RefCell::new(events),
        })
    }

    pub fn supported(&self) -> bool {
        let mut state = self.events.borrow_mut();
        self.queue.borrow_mut().dispatch_pending(&mut state).is_ok() && state.blur
    }

    pub fn apply(&self, surface: &gtk::gdk::Surface, pieces: &[super::Piece]) -> Option<Region> {
        let surface = surface.downcast_ref::<WaylandSurface>()?.wl_surface()?;
        let queue = self.queue.borrow().handle();
        let effect = self.manager.get_background_effect(&surface, &queue, ());
        let region = Region {
            effect,
            compositor: self.compositor.clone(),
            queue,
        };
        region.set(pieces);
        Some(region)
    }
}

pub fn commit_next_frame(surface: &gtk::gdk::Surface) {
    if let Some(surface) = surface.downcast_ref::<WaylandSurface>() {
        surface.force_next_commit();
    }
}

pub struct Region {
    compositor: WlCompositor,
    effect: Effect,
    queue: QueueHandle<Events>,
}

impl Region {
    pub fn set(&self, pieces: &[super::Piece]) {
        let region = self.compositor.create_region(&self.queue, ());
        for piece in pieces {
            match *piece {
                super::Piece::Add((x, y, w, h)) => region.add(x, y, w, h),
                super::Piece::Cut((x, y, w, h)) => region.subtract(x, y, w, h),
            }
        }
        self.effect.set_blur_region(Some(&region));
        region.destroy();
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        self.effect.destroy();
    }
}
