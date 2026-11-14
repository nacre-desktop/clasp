# CLASP-A11Y — screen-reader support without weakening the secret boundary

Design draft 2026-11-13 (read-only research by a Claude agent for the Clasp lead; M4 gate). Scope: Orca via AT-SPI on the lock
screen and the greeter. Status: implemented in C0023 (section 5). Line refs: Clasp `origin/main`
ae4b36e, Bead rev `63f5b20` (pinned in crates/clasp/Cargo.toml:10), AccessKit crates from
Bead's lock file (accesskit 0.25.1, accesskit_unix 0.24.0, accesskit_atspi_common 0.21.0).

## 1. What the user must hear

Orca has no key commands and no key echo under Cage, niri or nacre-niri: on Wayland its
keyboard access needs the compositor to implement `org.freedesktop.a11y.Manager`
(at-spi2-core `atspi/atspi-constants.h:1796-1799`), which none of these do. So nothing can be
"read on demand"; every state change the user needs must be announced automatically.

| Event | Announcement (polite unless noted) |
|---|---|
| Lock established / greeter shown | "Screen locked. Password." / "Login. User name." (window label + focus) |
| Focus move (Tab, Escape, prompt arrival) | the focused control's label: "Password, password field", "Keyboard layout Norwegian, button", "Session Hyprland, button", "Restart, button" |
| PAM prompt text | prompt text as the field label ("Verification code"), info/error messages as status text |
| Password field | role password; label = prompt; description "N characters"; never a value. Each accepted character or Backspace announces the new count only ("5", "4", "empty") |
| Failure, lockout, timeout | status text, assertive: "Authentication failed. Try again.", "Login timed out." |
| Caps Lock | "Caps Lock on" / "Caps Lock off" on change |
| Layout switch | "Keyboard layout Norwegian" |
| Session picker | "Session Hyprland, 2 of 3" on each Tab while the picker is open; "(unsupported: …)" entries read their reason |
| Power controls | button labels, then the confirm status "Restart? Enter confirms, Escape cancels" (already status text, lock.rs:323-327) |
| Clock | static labels (hour, minute, date) readable but never announced |

Count announcements leak the password length and typing rhythm to the a11y bus exactly as
the bullets leak them to the screen; nothing else about the secret is derivable.

## 2. Transport and who can listen

**Bus.** AT-SPI is a private D-Bus bus per login session: `at-spi-bus-launcher` creates
`$XDG_RUNTIME_DIR/at-spi/` with mode 0700 and listens there (`bus/at-spi-bus-launcher.c`
mkdir calls, ~line 640-647; on this host `/run/user/1000/at-spi/bus_1`). It is activated on
the session bus through `org.a11y.Bus` (`bus/org.a11y.Bus.service.in`, user unit
`at-spi-dbus-bus.service`, `PartOf=graphical-session.target`). Only same-UID processes can
connect; there is no per-client authorization once connected. Any same-UID process can read
the full tree and monitor every event (`dbus-monitor --address …`). Same-UID compromise is
already outside Clasp's threat model (DESIGN.md §3 "Secrets, abuse and trust"), so the bus
is acceptable **provided the tree never carries anything secret**: the bus is a broadcast
log that Orca's own debug files and any monitor keep indefinitely.

**Lock screen.** The user's session bus, a11y bus and Orca are already running; the lock
surface simply joins them. Orca keeps presenting events from other applications while the
screen is locked (same as GNOME); muting those is a compositor/shell concern, not Clasp's.

