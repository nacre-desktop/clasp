# Clasp setup with greetd

Three parts: the lock screen inside your session, the greeter before login, and
the idle and suspend hooks that call the lock. Each works without the others.

## 1. Build and install

Install the local Arch package or build from source as in the
[README](../README.md#install), fonts included. `clasp --check` renders the UI
on the CPU with no compositor and exits; use it to confirm fonts and assets are
found.

## 2. Lock screen

### PAM policy

Lock mode authenticates through a dedicated PAM service, `clasp-lock`, run by a
same-user child. It refuses to use Linux-PAM's missing-service fallback, so the
file must exist:

```sh
printf '%s\n' 'auth optional pam_faildelay.so delay=500000' 'auth required pam_unix.so nodelay' 'account required pam_unix.so' | sudo tee /etc/pam.d/clasp-lock
```

The local Arch package installs exactly this file, and it is the recommended
policy: wrong passwords are logged, never counted towards a lockout. Each unlock
logs a harmless `pam_unix(clasp-lock:account): setuid failed`. A wrong password waits 0.25-0.75 s
(`pam_faildelay` 0.5 s, `nodelay` drops pam_unix's random 1-3 s).

A wrong password shows "Wrong password. Try again." Other failures say what they are: "Your
password has expired" (change it from a TTY), "Account unavailable" (another account-stage
denial) and "Can't check the password right now" (the policy file or the PAM worker failed).

`clasp lock` checks that it can unlock before it locks. It exits non-zero with a `lock_refused:`
line, and the screen stays unlocked, when this file is missing, a symlink, not root-owned or
group/other-writable, when its UI files do not load, or when your account has no password (the
lock never accepts an empty one). The last is asked of pam_unix's own `unix_chkpwd` helper, so an
account that helper does not know (LDAP, systemd-homed) is not detected. The helper gets 2 s:
with no answer the lock proceeds as if the account had a password. The account-name lookup before
it (`getpwuid_r`, through NSS) has no such bound. Use a wrapper that starts
another locker on failure if those cases matter to you.

`auth include system-auth` plus `account include system-auth` also works for the
unprivileged locker (Arch VM, [C0020](SECURITY-REVIEW.md#end-to-end-pam-check-c0020))
and adds pam_faillock and whatever else system-auth holds. The cost: three wrong
passwords lock the account for 10 minutes (Arch defaults `deny=3`, `unlock_time=600`)
at the lock and in every system-auth service (login, sudo), while the lock shows
only "Authentication failed"; recover with `faillock --user $USER --reset` as root
from a TTY. The locker only counts once `/run/faillock/$USER` exists (a root-side
failure since boot creates it). An idle lock never starts PAM under either policy.

Only a current success after the compositor reports `locked` can unlock. Wrong
passwords keep the lock.

### Run it

```sh
clasp lock --wait-ready --wallpaper /path/wall.png --palette /path/palette.json
```

| Option | Meaning |
| --- | --- |
| `--wait-ready` | Return only after the compositor's `locked` event. The lock client itself keeps running. Use this from idle and suspend hooks. |
| `--wallpaper FILE` | A static image you own. Decoded in the background; never gates the lock. |
| `--palette FILE` | Orient palette JSON, `formatVersion` 1. Without it the packaged palette is used. |
| `--scale N` | An extra UI zoom, 1.0 (default) to 1.5. Each output's own scale is followed automatically (fractional through `wp_fractional_scale_v1`, else the integer one), so a 1.5 panel needs no option. |
| `--reduced-motion` | Static blurred wallpaper, no sharpen or fade. |
| `--no-accessibility` | No screen-reader tree ([accessibility](ACCESSIBILITY.md)); also `CLASP_NO_ACCESSIBILITY=1`. |

Several callers (idle timer, `loginctl lock-session`, lid close) can race. They
share one owner per `WAYLAND_DISPLAY` through a socket in `$XDG_RUNTIME_DIR/clasp`;
each waits for that owner's real readiness within a 15-second budget. Plain
`clasp lock` fails if an owner already exists. `WAYLAND_DISPLAY` and
`XDG_RUNTIME_DIR` must be set.

Keys while locked: type the password, Enter submits, Escape clears and cancels,
Tab and Shift+Tab move focus, F12 (or the layout chip) cycles the compositor's
keyboard layouts when there is more than one.

Nacre users: the current wallpaper and palette live in Nacre's state; Nacre will
wire the lock command itself. Until then pass the files by hand:
`--palette ~/.local/state/nacre/presentation.json` (Nacre's live palette, `version` 1
with `mode` and `colours`, accepted as is) and the lock still on the `path =` line of
`~/.config/hypr/hyprlock.conf`.

## 3. Idle and suspend hooks

The hooks must wait for `--wait-ready` so suspend does not start before the
screen is covered.

**niri (and other wlroots-style compositors without hyprland-lock-notify):**

```sh
swayidle -w \
  timeout 300 'clasp lock --wait-ready' \
  lock 'clasp lock --wait-ready' \
  before-sleep 'clasp lock --wait-ready'
```

On niri, start it once per session from `config.kdl` with the packaged copy:
`spawn-at-startup "sh" "/usr/share/doc/clasp/examples/swayidle.sh"`.

**Hyprland** with hypridle (`inhibit_sleep = 3` is required so hypridle waits for
Clasp's readiness):

```ini
general {
    lock_cmd = clasp lock --wait-ready
    before_sleep_cmd = loginctl lock-session
    inhibit_sleep = 3
}
listener {
    timeout = 300
    on-timeout = clasp lock --wait-ready
}
```

Set `misc:allow_session_lock_restore = true` in Hyprland so a replacement
`clasp lock --wait-ready` can take over if the lock process dies; the
replacement authenticates again.

Measured in VMs (M2): on niri with swayidle, readiness came 13–23 ms before
kernel suspend entry across five runs. hypridle on niri does not protect
suspend (it needs `hyprland-lock-notify-v1`), and on the Hyprland VM one
suspend run entered the kernel before readiness. Treat suspend ordering as
"verify on your hardware", not guaranteed. Lid close, hibernate and fast
resume are untested.

## 4. Greeter

### greetd

`/etc/greetd/config.toml`:

```ini
[terminal]
vt = 1

[default_session]
command = "cage -s -m last -- clasp greet"
user = "greeter"
```

- Enable it from a text console with `sudo systemctl enable --force greetd.service`
  (it takes the display-manager alias; switch and rollback: [M3](M3.md)).
- `cage -s` keeps VT switching available; `-m last` uses one output.
- greetd supplies `GREETD_SOCK`; Clasp needs nothing else from the environment.
- The greeter account must not run as root. Clasp refuses root.
- UI and assets are read root-owned from `/usr/share/clasp/ui` and
  `/usr/share/clasp/assets`. Copy the repository's `ui/` and `assets/` there.

### Keyboard layout

The greeter cannot read a user's config before login, so give Cage the machine
layout from `localectl status`:

```ini
command = "env XKB_DEFAULT_LAYOUT=<layout> XKB_DEFAULT_VARIANT=<variant> cage -s -m last -- clasp greet"
```

Map `X11 Layout` → `XKB_DEFAULT_LAYOUT`, `X11 Variant` → `XKB_DEFAULT_VARIANT`
(omit when empty), and keep `X11 Model`/`X11 Options` through
`XKB_DEFAULT_MODEL`/`XKB_DEFAULT_OPTIONS`. With nothing configured Cage uses `us`.
The layout chip and F12 appear only when the keymap has several layouts.

### Sessions

Clasp lists the system Wayland session entries (`/usr/share/wayland-sessions`).
Enter on the Session field opens the picker; Tab and Shift+Tab choose; Enter
selects. An entry whose `Exec` uses constructs Clasp cannot pass safely is
listed with the reason instead of being approximated. Only the three validated
XDG session variables are added to the started session.

### Appearance before login

The greeter uses a neutral solid background and the packaged palette unless an
administrator export exists:

```text
/var/lib/clasp/appearance/generations/<sha256>/wallpaper.png
/var/lib/clasp/appearance/generations/<sha256>/palette.json
/var/lib/clasp/appearance/current -> generations/<sha256>
```

Root-owned, one immutable generation, validated for ownership, size (PNG 1 to
16384 px per side, 64 megapixels, 128 MiB), palette roles and contrast. The
root-run `clasp export-appearance` writes it from a pair the user stages; enabling
that is one owner step per user ([writer](appearance-export.md#writer)).

## 5. Check it works

- Lock: `clasp lock --wait-ready; echo $?` from a terminal inside the session.
  `0` after the screen is covered. Wrong password stays locked; right password
  unlocks and the process exits.
- Greeter: log out; the greeter should come back. After a successful login the
  whole Cage tree must exit before your session starts (greetd requires it).
- Logs: Clasp prints fixed diagnostic categories only; no typed input or PAM
  payloads ever reach the journal.

## Known limits

- Password PAM only; no fingerprint or smart-card flows yet (PAM modules that
  need extra prompts are handled, but untested).
- No external IME support.
- A local Arch package exists (`packaging/arch`, unpublished); the display-manager
  switch is a manual step from a text console ([M3](M3.md)).
- Post-resume presentation on real hardware is unverified.
