# CLASP M2 security review (C0015)

2026-11-13 · Independent review of `crates/clasp/src` (6.2k lines) and
`ui/*.luau` against DESIGN.md sections 2–4 and the section 8 abuse checklist, at
`origin/main` 1f23ffd (line numbers below refer to that revision).

**Method.** Full source read of every module for the five focus areas (unlock
authority, secret handling, untrusted parsers, denial of service, process
hygiene); one PAM experiment with a throwaway account and service in a
disposable build container; libFuzzer runs of every pure parser. No host, VM,
real account or physical desktop was used.

## Findings

| # | Severity | Where | Impact | Resolution |
|---|---|---|---|---|
| 1 | **High** with a `system-auth`/`login` include; Low with the packaged pam_unix-only policy | `lock.rs:378-383`, `pam.rs:77` | The lock started its PAM transaction at `locked`, before any key press. The worker's 60 s read timeout turned an idle lock screen into one `PAM_CONV_ERR` per ~61 s ("Authentication failed" flashed each time). Under DESIGN's candidate policy (`auth include system-auth`, also what swaylock/hyprlock-style `include login` files get), Arch's `[default=die] pam_faillock authfail` counts each one: after ~3 idle minutes the account is locked for `unlock_time` (600 s), so the correct password is refused at the lock screen and for sudo/login, and an idle screen keeps re-locking it. Confirmed in a Debian container with that stack: with no tally file the unprivileged locker records nothing; once any root-side failure since boot has left `/run/faillock/$USER` (pam_faillock chowns it to the user), three abandoned conversations recorded three `SVC clasp-lock` failures and the correct password was then denied. The packaged `clasp-lock.pam` (pam_unix only) is not counted, but still logged `auth could not identify password` and flashed the failure once a minute. | Fixed in f89c1df: the worker starts only on a non-empty Enter while all outputs are healthy and the backoff has passed (a bare Enter that wakes the screen costs nothing). The typed buffer answers only the first *secret* prompt; a visible first prompt (user name, OTP) clears it instead of receiving the password, and an emptied buffer cancels instead of sending an empty response. Later prompts (2FA) are typed as before; the 60 s/120 s bounds now run from the submit. Regression test `lock::tests::pam_starts_only_on_a_non_empty_submit_while_healthy`. Verified end to end in [C0020](#end-to-end-pam-check-c0020). |
| 2 | Low | `main.rs:133` | `--ready-fd 3` is inherited without `FD_CLOEXEC`, so the `busctl` capability probes started before `locked` (`lock.rs:145`, `power.rs`) inherit the readiness socket for up to their 2 s timeout. A lock that dies before `locked` reports failure to `--wait-ready` late. | Fixed in 671b3e1: the adopted descriptor gets `FD_CLOEXEC` (also the existence check). |
| 3 | Low | `greet.rs:438` (120 s timeout), Escape at a prompt | Cancelling a greetd session with a PAM prompt pending makes greetd's root worker return a conversation error, which the same faillock stack can count once per abandoned login (not continuous: no automatic restart). Inherent to greetd's greeter-driven prompt flow. | Measured (C0020, greetd 0.10.3): Escape at the password prompt and the 120 s timeout each add exactly one `SVC greetd` entry (`pam_unix(greetd:auth): conversation failed`), no repeat. Not changed; a collect-first flow would remove it at the cost of multi-prompt fidelity. |
| 4 | Low | `greet.rs:91,393` | Answers to PAM `visible` (echo-on) prompts are mirrored in an ordinary `String` for display and not wiped. PAM defines them as non-secret (user names, OTP codes). | Fixed in 5cc4b07: the mirror is a preallocated `Zeroizing<String>` (typing never reallocates), zeroed in place on clear, cancel, submit and drop. Regression test `greet::tests::visible_answer_is_wiped_in_place_on_clear_cancel_and_submit`. The per-frame display copy handed to the view is not wiped. |
| 5 | Info | `main.rs:26` | Lock mode loads Luau from the compile-time source path (same UID, inside the trust boundary; a missing path fails closed: no healthy frame, no unlock). The package must install root-owned `/usr/share/clasp/ui` and use it, as `greet.rs::system_ui` already does. | Resolved by C0017 (bb69e6b): packages build with `CLASP_UI_DIR=/usr/share/clasp/ui`. |
| 6 | Info | `secret.rs:67` | If `RLIMIT_MEMLOCK` forbids one locked page, `clasp lock` fails before acquiring the lock and `--wait-ready` exits 1, so the idle manager sees the failure. systemd's 8 MiB default is ample. | Fail-visible by design. |
| 7 | Info | `keyboard.rs:87` | `raw + 8` on a compositor keycode can overflow only in debug builds (release wraps; xkb rejects the code). The compositor is trusted. | Not changed. |
| 8 | Info | `greet.rs:69,493` | The greeter exits when the compositor configures an absurd size or the greetd connection breaks (since C0025 b81c673: any IPC failure, unexpected error reply or refused cancel shows "Login failed" for 2 s, then exit 1). greetd 0.10.3 then exits itself and systemd restarts greetd.service with a fresh greeter (C0026 VM); five exits within 30 s hit its `StartLimitBurst=5` and leave recovery to another VT (DESIGN section 4). | Not changed. |

