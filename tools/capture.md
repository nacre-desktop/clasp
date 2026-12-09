# Reproducing the README pictures

The pictures in `docs/images/` come from one ignored test, `crates/clasp/src/capture.rs`. It builds the
lock and greeter views the way `lock.rs` and `greet.rs` do (`View::lock` / `View::greeter`,
`View::render`, Bead's CPU renderer, then `view::compose` over the `Backdrop` built from the photo),
with made-up demo data, and writes one PNG per state. No compositor is needed.

States: lock at rest, while typing, after a wrong password and in a light palette (2560x1440 at output
scale 2), and the greeter at the user name prompt, the password prompt and with the session list open
(1280x720 at scale 1, as `greet` draws).

```sh
# 1. Put the CC0 photos next to each other: jellyfish.jpg, aurora.jpg, coast.jpg.
#    They are the demo wallpapers in https://github.com/nacre-desktop/nacre, nacre/shell-tools/demo-wallpapers/.
mkdir -p /tmp/clasp-photos && cp jellyfish.jpg aurora.jpg coast.jpg /tmp/clasp-photos/

# 2. Render (a few minutes the first time; the fonts are whatever Fontconfig resolves).
CLASP_CAPTURE_DIR=/tmp/clasp-photos cargo test -p clasp --locked readme_renders -- --ignored --nocapture

# 3. The PNGs are in /tmp/clasp-photos/out/. The README ships them as WebP (quality 82):
python3 -c "
import glob, PIL.Image as I
for p in glob.glob('/tmp/clasp-photos/out/*.png'):
    I.open(p).save('docs/images/' + p.split('/')[-1][:-4] + '.webp', quality=82, method=6)"
```

The palettes are hand-made demo palettes in `tools/capture/palettes/` (one per photo; `coast` is a
light palette). They pass the same contrast checks `--palette` applies. Fonts: IBM Plex Sans
(`ttf-ibm-plex`) and Material Symbols Rounded (`ttf-material-symbols-variable`).

Run it with a throwaway `HOME` if you do not want Clasp to look at your own font and data
directories.
