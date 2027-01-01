# Developing Raf

## One command

```sh
nix flake check
```

builds the package, runs the unit tests and the command line tests against the built binary, runs clippy with warnings denied, checks the Rust and Nix formatting, and runs the performance checks: instruction counts for the hot paths against `perf/baseline`, and a 300-window memory soak in a headless sway ([decisions/0012](decisions/0012-performance-checks.md)). CI runs the same command on every push and pull request, so a green run here is a green run there.

While working, `nix develop` gives a shell with Rust, GTK and the tools:

```sh
nix develop -c cargo test
nix develop -c cargo run --release -- ~/Downloads
```

`raf quit` stops a service left running by an earlier build; otherwise the new `raf` only asks the old service for a window.

## Where things are

The code is organized by domain; see [decisions/0010](decisions/0010-domains.md). Why the larger pieces are built the way they are is in [decisions](decisions/README.md). Add a note there when you make a choice someone would otherwise undo.

## Tests

- Unit tests sit next to the code they test.
- Tests never touch the user's own files, trash, session bus or services. `testing::isolated` runs a test again in a process whose home is a temporary folder; `testing::on_screen` adds a window on an off-screen display, and skips the test where `gtk4-broadwayd` is missing.
- `tests/cli.rs` runs the built `raf` with its own config and state folders and checks what a user sees: output and exit status.
- `config::tests` fail when `docs/CONFIG.md` or the guide miss a setting, key or theme token.
- `perf.rs` holds the workloads `checks.perf` counts. If a change makes one cheaper or, on purpose, dearer, update the baseline in the same commit: `nix build .#perf-counts && cp result perf/baseline`. `nix build .#checks.x86_64-linux.soak -L` runs the memory soak alone.
- `locale::tests` fail when `po/raf.pot` misses a string the windows show; `RAF_UPDATE_POT=1 cargo test locale` rewrites it. See [TRANSLATING.md](TRANSLATING.md).
- GUI behaviour is checked in a private headless sway with its own D-Bus session, never on your desktop: set `XDG_RUNTIME_DIR`, `HOME` and the XDG folders to a temporary directory, unset `WAYLAND_DISPLAY` and `DBUS_SESSION_BUS_ADDRESS`, then start `dbus-run-session` and `WLR_BACKENDS=headless sway` inside it, and drive Raf with `wtype` and `grim`.

## Seeing what the service does

| | |
|---|---|
| `raf log --follow` | the structured log as it is written |
| `RAF_TIMING_LOG=/tmp/t.log raf daemon` | nanosecond marks for start-up, first frame, each folder load, and the cost of every frame |
| `RAF_CENSUS=1 raf daemon`, then `gdbus call --session --dest dev.erencan.Raf --object-path /dev/erencan/Raf --method org.freedesktop.Application.ActivateAction census '[]' '{}'` | live windows, tabs, folders, list models and entries, written to the log |
| `gdbus call --session --dest dev.erencan.Raf --object-path /dev/erencan/Raf --method org.gtk.Actions.Activate release-memory '[]' '{}'`, no `RAF_CENSUS` needed | drops cached folders and in-memory thumbnails as under memory pressure, and logs one `domain=memory` line with `reason=request`, the counts dropped and the RSS before and after |
| `GSK_RENDERER=cairo heaptrack --record-only raf daemon` | every allocation; set the renderer so the service does not re-execute itself |
| `perf record -g raf daemon` | where the CPU time goes |

A leak shows as a count or an RSS that keeps rising with the number of windows or folders opened. Compare two runs of different length rather than reading one: what is cached is the same in both, what leaks is not. [decisions/0009](decisions/0009-notebook-tab-labels.md) is a worked example.
