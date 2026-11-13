# Clasp appearance export

This is the M1 input contract for Nacre's wallpaper-change export. M0 does not
install an exporter, create the system path, or read this path. M0 lock mode
reads only the logged-in user's current wallpaper snapshot and the Orient
`colors` map; it does not pass notification, media, widget, or other dashboard
snapshot fields to Clasp.

## Files and validation

The export is a pair in one immutable generation directory:

```text
/var/lib/clasp/appearance/generations/<sha256>/wallpaper.png
/var/lib/clasp/appearance/generations/<sha256>/palette.json
/var/lib/clasp/appearance/current -> generations/<sha256>
```

`wallpaper.png` is a decoded static RGB or RGBA PNG. Reject malformed images,
dimensions outside 1–16384 pixels per side, images above 64 megapixels, and
files above 128 MiB. Strip ancillary metadata while creating the export.
`palette.json` is UTF-8 JSON, at most 64 KiB, in the Orient palette format:

```json
{
  "formatVersion": 1,
  "mode": "dark",
  "colours": {
    "background": "0c1312",
    "surface": "0c1312",
    "surfaceContainer": "141b1a",
    "surfaceContainerHigh": "1a2120",
    "surfaceContainerHighest": "1d2523",
    "primary": "5b988e",
    "onPrimary": "101014",
    "onSurface": "e4eeec",
    "onSurfaceVariant": "aab3b2",
    "outline": "737d7b",
    "outlineVariant": "3a4240",
    "error": "e46564"
  }
}
```

Every colour is exactly six hexadecimal digits, with no leading `#`. Require
`formatVersion` 1 and the roles shown above. Additional Orient roles are
allowed when their names and colours validate. Reject duplicate keys, invalid
UTF-8, unknown fields outside the Orient `colours` map, and invalid colours.
The generation name is the
lowercase SHA-256 of `wallpaper.png`, one zero byte, and the exact validated
`palette.json` bytes. A generation is immutable after creation.

The generation directory, files, and `current` link are owned by root; use
directory mode 0755 and file mode 0644. Clasp accepts `current` only as a
root-owned relative link of the form `generations/<64 lowercase hex digits>`.
It opens the selected directory and files with directory-relative,
no-follow opens, checks ownership and write permissions, verifies the
generation digest, decodes the image, and validates the palette before using
either file. It must not fall back to a home-directory path in greeter mode.

## Atomic updates

The [writer](#writer) builds each generation in a staging directory on the same
filesystem, flushes it, and renames it to its content digest. It then creates a
temporary `current` symlink and atomically renames it over the old link. Clasp
opens the selected generation once and keeps that snapshot for the lock lifetime,
so a wallpaper change cannot mix an image and palette from different updates.
Failed writes leave the previous generation selected. Only the privileged narrow
writer below writes the system target.

Lock mode may use a private user snapshot before M1 exists. Its wallpaper is
decoration over Clasp's already opaque frame: it never gates `locked`
readiness, has a safe opaque first frame, and is omitted if it cannot be
validated. Blur/sharp transitions also never expose desktop pixels; reduced
motion selects a static image state.

## Writer

`clasp export-appearance UID` runs as root only from `clasp-appearance@UID.service`,
started by `clasp-appearance@UID.path` when `/var/lib/clasp/inbox/UID/ready` appears.
The package installs both units and root-owned 0755
`/var/lib/clasp/{inbox,appearance/generations}`, and enables nothing. Letting a user
export is one owner step per user (M3):

```sh
sudo install -d -m 700 -o "$USER" -g "$(id -gn)" /var/lib/clasp/inbox/$(id -u)
sudo systemctl enable --now clasp-appearance@$(id -u).path
```

**Trust.** `/var/lib/clasp` and `inbox` are root-owned, `inbox/UID` is a real directory
owned by UID, none group- or world-writable. Every component is opened
directory-relative with `O_NOFOLLOW`; each staged name must be a regular file owned by
UID without group/other write and within the size limit by `fstat`, before any read.
`ready` is removed first and both staged names after the decode step, accepted or not
(`unlinkat` removes a link, never its target).

**Decode step.** Root never parses the staged bytes: it runs `clasp decode-appearance` as a
child with UID and the inbox's group (no capabilities, the same sandbox; CAP_SETUID/CAP_SETGID
exist for this drop), passing only the inbox descriptor and a pipe. The child applies the owner
checks above, validates the palette, decodes the PNG with the greeter's limits and writes one
frame: `CLASPRAW`, little-endian u32 width, height, channels (3 or 4) and palette length, then
exactly that many pixel and palette bytes. Root accepts only exact counts within the limits
(EOF after them), re-validates the palette (its one JSON parse of user-chosen bytes) and encodes
a new 8-bit RGB/RGBA PNG (IHDR, IDAT, IEND only) itself: only pixels cross, and the digest
covers them. A decode child can write only into UID's own inbox, which UID can write anyway.

**Publish and failure.** Under an exclusive `flock` on `generations/` (users take turns;
the last export wins for every greeter), the writer fills and fsyncs
`generations/.staging`, renames it to the digest, then renames a new `.current` link over
`current`. It reuses an existing generation and keeps `current` plus the two newest older
ones. A failure before that rename leaves `current` untouched; the next run clears a
leftover `.staging`. The journal gets `exported <digest>` or `rejected: <reason>` (fixed
text, never staged bytes). The service has `ProtectSystem=strict`,
`ReadWritePaths=/var/lib/clasp`, only `CAP_DAC_OVERRIDE` (to read the 0700 inbox) plus the
two setuid capabilities, `NoNewPrivileges`, `PrivateNetwork`, a syscall filter, 1 GiB and 2 min. Five runs in 10 s
(an unsafe inbox keeps `ready`, so it gets there at once) stop that user's path unit until
`systemctl reset-failed`; other users are unaffected.

**Nacre's job** (plan for Shell/Release): when the lock wallpaper (N0213) or palette
changes, copy the resolved static RGB/RGBA PNG and Orient palette in, `ready` last:

```sh
d=/var/lib/clasp/inbox/$(id -u); [ -d "$d" ] && install -m 644 "$png" "$d/wallpaper.png" && install -m 644 "$palette" "$d/palette.json" && : > "$d/ready"
```
