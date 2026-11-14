# CLASP-D1 — decisions for the owner

2026-11-11. Owner resolutions below supersede the earlier recommendations.
None authorizes installation or a live switch. See the [design](DESIGN.md) and
[M0 acceptance record](M0.md).

## Resolved by the owner — 2026-11-11 (M0)

- **License: GPL-3.0-only.** LICENSE must precede implementation.
- **Look:** rebuild the current Hyprlock arrangement in native Bead/Luau:
  offset large hour/minute clock with AM/PM, uppercase date, bottom password
  pearl and small mode label. Use Nacre Orient roles, fonts and pearl/bar tokens.
- **Wallpaper:** the user's current static Nacre wallpaper and Orient snapshot.
  Blur at rest, smoothly sharpen while typing, blur after a short idle. Decoration
  sits over an opaque frame, never gates `locked`, and never reveals the session.
  Reduced motion uses a static blurred image. No blank initial frame.
- **Content:** authentication, clock/date and minimal power controls. No
  notification previews or media titles.
- **M0 accessibility:** keyboard-only, visible focus, layout switching, Caps Lock
  indication, wallpaper-independent contrast and 1.5× scale.
- **M1 appearance:** design a validated static image plus palette JSON export
  to a root-owned system target. Do not install it. M0 reads only the user's
  own snapshot in lock mode.

The table below retains the earlier proposals for decisions outside those
explicit resolutions; it is not installation authorization.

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

- **Bead input audit resolved for M0:** the pinned masked input is store-backed
  and unsuitable for secrets. Clasp uses non-input drawing components and a
  separate protected native input path; [M0](M0.md) records evidence and the
  unavoidable PAM ABI-copy limit. No framework patch is required by this path.
  - Status (2026-11-15): DONE — [M0 audit](M0.md#secret-input-audit); the greeter reuses it ([M1 audit](M1.md#secret-handling-audit), visible answers wiped since C0022 5cc4b07) and screen-reader nodes carry counts only ([C0023](ACCESSIBILITY.md#5-implemented-c0023-2026-11-13)); left: the ABI-copy limit above.
- Nacre-niri's lock acquisition can abort on render failure before `locked`.
  Prove secure failure and suspend ordering; report any required compositor fix
  as a separate unit. Established-lock client death is a different case.
  - Status (2026-11-15): DONE — Clasp fails closed on refused acquisition ([M0](M0.md#acceptance-evidence), `clasp_m0_render_failure_acquisition`); the compositor fix is nacre-niri NN0029 (20907e11, in r3081), and suspend ordering passed on r3081/r3082 ([C0011](M2.md#nacre-niri-r3081), [C0014](M2.md#c0014--diagnosis-and-r3082-verification)); left: Clasp has not repeated the fault injection on a fixed package.
- Pin and test the Arch greetd/PAM baseline, expired-account/password handling,
  faillock policy, and keyring setup. Do not silently copy SDDM's PAM service.
  - Status (2026-11-15): DONE in VMs — greetd 0.10.3-2 with greetd's own PAM service ([C0003](M1.md#c0003-vm-evidence-dev-1-2026-11-12)); KWallet/GNOME Keyring and the expired-password hint ([C0010](M1.md#c0010-keyring-and-expired-password-follow-up-dev-1-2026-11-12)); faillock end to end and the pam_unix lock policy ([C0020](SECURITY-REVIEW.md#end-to-end-pam-check-c0020), [setup](setup.md#pam-policy)); left: password change is TTY-only (greetd 0.10.3), and a faillock lockout shows only a generic failure.
- Confirm that Cage exits and releases the seat after Clasp's successful
  `start_session`, and that UWSM/logout returns cleanly to greetd.
  - Status (2026-11-15): DONE in VMs — Nacre UWSM, niri and Hyprland logins, logout to a fresh greeter ([C0003](M1.md#c0003-vm-evidence-dev-1-2026-11-12) items 5–6); greeter exited and nacre-niri ran as Service=greetd on seat0 ([M3 rehearsal](M3.md#vm-rehearsal-dev-1-arch-guest-4-vcpu--6-gib-virgl), C0017); compositor death returns to the greeter ([C0029](M2.md#lock-robustness-matrix-c0029) check 8); left: the authorized real-machine trial (M3).
- Confirm lid-close, external suspend and inhibitor-timeout behavior on each
  supported compositor. Nested/headless tests alone cannot establish physical
  scanout or suspend safety.
  - Status (2026-11-15): PARTIAL — VM suspend ordering passed for niri Profile B (C0008/C0009), nacre-niri r3082 Profiles A and B ([C0014](M2.md#c0014--diagnosis-and-r3082-verification)) and Hyprland Profile A ([C0018](M2.md#c0018--hyprland-profile-a-suspend-ordering-2026-11-13)); hypridle on stock niri is rejected; inhibitor expiry is diagnosed (C0014) and `InhibitDelayMaxSec=10` awaits the owner ([M3](M3.md#inhibitdelaymaxsec)); left, physical seat only: lid close, hibernate, suspend-then-hibernate and the first frame after a real resume ([C0029](M2.md#lock-robustness-matrix-c0029)).

Approval of this design authorizes no deployment. M3's real-machine switch and
M4's ISO/default integration each need a later, concrete owner authorization.
