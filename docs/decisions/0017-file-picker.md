# 0017 The file picker is a Raf window served from its own thread

**Decision.** The service implements `org.freedesktop.impl.portal.FileChooser`. Each request gets an ordinary window from the spare one ([0001](0001-resident-service.md)), with a bar for the name, the filter and the buttons. `src/service/file_chooser.rs` speaks D-Bus and `src/ui/picker.rs` is what a window does as a picker. The portal uses Raf only when the user chooses it in `portals.conf`.

**Its own thread and its own bus name.** The portal waits for its backends when it starts, and GTK in Raf waits for the portal when it starts. Answering from the interface thread would leave the two waiting for each other until a timeout, so the interface is served from a thread that starts before GTK. The bus name is only taken once the interface is there; under `dev.erencan.Raf`, a request that starts the service could arrive before it.

**A drop only shows.** Anything dropped on a picker changes the folder and the selection. Every other drop target of the window declines, so a picker never moves, copies or links what is dropped on it. It also only offers copy and link, so the app the drag came from has no reason to remove its file.

**One dependency.** `gdk4-wayland` attaches the picker to the window of the app that asked, which gtk4 alone cannot do ([0008](0008-dependencies.md)). It is part of gtk4-rs and links nothing new. The picker of an X11 app is not attached.

**Revisit if** gtk4 can attach a window to one of another process by itself, or the portal stops waiting for its backends.
