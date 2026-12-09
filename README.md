# Clasp

A login screen and a lock screen for Wayland, built on
[Bead](https://github.com/nacre-desktop/bead). One binary: `clasp greet` is a
greetd greeter, `clasp lock` locks the session you are in. Both show the same
clock, wallpaper and password pearl, in the colours of your wallpaper.

<!-- media: media/clasp-lock.png — lock screen: large clock, uppercase date, blurred wallpaper (freely licensed image only), password pearl at the bottom -->

Clasp is Nacre's login and lock screen, but it does not need Nacre. It reads a
wallpaper PNG and an [Orient](https://github.com/nacre-desktop/orient) palette
JSON; any compositor that implements `ext-session-lock-v1` can use the lock.

## What it does

- **Lock** (`clasp lock`): covers every output, blurs the wallpaper at rest,
  sharpens while you type, blurs again when idle. Password through PAM. Keyboard
  only: Tab moves focus, Enter answers the prompt, Escape clears, F12 switches
  keyboard layout. Caps Lock is shown. Draws at each output's own scale;
  `--scale` adds a 1.0 to 1.5 UI zoom. Media players that are playing (MPRIS)
  pause once the lock is up; unlocking resumes nothing.
- **Greet** (`clasp greet`): a greetd greeter for Cage. Type a username, answer
  the PAM prompts, pick a session from the system's Wayland session entries.
  Power controls appear when logind allows them without a polkit prompt.
- **Secrets stay out of the UI layer.** Typed characters go from xkbcommon into
  locked, non-dumpable memory and straight to PAM or greetd. The Luau view only
  sees a bullet count. Clipboard paste and external input methods are off.
- **Screen readers.** Both screens publish an AccessKit/AT-SPI tree for Orca
  when an assistive technology is enabled: the password field is a password
  role with a character count and no text, never a value. Off with
  `--no-accessibility` or `CLASP_NO_ACCESSIBILITY=1` (see docs/ACCESSIBILITY.md).
- **Fail closed.** `--wait-ready` returns only after the compositor reports
  `locked`; a timeout, refusal or disconnect is a failure, never an unlocked
  screen. Suspend hooks can wait on it.
- **No surprises.** Core dumps off, the UI refuses to run as root, no network, no
  home-directory reads in greeter mode.

## Install

On Arch, build the package from a reviewed commit: `cd packaging/arch && CLASP_COMMIT=$(git rev-parse HEAD) makepkg --cleanbuild`,
then `sudo pacman -U clasp-*.pkg.tar.zst`. It installs the binary, the UI under
`/usr/share/clasp`, the lock PAM policy and examples, and switches no service or
display manager. The greeter also needs greetd and cage (optional dependencies).
From source you need Rust (see `rust-toolchain.toml`), a C compiler, pkg-config
and the Wayland, xkbcommon, fontconfig and PAM development libraries.

```sh
git clone https://github.com/nacre-desktop/clasp.git
cd clasp
CLASP_UI_DIR=/usr/share/clasp/ui cargo build --release --locked
./target/release/clasp --check        # headless render, no compositor needed
sudo install -Dm755 target/release/clasp /usr/local/bin/clasp
sudo install -d /usr/share/clasp && sudo cp -r ui assets /usr/share/clasp/
```

Install IBM Plex Sans through your distribution for the intended look; Clasp
falls back to DejaVu, and `clasp greet` refuses to start with no usable font.
The lock screen's moon and lock icons come from Material Symbols Rounded (Arch
`ttf-material-symbols-variable`, a package dependency); without it they show as words.

Then follow [Setup](docs/setup.md): the `/etc/pam.d/clasp-lock` policy, the
greetd `config.toml` line, and the hypridle or swayidle hooks.

## Quick start: lock

```sh
# PAM policy for the lock (once, as root):
printf '%s\n' 'auth optional pam_faildelay.so delay=500000' 'auth required pam_unix.so nodelay' 'account required pam_unix.so' | sudo tee /etc/pam.d/clasp-lock

# Lock now, and return when the screen is really locked:
clasp lock --wait-ready --wallpaper ~/Pictures/wall.png --palette palette.json
```

`clasp --help` prints every option:

```text
clasp lock [--wait-ready] [--wallpaper FILE] [--palette FILE] [--scale ZOOM] [--reduced-motion] [--no-accessibility]
clasp greet [--no-accessibility]
clasp export-appearance UID
clasp --check
```

Without `--wallpaper` and `--palette` you get a neutral solid background and
the packaged palette. The wallpaper is never part of the lock decision: if it
fails to decode, the screen is still locked, just plain.

## Quick start: greeter

`/etc/greetd/config.toml`:

```ini
[default_session]
command = "env XKB_DEFAULT_LAYOUT=<your layout> cage -s -m last -- clasp greet"
user = "greeter"
```

Copy the machine's layout from `localectl status` (for example `no`), or drop the
`env …` part for `us`; the lock screen always uses the session's own layout.
Details, including the root-owned `/usr/share/clasp/{ui,assets}` and the
appearance export, are in [Setup](docs/setup.md).

<!-- media: media/clasp-greet.png — greeter in Cage: username field, session picker open, two sessions listed -->

## How the family fits together

```text
greetd ── cage ── clasp greet          before login
                      │
your compositor (nacre-niri, niri, Hyprland …)
   ├── nacre shell                     the desktop (optional)
   └── clasp lock                      inside the session, on idle or lid close
bead      the UI framework Clasp draws with (MIT)
orient    the palette format Clasp reads (palette.json, formatVersion 1)
```

`clasp export-appearance` publishes a wallpaper and palette the user stages to a
root-owned path, so the greeter matches the desktop
([appearance export](docs/appearance-export.md)); Nacre's staging step is still to
come. Without an export the greeter uses the packaged neutral theme.

## Status

Clasp is young and not yet anyone's daily lock screen. Lock and greeter
authenticate correctly in VM tests on niri, nacre-niri and Hyprland with
password PAM, and a local Arch package has been rehearsed through a full
SDDM → greetd → SDDM switch in a VM. Not yet done: real-hardware resume and
multi-monitor checks, fingerprint PAM, external input methods, and Nacre's side
of the appearance export. The engineering records are in [docs/](docs/):
[design](docs/DESIGN.md), [setup](docs/setup.md), [M0 lock](docs/M0.md),
[M1 greeter](docs/M1.md), [M2 idle and suspend](docs/M2.md),
[M3 package and adoption plan](docs/M3.md).

## Contributing

```sh
bash tools/check.sh          # fmt, clippy -D warnings, tests, --check render
sudo bash tools/check-pam.sh # container root only: creates and removes a test user and PAM fixture
```

Bead is pinned by exact revision in `crates/clasp/Cargo.toml`.

## License

[GPL-3.0-only](LICENSE). Bead stays MIT and is pinned, not vendored.
