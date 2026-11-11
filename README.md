# Clasp

Clasp is the planned login screen and lock screen for Nacre, built as a Rust +
Luau application on [Bead](https://github.com/nacre-desktop/bead). The login
screen will use [greetd](https://git.sr.ht/~kennylevinsen/greetd); the lock screen
will use the compositor's `ext-session-lock-v1` protocol and PAM authentication.
It should work with nacre-niri, stock niri, and Hyprland, independently of the
future Nacre ISO.

**Status: design phase; private repository.** There is no runnable Clasp,
installer, package, or security certification here. CLASP-D1 changes documents
only. It does not change the installed SDDM theme, Hyprlock, PAM, or any session.

- [Design](docs/DESIGN.md): architecture, security boundaries, recovery,
  installation proposal, testing, and M0–M4 acceptance checks.
- [Open questions](docs/OPEN-QUESTIONS.md): owner decisions, with recommendations.

The recommended sequence starts with a Clasp lock screen in isolated sessions,
then a greetd greeter in a VM. Switching a real machine comes later, with SDDM
kept installed and a tested TTY recovery path.

## License proposal

**Recommend GPL-3.0-only, matching Nacre's product license.** Clasp will reuse
Nacre's visual design and may move its existing lock preparation code and assets.
GPL keeps that product code under the same terms. Bead remains an independent
[MIT framework](https://github.com/nacre-desktop/bead/blob/main/LICENSE).

MIT is the alternative if Clasp is developed entirely from permissively licensed
or newly authored material and permissive downstream reuse is the priority.
Choosing MIT would not relicense GPL material moved from Nacre. Communicating
with greetd does not itself require adopting greetd's license.

The license is **pending the owner's decision**; no `LICENSE` grant is adopted
in this design-only commit. Record that decision and add the full license and
asset notices before implementation or distribution.
