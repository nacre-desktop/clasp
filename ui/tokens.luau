-- SPDX-License-Identifier: GPL-3.0-only
-- Clasp lock type scale follows the existing Nacre Hyprlock arrangement.
-- Spacing and corner radii come from Bead's shared Orient-aware kit tokens.
local kit = require("bead.kit")
return {
    family = "IBM Plex Sans",
    spacing = kit.tokens.spacing,
    radii = kit.tokens.radii,
    size = {
        hour = 110,
        minute = 57,
        period = 28,
        date = 21,
        body = 16,
        status = 14,
    },
    geometry = {
        hour_width = 180,
        minute_width = 116,
        clock_top = 0.04,
        clock_height = 0.30,
        compact_clock_top = 0.04,
        compact_clock_height = 0.32,
        auth_bottom = 0.07,
        clock_width = 440,
        pearl_width = 366,
        pearl_height = 65,
        action_height = 44,
        mode_width = 128,
        panel_radius = 20,
    },
}
