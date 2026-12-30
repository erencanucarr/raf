use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;

use crate::config::Config;
use crate::folder::folders::FolderCache;
use crate::folder::looks::Looks;
use crate::operations::Operations;
use crate::places::Places;

pub struct Runtime {
    config: RefCell<Rc<Config>>,
    pub folders: FolderCache,
    pub looks: Looks,
    pub home: gio::File,
    pub places: Rc<Places>,
    pub operations: Rc<Operations>,
}

impl Runtime {
    pub fn new(config: Config, folders: FolderCache, home: gio::File) -> Self {
        let places = Places::new(&home, &config.sidebar);
        let operations: Rc<Operations> = Rc::default();
        operations.keep_history(
            config.history.enabled,
            config.history.keep_days,
            crate::operations::history::file_path(),
        );
        let looks = Looks::load(crate::diagnostics::log::file_path().with_file_name("folders"));
        if !config.view.remember_folders {
            looks.forget();
        }
        Self {
            config: RefCell::new(Rc::new(config)),
            folders,
            looks,
            places,
            home,
            operations,
        }
    }

    pub fn config(&self) -> Rc<Config> {
        Rc::clone(&self.config.borrow())
    }

    pub fn replace_config(&self, config: Config) -> Rc<Config> {
        self.config.replace(Rc::new(config))
    }
}
