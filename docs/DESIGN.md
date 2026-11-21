# CLASP-D1 — login and lock design

2026-11-11 · Design only · Private repository

This is the D1 baseline. Implementation progress and remaining M0 gates are in
[M0.md](M0.md); resolved owner choices are in [OPEN-QUESTIONS.md](OPEN-QUESTIONS.md).
Status as of 2026-11-15 is in sections 8 and 9; notes marked *Implemented* record where code differs.

## Recommendation and scope

Build one Bead application with `clasp lock` and `clasp greet` modes. Share
the Luau authentication view and Rust conversation state machine. Keep their
backends separate: greetd owns login authentication and session creation; a
same-user PAM worker authenticates an existing locked session. The compositor
owns the lock, including covering outputs and withholding desktop input.

Use Cage for the first greeter. Start with a lock screen in private sessions
(M0), then real greetd in a VM (M1), harden suspend and recovery (M2), package and
trial an authorized machine (M3), and integrate the future ISO (M4). No part of
this phase implements, installs, builds, tests, or changes a live system.
Security statements below are implementation requirements, not verified Clasp
properties. Owner choices are collected in [OPEN-QUESTIONS.md](OPEN-QUESTIONS.md).

## 1. Architecture

### Process and user boundaries

```text
system services: greetd (root) ── PAM/login session setup
                    │
pre-login:          └─ greeter UID: Cage ── clasp greet (Rust + Luau)
                                              │ greetd Unix-socket IPC
authenticated:      greetd ── selected user's session command
                              └─ UWSM/systemd user session ── compositor + Nacre
                                                                  └─ clasp lock
                                                                      └─ PAM worker
```

The greeter account has no interactive login, sudo access or private user files.
Its package assets/configuration are root-owned; only its small state directory
is writable. Give it seat/device access through the distribution's greetd,
logind/libseat integration, not broad permanent `input`/`video` groups. Never
run the UI, renderer or compositor as root. There is no shared process, Wayland
connection or secret-bearing state between greeter and logged-in-user modes.

