# 0018 The view and sorting of each folder are state, not settings

**Decision.** With `view.remember_folders` on, the view and sorting chosen in a folder are kept in `$XDG_STATE_HOME/raf/folders`, next to the operation history. `config.toml` holds the switch and the defaults for folders without a choice.

**Why.** The config file is written by hand and watched, so writing to it while browsing would fill it with folder addresses and reload the settings on every change, and it is read-only under home-manager. A cache may be deleted at any time, and these choices cannot be rebuilt from anything. Per-folder scopes also stay out of the settings registry ([0005](0005-one-settings-registry.md)).

**Revisit if** a folder should keep more than its view and sorting, or pass its choice on to the folders inside it.
