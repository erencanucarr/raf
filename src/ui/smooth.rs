use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::ui::motion;

const DURATION_US: f64 = 160_000.0;

#[derive(Default)]
struct Glide {
    from: Cell<f64>,
    target: Cell<f64>,
    started: Cell<i64>,
    written: Cell<f64>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

impl Glide {
    fn stop(&self) {
        if let Some(id) = self.tick.take() {
            id.remove();
        }
    }
}

pub fn attach(scroller: &gtk::ScrolledWindow) {
    let glide = Rc::new(Glide::default());
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = scroller.downgrade();
    controller.connect_scroll(move |controller, _, dy| {
        let Some(scroller) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        if !wants_glide(controller, dy) {
            glide.stop();
            return glib::Propagation::Proceed;
        }
        let adjustment = scroller.vadjustment();
        let bottom = adjustment.upper() - adjustment.page_size();
        if bottom <= adjustment.lower() {
            return glib::Propagation::Proceed;
        }
        let running = glide.tick.borrow().is_some();
        let base = if running && (adjustment.value() - glide.written.get()).abs() < 1.5 {
            glide.target.get()
        } else {
            glide.stop();
            adjustment.value()
        };
        let step = adjustment.page_size().powf(2.0 / 3.0);
        let target = (base + dy * step).clamp(adjustment.lower(), bottom);
        glide.from.set(adjustment.value());
        glide.target.set(target);
        glide.written.set(adjustment.value());
        glide
            .started
            .set(scroller.frame_clock().map_or(0, |clock| clock.frame_time()));
        if glide.tick.borrow().is_none() {
            let state = Rc::clone(&glide);
            let id =
                scroller.add_tick_callback(move |scroller, clock| advance(scroller, clock, &state));
            glide.tick.replace(Some(id));
        }
        glib::Propagation::Stop
    });
    scroller.add_controller(controller);
}

fn wants_glide(controller: &gtk::EventControllerScroll, dy: f64) -> bool {
    let animated = motion::scrolls()
        && gtk::Settings::default().is_none_or(|settings| settings.is_gtk_enable_animations());
    let plain = !controller.current_event_state().intersects(gdk_modifiers());
    animated && plain && dy != 0.0 && controller.unit() == gtk::gdk::ScrollUnit::Wheel
}

fn gdk_modifiers() -> gtk::gdk::ModifierType {
    gtk::gdk::ModifierType::CONTROL_MASK
        | gtk::gdk::ModifierType::SHIFT_MASK
        | gtk::gdk::ModifierType::ALT_MASK
        | gtk::gdk::ModifierType::SUPER_MASK
}

fn advance(
    scroller: &gtk::ScrolledWindow,
    clock: &gtk::gdk::FrameClock,
    glide: &Glide,
) -> glib::ControlFlow {
    let adjustment = scroller.vadjustment();
    if (adjustment.value() - glide.written.get()).abs() >= 1.5 {
        glide.tick.take();
        return glib::ControlFlow::Break;
    }
    let started = glide.started.get();
    if started == 0 {
        glide.started.set(clock.frame_time());
    }
    let progress =
        ((clock.frame_time() - glide.started.get()) as f64 / DURATION_US).clamp(0.0, 1.0);
    let bottom = (adjustment.upper() - adjustment.page_size()).max(adjustment.lower());
    let target = glide.target.get().clamp(adjustment.lower(), bottom);
    let value = glide.from.get() + (target - glide.from.get()) * ease_out(progress);
    adjustment.set_value(value.round());
    glide.written.set(adjustment.value());
    if progress >= 1.0 {
        glide.tick.take();
        return glib::ControlFlow::Break;
    }
    glib::ControlFlow::Continue
}

fn ease_out(progress: f64) -> f64 {
    1.0 - (1.0 - progress).powi(3)
}

#[cfg(test)]
mod tests {
    use super::ease_out;

    #[test]
    fn ease_out_starts_fast_and_lands_on_target() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert!(ease_out(0.25) > 0.5);
        let samples: Vec<f64> = (0..=10)
            .map(|step| ease_out(f64::from(step) / 10.0))
            .collect();
        assert!(samples.windows(2).all(|pair| pair[1] >= pair[0]));
    }
}
