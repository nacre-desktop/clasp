# Clasp

Clasp is Nacre's Rust/Bead/Luau authentication application, licensed
[GPL-3.0-only](LICENSE). Bead remains an independent MIT framework, pinned by
exact revision. Login through greetd is planned for M1.

**M0 is experimental and restricted to disposable/private sessions.** Read the
[acceptance record](docs/M0.md) before running it. No installer, PAM policy,
idle integration or display-manager switch is supplied.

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
client remains running. A refused or timed-out request fails. Escape clears and
cancels authentication; Enter responds to the current PAM prompt. Tab/Shift+Tab
move focus. F12 or the keyboard-layout control cycles the compositor-provided
XKB layouts locally. Clipboard and external IME input are disabled. Compose/dead
keys that produce a Unicode scalar use native xkbcommon composition. Add
`--reduced-motion` for a static blurred wallpaper.

Power controls appear only when logind reports permission without an interactive
polkit challenge. They require confirmation and use logind through `busctl`.
Install the IBM Plex Sans font through the system's font package for the intended
typography; the font resolver falls back when unavailable.

- [Design](docs/DESIGN.md): architecture, recovery and M0–M4 gates.
- [Owner decisions](docs/OPEN-QUESTIONS.md).
- [M1 appearance export contract](docs/appearance-export.md), design only.

Nacre's existing production Hyprlock preparation stays in Nacre until the
design's M3 trust/cleanup deadline. Clasp does not duplicate that renderer.