No path lets a session unlock without a current PAM success, and no secret
leak was found. `unlock()` is reached only from `run()` after
`authenticated && locked`; `authenticated` is set only from `Finished(0)` of the
live attempt while `locked` and every surface painted healthy. Every cancel,
output or keyboard change drops the attempt, which kills the exact child PID and
discards its channel, so a stale or duplicate result cannot cross attempts;
`finished` before or after `locked` exits without unlock; the worker's result is
a one-byte status frame. `PR_SET_PDEATHSIG` is armed from the main thread, which
lives as long as the process. Secrets live only in `SecretBuffer` (mlock,
`MADV_DONTDUMP`, volatile wipe on every clear/drop path, no `Debug`/`Clone`),
are written to the PAM worker and greetd straight from that mapping, and the
Luau views receive counts and prompt text only (`view.rs::checked_model`, no
store-backed inputs; `--check` asserts both). Keys with Ctrl, compose
cancellation and control characters never reach the buffer; there is no
clipboard or IME path. Process hygiene: setuid refused, core limit 0,
`PR_SET_DUMPABLE=0` (the worker re-applies both at its own start, before any
PAM call), descriptors CLOEXEC except the one deliberately dup'ed to 3,
children reaped on drop. Untrusted files (desktop
entries, appearance export) are opened `O_NOFOLLOW` with owner/mode/inode
checks, size caps and a digest; greetd frames are capped at 64 KiB and parsed
with `deny_unknown_fields`.

## Fuzzing

