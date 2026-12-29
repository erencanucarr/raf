use gtk::gio;
use gtk::glib;
use gtk::glib::subclass::prelude::*;

use crate::folder::entry::Entry;

pub struct Place {
    pub folder: gio::File,
    pub label: String,
}

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default)]
    pub struct EntryObject {
        pub entry: OnceCell<Entry>,
        pub place: OnceCell<Place>,
        _live: crate::diagnostics::census::EntryObjectCount,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EntryObject {
        const NAME: &'static str = "RafEntry";
        type Type = super::EntryObject;
    }

    impl ObjectImpl for EntryObject {}
}

glib::wrapper! {
    pub struct EntryObject(ObjectSubclass<imp::EntryObject>);
}

impl EntryObject {
    pub fn new(entry: Entry) -> Self {
        let object: Self = glib::Object::new();
        object
            .imp()
            .entry
            .set(entry)
            .expect("a new entry object has no entry yet");
        object
    }

    pub fn found(entry: Entry, folder: gio::File, label: String) -> Self {
        let object = Self::new(entry);
        let _ = object.imp().place.set(Place { folder, label });
        object
    }

    pub fn entry(&self) -> &Entry {
        self.imp()
            .entry
            .get()
            .expect("entry objects are always created with an entry")
    }

    pub fn place(&self) -> Option<&Place> {
        self.imp().place.get()
    }
}
