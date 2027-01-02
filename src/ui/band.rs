//! What a rubber band covers while it is still being dragged. GTK selects only when the button
//! is released; until then it marks the covered items `:active` and tells nobody.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// Rows and columns, both ends included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Covered {
    rows: (u32, u32),
    columns: (u32, u32),
}

/// Reads the band off the items that have a widget, each with whether the band marks it. Rows
/// that scrolled away have none, so an end of the band seen `before` stays where it was unless
/// an item on the way there is now seen to be outside.
fn covered(before: Option<Covered>, items: &[(u32, bool)], across: u32) -> Option<Covered> {
    let marked = || items.iter().filter(|(_, marked)| *marked);
    let rows = || marked().map(|(at, _)| at / across);
    let columns = || marked().map(|(at, _)| at % across);
    let columns = (columns().min()?, columns().max()?);
    let (mut first, mut last) = (rows().min()?, rows().max()?);
    if let Some(before) = before {
        let outside = |from: u32, to: u32| {
            items.iter().any(|(at, marked)| {
                !marked
                    && (from..=to).contains(&(at / across))
                    && (columns.0..=columns.1).contains(&(at % across))
            })
        };
        if before.rows.0 < first && !outside(before.rows.0, first) {
            first = before.rows.0;
        }
        if before.rows.1 > last && !outside(last, before.rows.1) {
            last = before.rows.1;
        }
    }
    Some(Covered {
        rows: (first, last),
        columns,
    })
}

fn positions(covered: Covered, across: u32, total: u32) -> gtk::Bitset {
    let set = gtk::Bitset::new_empty();
    for row in covered.rows.0..=covered.rows.1 {
        let start = row * across;
        set.add_range_closed(start + covered.columns.0, start + covered.columns.1);
    }
    set.intersect(&gtk::Bitset::new_range(0, total));
    set
}

/// What releasing the button now would leave selected, by GTK's own rules: Shift takes the
/// covered items out, Ctrl adds them, and without either they replace the selection.
fn outcome(
    selected: &gtk::Bitset,
    band: &gtk::Bitset,
    modifiers: gdk::ModifierType,
) -> gtk::Bitset {
    if modifiers.contains(gdk::ModifierType::SHIFT_MASK) {
        let left = selected.copy();
        left.subtract(band);
        left
    } else if modifiers.contains(gdk::ModifierType::CONTROL_MASK) {
        let all = selected.copy();
        all.union(band);
        all
    } else {
        band.copy()
    }
}

fn is_drawn(list: &gtk::Widget) -> bool {
    let mut child = list.last_child();
    while let Some(widget) = child {
        if widget.css_name() == "rubberband" {
            return true;
        }
        child = widget.prev_sibling();
    }
    false
}

/// Calls `changed` with the number of items that would be selected whenever a band dragged over
/// `list` comes to cover others, and with `None` once it is gone. `items` gives the position and
/// widget of each item that has one, and `across` the number of columns.
pub fn follow(
    list: &gtk::Widget,
    selection: &gtk::MultiSelection,
    items: impl Fn() -> Vec<(u32, gtk::Widget)> + 'static,
    across: impl Fn() -> u32 + 'static,
    changed: impl Fn(Option<u64>) + 'static,
) {
    let (items, across, changed) = (Rc::new(items), Rc::new(across), Rc::new(changed));
    let selection = selection.clone();
    let following = Rc::new(Cell::new(false));
    let press = gtk::GestureDrag::new();
    // The band's own gesture takes the press over once it starts, so this one only tells when
    // to begin looking.
    press.connect_begin(move |press, _| {
        let Some(list) = press.widget().filter(|_| !following.replace(true)) else {
            return;
        };
        let (items, across, changed) = (items.clone(), across.clone(), changed.clone());
        let (selection, following) = (selection.clone(), following.clone());
        let press = press.downgrade();
        let seen = RefCell::new(None::<Covered>);
        let told = Cell::new(None);
        let started = Cell::new(false);
        list.add_tick_callback(move |list, _| {
            if !is_drawn(list) {
                let waiting =
                    !started.get() && press.upgrade().is_some_and(|press| press.is_active());
                if waiting {
                    return glib::ControlFlow::Continue;
                }
                following.set(false);
                if started.get() {
                    changed(None);
                }
                return glib::ControlFlow::Break;
            }
            let modifiers = list
                .display()
                .default_seat()
                .and_then(|seat| seat.keyboard())
                .map_or(gdk::ModifierType::empty(), |keys| keys.modifier_state());
            if !started.replace(true)
                && !modifiers
                    .intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK)
            {
                // These go on release anyway; left alone they would look like part of the band.
                selection.unselect_all();
            }
            let across = across().max(1);
            let marks: Vec<(u32, bool)> = items()
                .into_iter()
                .map(|(at, item)| (at, item.state_flags().contains(gtk::StateFlags::ACTIVE)))
                .collect();
            let now = covered(*seen.borrow(), &marks, across);
            if now.is_some() {
                seen.replace(now);
            }
            let band = now.map_or_else(gtk::Bitset::new_empty, |now| {
                positions(now, across, selection.n_items())
            });
            let count = outcome(&selection.selection(), &band, modifiers).size();
            if told.replace(Some(count)) != Some(count) {
                changed(Some(count));
            }
            glib::ControlFlow::Continue
        });
    });
    list.add_controller(press);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::on_screen;

    fn seen(
        before: Option<Covered>,
        shown: std::ops::Range<u32>,
        marked: &[u32],
    ) -> Option<Covered> {
        let items: Vec<(u32, bool)> = shown.map(|at| (at, marked.contains(&at))).collect();
        covered(before, &items, 4)
    }

    #[test]
    fn rows_that_scrolled_away_stay_in_the_band() {
        let start = seen(None, 0..12, &[5, 6, 9, 10]);
        let rows = |covered: Option<Covered>| covered.map(|covered| covered.rows);
        assert_eq!(rows(start), Some((1, 2)));
        let down = seen(start, 12..24, &[13, 14, 17, 18]);
        assert_eq!(rows(down), Some((1, 4)));
        let wider = seen(down, 12..24, &[13, 14, 15, 17, 18, 19]).unwrap();
        assert_eq!((wider.rows, wider.columns), ((1, 4), (1, 3)));
        let back = seen(down, 4..16, &[5, 6]);
        assert_eq!(rows(back), Some((1, 1)));
        assert_eq!(seen(back, 4..16, &[]), None);
    }

    #[test]
    fn counts_what_releasing_the_band_would_select() {
        on_screen(
            module_path!(),
            "counts_what_releasing_the_band_would_select",
            |_| {},
            |_, _, _| {
                // The band reaches past the last item, which is the sixth.
                let band = seen(None, 0..6, &[1, 2, 3, 5]).unwrap();
                assert_eq!(positions(band, 4, 6).size(), 4);

                let (selected, band) = (gtk::Bitset::new_range(0, 4), gtk::Bitset::new_range(2, 4));
                let size = |modifiers| outcome(&selected, &band, modifiers).size();
                assert_eq!(size(gdk::ModifierType::empty()), 4);
                assert_eq!(size(gdk::ModifierType::CONTROL_MASK), 6);
                assert_eq!(size(gdk::ModifierType::SHIFT_MASK), 2);
            },
        );
    }
}
