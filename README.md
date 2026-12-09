# Clasp

**A lock screen and login screen for Wayland.** One small binary: `clasp lock` locks the session you are in with `ext-session-lock`, `clasp greet` is a [greetd](https://sr.ht/~kennylevinsen/greetd/) greeter. Both draw the same clock and password pearl over your wallpaper, in your wallpaper's colours, and neither needs a desktop environment. GPL-3.0, written in Rust, drawn with [Bead](https://github.com/nacre-desktop/bead).

![The lock screen at rest: a large clock, the date and a password pearl over a blurred night photo of a lake with a glowing jellyfish in the sky.](docs/images/lock-rest.webp)
<sub>`clasp lock` at rest, output scale 2. Photo: "Celestial Jellyfish - photomotage" by W.carter, [CC0](https://commons.wikimedia.org/wiki/File:Celestial_Jellyfish_-_photomotage.jpg). How the pictures were made is under [Pictures](#pictures).</sub>

<table>
<tr>
<td width="50%"><img src="docs/images/lock-typing.webp" width="400" alt="The lock screen while typing: the wallpaper has sharpened and the pearl shows seven bullets."><br><b>Typing</b>: the wallpaper sharpens and the pearl grows one bullet per key. Nothing but the count reaches the UI.</td>
<td width="50%"><img src="docs/images/lock-wrong.webp" width="400" alt="The lock screen after a wrong password: the pearl is outlined in the error colour with the message Wrong password. Try again."><br><b>Wrong password</b>: the pearl shakes, turns to the error colour and the lock stays locked.</td>
</tr>
<tr>
<td><img src="docs/images/lock-light.webp" width="400" alt="The lock screen in light mode over a clear blue sea."><br><b>Light palette</b>: a palette whose <code>mode</code> is <code>light</code> lightens the veil to match.</td>
<td><img src="docs/images/greeter-password.webp" width="400" alt="The greeter at the password prompt over the northern lights: a user name, a masked password pearl, a layout chip and a session chip."><br><b>Greeter</b>: user name, password pearl, keyboard layout and session, over the same kind of backdrop.</td>
</tr>
<tr>
<td><img src="docs/images/greeter-username.webp" width="400" alt="The greeter at the user name prompt."><br><b>User name</b>: the greeter asks for it, then answers whatever prompts PAM sends.</td>
<td><img src="docs/images/greeter-sessions.webp" width="400" alt="The greeter with the session list open: Hyprland, Nacre (niri) selected, and niri."><br><b>Sessions</b>: the system's Wayland session entries; Enter on the session chip opens the list.</td>
</tr>
</table>

## What it does

- **Lock** (`clasp lock`): covers every output through `ext-session-lock-v1`. The wallpaper is blurred at rest, sharpens while you type and blurs again when you stop. Each output is drawn at its own scale (fractional scales included); the password field follows the pointer, other outputs say where to unlock. Media players that are playing (MPRIS) are paused once the lock is up.
- **Greeter** (`clasp greet`): a greetd greeter that runs in [Cage](https://github.com/cage-kiosk/cage). It asks for a user name, answers PAM's prompts, lists the system's Wayland sessions and shows Restart and Power off when logind allows them without a polkit prompt.
- **Keyboard layouts**: F12 or the layout chip cycles the layouts the compositor offers; Caps Lock is shown.
- **Screen readers**: both screens publish an AT-SPI tree for Orca. The password field is a password role with a character count and no text, never a value ([details](docs/ACCESSIBILITY.md)).
- **Suspend**: `clasp lock --wait-ready` returns only once the compositor reports `locked`, so an idle manager can hold suspend until the screen is covered ([setup](docs/setup.md#3-idle-and-suspend-hooks)).
- **Your colours**: it reads a wallpaper image and an [Orient](https://github.com/nacre-desktop/orient) palette JSON. Without them you get a neutral background and the packaged palette. `--reduced-motion` keeps the wallpaper blurred and still.

## Security model

Clasp is meant to be easy to audit. It is about 10 k lines of Rust and Luau, and the review and its findings are in [docs/SECURITY-REVIEW.md](docs/SECURITY-REVIEW.md).

- **PAM runs in a separate worker.** The lock starts a same-user child process for the blocking PAM transaction, over a bounded channel. A hung module is cancelled by ending that child while the lock stays up. One attempt runs at a time and a stale result cannot unlock a later attempt. PAM starts only on a non-empty Enter, never at lock time, so an idle screen cannot count failures against the account.
- **Secrets are never stored or logged.** Typed characters go from xkbcommon into locked, non-dumpable memory and straight to PAM or greetd; the buffer is wiped on submit, failure, cancel and exit. Clasp logs fixed event categories only, never input or PAM text. Core dumps are off and it refuses to run setuid or setgid.
- **Masked input stays out of accessibility and the clipboard.** The Luau view sees a bullet count and nothing else. The screen-reader tree exposes the count, with no text interface on the password field. There is no paste and no input-method path.
- **Fail closed.** `ext-session-lock` keeps the session locked if the lock client dies; a new `clasp lock` must authenticate again, and an unreadable wallpaper or palette never stops the lock. Clasp never asks the compositor to unlock without a PAM success.
- **One lock owner per display.** Concurrent callers (idle timer, lid, `loginctl lock-session`) share one owner through a socket in `$XDG_RUNTIME_DIR/clasp`.
- **Never an unauthenticated unlock.** The only path to `unlock()` is a current PAM success while the compositor reports `locked` and every surface has drawn a healthy frame.
- **Out of scope.** Root, other compromised programs running as you, physical access to the disk or boot chain, malicious firmware, and a compromised compositor or kernel. Kernel, library and PAM copies of a password mean Clasp reduces risk; it cannot prove no copy ever exists. Use disk encryption for the rest.

## Compositors

Any compositor that implements `ext-session-lock-v1` can host the lock. Clasp was tested, in virtual machines, on these ([evidence](docs/M2.md)):

| Compositor | Idle and suspend | Notes |
|---|---|---|
| [niri](https://github.com/YaLTeR/niri) 26.04 and [nacre-niri](https://github.com/nacre-desktop/nacre-niri) | `swayidle -w` with `timeout`, `lock` and `before-sleep` calling `clasp lock --wait-ready` (Profile B) | A killed lock client leaves the screen locked; a replacement authenticates afresh. |
| [Hyprland](https://hyprland.org/) 0.57 | `hypridle` with `lock_cmd = clasp lock --wait-ready` and `inhibit_sleep = 3` (Profile A) | Set `misc:allow_session_lock_restore = true` so a replacement lock can take over. |

Suspend ordering is measured, not guaranteed: on niri the lock was ready 13 to 23 ms before the kernel entered suspend. Verify it on your hardware. The full hooks are in [setup](docs/setup.md#3-idle-and-suspend-hooks).

## Install

On Arch, build the package from a reviewed commit, then install it:

```sh
git clone https://github.com/nacre-desktop/clasp.git && cd clasp/packaging/arch
CLASP_COMMIT=$(git rev-parse HEAD) makepkg --cleanbuild
sudo pacman -U clasp-*.pkg.tar.zst
```

The package installs the binary, the UI under `/usr/share/clasp`, the `clasp-lock` PAM policy and examples. It enables no service and switches no display manager. [greetd](https://sr.ht/~kennylevinsen/greetd/) and [Cage](https://github.com/cage-kiosk/cage) are optional and only the greeter needs them.

From source you need Rust (see `rust-toolchain.toml`), a C compiler, pkg-config and the Wayland, xkbcommon, fontconfig and PAM development libraries:

```sh
CLASP_UI_DIR=/usr/share/clasp/ui cargo build --release --locked
./target/release/clasp --check        # headless render, no compositor needed
sudo install -Dm755 target/release/clasp /usr/local/bin/clasp
sudo install -d /usr/share/clasp && sudo cp -r ui assets /usr/share/clasp/
```

Install IBM Plex Sans for the intended look (Clasp falls back to DejaVu, and `clasp greet` refuses to start with no usable font) and Material Symbols Rounded for the lock's icons.

## Usage

The lock needs a PAM service named `clasp-lock` (the Arch package installs it):

```sh
printf '%s\n' 'auth optional pam_faildelay.so delay=500000' 'auth required pam_unix.so nodelay' 'account required pam_unix.so' | sudo tee /etc/pam.d/clasp-lock
```

Then lock from inside your session:

```sh
clasp lock --wait-ready [--wallpaper PNG] [--palette JSON]
```

- `--wait-ready` prints `locked` and exits 0 once the compositor confirms the lock; the lock itself keeps running until you unlock. It exits 1 if the lock is not confirmed within 15 seconds, so a caller never mistakes a failure for a locked screen.
- Without `--wait-ready`, `clasp lock` runs in the foreground and exits when the session is unlocked, or with an error if the lock is refused or an owner already exists.
- `--wallpaper` and `--palette` are optional and never gate the lock. `--scale 1.0..1.5` zooms the UI, `--no-accessibility` turns the screen-reader tree off. Run `clasp --help` for the list.

Keys: type the password, Enter submits, Escape clears, Tab and Shift+Tab move focus, F12 switches layout.

The greeter is one line in `/etc/greetd/config.toml`:

```ini
[default_session]
command = "env XKB_DEFAULT_LAYOUT=<your layout> cage -s -m last -- clasp greet"
user = "greeter"
```

Take the layout from `localectl status`, or drop the `env` part for `us`. The greeter's wallpaper and palette can follow your desktop through a root-owned [appearance export](docs/appearance-export.md); without one it uses the packaged neutral theme. All of it, with the idle hooks, is in [docs/setup.md](docs/setup.md).

## Recovery

- Keep a getty on tty2 and tty3. `cage -s` keeps VT switching, and a TTY login recovers the session but is not an unlock.
- **A lock client that died** leaves the screen locked. From a TTY, rerun `clasp lock --wait-ready` with the session's `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` set (on a compositor where takeover is supported, see above) and authenticate. Otherwise end that session with `loginctl terminate-session <id>` or reboot; unsaved work in it is lost.
- **A greeter that fails at boot**: greetd stops after five quick restarts. Switch to another VT, read `journalctl -b -u greetd`, and restore your previous display manager ([docs/M3.md](docs/M3.md) has the exact steps). If no VT appears, boot once with `systemd.unit=multi-user.target`, log in and fix it.
- Clasp never falls back to an unauthenticated session or a shell.

## Docs

[Setup](docs/setup.md) · [Design and security](docs/DESIGN.md) · [Security review](docs/SECURITY-REVIEW.md) · [Accessibility](docs/ACCESSIBILITY.md) · [Idle and suspend evidence](docs/M2.md) · [Packaging](docs/M3.md) · [Appearance export](docs/appearance-export.md)

Status: Clasp is young. Lock and greeter authenticate correctly with password PAM in VM tests on the compositors above. Not yet done: real-hardware resume and multi-monitor checks, fingerprint PAM and external input methods.

## Pictures

Every picture is rendered headless by Clasp's own views and compose path, with no compositor, at 2560x1440 (output scale 2) for the lock and 1280x720 for the greeter, which draws at scale 1. A capture from a real compositor equals this render pixel for pixel in the one case checked (max delta 0, [docs/M2.md](docs/M2.md), C0048). The data is made up (the user `alex`, the sessions) and the palettes are hand-made demo palettes ([`tools/capture/palettes`](tools/capture/palettes)). Fonts: IBM Plex Sans and Material Symbols Rounded. To reproduce: [tools/capture.md](tools/capture.md).

Photos, all [CC0](https://creativecommons.org/publicdomain/zero/1.0/) from Wikimedia Commons, resized, cropped to the screen and blurred or dimmed by Clasp:

- "Celestial Jellyfish - photomotage" by W.carter, [source](https://commons.wikimedia.org/wiki/File:Celestial_Jellyfish_-_photomotage.jpg)
- "Aurora in Fairbanks" by Karthik Sridharan, [source](https://commons.wikimedia.org/wiki/File:Aurora_in_Fairbanks.jpg)
- "Still and clear sea" by Jdszekeres, [source](https://commons.wikimedia.org/wiki/File:Still_and_clear_sea.jpg)

## Contributing

```sh
bash tools/check.sh          # fmt, clippy -D warnings, tests, --check render
sudo bash tools/check-pam.sh # container root only: creates and removes a test user and PAM fixture
```

Bead is pinned by exact revision in `crates/clasp/Cargo.toml`.

## License

[GPL-3.0-only](LICENSE). Bead stays MIT and is pinned, not vendored. Built with [Bead](https://github.com/nacre-desktop/bead) for [Nacre](https://github.com/nacre-desktop/nacre).
