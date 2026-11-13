#!/bin/sh
# Profile B (swayidle) for niri; run once per session. See docs/M2.md.
exec swayidle -w \
    timeout 300 'clasp lock --wait-ready' \
    lock 'clasp lock --wait-ready' \
    before-sleep 'clasp lock --wait-ready'
