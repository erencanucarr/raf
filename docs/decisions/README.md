# Decisions

Short notes on why Raf is built the way it is. One file per decision, numbered in the order they were made. A note says what was decided, why, and what would make us revisit it. Change a decision by adding a new note that replaces the old one, not by editing history.

| | Decision |
|---|---|
| [0001](0001-resident-service.md) | A resident service with a spare window |
| [0002](0002-gtk-without-libadwaita.md) | GTK 4 without libadwaita |
| [0003](0003-io-off-the-interface-thread.md) | All folder I/O off the interface thread |
| [0004](0004-cairo-by-default.md) | Draw with cairo by default |
| [0005](0005-one-settings-registry.md) | One settings registry |
| [0006](0006-shared-places-model.md) | One places model shared by every window |
| [0007](0007-mounts-under-mnt.md) | Show mounts under /mnt from mountinfo |
| [0008](0008-dependencies.md) | Few dependencies |
| [0009](0009-notebook-tab-labels.md) | Give the notebook its tab labels after inserting the page |
| [0010](0010-domains.md) | Organize the code by domain, with private modules |
| [0011](0011-safe-change.md) | Safe change and data safety for a desktop program |
| [0012](0012-performance-checks.md) | Check performance by counting, not timing |
| [0013](0013-file-operations.md) | File operations run on a worker and never leave half a file |
| [0014](0014-palettes.md) | Palettes are token files, built in and in the config folder |
| [0015](0015-translations.md) | Translations are gettext files read by Raf itself |
| [0016](0016-external-tools.md) | Compress and convert hand the work to command-line tools |
| [0017](0017-file-picker.md) | The file picker is a Raf window served from its own thread |
| [0018](0018-folder-looks.md) | The view and sorting of each folder are state, not settings |
| [0019](0019-updates.md) | Updates leave packages to their package manager |