Greetd runs the default greeter while no user session is running. After an
authenticated start request, the greeter session must exit before greetd runs
the user's session; logout brings the greeter back. Test the *whole* Cage child
tree exiting, not just the Clasp window closing. See upstream
[greetd(1)](https://man.archlinux.org/man/greetd.1.en).

### Hosting the greeter

| Host | Benefit | Cost / decision |
|---|---|---|
| **Cage** | Existing kiosk compositor; small configuration; independent of the chosen desktop session | Recommend for M1. `-s` keeps VT switching available. `-m last` uses one output; verify other outputs and hotplug. |
| Minimal nacre-niri or stock niri | Existing multi-output compositor; independent per-output presentation possible | Valid later option with root-owned dedicated config, no desktop bindings/autostart, explicit compositor quit after greeter exit. No new greeter mode exists today. |
| New tiny compositor/session implementation | Could be tailored precisely | Reject: creates another security and device lifecycle implementation to maintain. |

Cage runs a maximized application; `extend` spans outputs rather than providing
independent forms. The proposed one-output policy follows the precedent in
[ReGreet's Cage setup](https://github.com/rharish101/ReGreet#usage) and the
[Cage manual](https://man.archlinux.org/man/cage.1.en). A minimal niri config is
also demonstrated by ReGreet; it is an alternative deployment, not an extra
compositor to develop. Greeter compositor choice does not constrain the user's
session compositor. Lock mode runs directly inside that user's compositor.

### greetd IPC and session startup

Use the maintained `greetd_ipc` Rust protocol types if their pinned version and
license pass review. *Implemented:* a small local IPC module instead, avoiding the
crate's secret `String` serialization ([M1](M1.md)). The socket comes from `GREETD_SOCK`; framing is a native
endian 32-bit byte length followed by UTF-8 JSON. Sequence:

1. `create_session` with the selected/typed username.
2. Process each `auth_message` (`visible`, `secret`, `info`, `error`), responding
   with `post_auth_message_response` or cancelling. Informational messages need
   acknowledgement too. Never assume a single password prompt.
3. After authentication success, send `start_session` with a command array and
   controlled `KEY=value` environment additions. On success, erase secrets and
   exit the greeter tree. On failure, stay at login with a safe error.
4. Account/session changes cancel the old transaction before creating another.
   A disconnected socket or malformed response never means authentication
   success. See [greetd-ipc(7)](https://man.archlinux.org/man/greetd-ipc.7.en).
   *Implemented:* after `auth_error` the greeter sends `cancel_session`, because greetd 0.10.3
   keeps the failed session configuring (C0024 5e2945e); a poisoned connection shows a fixed
   failure and exits non-zero so greetd starts a fresh greeter (C0025 b81c673; VM proof C0026, [M1](M1.md)).

**The command array is not a shell-free execution guarantee.** The reviewed
[greetd worker](https://github.com/kennylevinsen/greetd/blob/master/greetd/src/session/worker.rs)
joins command elements and executes them through `/bin/sh -c`, even with
`source_profile = false`. Parse the desktop entry into arguments, then POSIX
shell-quote each argument when constructing the protocol command array. Quote
every element, including the executable and empty arguments; test spaces,
apostrophes, dollar signs, backticks, semicolons and newlines against the pinned
greetd release. Validate environment keys/values separately in the IPC `env`
array; they are never shell text. Do not add a second
shell wrapper or pass a raw `Exec` string. An entry explicitly invoking a shell
remains an administrator-provided program, never a place to insert UI input.

The picker discovers root-owned `/usr/share/wayland-sessions/*.desktop` entries.
Use localized names, `TryExec`, `Hidden`, `NoDisplay`, and `DesktopNames`; parse
`Exec` using desktop-entry quoting and field-code rules, without shell
interpolation. Unsupported entries are explained, not guessed. Do not load
another user's `~/.local/share` before authentication or offer an arbitrary
command box. See the [Desktop Entry Exec specification](https://specifications.freedesktop.org/desktop-entry/latest/exec-variables.html).

For Nacre, execute the installed session entry unchanged. At the researched
revision, `nacre-niri-managed.desktop` uses `Exec=nacre-niri-session`, and
`tools/package_niri.py::command` ultimately runs
`uwsm start -e -D niri -- /usr/bin/nacre-niri --session --config <prepared-config>`.
Do not wrap that entry in another UWSM instance. UWSM owns compositor readiness,
systemd user targets/environment, and logout cleanup; greetd/PAM owns the login
session. Validate this existing contract in M1 rather than inventing a parallel
session launcher. [UWSM upstream](https://github.com/Vladimir-csp/uwsm#from-a-display-manager)
documents display-manager entry points.

Stock Hyprland, niri and other Wayland entries retain their packaged commands:
some already use UWSM, others have their own session wrapper. Supply appropriate
`XDG_SESSION_TYPE`, selected desktop identity and reviewed environment additions;
preserve PAM-created session context. Never carry over greeter `HOME`, bus,
Wayland socket, `GREETD_SOCK`, or loader/debug variables. Do not start a second
user bus around an already systemd-managed session. X11 session launching is a
later adapter; unsupported compositors may launch but have no promised Clasp lock.

## 2. Lock screen and failure behavior

### Existing Nacre path

Source review used Nacre `origin/main` at
`9a804dedbde11684336d8ae1be930fa1d3172b8a`:

| Source | What exists today |
|---|---|
| `crates/nacre-helper/src/lock_dashboard.rs`, `daemon/lock_content.rs` | Prepared wallpaper/palette/dashboard textures and content; not an authenticator or secure lock surface. |
| `nacre/shell-tools/hyprlock.conf.in`, lock configuration tools | Hyprlock owns authentication and Wayland locking; Nacre provides its look. |
| `shell/session/main.luau`, `crates/nacre-helper/src/desktop_actions.rs` | Shell lock action ultimately requests `loginctl lock-session`. No native lock surface found in the Bead shell. |
| `config/hypr/hypridle.conf` | `lock_cmd` launches Hyprlock; `before_sleep_cmd` requests `loginctl lock-session`; after-sleep restores DPMS. `idle-policy.py` manages the separate optional timeout include. |
| `config/uwsm/niri-session-bin/loginctl` | niri-specific `lock-session` shim directly starts Hyprlock; comment gates automatic locking until password unlock is physically tested. |
| `nacre/login/Main.qml`, `nacre/login/README.md` | SDDM theme uses SDDM's user/session models and login backend; SDDM/PAM handles authentication and session startup. |

These are source observations, not an audit of any installed machine. The
current sleep hooks alone do not prove race-free resume. See the immutable
[Nacre source tree](https://github.com/nacre-desktop/nacre/tree/9a804dedbde11684336d8ae1be930fa1d3172b8a).

### Lock look (C0044, v6 "Lacquer and inlay")

The lock follows the owner's spec canvas (page "Final"; claude.ai artifact 9Mh9TRbe3vSQbjvHKox7qL), light and dark by `palette.mode`.
Rest is a round pearl field with "Type to unlock"; any key grows it (300 ms) into a thread with one seed per character (20 drawn),
Caps chip, and a signal-rim shake with "knots" on a wrong password; a second output shows the clock and a notice only.
While PAM checks the password the lock keeps the knots and shows "Authenticating…" (neutral) until the verdict.
The offset Commissioner clock, veil and bottom-right icon pills come from `ui/main.luau`; colours are token keys only,
with one legacy table in `appearance.rs`. The field follows the pointer; Ctrl+Backspace clears. Animations count as `moving`
in `tick()` and the 2 s message end is a `next_wakeup()` deadline, so idle stays at 0.03 wakeups/s. The greeter keeps its look.
The lock loads Shell's Commissioner faces by path from `$XDG_DATA_HOME/nacre/fonts` (owner, mode and size checked, parsed for the family), with the system faces and then IBM Plex as fallback; the greeter does not. Those two system faces are resolved through Fontconfig (`fc-list`, confirmed by parsing only the listed files); a full system font scan runs only as the fallback. The pearl is Shell's recipe (`ui/pearl.luau`).
Each lock surface draws at its output's pixel size (C0048): with `wp_fractional_scale_v1` and `wp_viewporter` the buffer is round(logical × n/120) and the viewport destination the logical size, else the integer `wl_surface` scale goes through `set_buffer_scale`, else scale 1; `--scale` is only a UI zoom on top, the first frame never waits for a scale event, and a buffer past the allocation bound or failing to allocate falls back to scale 1.
Each output redraws only what changed (C0050): it keeps its overlay and a Bead `FrameDamage` tracker, Bead rasterizes only the damaged rects, the frame is composed there (in full when the sharpen or reveal blend moves, on a new size or scale, a configure or a failed frame) into a released shm buffer that also repaints what it missed (buffer age), and `damage_buffer` names only those rects; an output with no change is not committed and asks for no frame callback.

Each output's backdrop (wallpaper fitted to its buffer, veil baked in) is built on a short-lived thread when the wallpaper arrives or the buffer size changes; until it lands the output shows the background alone, the heads fade in together once all have one (C0052), and `compose` is one integer pass per pixel into the BGRX buffer.

### Lock lifecycle

Clasp requests `ext-session-lock-v1`, immediately prepares an opaque surface per
output, acknowledges configure before attaching correctly sized buffers, and
handles output changes. A `locked` event is the readiness boundary: it means all
outputs have presented a safe frame. `finished` before that is refusal, not
success. After authentication, send `unlock_and_destroy` and synchronize before
exit. Client death must leave an established lock intact; replacement policy
belongs to the compositor. These semantics come from the
[protocol XML](https://github.com/wayland-mirror/wayland-protocols/blob/main/staging/ext-session-lock/ext-session-lock-v1.xml).

Proposed command contract: `clasp lock --wait-ready` is a short-lived caller that
starts or contacts the session's one independently supervised lock owner. The
caller exits successfully **only after `locked`**; the owner remains alive until
unlock. The caller must not block until unlock. A bounded private Unix socket in
`XDG_RUNTIME_DIR`, keyed by graphical session/Wayland instance, mode 0600 with
peer-UID checks, may coordinate duplicate callers
and readiness; it exposes no unlock operation or secret values. A stale socket
does not imply a lock. The compositor arbitrates concurrent requests. A second
caller must obtain real readiness from the owner, not report success merely
because a PID exists. This is an on-demand lock process, not another daemon.

Only a successful, current authentication attempt for the locked session's UID
may unlock. Cancel/Escape clears input and leaves the lock up. SIGTERM, UI panic,
PAM worker death, rendering failure and unavailable assets never send unlock.
Clasp has no grace period, signal-to-unlock feature or logind `Unlock` bypass.
UI failure falls back to an opaque minimal prompt where possible; otherwise
the compositor's solid lock remains. Smooth animations can reveal decorative
elements over that opaque base; they must never fade the desktop into view.

#### Implemented rendezvous lifecycle

The flock selects one owner per Wayland display. Once authentication decides to
unlock, that owner stops readiness replies and closes pending callers before
`unlock_and_destroy`. On owner disconnect (EOF or reset), a caller retries ownership once within its
remaining 15-second budget; a replacement must obtain its own real `locked`.
If another owner wins, the caller waits for that owner's readiness instead.

### Triggers and suspend ordering

All Nacre actions, idle timeout and external `loginctl lock-session` requests
converge on the same command. Resolve the target graphical logind session
explicitly for calls originating in user services; do not accidentally lock a
TTY or another session. Keep one idle manager per session:

- Hyprland: configure hypridle's `lock_cmd` to Clasp and
  `before_sleep_cmd = loginctl lock-session`; explicitly use `inhibit_sleep = 3`
  when the tested compositor supplies lock notification. Auto mode may detect
  Hyprlock by name and miss Clasp. Do not configure `unlock_cmd` to bypass PAM.
  See [hypridle's lock-notify explanation](https://wiki.hypr.land/hypr-ecosystem/user/hypridle/).
- niri/nacre-niri: prefer swayidle's logind `lock` and `before-sleep` hooks, each
  invoking `clasp lock --wait-ready`, with `-w`. The hook caller exits at secure
  readiness so swayidle can continue; it does not wait for password unlock.
  Test duplicate signals and inhibitor release ordering. Remove the niri `loginctl` shim
  when adopting this path. See [swayidle's wait contract](https://github.com/swaywm/swayidle/blob/master/swayidle.1.scd).
  *Implemented:* nacre-niri r3082 offers lock-notify, so hypridle Profile A also passes there and
  is Nacre's planned profile; Profile B stays the stock niri answer ([M2](M2.md#nacre-m3-adoption)).
- Clasp/Nacre-controlled suspend: wait for confirmed locking before asking
  logind to sleep; fail the suspend request visibly if confirmation fails.
- External suspend, hibernate and logind lid-close sleep: the active idle
  manager must already hold a delay inhibitor and start/wait for locking on
  `PrepareForSleep`. Lid-close without sleep can request locking through the
  existing session policy if the owner selects that behavior. Do not add a
  competing ACPI daemon. After resume, restore display power only; never unlock.

**No unlocked frame on resume is a release requirement for supported paths.**
Do not infer it from the process starting or `loginctl` returning. A logind delay
inhibitor expires at a finite deadline; it is not a veto. If Clasp/compositor
cannot lock before that deadline, external sleep can still happen. M2 must
resolve this case with a verified fail-closed policy (including a separately
approved sleep/lid block integration if necessary) or leave automatic suspend
unsupported for that profile. No amount of fixed `sleep` padding fixes it.
Privileged forced suspend, kernel faults and hostile same-UID software are
outside the guarantee. See [systemd's inhibitor semantics](https://github.com/systemd/systemd/blob/main/man/systemd-inhibit.xml).

### Compositor recovery contract

At nacre-niri `origin/nacre`
`1028c5b919abac907c06b63c6610584e42bded0f`, `src/niri.rs::lock` accepts a new
client when the established owner has died, preserving the locked state. It
waits up to one second for initial surfaces. However, during acquisition a failed
locked-frame render can call `unlock()` before confirmation (`redraw`, around
lines 5172–5178). This is not a verified post-`locked` escape, but it prevents
claiming every lock request fails closed. M0/M2 must cover it; a compositor fix,
if needed, belongs in nacre-niri, not a Clasp UI workaround. See the
[reviewed source](https://github.com/nacre-desktop/nacre-niri/blob/1028c5b919abac907c06b63c6610584e42bded0f/src/niri.rs).
*Implemented:* M0 reproduced it and Clasp failed closed ([M0](M0.md#acceptance-evidence));
nacre-niri fixed it in NN0029 (20907e11, packaged from r3081).

For stock niri, independently verify the pinned release's dead-client takeover
and output behavior. Hyprland has an explicit
[`misc:allow_session_lock_restore` policy](https://github.com/hyprwm/Hyprland/blob/main/src/managers/SessionLockManager.cpp);
support takeover only when enabled and tested. The future managed profile should
enable it with owner approval. A lock process supervised by the existing user
service manager may restart a bounded number of times and authenticate afresh;
do not add a polling watchdog. Without supported takeover, the screen stays
locked and recovery is an authenticated TTY logout/reboot, losing unsaved work.
Never repair a stranded lock by forcing an unauthenticated compositor unlock.

If the compositor itself dies, its lock objects cannot survive. The authenticated
graphical session must end and greetd must show login again, never restart an
unlocked compositor with the old session. Verify UWSM/service lifetime behavior;
Clasp cannot enforce a guarantee after the compositor or kernel is compromised.

## 3. Authentication and security

### PAM and conversations

Login uses greetd's packaged `/etc/pam.d/greetd`, including distribution account,
credential and session policy; Clasp never opens another login PAM transaction.
Audit greeter-session setup separately from authenticated user setup. Do not
invent an undocumented greetd configuration key to select PAM services.
Keyring hooks, `pam_systemd`, expired passwords and local/remote accounts require
VM tests. Disabling profile sourcing in the proposed configuration means shell
environment setup must be explicit and tested.

Lock mode uses a dedicated proposed `/etc/pam.d/clasp-lock`. Start from the
distribution's reviewed screen-lock service policy, not a wholesale SDDM/login
stack. A same-UID child process owns the blocking PAM transaction and bounded
conversation channel; a hung module can be cancelled by ending this owned child
while the lock remains. Use `pam_authenticate`, apply the reviewed account policy
with `pam_acct_mgmt`, then `pam_end`; do not create a new login session or switch
identity. Treat expired/disabled accounts as failure and direct account repair
to a TTY. Do not attempt password changes in the first lock milestone.

For the initial Arch VM, the candidate lock policy is `auth include system-auth`
and `account include system-auth`, with no password-change or login-session
stack. This is a review/test starting point, not a shipped PAM file: verify the
pinned Arch includes, faillock behavior, account rules and unprivileged helper
access before adopting it. Never fall back to `su`, `login`, or another service
when `clasp-lock` is missing; leave the session locked and report the error.
*Implemented:* the package ships `auth`/`account pam_unix.so` (with a 0.5 s `pam_faildelay`) instead: with
`include system-auth`, three typos lock the account for 10 minutes (C0020,
[setup](setup.md#pam-policy), [proof](SECURITY-REVIEW.md#end-to-end-pam-check-c0020)).

Handle all four [PAM conversation styles](https://github.com/linux-pam/linux-pam/blob/master/doc/man/pam_conv.3.xml),
including batches and repeated prompts. Each prompt has an attempt/generation
identity; stale worker responses cannot unlock a later attempt. Bound message
size/count per transaction and time; reject malformed or unsupported flows
safely. Prompts are plain text, never markup or shell commands. Fingerprint
comes later through a reviewed PAM policy, with explicit cancellation, timeout
and password fallback. A successful biometric login may not unlock a
password-encrypted keyring; do not pretend it provides a reusable password.

Clasp, its PAM child and Cage have no setuid bit or capabilities. Root code still
exists in greetd, logind, polkit and distribution authentication helpers:
[`pam_unix` may invoke privileged `unix_chkpwd`](https://man.archlinux.org/man/unix_chkpwd.8.en).
Thus “nothing privileged except greetd” would be inaccurate. No new privileged
Clasp helper or shadow-file reader is proposed. *Implemented exception:* the appearance-export
writer runs as root in a sandboxed unit shipped disabled (C0021); since C0027 (1edc026) root never
decodes the staged image ([writer](appearance-export.md#writer), [finding 9](SECURITY-REVIEW.md#appearance-writer-c0021)).

### Secrets, abuse and trust

- Keep input in bounded, zeroizing Rust buffers; request locked memory and
  disable process core dumps. Fail authentication safely if required protected
  buffer allocation fails. Erase on submit, failure, cancel, user change and
  exit; audit serialization/PAM response copies and their release paths.
  Kernel, library and PAM copies mean this is risk reduction, not proof that no
  copy can ever exist.
- Luau receives prompt text, masked length, focus and status plus opaque input
  handles. It never receives password strings. No password in generic stores,
  snapshots, undo, clipboard, command argv, environment, files or telemetry.
  Bead's existing masking is a rendering feature until its storage/input paths
  pass this audit. Disable developer reload/inspection and arbitrary plugins in
  production greeter and lock modes.
- One authentication attempt at a time; discard queued submits and stale success.
  Observe PAM delays/lockouts plus a small bounded UI retry backoff; no busy loop
  or parallel fingerprint/password races. System PAM policy supplies persistent
  failure accounting; don't claim a restartable UI counter is a security limit.
  [pam_faillock](https://github.com/linux-pam/linux-pam/blob/master/modules/pam_faillock/pam_faillock.8.xml)
  also creates a denial-of-service risk: test recovery without weakening the
  administrator's global policy. The lock therefore starts its PAM transaction
  only on a non-empty submit, so an idle screen never times out a conversation
  that faillock would count ([finding 1](SECURITY-REVIEW.md#findings), f89c1df).
- Log only event categories, error codes and timings. No input, key events,
  message payloads, raw PAM prompts/responses, usernames from typed input or
  credential-bearing debug dumps. Authentication modules may log independently;
  review journal output with synthetic credentials in the VM.
- Greeter loads only root-owned packaged Luau, fonts, icons and bounded static
  imagery. No arbitrary user scripts, shell commands, network content or home
  directory reads. Lock mode uses a validated snapshot of palette/appearance,
  no live Nacre daemon authority to unlock. Missing daemon/theme/assets cannot
  prevent locking or permit authentication.

Threat model: protect a logged-out or locked seat from an unauthenticated local
person, malformed input/assets, failed authentication, UI crashes, hotplug and
suspend races. Trust the kernel, compositor, root-managed packages/PAM and the
account's runtime environment. Root, compromised same-UID applications, physical
disk/boot attacks and malicious firmware are out of scope; a user-level locker
cannot defend against them. Use full-disk encryption/secure boot policies
separately. Do not expose session screenshots, notifications or media metadata
by default while locked.

## 4. Recovery

Keep authenticated gettys on at least tty2 and tty3; verify Ctrl+Alt+F2/F3 from
both Cage and locked user sessions. The greeter must not disable VT switching.
TTY access still requires credentials and does not unlock the graphical seat.
Record the actual greetd VT, display-manager symlink and bootloader recovery
path before any later trial.

If Clasp or Cage fails at boot, greetd may respawn its default session. *Observed (C0026):*
greetd 0.10.3 exits when its greeter exits without a session, so greetd.service's stock
limit (5 starts in 30 s) stops the loop ([M3](M3.md#what-the-owner-approves)). Recovery must
work from another getty regardless. Diagnose `journalctl -b -u greetd`, switch to
the packaged text greeter if desired, or restore SDDM using section 7. Do not
automatically fall back to a shell or an unauthenticated user session. If no
usable VT appears, boot once with `systemd.unit=multi-user.target` from the
bootloader, authenticate there, and restore the display manager.

For an established lock whose client died: rerun `clasp lock --wait-ready` (no lock
service is packaged) from an authenticated TTY using the recorded graphical-session environment,
only on a compositor whose takeover was tested. Never guess a Wayland socket or
attach to another user's session. Otherwise use `loginctl list-sessions`,
identify the affected graphical session, and terminate that exact session or
reboot after warning about unsaved work. Logging into a TTY is recovery access,
not an authentication message that Clasp accepts as an unlock.

Keep SDDM installed and its configuration backups throughout the transition.
Switching login managers and switching lockers are independent operations:
rolling back greetd does not automatically restore idle hooks. Keep Hyprlock
available until the lock migration passes its own acceptance checks.

## 5. Visual design and accessibility

Use Nacre's wallpaper-derived Orient palette, typography and pearl/bar geometry.
The center auth pearl joins a restrained bar containing session, layout and
power controls. Geometry, colors, fonts, spacing and motion are theme tokens;
Luau defines their arrangement. Keep the field and focus stable as prompts or
errors change. Decorations may animate smoothly over an already opaque frame;
no blank first frame, desktop reveal or animation that delays secure readiness.

At login, use a neutral packaged wallpaper and palette or an administrator's
explicit sanitized export using the [appearance contract](appearance-export.md).
Never infer a private user's
wallpaper by reading their home before login. In a locked user session, consume
the latest validated palette/static wallpaper snapshot; use a safe fallback if
missing. Don't start video decoding, Orient recomputation, a dashboard service
or the whole shell just to show authentication.

Login initially has one form on Cage's last connected output, other outputs
disabled/blank. Test unplugging that output and attaching a dock. Independent
per-output forms require the alternative minimal compositor configuration.
Lock mode covers every output, including newly attached outputs and outputs
returning from DPMS. Show one active input pearl on the keyboard/pointer's chosen
output; others show a quiet opaque backdrop. Move focus without copying secrets
through UI stores; clear the secret on a deliberate form/output switch.

Typed username is the default; an optional filtered local-user list can use
AccountsService/NSS metadata without requiring that service for authentication.
“Other user” remains available. Lock mode fixes the account to the running UID
and has no user/session picker. The login picker shows installed session names
and remembers only a valid session ID under the selected privacy policy.
Revalidate the entry at launch; never persist a command string from the UI.

Power controls ask logind over D-Bus, check its `Can*` capabilities and respect
polkit. Offer shutdown/restart confirmation; hide actions the greeter lacks
permission for. Do not grant the greeter unrestricted sudo or install a blanket
polkit allow rule. Lock mode's suspend action follows the readiness contract.

M0 requires keyboard-only navigation, visible focus, Enter/Tab/Shift+Tab/Escape,
keyboard layout switching and Caps Lock indication, readable errors, scalable
text, high contrast independent of wallpaper, reduced motion and no reliance on
color alone. Verify non-US layouts, compose/dead keys and touch targets. Keep
secure input independent of untrusted IME/clipboard channels; document any
unsupported input method. Screen-reader/AT-SPI integration is later work with
strict secret suppression; it is a gate before broad/default ISO adoption.
Retain an accessible login alternative until then. *Implemented* in C0023 for both
modes, VM-proven with Orca ([ACCESSIBILITY](ACCESSIBILITY.md#5-implemented-c0023-2026-11-13)).

## 6. Code layout and reuse

Proposed initial layout; keep modules together until a real second consumer
justifies extracting a crate:

```text
crates/clasp/          Rust host: modes, greetd IPC, lock protocol, PAM worker,
                      secure input, session catalogue, logind actions
ui/                   Luau auth view, lock/login variants, theme tokens
assets/               minimal owned/licensed branding and fallback theme
packaging/arch/        future PKGBUILD, PAM policy, config example, account rules
docs/                 design, owner decisions and concise acceptance evidence
```

Bead `origin/main` at `63f5b20839fae450cf98e030fa54c6b95fe59a01` is MIT and
provides `bead-wayland`, `bead-ui`, `bead-kit`, rendering/input and Luau hosting.
It has `kit.TextInput` and `masked` input presentation; no session-lock or PAM
implementation was found. Pin an exact reviewed revision. Any required general
secret-input or session-lock surface primitive lands in Bead first, documented
as a reusable primitive and in ADR 0004's Generalization list if not yet general.
Bead must not gain Nacre routes, settings IDs, auth policy or Clasp branding.
See the [Bead tree](https://github.com/nacre-desktop/bead/tree/63f5b20839fae450cf98e030fa54c6b95fe59a01).

Clasp owns the shared login/lock authentication surface and lock/auth lifecycle.
Nacre should invoke Clasp and supply a versioned, non-secret appearance snapshot
through a small edge adapter. Reuse Bead kit components and fonts by package or
reviewed dependency, retaining notices. Move needed GPL lock preparation and
Nacre visual tokens into Clasp with provenance when replacing them; don't copy
`lock_dashboard` into a second maintained renderer. Do not add a shared auth
daemon or make Bead depend on either product. No new shared crate is justified
in D1; extract a narrowly named primitive only when two actual consumers need it.

The app is on demand: no greeter remains after login and no lock owner remains
after unlock. Budget new always-on unreclaimable memory at at most 1 MiB (target
zero); measure on-screen peak and settled memory separately against the current
Hyprlock/SDDM baseline, reporting CPU/GL backend. Do not trade away smoothness or
pre-lock opacity to meet an unmeasured memory claim.

Replacement cleanup: M0 may retain Nacre's old lock preparation only while
Hyprlock remains the selected production path. Once M3's Clasp lock is trusted
(two weeks of approved daily use plus the M2 failure matrix), **delete the
superseded Nacre lock renderer/config generators, fixtures and idle shim within
7 days**, in the integration unit. Keep the installed SDDM fallback separately;
its eventual removal is owner-controlled. No indefinite dual lock implementation.

## 7. Packaging, installation and the way back

Propose an Arch `clasp` package containing the application, root-owned Luau and
assets, `clasp-lock` PAM policy, a greeter config example, system-account rules,
and an on-demand lock user service if restart supervision needs it. Dependencies
include the pinned Bead build, Wayland/xkb/rendering/font libraries, PAM; greeter
deployment additionally needs greetd, Cage and D-Bus. Keep Nacre/nacre-niri and
UWSM optional to the standalone app. No package hook enables a display manager,
edits a user's home or changes PAM globally. Package-managed PAM service files
must preserve administrator edits. No package is published in D1.
*Implemented:* a local, unpublished PKGBUILD (C0017, [M3](M3.md#local-package)); no sysusers or
lock service (greetd's package provides `greeter`), plus the disabled appearance-export units.

VM-tested `/etc/greetd/config.toml` profile; this is not enabled by the package:

```toml
[terminal]
vt = 1
switch = true

[general]
source_profile = false

[default_session]
command = "cage -s -m last -- clasp greet"
user = "greeter"
```

No `initial_session` autologin. Reserve tty1 using the distribution service's
getty conflict handling and preserve tty2/tty3. The config command is a fixed
root-owned string; greetd runs it through a shell. User-selected data is never
interpolated there. See [greetd(5)](https://man.archlinux.org/man/greetd.5.en).

### Future authorized transition procedure

The VM-rehearsed commands in [M3](M3.md) supersede the steps below where they differ.

These are planned operator steps for M3 after VM/M2 acceptance, not commands
executed by D1. Package paths below denote the locally reviewed future artifacts.
Do not install unpublished/unreviewed packages just to follow this document.

1. Keep `sddm` installed. From the existing session, record
   `systemctl status display-manager.service` and
   `readlink -f /etc/systemd/system/display-manager.service`. Back up the current
   `/etc/greetd` (if present), `/etc/sddm.conf` and `/etc/sddm.conf.d` (if present),
   selected session files and existing idle-hook configuration to a dated,
   root-only recovery directory. Record absent paths too; rollback must remove
   newly created files where appropriate. Confirm the intended user's password
   works at tty2 and tty3 before continuing.
2. In the authorized target, install the reviewed local package with
   `sudo pacman -U /path/to/clasp-<version>-<arch>.pkg.tar.zst` and install any
   missing runtime dependencies with `sudo pacman -S --needed greetd cage dbus`.
   Check package-provisioned greeter account, theme ownership and PAM policy;
   install the reviewed example as `/etc/greetd/config.toml`. Enable fallback
   gettys with `sudo systemctl enable getty@tty2.service getty@tty3.service`.
   Verify greetd's unit handles tty1 conflicts; do not hand-edit the live unit.
3. Log out of the graphical session. Authenticate at a free fallback TTY (tty3
   when SDDM occupies tty2), leaving the other fallback getty usable.
   Run `sudo systemctl stop sddm.service`, then
   `sudo systemctl disable sddm.service`, then
   `sudo systemctl enable --force greetd.service`, then
   `sudo systemctl start greetd.service`. This deliberately replaces the
   display-manager alias; never run SDDM and greetd on the same seat/VT.
4. Test password login, selected session identity, keyring, logout back to the
   greeter, another-user login, reboot and recovery. Verify
   `systemctl is-enabled greetd.service sddm.service` and the display-manager
   symlink. An auth failure is a stop for migration, not permission to loosen PAM.
5. Migrate the locker separately: replace the managed idle action with the
   tested Clasp readiness contract, remove the niri shim, enable only the chosen
   idle manager, and run M2's physical resume matrix. Preserve prior idle files
   for rollback. No live change occurs without this later authorization.

### Rollback from an authenticated TTY

Log out of any working graphical session first. Stopping its display manager
may terminate it and lose unsaved work. From tty2:

```sh
sudo systemctl stop greetd.service
sudo systemctl disable greetd.service
sudo systemctl enable --force sddm.service
sudo systemctl start sddm.service
```

Restore saved SDDM files if changed, verify the display-manager alias, and test
login/logout before reboot. If Clasp locking was also adopted, restore the saved
Hyprlock/idle hooks and the previous single idle-manager selection separately.
Keep the Clasp package installed for diagnosis until recovery works. If greetd
cannot be stopped cleanly or no graphical login works, use the multi-user boot
path in section 4, enable SDDM there, then reboot. Never run a migration installer
against a real home to diagnose it.

The future ISO can preselect this tested greetd profile and ship Clasp, Bead,
nacre-niri and Nacre as separately versioned packages. It still includes a TTY
login and documented display-manager fallback. Existing Hyprland/niri installs
can adopt Clasp lock alone or the greeter without adopting the ISO or replacing
their compositor. Autologin, disk encryption prompts and installer UX are
separate decisions.

## 8. Testing and evidence plan

D1 is document/source review only. No Clasp CI workflow or executable exists in
this initially empty repository; Nacre/Bead CI is not evidence for an unbuilt
Clasp. *Implemented:* hosted CI (`.github/workflows/check.yml`) runs `tools/check.sh` and
`tools/check-pam.sh` on every push. Later code units must replicate Clasp's full future CI in task-named
containers on dev-1 and run upstream suites for any framework changes. No builds,
tests or nested compositors run on the laptop.

| Environment | Work and acceptance evidence |
|---|---|
| dev-1 container | Rust checks, Luau analysis, headless UI states, fake greetd/PAM conversations and protocol state tests. Use task-owned containers, max 8 CPUs/16 GiB, `nice -n 10`, Cargo `-j2`, tmux for long work. Record revision and exact commands/results; remove task artifacts afterwards. |
| dev-1 nested/headless compositor | Where a software backend is available: output/configure/scale/hotplug and protocol tests in private runtime directories/HOMEs, no host seat/device takeover. A headless pass does not prove physical scanout. |
| Disposable QEMU VM on dev-1 | Arch guest with systemd, real greetd/PAM, Cage and Clasp; serial console plus working gettys, fake accounts and snapshot before display-manager changes. Prefer software display; use TCG if task-owned KVM access is unavailable. Test seat handoff, UWSM, real login/logout and rollback. The desktop test host may host this VM if display/acceleration is inadequate on dev-1; its changes stay inside the guest. |
| Desktop test host | Private/nested parity captures under the shared per-command lock. Physical VT, GPU, lid/DPMS/suspend tests require a separate explicit grant; a nested screenshot or VM suspend is insufficient. Never change the owner's laptop during these gates. |

Compare the existing SDDM QML theme and Hyprlock presentation from Nacre's
reviewed baseline against Clasp in identical private sessions on the desktop test
host: same output/scale, static wallpaper, palette and settings; idle, focused,
hover, pressed, error and each picker/dialog state. Compare typography, spacing,
geometry, colors and animation timing. Record paired images under task evidence,
commit only a short readable result and known gaps. If a QML baseline has been
retired, use the pinned source in isolation; do not reinstall it on the host.

### Lock fuzz / abuse checklist

- Kill only recorded task-owned locker/PAM-worker PIDs before/after readiness,
  during submit and after success; SIGKILL, panic, broken socket and process
  restart. Assert no unauthenticated unlock, including stale success replies.
  - Status (2026-11-15): DONE for the lock client — owned SIGKILL stays locked and takeover needs fresh PAM on nacre-niri and niri ([M0](M0.md#acceptance-evidence), [C0011](M2.md#nacre-niri-r3081), C0029 check 7 after resume); owner EOF/reset retry (C0005, section 2); per-attempt kill and stale results reviewed ([C0015](SECURITY-REVIEW.md#findings)); left: a recorded PAM-worker kill mid-submit and a UI panic.
- Submit floods, repeat keys, long UTF-8, compose/dead keys, empty secrets,
  multi-message/repeated prompts, cancellation, account changes, worker stalls,
  lockouts and expired accounts. No secret in journal, crash output or UI dumps.
  - Status (2026-11-15): DONE in containers/VMs — dead keys and layouts (M0, [C0012](M1.md#c0012-keyboard-layout-vm-proof-dev-1)), batched/repeated prompts and identity change (`tools/check-pam.sh`), empty submits start no PAM (f89c1df, [C0020](SECURITY-REVIEW.md#end-to-end-pam-check-c0020)), faillock and expired accounts at login (C0003, C0010), stuck key ([C0029](M2.md#lock-robustness-matrix-c0029) check 4), no canary on the a11y bus (C0023), [fuzzing](SECURITY-REVIEW.md#fuzzing) (C0015); left: an expired account at the lock is untested.
- Duplicate lock clients; refuse/`finished`, missing protocol, malformed frame
  lengths/JSON, invalid configure serials/dimensions and worker disconnection.
  Fuzz parsers/state machines without host PAM or real passwords.
  - Status (2026-11-15): DONE — one owner per display (C0005), a second client refused (C0011 row 4, NN0030), refusal gives no readiness or unlock (M0), greetd/PAM frames [fuzzed](SECURITY-REVIEW.md#fuzzing), malformed or disconnected greetd fails closed ([M1](M1.md) fake-greetd tests); left: no recorded run without `ext-session-lock` or with invalid configure serials.
- No outputs, output removed while typing, new output during lock, mixed scale,
  rotation, docking, DPMS cycling and GPU/render failure. Every visible output
  remains opaque; desktop input, shortcuts, screencopy and remote-control paths
  remain blocked by the supported compositor policy.
  - Status (2026-11-15): PARTIAL — two outputs at mixed scale and hotplug headless (M0); output off/on/resize while typing, DPMS, input isolation and screencopy in a VM ([C0029](M2.md#lock-robustness-matrix-c0029) checks 2–6); render failure: NN0029; finding: niri runs Quit while locked (check 5; nacre-niri backport of upstream bc4b9735 in NN0044, re-test pending); left: rotation and no outputs (untested); physical seat only: GPU scanout, real hotplug, docking and mixed-DPI panels.
- Manual lock, idle lock, lid close, external logind suspend, hibernate and
  suspend-then-hibernate, fast repeated suspend/resume and lock-client death
  during sleep. Record first visible resume frames on the authorized physical
  test seat. Test acquisition failure and delay-inhibitor expiry explicitly.
  - Status (2026-11-15): PARTIAL — manual, idle and S3 ordering per profile ([M2](M2.md#recommended-profiles), C0008–C0018), 7 locked S3 cycles and client death after resume (C0029 check 7), expiry diagnosed ([C0014](M2.md#c0014--diagnosis-and-r3082-verification)); left: the expiry policy (owner, [M3](M3.md#inhibitdelaymaxsec)), and, physical seat only (a separate grant, table above), lid close, hibernate, suspend-then-hibernate and first resume frames.
- Missing/corrupt wallpaper/fonts/palette, unavailable Nacre daemon, read-only
  state, allocation failure under bounded fault injection and renderer loss.
  Never create host memory pressure to induce failure.
  - Status (2026-11-15): PARTIAL — missing fonts still lock (M0) and make the greeter exit with a fixed diagnostic, not a panic (C0013 fa6b5a3), missing or truncated wallpaper (C0029 check 9), low-contrast palette rejected (M0), memlock refusal fails visibly (finding 6); left: renderer loss, read-only state and bounded allocation fault injection.
- TTY escape/re-entry while locked, dead-client takeover with fresh PAM, absent
  takeover support, compositor death, greetd failure and SDDM rollback. Recovery
  must not create an unlocked replacement session or retain a greeter credential.
  - Status (2026-11-15): DONE in VMs — VT switch while locked and compositor death to the greeter ([C0029](M2.md#lock-robustness-matrix-c0029) checks 1, 8), Hyprland takeover with and without restore ([M2](M2.md#guest-versions-and-results)), greeter kill and broken greetd connection (C0003, C0026), SDDM↔greetd rollback ([C0003](M1.md#c0003-vm-evidence-dev-1-2026-11-12), [M3](M3.md#vm-rehearsal-dev-1-arch-guest-4-vcpu--6-gib-virgl)); left: the drills on the real machine (M3).

## 9. Milestones and acceptance checks

| Milestone | Deliverable | Acceptance before advancing |
|---|---|---|
| **M0 — lock screen in Clasp** | Minimal shared Bead/Luau auth view, secure-input boundary, PAM worker and real lock client in private sessions | Keyboard/contrast/scale work; correct/incorrect password; multiple prompts; no secret stores/logging; `locked` readiness; all-output coverage; recorded owned-client death stays locked; fresh-auth takeover on nacre-niri/niri; investigate render-failure acquisition; full code CI on dev-1. No idle or display-manager switch. |
| **M1 — greeter in a VM** | greetd adapter, Cage host, account/session/power UI | Real greetd/PAM login, cancellation/retry, greeter-tree teardown, Nacre UWSM and stock Hyprland/niri session selection, environment/keyring checks, logout/relogin, boot failures, TTY/SDDM rollback drill; multi-monitor Cage limitation documented. |
| **M2 — lock and suspend hardening** | Supported compositor/version matrix and tested idle integration | Abuse checklist, Hyprland restore policy, acquisition failure, delay timeout and no unlocked physical resume frame; compositor failure ends the graphical session; explicit security review and parity gaps resolved or owner-accepted. Withhold unsupported automatic-suspend profiles. |
| **M3 — Arch package and authorized trial** | Reproducible local package and reviewed migration/rollback | Package changes no DM automatically; owner approves exact target/switch; backup and TTY drill pass; two weeks of approved daily lock/login use, resume matrix and rollback verified; delete duplicate lock path within 7 days after trust condition. Keep SDDM installed. |
| **M4 — ISO/default integration** | Pinned stack profile plus standalone installation docs | Fresh VM install/upgrade/recovery; independently tested Hyprland/niri adoption; accessibility including screen reader meets default-adoption bar; owner approves ISO/default changes. No tags, releases or packages published without separate authorization. |

This order proves the shared input and lock boundary before touching login,
then proves greetd without risking a real machine. M2 is the security gate for
automatic locking/suspend, not an invitation to enable them after M0.

Status (2026-11-15):

- **M0 PARTIAL:** implementation, PAM, protocol and parity checks pass ([M0](M0.md#acceptance-evidence), C0004, C0005), CI on every push; the desktop visual pass is blocked ([C0006](M0.md#desktop-pass-c0006)).
- **M1 DONE in a VM** ([M1](M1.md), C0003–C0026; rollback drill C0003 item 8); left: Cage output hotplug and the stock niri `DEBUGINFOD_URLS` question ([gates](M1.md#remaining-gates-after-c0003--c0010)).
- **M2 PARTIAL:** matrix, profiles and Hyprland restore ([M2](M2.md)), security reviews ([C0015](SECURITY-REVIEW.md#findings), [C0030](SECURITY-REVIEW.md#second-review-c0030)), checklist above; left: expiry policy, physical resume, niri Quit while locked, desktop parity.
- **M3 OPEN:** local package, VM rehearsal and [v0.1 readiness](M3.md#v01-readiness-c0032) only (C0017, C0032; upgrade while locked cannot authenticate, check 2a); the real-machine trial needs the [owner's authorization](M3.md#what-the-owner-approves).
- **M4 OPEN:** not started; needs a separate owner authorization.

## Upstream research notes

Consulted 2026-11-11; no upstream code copied. Pin implementation dependencies
and recheck version-specific policies when implementing.

| Project | Relevant precedent |
|---|---|
| [greetd](https://git.sr.ht/~kennylevinsen/greetd) | Authentication/session daemon with an external greeter; use its documented IPC instead of reimplementing login privilege management. |
| [tuigreet](https://github.com/tuigreet/tuigreet) | Terminal greeter with user/session selection; useful behavior and recovery reference without a graphical compositor. |
| [gtkgreet](https://github.com/kennylevinsen/gtkgreet) | Upstream mirror documents GTK greeter hosting under Cage or similar. |
| [ReGreet](https://github.com/rharish101/ReGreet) | Rust/GTK greeter; concrete Cage and minimal niri deployment examples, session catalogue and greeter-account lessons. |
| [QtGreet](https://gitlab.com/marcusbritanicus/QtGreet) | Qt greeter intended for Wayfire or similar compositor. Project description verified; full current README/features were not accessible in the research view. No security conclusions inferred from it. |
| [swaylock PAM implementation](https://github.com/swaywm/swaylock/blob/master/pam.c) | Unprivileged PAM child is an established pattern; its README also distinguishes privileged non-PAM builds. Clasp uses PAM only. |
| [hyprlock PAM implementation](https://github.com/hyprwm/hyprlock/blob/main/src/auth/Pam.cpp) | Practical multi-prompt/conversation behavior to review; Clasp deliberately requires strict no-input/prompt logging, no signal-based unlock and no fallback to an unrelated PAM service. |

## D1 evidence and limits

Read-only local Git source inspection established the revisions and paths above;
upstream manuals/source establish protocol and deployment precedents. The lead
reviews the documents for coverage, contradictions, recovery and secret handling;
an independent reader review checked the resulting proposal. That review led to
an explicit short-lived readiness caller; source review also caught greetd's
shell-joining command behavior, now covered by a launch requirement. No runtime lock,
authentication, package, CI, suspend or visual-parity result is claimed by D1.
Implementation acceptance checks were future work at D1; section 9 tracks them. CLASP-D1 is the supplied
task identifier; no Nacre/Bead implementation spec number is assigned here.
