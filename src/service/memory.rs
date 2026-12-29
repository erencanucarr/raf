use std::cell::RefCell;
use std::time::Duration;

use gtk::glib;

const SETTLE: Duration = Duration::from_millis(1500);

thread_local! {
    static PENDING: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

#[cfg(target_env = "gnu")]
unsafe extern "C" {
    fn malloc_trim(pad: usize) -> i32;
}

fn release() {
    #[cfg(target_env = "gnu")]
    unsafe {
        malloc_trim(0);
    }
}

pub fn release_soon() {
    let source = glib::timeout_add_local_once(SETTLE, || {
        PENDING.with_borrow_mut(Option::take);
        release();
    });
    if let Some(earlier) = PENDING.with_borrow_mut(|pending| pending.replace(source)) {
        earlier.remove();
    }
}