**Prior art.** GNOME marks the entry `ATK_ROLE_PASSWORD_TEXT` when a password char is set
(mutter `clutter/clutter/pango/clutter-text-accessible.c:321-324`; gnome-shell
`src/st/st-password-entry.c:239`). Qt maps editable text with `passwordEdit` to
`ATSPI_ROLE_PASSWORD_TEXT` (qtbase `src/gui/accessible/linux/atspiadaptor.cpp:1774-1775`;
Kirigami `PasswordField.qml:43`); the AT-SPI text is the masked display text. Windows UIA
exposes `IsPassword` and ATs refuse to read the value
(https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-automation-element-propids);
macOS `NSSecureTextField` likewise (https://developer.apple.com/documentation/appkit/nssecuretextfield).
Orca suppresses character echo for the password role (`typing_echo_presenter.py:702-703,
783-786`, `input_event.py:457-466`) **but still reads the field's Text interface on
text-inserted events** (`script_utilities.py:453-457`). Clasp therefore exposes **no Text
interface at all** on the password node, not a masked one.

**AccessKit fits.** Bead already builds an AccessKit tree from its view nodes and the committed
scene (`crates/bead-ui/src/accessibility.rs:15-66, 73-176`; `Session::accessibility_tree`,
interaction.rs:1273) and bead-wayland drives `accesskit_unix::Adapter` with a 50-line bridge
(`crates/bead-wayland/src/accessibility.rs`). Clasp links bead-ui/bead-render only, so it
needs its own copy of that bridge and direct `accesskit` + `accesskit_unix` dependencies (both
already in Cargo.lock). Properties of accesskit_unix that matter: it reaches the a11y bus only
while `org.a11y.Status.IsEnabled` is true (`context.rs:142-156,158-166`) and hands over a
tree only then (`update_if_active`); role `PasswordInput` maps to `PasswordText`
(`accesskit_atspi_common/src/node.rs:273`); a node without text runs gets no Text or
EditableText interface (`accesskit_consumer/src/text.rs:1402-1406`); a `Live` node emits
`object:announcement` when it is added or its name changes
(`accesskit_atspi_common/src/adapter.rs:73-77`, `node.rs:626-634`; AT-SPI `xml/Event.xml:109`),
which Orca presents (`scripts/default.py:618-622`).

**Greeter.** greetd runs the greeter under PAM service `greetd-greeter`
(greetd `src/config/mod.rs:10,137`); Arch packages only `/etc/pam.d/greetd` (PKGBUILD:61), so
whether the greeter gets a logind session, `XDG_RUNTIME_DIR` and a user bus must be checked in
the VM. Required for a11y: a packaged `greetd-greeter` policy with `pam_systemd` so the greeter
user has `/run/user/<uid>`, a user bus at `$XDG_RUNTIME_DIR/bus` (zbus default,
`address/mod.rs:64-76`), bus-activated `at-spi-dbus-bus.service`, and seat ACLs on `/dev/snd`
for speech-dispatcher/PipeWire user units. Orca only needs `WAYLAND_DISPLAY`
(`orca_bin.py.in:203-215`), which Cage provides. GDM's model is the same: a private session bus
for the greeter (`daemon/gdm-wayland-session.c:139-143,355`) and Orca autostarted on a gsettings
condition (`orca-autostart.desktop.in`). Clasp's equivalent is an administrator opt-in, e.g.
`command = "cage -s -m last -- sh -c 'orca --replace & exec clasp greet'"` plus setting
`org.a11y.Status.IsEnabled`; Clasp itself spawns nothing. Greeter-user audio is the part most
likely to need distribution work (what GDM solves with its own user units).

## 3. Minimal design

**Clasp** (lock.rs, greet.rs, new `a11y.rs` ~150 lines, view.rs test):
- `A11y::new()` is created only when enabled (below). It holds the copied bridge. After each
  committed scene, Clasp takes `session.accessibility_tree()` and patches it by node id
  (`bead_ui::accessibility::id(path)`, paths as in view.rs:548): root Window label
  "Screen locked"/"Login"; password pearl → role `PasswordInput`, label = prompt (plain
  prompts read "Password"), description "N characters", actions Focus only, no value; username
  and visible-prompt pearls → `TextInput` with the visible string as value (non-secret per PAM,
  SECURITY-REVIEW finding 4); `tree.focus` = node of `self.focus`; a Clasp-owned `Status`
  node with `Live::Polite|Assertive`, re-created under a fresh id `announce-<seq>` per message
  so repeated texts are still announced. Every other node is what Bead already emits
  (buttons with `aria_label`, static labels from the scene).
- Announcement source: a small state diff in Clasp (`focus`, count, caps, layout, status,
  session index) computed where `paint` builds the model (lock.rs:470-508, greet.rs:567-645).
  No Luau involvement: Luau keeps seeing counts and public text only (M0.md secret audit).
- Actions: accept `Focus` and `Click` on Clasp's own buttons and map them to the existing
  `Key` path (focus index + `Key::Enter`), never `SetValue` (keyboard.rs:112). Bead's
  `accessibility_action` is not used, so no a11y request can reach a Luau action.
- Never exposed: secret bytes, bullet strings, key events, prompt answers to secret prompts,
  PAM info/error payloads beyond the status text already shown, the pearl's text primitive
  (Bead skips a control layer's own text, accessibility.rs:120-126; assert it).
- Suppression: with no AT, accesskit_unix only holds a session-bus connection and watches
  `IsEnabled`; no node is published. Clasp additionally skips `A11y::new()` when
  `DBUS_SESSION_BUS_ADDRESS` is unset and `$XDG_RUNTIME_DIR/bus` does not exist, so a bare
  session never spawns the zbus thread.
- Kill switch: `clasp lock --no-accessibility` / `clasp greet --no-accessibility` and env
  `CLASP_NO_ACCESSIBILITY=1` (greetd command line), checked before `A11y::new()`; the lock
  acquisition, readiness and unlock paths do not depend on the a11y thread (a panic in
  accesskit_unix's thread, context.rs:63-65, only loses announcements).

**Bead** (optional, general): none is required at the pinned rev. Nice-to-have generic props
so Luau can declare them instead of Clasp patching by id: `aria_role` ("password", "status",
"alert"), `aria_live` ("polite"/"assertive"), `aria_description` (layout.rs:248 next to
`aria_label`, accessibility.rs:24-45). Bead must not learn about Clasp, lock screens or counts.
Moving the bridge into a feature-gated `bead-ui` module would remove Clasp's copy; also optional.

## 4. Test plan, effort, risk

VM (Arch, as in SECURITY-REVIEW C0020; never the desktop): install `orca speech-dispatcher
at-spi2-core python-gobject` (accerciser optional; a 30-line `gi.repository.Atspi` walker is
enough). Per mode (lock in nacre-niri/niri; greeter in Cage):
1. `dbus-monitor --address "$(busctl --user call org.a11y.Bus /org/a11y/bus org.a11y.Bus GetAddress | cut -d'"' -f2)"` to a log; type the throwaway password with a canary (`Ж7Ω`), wrong then right; grep the log and Orca's `--debug` output for the canary, the bullet glyph and any `SetValue`/`Text` call on the password node: all must be absent.
2. Walk the tree: password node role `password text`, no Text/EditableText/Value interfaces, description "N characters"; username/OTP nodes `text` with value; buttons with labels.
3. Announcements in order: lock/login, focus moves, counts, Caps on/off, layout, session "2 of 3", failure (assertive), confirm prompts, timeout.
4. Suppression: `IsEnabled=false` → `busctl --address … list` shows no Clasp name; `--no-accessibility` → no session-bus connection (`ss -xp`); lock still reaches `locked`, wrong/right password behave as in C0020.
5. Actions: Click on Restart from the AT walker arms the confirm; `SetValue` on any node is rejected.
6. Unit tests in view.rs/a11y.rs: no node has a value containing "●" or the canary; password node has no text runs; announcement sequence for a scripted state diff.

Effort: Clasp ~250-350 lines + tests (one Luna unit), VM test unit (Luna), Sol review of
the patching and action paths. Bead 0 lines required; ~40 if the optional props are wanted.
Risks: new dependency surface in the lock process (zbus 5, async executor thread, +build
time/binary size: measure); greeter audio/user-bus plumbing is distribution work and may block
the greeter half; count announcements are a deliberate, visible-equivalent length leak (owner
call); Orca remains command-less on these compositors until one implements the a11y manager
protocol, so a default-adoption bar (DESIGN.md §9 M4) also needs that compositor work.

## 5. Implemented (C0023, 2026-11-13)

Shipped: `crates/clasp/src/a11y.rs` on `accesskit` 0.25.1 + `accesskit_unix` 0.24.0 (67 new crates,
zbus 5). After each committed scene `A11y::publish` patches Bead's tree by node id: root "Screen
locked"/"Login"; password pearl `PasswordInput`, label = prompt, description "N characters", Focus
only, no value or text runs; user name and visible prompts `TextInput` with public text; `tree.focus`
follows Clasp. `Key::Focus` serves Tab and AT Focus/Click (Click never reaches a text pearl; SetValue
and all else is dropped; the greeter drops AT requests while an answer is typed, C0030 R2-1). Kill switch `--no-accessibility` / `CLASP_NO_ACCESSIBILITY=1`; no session
bus, no zbus thread. Live `Status` nodes: state greeting (after accesskit's initial tree, which emits
no events), count per character or Backspace ("5", "empty"), an echo-on field's typed character,
Caps Lock, layout, session "n of m", status (assertive); Orca speaks focus moves itself. Release
`lto = "fat"`: thin LTO with one codegen unit left an `accesskit_consumer` symbol undefined.
VM (dev-1 Arch, niri 26.04, at-spi2-core 2.62.1, Orca 51.1, package of the code commit, QEMU sendkey
0.8 s, wrong then right): a11y-bus `dbus-monitor` and Orca's debug log hold no canary, bullet,
password letter or SetValue/SetTextContents/InsertText. Lock announcements in order: "Screen locked.
Password, password field", layout, 1…8, "Authentication failed. Try again.", Caps on/off, layouts,
1 2 1 "empty", 1…9, unlock. Atspi: `password text` with `Accessible`+`Component` only, "1
characters", no EditableText anywhere; AT Click and Focus work. `IsEnabled=false`: no Clasp name on
the a11y bus; kill switches: no session-bus connection; lock and unlock unchanged. Greeter (greetd
0.10.3, Cage 0.3.1) has a logind session, `XDG_RUNTIME_DIR`, user and a11y bus; Orca runs from
`command = "cage -s -m last -- sh -c 'HOME=<writable> orca --replace & exec clasp greet'"` and spoke
"Login. User name, text field", the user name, password counts and the failure.
Open: Orca speaks counts twice ("2", "2 characters"); greeter audio unverified; Orca is command-less
without `org.freedesktop.a11y.Manager`; no power buttons in the VM; after a failed greeter login the
VM's greetd started no new session (focus back on the user name): greetd 0.10.3 kept the failed
session configuring and refused the retry, fixed in C0024 (5e2945e, `cancel_session` after
`auth_error`, greetd 0.10.3 model test).