`fuzz/` is a standalone cargo-fuzz crate that compiles the product modules by
`#[path]` (no product restructuring; the workspace stays on 1.99, nightly is used
only inside the container). Targets: `greetd_response` (frame + JSON),
`pam_frame` (worker frame protocol), `desktop_entry` (desktop parse, localized
name, Exec parse, shell-quote round trip), `palette_json` (export palette
validation and Bead's palette parser as used by `--palette`), `secret_escape`
(greetd secret escaping length and JSON round trip, `SecretBuffer` editing
invariants), `export_frame` (root's CLASPRAW reader `export::read_frame` and palette re-check,
raw bytes and exact frames built from fuzzed sizes). Run: `cd fuzz && cargo +nightly fuzz run <target> -- -max_total_time=690 -fork=3`.

Corpus kept out of git. C0031 (sources of 8b43375): one fresh build container (6 CPUs, ASan,
nightly 1.102.0 2026-11-13, cargo-fuzz 0.13.2), targets in turn with `-fork=3`, ~610 s each and `export_frame`
2425 s under `-malloc_limit_mb=245` (the header's 244 MiB pixel bound, allocated before the read,
hence ~195 exec/s): 92 min wall, ~3.6 CPU-hours, **0 crashes, 0 OOMs, 0 timeouts** (C0015: also 0).

| Target | Executions | libFuzzer cov | Corpus |
|---|---|---|---|
| `export_frame` | 1.8 M | 1436 | 680 |
| `greetd_response` | 51 M | 1251 | 1614 |
| `pam_frame` | 460 M | 81 | 19 |
| `desktop_entry` | 38 M | 853 | 1084 |
| `palette_json` | 58 M | 1715 | 2040 |
| `secret_escape` | 44 M | 201 | 219 |

The shell-quote property is also checked against a real `/bin/sh -c` with 4000
generated arguments in `sessions::tests::generated_arguments_survive_posix_shell`.

## End-to-end PAM check (C0020)

Since C0051 the packaged policy sets the fail delay to 0.5 s (`pam_faildelay`, owner-approved 2026-11-20; was pam_unix's 2 s, random 1-3 s). Guessing at the lock is still physical-access only; Clasp's 1 s Enter hold stays.

2026-11-13 · Disposable Arch VM: pam 1.7.3, systemd 262.2, nacre-niri r3082 (uwsm) on tty1,
hypridle Profile A, `clasp-0.1.0.r39.gaa901698-1` built from aa90169. The tally file was created by
one failed root-side `login`, then reset. Locked with `loginctl lock-session`, keys sent by QEMU,
`faillock --user`, journal and the owner's children checked after every step.

| Step | pam_unix (packaged) | `include system-auth` |
|---|---|---|
| Idle 4 min 30 s, untouched | no worker, no PAM journal line, no failure status, tally 0 (hypridle's 300 s timer re-locked once) | no worker, no PAM journal line, no failure status, tally 0 |
| One wrong password | `pam_unix(clasp-lock:auth): authentication failure`, tally 0 | tally +1 (`SVC clasp-lock`) |
| Correct password | unlocks; account logs `setuid failed`, passes | unlocks, same log; `authsucc` resets the tally |
| Three wrong, then correct | — | locked out: refused at the lock and by `login`; the lock stays up showing only "Authentication failed. Try again."; after `faillock --reset` it unlocks |

pam_echo line before the password: two bare Enters started no worker (strace: no `execve`), the
password after the info message unlocked. No stock module asks a visible first prompt; the unit test covers it.

## Appearance writer (C0021)

2026-11-13 · Own review of Clasp's first root-run code: `export.rs`, the `appearance.rs` helpers it
shares with the greeter, and `packaging/arch/clasp-appearance@.{path,service}`.

| # | Severity | Where | Impact | Resolution |
|---|---|---|---|---|
| 9 | Low | `export.rs`, `clasp-appearance@.service` | Root handles bytes a permitted user chose. Names cannot redirect it: every open is directory-relative `O_NOFOLLOW` below a root-owned `/var/lib/clasp` and UID's own inbox; a staged file must be a regular file owned by UID, so a hard link to another owner's file fails even without `protected_hardlinks`; it writes only below root-owned `appearance/`. Since C0027 root no longer runs the PNG decoder: `clasp decode-appearance`, a child running as UID with the inbox's group, no capabilities and the unit's sandbox, reads and decodes the pair and returns a fixed frame (magic, four u32 sizes, width × height × channels pixel bytes, palette bytes) over a pipe. Root reads that frame with exact counts and limits (truncated, oversized, mismatched and trailing input rejected; tested), encodes the PNG from the pixels itself and writes the generation. What remains in root: the 24-byte header check, the PNG *encoder* on pixels of known size, `serde_json` on the ≤ 64 KiB palette (the greeter's validator, run again), SHA-256 and the file writes. A compromised decoder runs as UID inside the sandbox: it can read what UID can read outside `/home` (`ProtectHome`) and write only into UID's own inbox; the unit's `MemoryMax`, timeout and syscall filter bound it. The unit now also keeps `CAP_SETUID`/`CAP_SETGID` for the drop and allows `@setuid` syscalls. A user may FUSE-mount over their own inbox: the child then reads only what that user can read, and a stalled read ends at the timeout. Export is granted per user (inbox plus enabled instance); the last export wins for every greeter; five failures in 10 s stop only that user's path unit. | Closed for root decoding (C0027). Residual: JSON parsing of the validated palette and PNG encoding in root; a decoder bug yields UID's own access, nothing more. |

VM (Arch guest, systemd 262.2, greetd 0.10.3, cage 0.3.1, `clasp-0.1.0.r42.g2f0bbf0e-1` built
from 2f0bbf0): a pair staged by UID 1000 was exported about 1 s after `ready`, and after a greetd
restart the greeter showed that wallpaper and palette (root `grim` on Cage's socket); the input's
`tEXt` chunk was gone. Rejected with `current` unchanged and no export file equal to `/etc/shadow`:
`wallpaper.png` or `palette.json` symlinked to `/etc/shadow`, a root-owned staged file, a FIFO, and
an inbox for UID 1001 owned by UID 1000 (it keeps `ready`, so its path unit re-fired until systemd's
start limit stopped it). The kernel refused a hard link to `/etc/shadow`. `systemd-analyze
security`: 1.2 OK.

C0027 VM (same guest, `clasp-0.1.0.r51.g0b75bdd0-1`): the 1280x800 export reached the greeter (four quadrant
colours read back from root `grim`); a 8000x8000 image exported with root (`export-appearance`, uid 0,
CapEff 0xc2) as the parent of `decode-appearance` (uid/gid 1000, CapEff 0), sampled from `/proc`; setuid drop
worked (no EPERM, `SystemCallFilter` lists `setuid`/`setgid`). Symlinks, root-owned file, FIFO, malformed and
16000x16000 PNG, bad palette colour and the foreign inbox were all rejected with `current` unchanged. `systemd-analyze security`: 1.6 OK.

## Second review (C0030)

2026-11-14 · Review of everything after C0015 plus a dependency audit. No High or Medium finding.

| # | Severity | Finding | Outcome |
|---|---|---|---|
| R2-1 | Low | An AT client on the greeter's bus sends `Focus` on `username` mid-password: the answer is wiped and the next keys land in the clear, spoken username field. | Fixed (C0034): AT `Focus`/`Click` requests are dropped while an answer is typed; Tab and Escape are unchanged. The lock has no clear field (characters reach only the secret), unchanged. |
| R2-2 | Info | `export-appearance 0` would run the decode child as root (`setuid(0)` is a no-op). | Fixed (C0034): uid 0 is refused before anything else. |
| R2-3 | Info | The owner can `SIGSTOP` their own decode child; root then waits for the unit's 2 min timeout. | No change: self-DoS only; the child's stderr stays for diagnostics. |
| R2-4 | Info | A crash inside prune's delete left a partial `<digest>` that a later export of the same pair reused. | Fixed (C0034): prune renames a generation to `.pruning` before deleting it; the next run clears a leftover. |
| R2-5 | Info | No VM proof of the export unit under its sandbox. | Answered by C0027's VM run: the 8000x8000 (64 MP, the maximum area) export ran under the unit's sandbox with root CapEff 0xc2 and the child at CapEff 0; `systemd-analyze security` 1.6. |
| R2-6 | Info | A same-uid AT client at the lock can wipe the typed secret or send two `Click`s on a power action. | Out of scope (DESIGN section 3). |

Dependency audit (cargo-audit 0.23.0): 0 vulnerabilities, 4 unmaintained warnings: `ttf-parser` 0.25.1; `zbus_names`/`zvariant`/`zvariant_derive` 5.x via `accesskit_unix` 0.24.

## Residual risks and what still needs the physical desktop

- Three abandoned greeter logins within `unlock_time` lock the account (finding 3).
- A `system-auth` lock policy counts submitted wrong passwords and an abandoned
  later (2FA) prompt, and shows its lockout only as a generic failure, hence the
  pam_unix default ([setup](setup.md#pam-policy)).
- Lock-mode fail-closed behaviour on render failure means a user without a
  working UI must recover from a TTY; this is the designed trade-off. Since C0060 `clasp lock`
  refuses to start (non-zero, before the compositor locks) when the UI package does not load, the
  `clasp-lock` policy is missing or unsafe, or the account has no password, so a wrapper can fall
  back to another locker. A failure after `locked` (a view that stops rendering, a policy removed
  mid-session) still needs the TTY.
- A PAM success that arrives while an output is unhealthy (hot-plugged or back from resume during the check) is held, not reported as wrong (C0060): it unlocks at the first tick where every output is healthy, and Escape, a new attempt, an output or keyboard removal, keyboard focus loss, a failed frame, the compositor's `finished` or 10 s without health drop it. `unlock()` is still reached only with `authenticated && locked`, and `authenticated` is still set only by the live attempt's success.
- An output added while locked after a Clasp upgrade used to re-read the new UI files: closed by C0041 4ffc401 (the lock loads its UI once, Bead `UiPackage`).
- PAM modules and `unix_chkpwd` may keep their own copies of the password;
  Clasp cannot wipe memory it hands to libpam (DESIGN section 3).
- The lock parses two font files from the user's `$XDG_DATA_HOME/nacre/fonts` (fontdb/ttf-parser, then Bead): regular files owned by the user, not group/other-writable, at most 4 MiB, parsed for the expected family; any failure falls back to system fonts, never an unhealthy lock. Bead reopens the path by name, so a swap between check and use is not caught (the directory is the user's own). A listed font file that vanishes or turns unreadable while locked is skipped by Bead (B0344, pinned since C0047; system fonts when none load), so no frame fails and the lock never turns unhealthy.
- Not fuzzed: xkb keymaps and Wayland events (compositor-trusted), PNG/JPEG
  decoding (bounded by `image` limits; the lock decodes off the auth path).
- Physical seat only: the new submit-time PAM start on real hardware, the
  first frame after a real resume, physical hotplug and hardware USB replug
  (DESIGN section 8). A VM covered VT switching, DPMS, output changes and USB
  replug ([M2 C0029](M2.md#lock-robustness-matrix-c0029)).
