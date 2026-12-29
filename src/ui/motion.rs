use std::cell::{Cell, RefCell};

use gtk::glib;
use gtk::prelude::*;

use crate::config::MotionConfig;

thread_local! {
    static MOTION: Cell<MotionConfig> = const {
        Cell::new(MotionConfig {
            selection: false,
            scrolling: true,
            transitions: true,
        })
    };
    static STACKS: RefCell<Vec<(glib::WeakRef<gtk::Stack>, gtk::StackTransitionType)>> =
        RefCell::default();
}

pub fn set(motion: MotionConfig) {
    if MOTION.replace(motion) == motion {
        return;
    }
    STACKS.with_borrow_mut(|stacks| {
        stacks.retain(|(stack, kind)| {
            let Some(stack) = stack.upgrade() else {
                return false;
            };
            stack.set_transition_type(shown(*kind, motion));
            true
        });
    });
}

pub fn scrolls() -> bool {
    MOTION.get().scrolling
}

pub fn stack(stack: &gtk::Stack, kind: gtk::StackTransitionType) {
    stack.set_transition_type(shown(kind, MOTION.get()));
    STACKS.with_borrow_mut(|stacks| {
        stacks.retain(|(stack, _)| stack.upgrade().is_some());
        stacks.push((stack.downgrade(), kind));
    });
}

fn shown(kind: gtk::StackTransitionType, motion: MotionConfig) -> gtk::StackTransitionType {
    if motion.transitions {
        kind
    } else {
        gtk::StackTransitionType::None
    }
}
