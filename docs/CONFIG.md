# Configuration

Raf reads these files, all optional:

| File | Purpose |
|---|---|
| `~/.config/raf/config.toml` | Settings, keys and theme tokens |
| `~/.config/raf/style.css` | Your own GTK CSS, loaded after the theme |
| `~/.config/raf/palettes/*.toml` | Your own colour palettes; see [Palettes](#palettes) |
| `~/.config/raf/actions/*.toml` | Your own commands in the right-click menu; see [Custom actions](#custom-actions) |

`$XDG_CONFIG_HOME` is honoured. The running service watches these files and applies a
change within a moment of saving it. Only [`service.renderer`](#renderer) needs the
service to restart. If `config.toml` has an
error, Raf logs it, keeps the last good settings and waits for the next save.

## The `raf config` command

```sh
raf config template            # print a commented config with every key and its default
raf config check [FILE]        # list problems; exits 1 if there is an error
raf config get KEY             # print a value, for example: raf config get sort.by; theme.dark.* and theme.light.* print the colour in use, palette included
raf config set KEY VALUE       # change a value and keep comments and layout
raf config unset KEY           # remove a key so its default applies
```

Palettes have their own commands; see [Palettes](#palettes):

```sh
raf palette list               # the built-in palettes and your own; * marks the one in use
raf palette template [NAME]    # print a palette to start your own from, graphite unless NAME is given
raf palette check [FILE]       # check your palette files, or one file
```

So do custom actions; see [Custom actions](#custom-actions):

```sh
raf actions [list]             # every action file: its label, where it shows, what it takes and its problems
raf actions check [FILE]       # check your action files, or one file; exits 1 if there is an error
```

`check` reports two kinds of problems. A **warning** is an unknown key or a number
outside its range; the number is clamped and the rest of the file applies. An
**error** is a value of the wrong type, an unknown choice, a bad colour or a bad key
name, or a TOML syntax error.

```
config.toml: line 2: warning: unknown key view.show_hiden; did you mean view.show_hidden?
config.toml: line 5: warning: view.list_icon_size = 999 is outside 12 to 64; using 64
config.toml: line 9: error: view.default = "tree" is not one of "list" or "grid"
```

`set` refuses a value that `check` would call an error, and refuses to write a file
that Home Manager manages.

The preferences window (<kbd>Ctrl</kbd>+<kbd>,</kbd>) writes the file through the same
path as `set` and `unset`, and follows it when it changes on disk. Its Config page edits
the file as text: Save refuses a file with errors, then asks whether to apply it; yes
writes it and restarts Raf with the same folders open, no writes nothing. It is
read-only when Home Manager manages the file.

`raf config check` without a file also checks every file in `~/.config/raf/palettes`, and
warns when `theme.palette` names a palette that does not exist, or `theme.icon_theme`
an icon theme that is not installed.

When the file sets `service.renderer`, `check` adds a note that the service has to
restart for it.

## Settings

| Key | Values | Default | |
|---|---|---|---|
| `appearance` | `"auto"`, `"light"`, `"dark"` | `"auto"` | `auto` follows the desktop: the colour scheme of the XDG desktop portal, then GNOME's `color-scheme`, then a GTK theme whose name ends in `-dark` or `-light`, and is dark when none of them says. It changes as soon as the desktop does |
| `language` | `"auto"`, `"en"`, `"tr"` | `"auto"` | Language of the windows; `auto` follows the system. See [Translating](TRANSLATING.md) |
| `view.default` | `"list"`, `"grid"` | `"list"` | View of every folder without a remembered one. With `view.remember_folders` off, the view new tabs start in |
| `view.remember_folders` | boolean | `true` | Open each folder with the view and sorting last chosen in it. See [Folder views](#folder-views) |
| `view.density` | `"modern"`, `"compact"` | `"modern"` | How roomy the windows look. See [Density](#density) |
| `view.typing` | `"select"`, `"filter"` | `"select"` | What typing in a folder does: `select` jumps to the first name that starts with it; `filter` shows only the names that contain it, until Esc |
| `view.show_hidden` | boolean | `false` | Show hidden files |
| `view.folders_first` | boolean | `true` | List folders before files |
| `view.thumbnails` | boolean | `true` | Show a small picture of images, videos and PDFs in place of their icon; folders on other computers always show icons |
| `view.wheel_zoom` | boolean | `true` | <kbd>Ctrl</kbd> and the mouse wheel over a folder change the icon size, saved to `view.list_icon_size` or `view.grid_icon_size` once the wheel stops; off, they do nothing special |
| `view.list_icon_size` | 12 to 64 | `20`, compact `16` | Pixels; the default follows `view.density` |
| `view.grid_icon_size` | 24 to 256 | `64`, compact `48` | Pixels; the default follows `view.density` |
| `mouse.button_4` | `"nothing"` or an action from [Keys](#keys) | `"back"` | What the back button at the side of a mouse does |
| `mouse.button_5` | `"nothing"` or an action from [Keys](#keys) | `"forward"` | What the forward button at the side of a mouse does |
| `mouse.middle_click_folder` | `"new_tab"`, `"new_window"` | `"new_tab"` | Where a middle click on a folder or a place in the sidebar opens it. File dialogs always use a new tab |
| `mouse.middle_click_tab` | `"close"`, `"duplicate"` | `"close"` | What a middle click on a tab does; `duplicate` opens its folder in another new tab |
| `sort.by` | `"name"`, `"size"`, `"modified"`, `"type"` | `"name"` | Column that entries are sorted by. With `view.remember_folders` on, the default for every folder without a remembered sorting |
| `sort.order` | `"ascending"`, `"descending"` | `"ascending"` | Sort direction. With `view.remember_folders` on, the default for every folder without a remembered sorting |
| `sort.keep_scroll` | boolean | `true` | Keep the scroll position when a click on a column header sorts the list; off, the list is sorted without holding its place |
| `cache.max_folders` | 1 to 512 | `24` | Folder listings kept in memory |
| `cache.max_entries` | 1000 to 5000000 | `120000` | Entries kept in memory across those folders |
| `cache.thumbnail_memory` | 4 to 1024 | `16` | Megabytes of small pictures kept in memory, so going back to a folder shows them at once; pictures on screen always stay |
| `window.width` | 320 to 7680 | `960` | Size of a new window |
| `window.height` | 240 to 4320 | `640` | |
| `window.titlebar` | `"system"`, `"toolbar"`, `"raf"` | `"system"` | Who draws the title bar: `system` leaves it to the desktop; `toolbar` makes Raf's toolbar the title bar, with the window buttons at its end; `raf` puts Raf's own title bar above the toolbar, for desktops that draw none |
| `motion.selection` | boolean | `false` | Fade the highlight as the selection moves, for example with the arrow keys; off, it moves at once. See [Motion](#motion) |
| `motion.scrolling` | boolean | `true` | Glide when the mouse wheel scrolls a folder or the sidebar; off, each turn of the wheel jumps at once |
| `motion.transitions` | boolean | `true` | Fade and slide between pages, as in Preferences and in menus, and fade buttons and fields under the pointer; off, they change at once |
| `sidebar.show` | boolean | `true` | Show the sidebar; <kbd>F9</kbd> toggles it in a window |
| `sidebar.width` | 120 to 480 | `200` | Pixels |
| `sidebar.home` | boolean | `true` | Show Home |
| `sidebar.desktop` | boolean | `true` | Show Desktop |
| `sidebar.downloads` | boolean | `true` | Show Downloads |
| `sidebar.templates` | boolean | `true` | Show Templates |
| `sidebar.public` | boolean | `true` | Show Public |
| `sidebar.documents` | boolean | `true` | Show Documents |
| `sidebar.music` | boolean | `true` | Show Music |
| `sidebar.pictures` | boolean | `true` | Show Pictures |
| `sidebar.videos` | boolean | `true` | Show Videos |
| `sidebar.bookmarks` | boolean | `true` | Show your GTK bookmarks, from `~/.config/gtk-3.0/bookmarks`, which Nautilus, Nemo, Thunar and GTK file dialogs share. Right-click folders and choose Add to bookmarks, or drag them into the sidebar. A local bookmark that does not answer within two seconds, or no longer exists, is hidden until it answers again |
| `sidebar.trash` | boolean | `true` | Show the trash |
| `sidebar.network` | boolean | `true` | Show the Network section |
| `sidebar.devices` | boolean | `true` | Show the Devices section |
| `sidebar.order` | list of names | the order above | Order of the places: `home`, `desktop`, `downloads`, `templates`, `public`, `documents`, `music`, `pictures`, `videos`, `bookmarks`, `trash`; names you leave out keep their place at the end. A bookmarked folder, as a full path, `~/...` or a URI, can have its own place; the other bookmarks stay where `bookmarks` is. A folder that is not a bookmark is ignored, and removing a bookmark in Raf takes it out of this list too. Dragging places in the sidebar writes this. The name `pinned` was never valid here; it is read as `bookmarks`, with a warning |
| `history.enabled` | boolean | `true` | Keep a history of file operations on disk; see [History](#history) |
| `history.keep_days` | 1 to 90 | `7` | Days a finished operation stays in the history |
| `terminal.command` | a command | `""` | Terminal that `open_terminal` (<kbd>F4</kbd>) and Open in terminal start in the folder, with any arguments, like `"foot"` or `"kitty --single-instance"`. Empty or `"auto"` picks one; see [Terminal](#terminal) |
| `terminal.menu` | boolean | `true` | Show Open in terminal when you right-click empty space in a folder or a single local folder; off, the item is hidden and the `open_terminal` key still works |
| `network.auto_connect` | boolean | `true` | Connect at once to a typed server address that is not connected yet, then open it; off, the tab says the location is not mounted |
| `network.own_dialogs` | boolean | `true` | Ask for server passwords and new host keys in Raf's own dialogs; off, GTK's standard dialogs ask instead |
| `compress.name_after_folder` | boolean | `true` | Name a new archive of several items after the folder they are in; off, it is called `Archive`. A name typed in the Compress menu wins either way |
| `service.renderer` | `"cairo"`, `"gl"`, `"vulkan"`, `"auto"` | `"cairo"` | What GTK draws with; see [Renderer](#renderer) |
| `service.stay_running` | boolean | `true` | Keep running after the last window closes. Off, Raf quits when its last window closes, once no copy or move runs and nothing it copied is on the clipboard. A service started with the session, by D-Bus or by `raf daemon` always stays |
| `service.idle_release` | 0 to 1440 | `30` | Minutes without an open window after which Raf lets go of the folders and small pictures it keeps in memory; the hidden window that opens the next one at once stays. `0` keeps them. See [Memory](#memory) |
| `update.check` | boolean | `false` | Look for a new release once a day and show a notification when one is out, with an Update button for a release archive; see [Updates](#updates) |

`sidebar.pinned` and `sidebar.drag_to_pin` are no longer read: pinned folders are now GTK
bookmarks, and dragging folders into the sidebar is always on. On the first start after the
update, the service appends the folders from `sidebar.pinned` to the bookmarks file in their
order, skipping ones already bookmarked, and notes that it did so in
`~/.local/state/raf/pins-migrated`, so it happens once and a bookmark you remove later stays
removed. If the bookmarks file cannot be written, nothing is noted and the move is tried
again on the next start. Raf never edits config.toml for this, so a file written by Home
Manager or linked from a dotfiles folder stays as it is; the old keys only give a warning
until you delete them, from `programs.raf.settings` if Home Manager writes the file, or with
`raf config unset sidebar.pinned` and `raf config unset sidebar.drag_to_pin`.

## Terminal

<kbd>F4</kbd>, or Open in terminal when you right-click empty space in a folder, starts a
terminal in the folder you are looking at; Open in terminal on a single folder starts it
in that folder. `terminal.menu = false` hides the menu item. Only local folders can be opened this way.
With `terminal.command` empty or `"auto"`, Raf takes `$TERMINAL` if it names a program
it can find, then `xdg-terminal-exec`, then the first of foot, kitty, Alacritty,
WezTerm, Ghostty, Konsole, GNOME Terminal, Console (`kgx`), Ptyxis, Xfce Terminal,
Tilix, Terminator and xterm in `PATH`. When nothing is found, the status bar says so.

The terminal starts with the folder as its working directory. When the command is a
bare name Raf knows, like `"foot"` or `"wezterm"`, it also passes the flag that terminal
uses for its starting folder. A command with arguments is run as written. Also in Preferences under Advanced.

```toml
[terminal]
command = "kitty --single-instance"
```

## Custom actions

An action adds your own command to the right-click menu. Each is a TOML file in
`~/.config/raf/actions/`, one action per file; the file name is yours to choose. Raf
reads the folder when it starts and again whenever a file in it is saved, added or
deleted. Preferences has **Open actions folder** under Advanced, which creates the
folder and opens it.

```toml
name = "Resize to half"                                 # required: the label in the menu
command = "magick {path} -resize 50% {stem}-half.{ext}" # required
types = ["image/*"]   # content types it takes; "inode/directory" is a folder; left out: anything
count = "any"         # "one", "many" (two or more) or "any", the default
where = "items"       # "items" (the default), "folder" or "both"
terminal = false      # true runs it in your terminal, which stays open until you press Enter
```

The actions that fit the selection show under **Actions** in the right-click menu,
sorted by name, just above Properties. An action shows only when every selected item
is a local file that matches `types` and the number of items fits `count`. `types` are
MIME types in which `*` stands for anything, so `"image/*"` takes every picture; a type
without `*` also takes its subtypes, so `"text/plain"` takes a shell script.
`where = "folder"` puts the action in the menu of empty space, where the folder you are
in is the one item; `"both"` puts it in both menus.

`command` is split into words with the same quoting rules as
[`terminal.command`](#terminal), and run directly, without a shell. The placeholders are
filled in each word after splitting, so a file name with spaces, quotes or `$(…)` is
always one argument, never read as part of a command.

| Placeholder | Becomes |
|---|---|
| `{path}` | the item's full path |
| `{name}` | its file name |
| `{stem}` | the name without its last extension: `photos.tar` for `photos.tar.gz` |
| `{ext}` | the last extension without the dot, or nothing |
| `{folder}` | the folder the items are in; in the empty-space menu, the folder itself |
| `{paths}` | every selected path, each its own argument; only as a whole word |

With `{path}`, `{name}`, `{stem}` or `{ext}` the command runs once for each item, one
after the other; otherwise it runs once for the whole selection. It runs in the items'
folder, so a relative name like `{stem}-half.{ext}` lands next to the item. Prefer
`{path}` for the item itself: it always starts with `/`, so no program can take it for an
option. A word that starts with `{name}`, `{stem}` or `{ext}` and would begin with `-`
gets `./` in front, so a file called `-rf` reaches the program as `./-rf`. Write `{{`
and `}}` for a literal brace. An unknown placeholder, or `{paths}` inside a longer word,
is an error.

A command that wants a shell can run one, but must hand it the names as arguments:
`sh -c 'magick "$1" "$1.png"' sh {path}` (a brace in the script is written `{{` or `}}`). A placeholder inside the script itself
would be read as code, so it is an error and the action is not loaded. The same goes for
the code given to `bash -c`, `zsh -c` and the other shells, `python -c`, `perl -e`,
`ruby -e` and `node -e`, also behind `env`, `nice`, `nohup`, `setsid`, `sudo`, `doas`,
`busybox` or `flatpak-spawn`.

An action runs commands as you, so, as ssh does with its keys, Raf reads only action
files that you own and that others cannot write, in an actions folder that is the same.
Group write is fine when the group is your own primary group, the private group most
distributions give each user, which is what a umask of 002 leaves on new files; any
other group with write access gets the file refused. A refused file stays out of the
menu with an error until you run `chmod go-w` on it. A file larger than 64 KiB is refused too.

Actions run in the background with nothing to read on standard input. When one ends
with an error, the status bar says `Resize to half failed:` and the last line it wrote
to standard error; on success it says nothing. With `terminal = true` the command runs
in the terminal [`terminal.command`](#terminal) picks, so its output stays visible.
The file names never go on the terminal's command line, which some terminals hand to a
shell: Raf writes the commands, every word quoted, into a private script in
`$XDG_RUNTIME_DIR` that deletes itself when it starts, and the terminal runs `sh` with
that script. For a terminal Raf knows, Raf adds the flag that terminal uses before a command to run;
another terminal gets `-e` after a bare name, and a command with arguments should end
with its own flag, such as `"myterm -x"`.

A file with an error is left out of the menu and logged; `raf actions` lists every file
with its problems, and `raf actions check` exits with 1 when one has an error.

Two examples:

```toml
# ~/.config/raf/actions/code.toml
name = "Open in VS Code"
command = "code {paths}"
where = "both"
```

```toml
# ~/.config/raf/actions/resize.toml
name = "Resize to half"
command = "magick {path} -resize 50% {stem}-half.{ext}"
types = ["image/*"]
```

## Density

`view.density` picks one of two looks. Both use the same palette and tokens.

- `"modern"`, the default: taller rows, larger icons, more room in the toolbar, the
  sidebar, menus and Preferences. Selections and hovers are rounded pills set in from
  the edges, grid items are rounded tiles, the back, forward and up buttons and the
  two view buttons sit in joined groups, the location field is rounder, menus have a
  soft shadow, and Preferences shows its settings in rounded cards.
- `"compact"`: the dense look Raf had before `view.density` existed, unchanged.
  Set it to get that look back:

```toml
[view]
density = "compact"
```

The density also picks the default of four sizes:

| Key | Modern | Compact |
|---|---|---|
| `view.list_icon_size` | `20` | `16` |
| `view.grid_icon_size` | `64` | `48` |
| `theme.radius` | `8` | `4` |
| `theme.row_spacing` | `6` | `2` |

A size written in config.toml always wins, whatever the density; a size that is not
written follows the density. So `density = "compact"` with `list_icon_size = 24` gives
the compact look with 24 pixel list icons. Preferences writes a size only when you
change it there, and its reset button removes it again so the density decides.
`raf config get` prints the value in use, density included. Switching applies at once
to every open window.

<kbd>Ctrl</kbd> with the scroll wheel over a folder changes the icon size of the view it
is shown in and writes it to config.toml.

## Motion

The three `motion` settings turn Raf's animations off one kind at a time, live, also in
Preferences under Appearance. `motion.selection` is off unless you turn it on, so the
highlight jumps to the next entry as you move with the arrow keys, while menus and pages
still slide.
When the desktop turns animations off, through `gtk-enable-animations`, Raf has none of
them, whatever these settings say.

```toml
[motion]
selection = true
```

## Renderer

`service.renderer` chooses what GTK draws with:

| Value | |
|---|---|
| `"cairo"` | Draws on the CPU. The default: it uses the least memory and touches no GPU driver. |
| `"gl"` | Draws on the GPU with OpenGL. |
| `"vulkan"` | Draws on the GPU with Vulkan. |
| `"auto"` | Lets GTK choose, which on most desktops means a GPU renderer. |

GTK reads the renderer once, before the service has a window, so a change applies the
next time the service starts: `raf quit`, or `systemctl --user restart raf.service`.
On a live reload Raf logs that the change waits for a restart. `GSK_RENDERER` in the
service's environment wins over the setting.

Measured on one desktop (Ryzen 7 7800X3D, RTX 3060), paging through a folder of
100 000 entries with Page Down held:

| | `cairo` | `gl` |
|---|---|---|
| Frame cost at 1920×1080, mean and worst | 2.3 ms, 8 ms | 1.6 ms, 8 ms |
| Frame cost at 3840×2160, mean and worst | 4.5 ms, 14 to 19 ms | 2.5 ms, 8 to 12 ms |
| Memory before the first window | 40 MB | 126 MB |
| Memory after 200 windows and 500 folder changes | 62 MB | 240 MB |
| GPU memory | none | 2 to 28 MB |

Neither renderer grew during that run. At 3840×2160 `cairo` is close to the 16 ms a
60 Hz frame allows, so if paging stutters on a 4K or high refresh rate screen, set
`renderer = "gl"`.

## Memory

Raf gives memory back on its own. It does so when the system runs low, as reported by
GMemoryMonitor (low-memory-monitor or the kernel's pressure stall information), at most
once every 10 seconds. It also does so `service.idle_release` minutes after its last
window closed; opening a window cancels that, and `0` turns it off. The setting does not
matter when Raf quits with its last window.

It drops the cached folders no open tab shows and the pictures in memory that are not on
screen, then returns the freed memory to the system. Thumbnails in `~/.cache/thumbnails`
stay. The hidden window that makes the next window open at once also stays.

Each time it logs one line with `domain=memory`: the reason, how many folders and
pictures it dropped, and the RSS before and after. To trigger it by hand:

```sh
gdbus call --session -d dev.erencan.Raf -o /dev/erencan/Raf -m org.gtk.Actions.Activate release-memory '[]' '{}'
```

## History

Every copy, move, link, rename, trash, restore, delete, compress, extract and convert that
finishes goes into a history. The History button in the toolbar, or
<kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Z</kbd>, lists it newest first, grouped by day,
with an Undo button on each step that can still be undone. <kbd>Ctrl</kbd>+<kbd>Z</kbd>
undoes the newest step that is not undone yet, also after a restart.

Raf keeps the history in `$XDG_STATE_HOME/raf/history` (`~/.local/state/raf/history`
when `XDG_STATE_HOME` is unset), a TOML file it replaces whole on every change. It
holds the last 200 steps from the last `history.keep_days` days. A file it cannot read
counts as an empty history.

`history.enabled = false` writes nothing to disk and deletes the file; the toolbar
button and the key go away, and <kbd>Ctrl</kbd>+<kbd>Z</kbd> undoes the last 20 steps of
the running service, as before there was a history.

Undo is careful about steps that are older than the files around them. Before it
starts, it checks that everything is still as the step left it, and refuses with a
message in the status bar when it is not, instead of undoing half:

- A move or rename goes back only when the moved item is still where it went and its
  old place is free. A rename of many items at once is one step, judged by where each
  item ended up: names the batch swapped count as free.
- A trashed item comes back only while it is still in the trash and nothing has taken
  its old name.
- Undoing a copy, link, new file, archive, conversion or restore moves what it made
  to the trash, and only when that is unchanged: Raf records the size, the number of
  files and the newest modification time when the step finishes, and compares them.
  An item that changed since keeps its place, and the step shows Changed since
  instead of Undo.
- Delete for good cannot be undone and has no Undo button.

## Updates

`raf update` installs the latest release where Raf can do it itself, and otherwise
prints the command that does:

| Raf came from | `raf update` |
|---|---|
| A release archive unpacked into a folder you can write, like `~/.local/bin` | downloads the new archive, checks it against its `.sha256` file, puts the new `raf` in place of the old one and restarts the running service with its windows |
| A build run from its checkout (`target/release/raf`, or the folder of another profile) | runs `git pull --ff-only` and `cargo build --locked` with the same profile in the checkout, then restarts the service |
| A build copied out of its checkout, like `~/.local/bin/raf` after a source install | leaves it alone, and tells you to pull and build in your checkout again and copy the new `raf` over it |
| A `.deb`, `.rpm`, Arch package or Nix | prints the command for that package manager; Raf never replaces a file a package manager installed |
| A release archive in a folder you cannot write | prints where to download the new archive and its checksum |

Release builds carry a stamp, set by the release workflow (`RAF_RELEASE`). Only a `raf`
with that stamp is replaced by a release, so a build of your own stays yours.

It asks before it changes anything; `--yes` (`-y`) skips the question and is needed when
no terminal is attached, and `--check` only says whether a newer release is out and what
`raf update` would do. Looking for a release and downloading it use `curl`. The
archive's checksum shows that the download is complete, not who made it.

`update.check = true`, or Look for new releases in Preferences under Advanced, makes the
service look for a new release a little after it starts and then once a day, and show a
desktop notification once for each new release. For a release archive in a folder of
yours, the notification has an Update button: it installs the release as `raf update`
does and restarts Raf with its windows, after any copy or move that is running. For other
installs the notification says to run `raf update`. It asks GitHub where the latest release
is and sends nothing else. When it is off, which is the default, Raf never looks on its
own, and turning it off deletes `$XDG_STATE_HOME/raf/update`, where it notes when it last
looked.

## Folder views

With `view.remember_folders` on, the view and the sorting you choose in a folder stay
with that folder, also after a restart. A folder you never changed opens with
`view.default`, `sort.by` and `sort.order`; a choice made in a folder wins over them.
It holds for that folder only, not for the folders inside it. A view or a sorting
chosen while a search is open is not remembered.

Raf keeps the choices in `$XDG_STATE_HOME/raf/folders` (`~/.local/state/raf/folders`
when `XDG_STATE_HOME` is unset), a TOML file with one line per folder, for the last
1000 folders you changed:

```toml
"file:///home/me/Downloads" = { view = "grid", sort_by = "modified", sort_order = "descending" }
```

Raf reads the file when the service starts and replaces it on every change, so run
`raf quit` before editing it. A file it cannot read counts as empty.

`view.remember_folders = false` writes nothing to disk and deletes the file; a tab then
keeps its view and sorting from folder to folder until it is closed.

## Language

`language` picks the language of the windows. `"auto"` takes the first language of
the system (`LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`) that Raf has a translation
for, and English when there is none. A change applies at once to every open window.
The command line, the log and `raf config template` stay in English. Raf ships
English and Turkish; [TRANSLATING.md](TRANSLATING.md) explains how to add a language.

## Keys

Each action takes one key or a list of keys; `""` or `[]` leaves it without a shortcut,
as does the clear button next to it in Preferences under Shortcuts. A key is written as
modifiers in angle brackets followed by a key name: `"<Control>t"`,
`"<Control><Shift>Tab"`, `"<Alt>Left"`, `"F5"`. The modifiers are `<Control>`,
`<Shift>`, `<Alt>`, `<Super>` and `<Meta>`; `<Ctrl>` and `<Primary>` are accepted for
Control. A key without Control, Alt or Super must be a function key, `Delete` or `space`, because
plain letters jump to a name in the list.

```toml
[keys]
reload = "F5"
new_tab = ["<Control>t", "<Control><Alt>t"]
toggle_hidden = ""
```

| Action | Default |
|---|---|
| `new_window` | `<Control>n` |
| `close_window` | `<Control>q` |
| `new_tab` | `<Control>t` |
| `close_tab` | `<Control>w` |
| `next_tab` | `<Control>Tab`, `<Control>Page_Down` |
| `previous_tab` | `<Control><Shift>Tab`, `<Control>Page_Up` |
| `back` | `<Alt>Left` |
| `forward` | `<Alt>Right` |
| `up` | `<Alt>Up` |
| `home` | `<Alt>Home` |
| `undo` | `<Control>z` |
| `history` | `<Control><Alt>z` |
| `copy` | `<Control>c` |
| `cut` | `<Control>x` |
| `paste` | `<Control>v` |
| `rename` | `F2` |
| `new_folder` | `<Control><Shift>n` |
| `new_file` | none |
| `trash` | `Delete` |
| `delete` | `<Shift>Delete` |
| `reload` | `F5`, `<Control>r` |
| `edit_location` | `<Control>l` |
| `toggle_hidden` | `<Control>h` |
| `search` | `<Control>f` |
| `preferences` | `<Control>comma` |
| `toggle_sidebar` | `F9` |
| `split_view` | `F3` |
| `open_terminal` | `F4` |
| `preview` | `space` |
| `list_view` | `<Control>1` |
| `grid_view` | `<Control>2` |
| `tab_1` to `tab_9` | `<Alt>1` to `<Alt>9` |

Enter, Backspace, the arrow keys and type-to-jump belong to the list itself and are
not configurable.

## Theme

`[theme]` holds what both appearances share. `[theme.light]` and `[theme.dark]` hold
the colours of each. A colour set in `[theme]` applies to both unless the appearance
table sets it too. Colours are `"#RRGGBB"` or `"#RRGGBBAA"`.

```toml
[theme]
font_family = "Inter"
radius = 6
accent = "#88c0c8"

[theme.dark]
ground = "#000000"
```

| Key | Values | Default | |
|---|---|---|---|
| `theme.palette` | a palette name | `"system"` | See [Palettes](#palettes) |
| `theme.font_family` | text | `""` | Empty keeps the desktop font |
| `theme.font_size` | 0 to 48 | `0` | Points; 0 keeps the desktop size |
| `theme.radius` | 0 to 24 | `8`, compact `4` | Corner radius in pixels; the default follows `view.density` |
| `theme.row_spacing` | 0 to 24 | `6`, compact `2` | Space above and below each list row, in pixels; the default follows `view.density` |
| `theme.icon_theme` | an icon theme name | `"system"` | See [Icon theme](#icon-theme) |
| `theme.blur` | boolean | `false` | Ask the desktop to blur the background behind transparent colours. Requires Wayland `ext-background-effect-v1` with blur support. The desktop controls the strength. The switch is hidden on X11 and disabled on Wayland when blur is unavailable. Transparency still works |
| `theme.blur_areas` | a list of `"files"`, `"sidebar"`, `"top_bar"` | all three | Parts of the window that blur what is behind them while `theme.blur` is on. A part shows the blur once its colour is less than fully opaque: `ground` for the files, `panel` for the sidebar and the top bar; in Preferences, the colour picker's Opacity slider sets that. The preview and other windows without a sidebar follow `"files"`. A see-through part left out of the list shows the desktop sharp. While the blur is on, the status bar and the picker bar belong to the files and are painted with `ground` (otherwise the picker bar is painted with `panel`, and in compact density the status bar too). Where the desktop cannot blur (X11, or Wayland without blur support), every part keeps its usual colours. The single names used before are still read, with a warning: `"colours"` means all three, `"content"` means `["files"]`, `"both"` means `["files", "sidebar"]` and `"sidebar"` means `["sidebar"]`. The old `"sidebar"` made the whole window see-through and the sidebar 70% opaque; now only the sidebar blurs, and only once `panel` is less than fully opaque, for example `#rrggbbb3` for about 70% |

| Token | Light | Dark | Used for |
|---|---|---|---|
| `ground` | `#f7f7f8` | `#0a0a0c` | Background of the file list |
| `panel` | `#eeeef0` | `#0e0e10` | Toolbar, tab bar, sidebar, column headers, status bar |
| `raised` | `#ffffff` | `#151618` | Location field, tooltips |
| `hover` | `#ebebee` | `#161618` | Background under the pointer |
| `select` | `#ece2d2` | `#2f2618` | Selected entries; left out of a palette, `ground` with 17% of `accent` |
| `select_raised` | `#e3d1b5` | `#4c3b21` | Selected entries in the focused view; left out of a palette, `ground` with 30% of `accent` |
| `rule` | `#dddee2` | `#232427` | Lines between panels |
| `edge` | `#cfd0d5` | `#26272a` | Field borders, scrollbar handle |
| `text` | `#1c1d21` | `#e6e7ea` | Text |
| `bright` | `#0a0a0c` | `#f7f8f8` | Text of selected entries and the active tab |
| `dim` | `#6b7079` | `#8a8f98` | Sizes, types, dates, the status bar |
| `accent` | `#b5791a` | `#e5ae52` | Focus, the active tab, the caret |
| `mounted` | `#3f8a2e` | `#8fc46a` | Dot beside a mounted drive or network location |

The table above is the graphite palette, which the system palette falls back to. The colours in `[theme]`,
`[theme.light]` and `[theme.dark]` are applied on top of the palette in use, one
token at a time.

The selection is tinted with the accent, so selected entries stand out from the one
under the pointer. Graphite and the other built-in palettes leave `select` and
`select_raised` out and make them from their `ground` and `accent`, so each follows
an `accent` or `ground` you set in `[theme]`, `[theme.light]` or `[theme.dark]`;
`system` takes them from the desktop theme instead (see below). A `select` or
`select_raised` you set yourself, in a palette or in `[theme]`, is used as it is. Where selected names in `bright` would be hard to read on the tint, the
selection is a neutral shade of `text` instead.

## Palettes

A palette sets every colour token for light and dark at once. Pick one in the
preferences window under Colours, or in the file:

```toml
[theme]
palette = "espresso"
```

| Palette | |
|---|---|
| `system` | The default: the colours of the desktop's GTK theme; see [The system palette](#the-system-palette) |
| `graphite` | Near-black and soft white with an amber accent |
| `espresso` | Warm browns and brass, taken from a photograph of a dim bar |
| `fjord` | Cool slate and sea blue |
| `moss` | Olive greens on warm grey |
| `nord` | The [Nord](https://www.nordtheme.com) colours |
| `catppuccin` | [Catppuccin](https://catppuccin.com) Latte for light and Mocha for dark |

The order is: the palette, then `[theme]`, then `[theme.light]` or `[theme.dark]`.
So `palette = "nord"` with `[theme.dark] accent = "#ff8800"` is Nord with an orange
accent in the dark appearance.

### The system palette

`system` takes its colours from the GTK theme in use, so Raf looks like the rest of
the desktop: the KDE colour scheme (Plasma writes it to `~/.config/gtk-4.0/gtk.css`
and `colors.css`), GNOME's Adwaita, a theme installed in `~/.local/share/themes`,
`~/.themes` or `/usr/share/themes`, or a `gtk.css` written by home-manager or
Stylix. Raf reads the theme's named colours, trying the libadwaita names first and
the older GTK 3 names after:

| Token | Taken from |
|---|---|
| `ground` | `view_bg_color`, `theme_base_color`, `window_bg_color`, `theme_bg_color` |
| `panel` | `window_bg_color`, `theme_bg_color`; else a shade of `ground` |
| `raised` | `popover_bg_color`, `card_bg_color`; else a lighter shade of `panel` |
| `text` | `view_fg_color`, `theme_text_color`, `window_fg_color`, `theme_fg_color` |
| `accent` | `accent_color`, `accent_bg_color`, `theme_selected_bg_color` |
| `select`, `select_raised` | `ground` with 20% and 35% of `accent_bg_color`, `theme_selected_bg_color` or `accent_color` |
| `edge` | `borders`; else mixed from `panel` and `text` |
| `mounted` | `success_color` |
| `hover`, `rule`, `dim`, `bright` | mixed from `ground`, `panel` and `text` |

Raf reads them again as soon as the GTK theme, the light or dark setting, or a file in
`~/.config/gtk-4.0` changes.

The rules when the theme does not give a usable colour:

- When no theme is set up at all (no theme in `gtk-theme-name` or one that is not
  installed, no colours in `~/.config/gtk-4.0/gtk.css`, and not GNOME), GTK would
  fall back to plain Adwaita; Raf shows graphite instead.
- When `ground` or `text` is missing, or text would be hard to read on the ground,
  the whole palette is graphite.
- An accent or mounted colour too faint on the ground is darkened or lightened until
  it stands out; a missing one comes from graphite.
- When selected entries would be hard to read on the tinted selection, the selection
  is a neutral shade instead.
- A theme gives colours for one appearance. The other appearance, for example
  `appearance = "dark"` on a light theme, is graphite with the theme's accent, and its
  selection tinted with that accent. With
  `appearance = "auto"`, Raf shows the appearance the theme's colours are.

Your colours in `[theme]`, `[theme.light]` and `[theme.dark]` still go on top.
`raf config get theme.dark.ground` prints the colour Raf takes from the desktop, and
`raf palette template system` prints the desktop's colours as a palette file to start
your own from.

### Your own palette

A palette is a file in `~/.config/raf/palettes/`; its name is the file name
without `.toml`. It has a `[light]` table, a `[dark]` table, or both, with the token
names from the table above. A token left out comes from graphite, except `select`
and `select_raised`, which are made from the palette's own `ground` and `accent`.

```sh
mkdir -p ~/.config/raf/palettes
raf palette template nord > ~/.config/raf/palettes/mine.toml
```

```toml
[light]
accent = "#2f7fae"

[dark]
ground = "#101418"
accent = "#6cb6d9"
```

Raf picks up a new, changed or removed palette file as soon as it is saved, like
`config.toml`, and the preferences window shows it next to the built-in ones. A file
with the same name as a built-in palette replaces it. `raf palette check` and
`raf config check` report problems in the same form as for `config.toml`:

```
mine.toml: line 3: warning: unknown key dark.accnet; did you mean dark.accent?
mine.toml: line 4: error: dark.ground: "blue" is not a colour; use "#RRGGBB" or "#RRGGBBAA"
```

When the palette in use has an error, Raf keeps the colours it had until the file
is fixed. When `theme.palette` names a palette that does not exist, Raf uses
graphite and `raf config check` warns. Without a `theme.palette`, Raf uses `system`; before
the system palette, the default was graphite, so set `palette = "graphite"` to keep that look.

### Credits

`nord` uses the colours of Nord by Sven Greb (Arctic Ice Studio), and `catppuccin`
the colours of Catppuccin by the Catppuccin organization. Both are released under
the MIT licence:

> Copyright (c) 2016-present Sven Greb (Nord)  
> Copyright (c) 2021 Catppuccin (Catppuccin)
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of
> this software and associated documentation files (the "Software"), to deal in
> the Software without restriction, including without limitation the rights to
> use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
> the Software, and to permit persons to whom the Software is furnished to do so,
> subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
> FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
> COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
> IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
> CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

`graphite`, `espresso`, `fjord` and `moss` are Raf's own.

## Icon theme

`theme.icon_theme` picks the icon theme of Raf's windows only; the rest of the
desktop keeps its own. `"system"`, the default, follows the desktop, also when the
desktop changes its icon theme later. Any other value is the folder name of an
installed icon theme, for example `"Papirus-Dark"` or `"breeze"`. Raf looks in
`$XDG_DATA_HOME/icons`, `~/.icons` and `icons` in each folder of `$XDG_DATA_DIRS`,
the same places GTK does, and lists what it finds in Preferences under Appearance.

```toml
[theme]
icon_theme = "Papirus-Dark"
```

A change applies at once to every open window. When the theme is not installed, Raf
uses the system one and `raf config check` warns, suggesting a close name.

## style.css

Each token becomes a CSS variable on `:root`: `--raf-ground`, `--raf-select-raised`
and so on, plus `--raf-radius`, `--raf-row-spacing`, `--raf-list-icon-size` and
`--raf-grid-icon-size`. `style.css` is loaded after
them at user priority, so it can use the variables and override any rule.

```css
.raf-statusbar { font-weight: bold; }
columnview.raf-list > listview > row:selected { background-color: var(--raf-accent); }
```

Raf's classes: `raf-window`, `raf-toolbar`, `raf-location`, `raf-tabs`, `raf-list`,
`raf-grid`, `raf-grid-item`, `raf-secondary`, `raf-statusbar`, `raf-message`,
`raf-paned`, `raf-sidebar`, `raf-sidebar-heading`, `raf-sidebar-list`, `raf-sidebar-row`,
`raf-dot` (with `mounted`); the sidebar row of the open folder has `current`. The toolbar
buttons sit in `raf-tool-group` boxes; a box of several has `joined`, and the button of
the current view has `active`.

## Home Manager

```nix
{
  imports = [ inputs.raf.homeManagerModules.default ];

  programs.raf = {
    enable = true;
    settings = {
      appearance = "dark";
      view.default = "grid";
      keys.reload = [ "F5" ];
      theme.dark.accent = "#88c0c8";
    };
    style = ''
      .raf-toolbar { padding: 8px; }
    '';
  };
}
```

| Option | Default | |
|---|---|---|
| `programs.raf.enable` | `false` | Install Raf |
| `programs.raf.package` | the flake's package | |
| `programs.raf.settings` | `{ }` | Written to `raf/config.toml`; any key from this page |
| `programs.raf.style` | `null` | CSS text written to `raf/style.css` |
| `programs.raf.service.enable` | `true` | Install the systemd user unit and the D-Bus service files |

With `service.enable`, Raf starts with the graphical session and the session bus can
start it for `org.freedesktop.FileManager1`. Without it, the first `raf` command
becomes the service.

## Service environment

| Variable | |
|---|---|
| `GSK_RENDERER=gl` | Overrides [`service.renderer`](#renderer) for this start. Any GTK renderer name works. |
| `RAF_TIMING_LOG=/some/file` | Append timing marks such as `window-first-frame <unix time in ns>` to that file. |
