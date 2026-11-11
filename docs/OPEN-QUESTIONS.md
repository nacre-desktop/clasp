# CLASP-D1 — decisions for the owner

2026-11-11. These are proposals, not approvals to install or switch anything.
The [design](DESIGN.md) uses the recommendations below so implementation can be
scoped without another architecture exercise.

| Decision | Options | Recommendation and consequence |
|---|---|---|
| License | GPL-3.0-only; MIT with no unlicensed GPL reuse | **GPL-3.0-only.** Matches Nacre and permits moving its lock preparation and visual assets with notices. Add the license before code lands. |
| First implementation milestone | Lock screen in Clasp; greeter in a VM | **Lock screen first**, in private sessions. It proves Bead's secure input and lock lifecycle without changing the display manager. Then prove real greetd in a VM. |
| Greeter compositor | Cage; minimal nacre-niri/niri config; new dedicated compositor | **Cage initially**, one login form on the last connected output. Use a minimal existing niri config if independent per-output greeter UI becomes a requirement. Do not build a new compositor. |
| Login on multiple monitors | One active display, others disabled/blank; independent views; mirrored credentials | **One active display initially.** Verify docking and last-output removal in M1. Never stretch one form across the desktop or mirror password entry. Lock mode still covers every output. |
| Account chooser | Typed username; enumerated user list; remembered last user | **Typed username by default**, optional local-account list. Avoid exposing names by default on shared machines; lock mode fixes identity to the session UID. |
| Suspend when locking fails | Prevent sleep; end the session; best-effort sleep | **Prevent Clasp-controlled sleep.** For external lid/logind requests, a delay inhibitor eventually expires: M2 must prove a fail-closed integration or withhold automatic suspend support for that configuration. If a permanent sleep/lid guard or destructive session termination is needed, approve that separately. Never describe best effort as a guarantee. |
| Dead locker recovery on Hyprland | Enable compositor lock restore; TTY logout only | **Enable restore in the future managed profile**, after tests; document it as an explicit setting change. A replacement must authenticate again. Without it, offer authenticated TTY logout/reboot, never a bypass. |
| Session scope | Wayland only; include X11 launch support | **Wayland first** from system session desktop files. Other compositors may be launched, but lock support is advertised only for tested `ext-session-lock-v1` implementations. Add X11 only as a separately tested launcher adapter. |
| Authentication scope | Password PAM; fingerprint PAM; native fingerprint backend | **Password PAM first.** Keep general multi-prompt conversations now; add fingerprint through PAM later with password fallback and keyring tests. Do not invent a second authentication service. |
| Wallpaper and palette before login | Packaged neutral theme; administrator export; read users' homes | **Neutral packaged default plus explicit administrator export.** Export only a static image and Orient palette to root-owned storage; never read private homes or run their UI code as the greeter. |
| Lock-screen information | Authentication only; current dashboard/media/widgets | **Authentication, clock and minimal power controls first**; preserve Nacre's palette/pearl style. Port existing lock widgets only with an explicit privacy choice and parity evidence. No notification previews by default. |
| Accessibility release bar | Keyboard/contrast/scale first; require screen reader for first release | **Keyboard, visible focus, layout switching, high contrast and scale in M0; screen-reader support before broad/default ISO adoption.** If a first private release precedes speech support, state that limitation and retain an accessible login alternative. |
| Switch and fallback retention | Keep SDDM; remove it after migration | **Keep SDDM installed through the transition**, including the first ISO trials. Remove only with a separate owner decision after recovery drills. Delete duplicated Nacre lock code on the migration schedule in the design. |

## Dependencies that implementation must resolve

These need evidence rather than a preference vote:

- Bead has masked input, but its complete secret lifecycle has not been audited.
  Prove that passwords cannot enter Luau stores, debug output, snapshots, undo,
  clipboard or retained text buffers before using it for real authentication.
- Nacre-niri's lock acquisition can abort on render failure before `locked`.
  Prove secure failure and suspend ordering; report any required compositor fix
  as a separate unit. Established-lock client death is a different case.
- Pin and test the Arch greetd/PAM baseline, expired-account/password handling,
  faillock policy, and keyring setup. Do not silently copy SDDM's PAM service.
- Confirm that Cage exits and releases the seat after Clasp's successful
  `start_session`, and that UWSM/logout returns cleanly to greetd.
- Confirm lid-close, external suspend and inhibitor-timeout behavior on each
  supported compositor. Nested/headless tests alone cannot establish physical
  scanout or suspend safety.

Approval of this design authorizes no deployment. M3's real-machine switch and
M4's ISO/default integration each need a later, concrete owner authorization.
