use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;

use crate::config::Config;
use crate::config::actions::Actions;
use crate::folder::folders::FolderCache;
use crate::folder::looks::Looks;
use crate::operations::Operations;
use crate::places::Places;

pub struct Runtime {
    config: RefCell<Rc<Config>>,
    actions: RefCell<Rc<Actions>>,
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
            actions: RefCell::default(),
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

    pub fn actions(&self) -> Rc<Actions> {
        Rc::clone(&self.actions.borrow())
    }

    /// Keeps `actions` and says whether they differ from the ones before.
    pub fn replace_actions(&self, actions: Actions) -> bool {
        if **self.actions.borrow() == actions {
            return false;
        }
        self.actions.replace(Rc::new(actions));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_keeps_history_and_forgets_looks_as_configured() {
        let Some(root) = crate::testing::isolated(
            module_path!(),
            "the_runtime_keeps_history_and_forgets_looks_as_configured",
            |_, _| {},
        ) else {
            return;
        };
        let looks = root.join("state/raf/folders");
        std::fs::create_dir_all(looks.parent().unwrap()).unwrap();
        std::fs::write(&looks, "\"file:///a\" = { view = \"grid\" }\n").unwrap();
        let runtime = |text: &str| {
            let (sender, _) = async_channel::unbounded();
            Runtime::new(
                Config::read(text).0,
                FolderCache::new(1, 1, sender),
                gio::File::for_path(&root),
            )
        };
        let folder = gio::File::for_uri("file:///a");
        crate::testing::with_default_loop(|_| {
            let kept = runtime("[history]\nenabled = true\n[view]\nremember_folders = true\n");
            assert!(kept.operations.keeps_history());
            assert!(kept.looks.view(&folder).is_some());
            assert!(!kept.replace_actions(Actions::default()));

            let forgetful =
                runtime("[history]\nenabled = false\n[view]\nremember_folders = false\n");
            assert!(!forgetful.operations.keeps_history());
            assert!(forgetful.looks.view(&folder).is_none());
        });
    }
}
