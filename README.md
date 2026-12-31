<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo/raf-light.svg">
  <img src="assets/logo/raf-dark.svg" width="104" alt="Raf logo">
</picture>

# Raf

**A file manager for Linux that is already running when you ask for it.**

[Install](#install) · [Get started](#get-started) · [Configuration](docs/CONFIG.md)

<img src="docs/screenshots/list.png" alt="Raf showing a folder in the list view with three tabs and the sidebar">

</div>

> [!NOTE]
> Raf is in **beta**: it browses, copies, moves, links, renames (many at once in a text editor) and deletes with undo
> where it can, by drag and drop, the right-click menu or the keyboard (<kbd>Ctrl</kbd>+<kbd>C</kbd>,
> <kbd>Ctrl</kbd>+<kbd>X</kbd>, <kbd>Ctrl</kbd>+<kbd>V</kbd>, <kbd>F2</kbd>, <kbd>Delete</kbd>), and compresses,
> extracts and converts files.

Raf stays in memory as a small service and keeps one window built and hidden. `raf`
only asks that service for a window over D-Bus, so it is on screen in about 25 ms.
Folders are listed on worker threads and kept in a RAM cache that file monitors keep
current, so going back to a folder shows it at once.
With `service.stay_running = false` it quits when its last window closes instead.

## Features

- **Opens at once**: a resident service with a spare window and a thin launcher.
- **List and grid views** that stay smooth in folders with 100 000 entries, and remember the view and sorting of each folder.
- **Tabs**, a **split view** (F3) and full **keyboard navigation**, with type-to-jump.
- **Quick preview** with Space: pictures, videos, sound, the first page of a PDF, text files and folders, stepping through them with the arrow keys.
- **Opens files** with their default application, or with any other app from Open with in the right-click menu.
- **New folder and New file** from a right-click in empty space (Ctrl+Shift+N for a folder), ready to be named, **Copy path**, and **Properties** with the size of a folder counted as you watch.
- **A history of file operations** (Ctrl+Alt+Z) that survives a restart, where any step can be undone, not only the last; it can be turned off.
- **"Show in folder"** from browsers and other apps, through `org.freedesktop.FileManager1`.
- **The file picker of other apps**, once you choose it for the desktop portal: they open, choose folders and save in a Raf window, and dropping a file or folder on it goes there.
- **Your own actions** in the right-click menu: a small TOML file per command, for some file types or the folder you are in, with file names always passed safely as arguments.
- **Configurable**: one TOML file for views, sorting, keys and colours, applied the moment you save it.
- **Modern or compact**: a roomy look with rounded selections by default, or the denser previous look with `view.density = "compact"`.
- **Light and dark**, in the colours of your GTK theme by default, or with six colour palettes, your own palette files, colour tokens and your own GTK CSS, an icon theme of its own if you want one, and an optional Wayland blur behind the files, sidebar or top bar.
- **In your language**: English and Turkish so far, with a gettext template for more.
- **GTK 4 without libadwaita**, written in Rust.

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/grid.png" alt="Grid view"><p align="center"><sub>Grid view</sub></p></td>
    <td width="50%"><img src="docs/screenshots/list-light.png" alt="List view with the light colours"><p align="center"><sub>Light colours</sub></p></td>
  </tr>
</table>

## Install

| | |
|---|---|
| **Nix flake** | `inputs.raf.url = "github:erencanucarr/raf";`, then add `inputs.raf.packages.${system}.default` to your packages, or try it with `nix run github:erencanucarr/raf` |
| **Home Manager** | import `inputs.raf.homeManagerModules.default` and set `programs.raf.enable = true;` |
| **Arch, CachyOS, EndeavourOS, Manjaro** | `git clone https://github.com/erencanucarr/raf && cd raf/packaging/arch-bin && makepkg -si` installs the release binary as `raf-bin`; `packaging/arch` builds `main` as `raf-git` |
| **Ubuntu 26.04+, Debian testing, Fedora** | `sudo apt install ./raf_VERSION-1_amd64.deb` or `sudo dnf install raf-VERSION-1.x86_64.rpm` with the package for your machine (`arm64`, `aarch64` on ARM) from the [latest release](https://github.com/erencanucarr/raf/releases/latest) |
| **Release archive** | download `raf-vVERSION-ARCH-linux.tar.gz` from the [latest release](https://github.com/erencanucarr/raf/releases/latest), check it against its `.sha256` file and put its `raf` in `~/.local/bin` |
| **From source** | `cargo build --release` in a checkout, with Rust stable and the GTK 4.20 development files; the binary is `target/release/raf` |

`raf update` installs a new release over a release archive and pulls and builds again a checkout it runs from, and prints the command to run for a package. A `raf` you built and copied into `~/.local/bin` is left alone: pull and build in your checkout again. See [Updates](docs/CONFIG.md#updates).

The Home Manager module, the Arch package and the `.deb` and `.rpm` also install the systemd user unit and
the D-Bus service files, so Raf starts with your session and answers "Show in folder". Its options are
in [docs/CONFIG.md](docs/CONFIG.md#home-manager).

## Get started

```sh
raf                 # open a window on your home folder
raf ~/Music /tmp    # one window, one tab per folder
raf quit            # stop the service
raf service enable  # start it with your session
```

The first `raf` becomes the service and stays after its last window closes; `raf ping`
tells you whether it runs and `raf log` shows what it reported. Enter
opens, Backspace goes up, Ctrl+L edits the location, Ctrl+T opens a tab, and typing
letters jumps to a name, or with `view.typing = "filter"` leaves only the names that
contain them. Every key except Enter, Backspace, Esc and the arrows can be changed.

## Developing

One command runs every check: `nix flake check`. See [docs/DEVELOPING.md](docs/DEVELOPING.md) for tests, profiling and the [decision notes](docs/decisions/README.md).

Want Raf in your language? [docs/TRANSLATING.md](docs/TRANSLATING.md) shows how to
start from the template, try it and send it in a pull request.

## Configuration

Raf reads `~/.config/raf/config.toml` and applies it as soon as you save it. Every key
is optional.

```sh
raf config template > ~/.config/raf/config.toml   # every key, commented, with its default
raf config set view.default grid                  # change one key, keep your comments
raf config check                                  # list what is wrong
```

Or press <kbd>Ctrl</kbd>+<kbd>,</kbd> for the preferences window, which writes the same file.

Raf takes the colours of your GTK theme unless you pick a colour palette under Colours,
or drop your own in `~/.config/raf/palettes/`;
`raf palette template > ~/.config/raf/palettes/mine.toml` starts one.
`~/.config/raf/style.css` is loaded after the theme for anything the tokens don't
cover. The full reference is [docs/CONFIG.md](docs/CONFIG.md).

## License

Raf is free software under the [GNU General Public License v3.0 or later](LICENSE).
