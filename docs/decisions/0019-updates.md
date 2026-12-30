# 0019 Updates that leave packages to their package manager

**Decision.** `raf update` installs a release itself only where Raf owns the program: a
release archive unpacked into a folder the user can write, or a build in a git checkout
of Raf. A program in the Nix store, or one that dpkg, rpm or pacman says is theirs, is
left to that package manager, and `raf update` prints the command that updates it. The
service looks for new releases on its own only with `update.check = true`, which is off
by default.

**Why.** Replacing a file a package manager installed leaves its records wrong, and the
next upgrade fails or puts the old version back; the Nix store cannot be written at all.
Asking the package manager who owns the program is more reliable than guessing from its
path. Looking for releases sends a request to GitHub, which a file manager should not do
unless asked.

**How.** `curl` follows `/releases/latest` to the tag's address, so there is no API key,
no rate limit and no JSON to read. The archive is checked against its `.sha256` file with
GLib's checksum, unpacked with `tar` and renamed over the old program, which leaves the
running copy untouched; the service's restart action then starts the new program and
reopens its windows. No new dependency.

**Revisit if** releases are signed: `raf update` should then check the signature, since a
checksum from the same place only shows the download is complete.
