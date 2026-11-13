# Clasp

Clasp is Nacre's Rust/Bead/Luau authentication application, licensed
[GPL-3.0-only](LICENSE). Bead remains an independent MIT framework, pinned by
exact revision. `clasp greet` adds experimental greetd login; see [M1](docs/M1.md).

**M0 is experimental and restricted to disposable/private sessions.** Read the
[acceptance record](docs/M0.md) before running it. The local Arch package
(`packaging/arch`, never published) supplies the lock PAM policy and examples but
enables or switches nothing; the adoption plan is [M3](docs/M3.md).

Build/check in an Ubuntu 24.04 container with Rust 1.99, a C compiler,
pkg-config, Wayland, xkbcommon, fontconfig and PAM development libraries:

```sh
nice -n 10 cargo build --locked -j2
nice -n 10 bash tools/check.sh
# Container root only; creates and removes a throwaway account and PAM fixtures:
nice -n 10 bash tools/check-pam.sh
```

In an isolated graphical session with its own `clasp-lock` PAM policy:

```sh
clasp lock --wait-ready --wallpaper /private/snapshot/wallpaper.png \
  --palette /private/snapshot/palette.json --scale 1.5
```

`--wait-ready` returns only after the compositor's `locked` event; its owned
client remains running. Concurrent callers share one owner per `WAYLAND_DISPLAY`
through a private socket in `$XDG_RUNTIME_DIR/clasp`; each waits for that owner's
real readiness. Both environment variables must be set; display names must be
simple filenames (letters, digits, `-`, `_`, `.`). A refused, disconnected or
timed-out request fails. Plain `clasp lock` fails if an owner already exists.
On owner disconnect (EOF or reset), a waiting caller retries ownership once
within its 15-second budget; a replacement requires a fresh compositor `locked` and authentication.
Once unlock is decided, the old owner stops sending readiness. Escape clears and
cancels authentication; Enter responds to the current PAM prompt. Tab/Shift+Tab
move focus. F12 or the keyboard-layout control cycles the compositor-provided
XKB layouts locally. Clipboard and external IME input are disabled. Compose/dead
keys that produce a Unicode scalar use native xkbcommon composition. Add
`--reduced-motion` for a static blurred wallpaper.

In the future disposable greetd/Cage environment, with root-owned package assets
at `/usr/share/clasp/{ui,assets}` and `GREETD_SOCK` supplied by greetd:

```sh
clasp greet
```

The greeter reads only system Wayland session entries and the fixed administrator
appearance export. Type a username and press Enter; respond to each PAM prompt
or acknowledge information/errors with Enter. Tab reaches the session picker;
Enter opens it, Tab/Shift+Tab choose, Enter selects. Escape cancels and returns
to username. C0003 must prove real Cage/greetd handoff before deployment.

Power controls appear only when logind reports permission without an interactive
polkit challenge. They require confirmation and use logind through `busctl`.
Install the IBM Plex Sans font through the system's font package for the intended
typography; the font resolver falls back when unavailable.

- [Design](docs/DESIGN.md): architecture, recovery and M0–M4 gates.
- [M3 package and adoption plan](docs/M3.md): switch, rollback and trust period.
- [Owner decisions](docs/OPEN-QUESTIONS.md).
- [M1 appearance export contract](docs/appearance-export.md); reader implemented, exporter deferred.

Nacre's existing production Hyprlock preparation stays in Nacre until the
design's M3 trust/cleanup deadline. Clasp does not duplicate that renderer.
